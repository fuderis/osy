# Notes: the model's working scratchpad within a session

**Status: implemented** (v0.29; pins, global pins and the active-use prompt in v0.30). Code: `crates/share/src/note.rs`, `src/tools/apply_notes.rs`, `src/user/{mod,session}.rs`, `src/handlers/{query,sessions}.rs`.
This document is the design with the decisions that were taken.

## Why

The orchestrator's context is the last pair plus the dialog map (160 characters per side). Whatever was clarified on turn 3
("output format: tables", "we work on branch `feat/x`", "option B chosen") is gone from the context by turn 10. `read_history` helps,
but the model has to guess that it must look.

**Notes are a short scratchpad that the model keeps for itself**: it writes down important details and deletes them when outdated.
They are always visible, cost tens of tokens and live exactly as long as the session.

## Place among the memory mechanisms

| | Facts | **Notes** | **Global pins** |
|---|---|---|---|
| Author | the model / the user | **the model** (the user pins and removes) | **the user** |
| Scope | user (across sessions) | **session** | **user (all sessions)** |
| In the context | on demand (RAG) | **always** | **always** |
| Size | unlimited | **≤ 24 lines × 300 characters** | **≤ 12 lines × 300 characters** |
| Purpose | "what I know about the user" | **decisions, the user's rules and preferences for the session, active tasks** | **instructions that must hold everywhere** |
| Lifetime | until deleted | **until `clear -f` / `compact -f` / removal** | **until the user removes them** |

Rule of choice for the model: *about the user, forever* → fact; *for this conversation* → note. The former "rules" mechanism was removed in v0.30:
what a rule did for a session is now a note, what it did globally is a global pin.

## Data model

One key in the session table (next to `Metadata`, `Message(i)`): one read per iteration, no extra table.

```rust
// crates/share/src/note.rs
pub struct SessionNote  { pub id: u16, pub text: String, pub created_at: DateTime<Utc>, pub pinned: bool /* #[serde(default)] */ }
pub struct SessionNotes { pub next_id: u16 /* IDs are never reused */, pub items: Vec<SessionNote> }
pub const NOTES_MAX: usize = 24;
pub const GLOBAL_NOTES_MAX: usize = 12;
pub const NOTE_MAX_CHARS: usize = 300;

// the pure logic (unit-tested): drop by ID (pinned notes are kept), then add; empty and duplicate notes are skipped
impl SessionNotes {
    fn apply(&mut self, add: Vec<String>, drop: &[u64]) -> NotesOutcome;          // the model
    fn set_pinned / remove / take / clear / push_session / push_global;           // the user
    fn report(..); fn prompt_block(..); fn global_prompt_block(..)
}
```

`Session` gets `load_notes`, `apply_notes`, `pin_note`, `unpin_note`, `remove_note`, `clear_notes`, `notes_view`, `notes_prompt`, `global_notes_prompt` and the storage key `Key::Notes`.
The global notebook is one key of the user's `global` table (`UserState::{load,update}_global_notes`, serialized by a lock). The same `SessionNotes` type serves both.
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
Overflow is **an answer for the model, not an error**: `Notes full (24): added N. Drop outdated ones, then add the rest.`
Dropping a **pinned** note is refused in the same result (`N pinned note(s) were kept: …`), the other drops of the batch go through.
The model decides what is outdated: the same "error as an observation" principle as in [self-healing.md](self-healing.md).

## Wiring

1. `Manager::gen_basic_tools` takes `apply_notes` from the `builtin!` registry with `Access::Main`: orchestrator only. Skills are isolated: the orchestrator passes the detail in `query`.
2. `handle_query`, step 1: `session.notes_prompt()` becomes a block in the **volatile tail** (time, notes, facts), after the cacheable head; the global pins go to the **stable head**:

   ```
   PINNED NOTES (set by the user, they apply to EVERY session; always follow them):
     * answers in Russian
   ...
   SESSION NOTES (your notebook for this session; [pinned] = set by the user, you cannot drop it):
     [1] [pinned] output format: tables only
     [4] repo ~/dev/osy, branch feat/notes
   ```

   Empty notebooks add nothing (zero tokens).
3. The planning stream has a `"notes"` branch next to `remember_fact`; the result goes to `memory_results` ("Memory Operation Result").
4. **Silent operations.** A successful note write does not start a control round (a pointless full-context LLM call): if the step had only
   silent operations and the model already produced text, the request ends. An overflow is not silent (the model must react).
5. **Lifecycle.** `/clear` and `/compact` keep the notes; `-f|--full` deletes the session notes (global pins never); `duplicate` copies them; `finish` for `uid = 0` erases them with the session.
6. **API and CLI.** `/sessions/{sid}/notes/{list,pin,unpin,remove,clear}`; in chat `/notes list | pin <id> [-g|--global] | unpin <id|gN> | remove <id|gN> | promote <id> | clear [-g]`
   (`/pin`, `/unpin` are aliases). `list` shows global pins as `gN`. The user sees and edits everything: transparency matters because this channel is hidden from the dialog.
   `/notes promote <id>` turns a note into a long-term fact (and removes the note). `pin -g` moves the note to the global notebook (the copy is written first); `unpin gN` moves it back into the current session.

## Prompt

`ASSISTANT_PROMPT` (about 200 tokens, once) asks the model to use the notebook **actively**, in the same step as its answer:

```
Notes (`apply_notes`) — your working memory for THIS session. ...
- Decisions: what was chosen and why (approach, names, paths, IDs, branch, versions, agreed formats).
- Rules and preferences the user sets for this session: write each down immediately and follow it on every turn.
- Active tasks with their state (todo / in progress / blocked) and partial results needed later.
- One short line per note. To change a note, drop it and add the new version. Drop stale notes at once.
- Remove a task only after the USER confirms it is done; never decide that yourself. If it looks finished, say so and ask.
- Notes marked [pinned] belong to the user: never try to drop or contradict them. ...
- Long-term facts about the user (across sessions) go to `remember_fact`, not to notes.
```

The tool description carries the core of the same guidance, so it also reaches installations whose `config.toml` keeps an older prompt.

## Token budget

24 × ~30 tokens ≈ 700 tokens in the worst case (plus ≤ 12 global pins ≈ 350), typically 5-8 notes ≈ 200 tokens. The block is empty until the model writes something.
For comparison, widening the dialog map from 160 to 400 characters per side costs more and is less precise.

## Decided against

| Option | Why not |
|---|---|
| Notes in `Messages` as ordinary messages | The context-noise problem returns and they drift out of the "last pair" |
| Notes in the facts table (RAG) | They are needed always, not by similarity; extra embeddings |
| A free-form markdown notebook file | Unbounded growth, no limits and no IDs for targeted removal |
| Skills reading the notes | Breaks isolation; a skill gets only `query` |
| Automatic summarization instead of notes | Hands control of what matters to a summarizer. (The rolling summary of old turns was tried in v0.29 and removed in v0.30: the dialog map and the notes replace it) |
| The model pins notes itself | The pin is the user's protection of a note *from the model* |

## Acceptance criteria

1. A clarification on turn 2 ("answers only in tables") is still honoured on turn 12, when the dialog map has already cut it. *(needs a live run)*
2. Writing a note together with the answer costs **1** LLM call per turn.
3. The 25th note returns "Notes full" to the model instead of an error; after `drop` the add goes through. *(unit-tested in `note.rs`)*
4. `/notes clear` and `/clear -f` empty the block, plain `/clear` keeps it; `clone` keeps the notes.
5b. A pinned note survives a `drop` by the model; a global pin shows up in a second session. *(unit-tested; the second part needs a live run)*
5. Skills do not get the notes (check with a dump of the skill context). *(by construction: `skill_tools` has no `notes`, the block is built in `handle_query` only)*

## Open questions

- A TTL (auto-delete notes older than N turns)? Start without it: the limit already prevents growth.
- Should `-f` also delete the *global* pins? No: they are not a part of the session, `/notes clear -g` is the explicit way.
