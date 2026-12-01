# Notes: the model's working scratchpad within a session

**Status: implemented** (v0.29). Code: `crates/share/src/note.rs`, `src/builtin/apply_notes.rs`, `src/user/session.rs`, `src/handlers/{query,sessions}.rs`.
This document is the design with the decisions that were taken.

## Why

The orchestrator's context is the last pair plus the dialog map (160 characters per side). Whatever was clarified on turn 3
("output format: tables", "we work on branch `feat/x`", "option B chosen") is gone from the context by turn 10. `read_history` helps,
but the model has to guess that it must look.

**Notes are a short scratchpad that the model keeps for itself**: it writes down important details and deletes them when outdated.
They are always visible, cost tens of tokens and live exactly as long as the session.

## Place among the memory mechanisms

| | Rules | Facts | **Notes** |
|---|---|---|---|
| Author | the user | the model / the user | **the model** |
| Scope | user or session | user (across sessions) | **session** |
| In the context | always | on demand (RAG) | **always** |
| Size | unlimited | unlimited | **≤ 12 lines × 240 characters** |
| Purpose | "how to behave" | "what I know about the user" | **"what I decided and clarified in this work"** |
| Lifetime | until deleted | until deleted | **until `clear` / session removal** |

Rule of choice for the model: *about the user, forever* → fact; *for this conversation* → note; *how to behave* → rule (only the user creates rules).

## Data model

One key in the session table (next to `Metadata`, `Message(i)`): one read per iteration, no extra table.

```rust
// crates/share/src/note.rs
pub struct SessionNote  { pub id: u16, pub text: String, pub created_at: DateTime<Utc> }
pub struct SessionNotes { pub next_id: u16 /* IDs are never reused */, pub items: Vec<SessionNote> }
pub const NOTES_MAX: usize = 12;
pub const NOTE_MAX_CHARS: usize = 240;

// the pure logic (unit-tested): drop by ID, then add; empty and duplicate notes are skipped
impl SessionNotes { fn apply(&mut self, add: Vec<String>, drop: &[u64]) -> NotesOutcome; fn report(..); fn prompt_block(..) }
```

`Session` gets `load_notes`, `apply_notes`, `remove_note`, `clear_notes`, `notes_prompt` and the storage key `Key::Notes`.
Note text is truncated by characters but **not** passed through `strip_markdown` (it would eat `_`, `*` and backticks in paths).

## Tool: one, batched

```rust
// src/builtin/apply_notes.rs
pub struct ApplyNotes {
    pub add:  Vec<String>,  // new notes, one short line each
    pub drop: Vec<u64>,     // IDs of notes to delete
}
```

One tool instead of three saves tokens on schemas and makes working with notes a single call. Several calls in one answer run in order.
Overflow is **an answer for the model, not an error**: `Notes full (12): added N. Drop outdated ones, then add the rest.`
The model decides what is outdated: the same "error as an observation" principle as in [self-healing.md](self-healing.md).

## Wiring

1. `Manager::gen_basic_tools` takes `apply_notes` from the `builtin!` registry with `Access::Main`: orchestrator only. Skills are isolated: the orchestrator passes the detail in `query`.
2. `handle_query`, step 1: `session.notes_prompt()` becomes a block in the **volatile tail** (time, notes, facts), after the cacheable head:

   ```
   YOUR SESSION NOTES (written by you; keep short, drop outdated):
     [1] output format: tables only
     [4] repo ~/dev/osy, branch feat/notes
   ```

   An empty notebook adds nothing (zero tokens).
3. The planning stream has a `"notes"` branch next to `remember_fact`; the result goes to `memory_results` ("Memory Operation Result").
4. **Silent operations.** A successful note write does not start a control round (a pointless full-context LLM call): if the step had only
   silent operations and the model already produced text, the request ends. An overflow is not silent (the model must react).
5. **Lifecycle.** `Session::clear` empties the notes; `duplicate` copies them; `finish` for `uid = 0` erases them with the session.
6. **API and CLI.** `/sessions/{sid}/notes/{list,remove,clear}`; in chat `/notes list | remove <id> | promote <id> | clear`.
   The user sees and edits the notes: transparency matters because this channel is hidden from the dialog.
   `/notes promote <id>` turns a note into a long-term fact (and removes the note).

## Prompt

`ASSISTANT_PROMPT` (section 4, about 60 tokens, once):

```
Notes: a private scratchpad for this session, shown below on every turn.
Add a note when the user clarifies a requirement or you make a decision that later turns depend on.
One line per note. Remove outdated notes. Do not duplicate facts or rules.
```

The tool description carries the same guidance, so it also reaches installations whose `config.toml` keeps an older prompt.

## Token budget

12 × ~25 tokens ≈ 300 tokens in the worst case, typically 3-5 notes ≈ 100 tokens. The block is empty until the model writes something.
For comparison, widening the dialog map from 160 to 400 characters per side costs more and is less precise.

## Decided against

| Option | Why not |
|---|---|
| Notes in `Messages` as ordinary messages | The context-noise problem returns and they drift out of the "last pair" |
| Notes in the facts table (RAG) | They are needed always, not by similarity; extra embeddings |
| A free-form markdown notebook file | Unbounded growth, no limits and no IDs for targeted removal |
| Skills reading the notes | Breaks isolation; a skill gets only `query` |
| Automatic summarization instead of notes | Hands control of what matters to a summarizer. (A rolling summary of *old turns* exists in addition: [memory.md](memory.md)) |

## Acceptance criteria

1. A clarification on turn 2 ("answers only in tables") is still honoured on turn 12, when the dialog map has already cut it. *(needs a live run)*
2. Writing a note together with the answer costs **1** LLM call per turn.
3. The 13th note returns "Notes full" to the model instead of an error; after `drop` the add goes through. *(unit-tested in `note.rs`)*
4. `/notes clear` and `/clear` empty the block; `clone` keeps the notes.
5. Skills do not get the notes (check with a dump of the skill context). *(by construction: `skill_tools` has no `notes`, the block is built in `handle_query` only)*

## Open questions

- A TTL (auto-delete notes older than N turns)? Start without it: the limit of 12 already prevents growth.
- A `pinned` flag? Not now: there is no eviction, only an explicit `drop`.
