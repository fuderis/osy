# Memory and context

The orchestrator's context is deliberately small. What does not fit into the "last pair" is replaced by these mechanisms.

| Mechanism | Written by | Scope | How it reaches the model | Storage |
|---|---|---|---|---|
| **Facts** | the model (`remember_fact`) or the user (`/facts add`) | user, across sessions | auto-RAG before every call + `search_fact` | LanceDB (`context`) |
| **Notes** | the model (`apply_notes`); the user pins/removes | session | always, block "SESSION NOTES" | Sled (`sessions/{sid}`, key `notes`) |
| **Global pins** | the user (`/notes pin <id> -g`) | user, all sessions | always, block "PINNED NOTES" (no IDs) | Sled (`userdata`, key `pinned_notes`) |
| **Custom prompt** | the user (`/prompt`) | user, all sessions | always, block "USER PROMPT" | Sled (`userdata`, key `user_prompt`) |
| **Dialog map** | the kernel, automatically | session | always, system message at the start | computed from history |
| **History** | the kernel | session | last pair + `read_history(index)` | Sled (`sessions/{sid}`) |

Which one to use (the model's rule): *about the user, forever* → fact; *for this conversation* (decisions, the user's rules and preferences
for the session, active tasks) → note. "Rules" as a separate mechanism no longer exist: notes cover the area, and a note that must never be
lost is pinned by the user.

## Notes and pins

The model's own notebook for one session: at most **24 notes × 300 characters**, one JSON key in the session table. The prompt tells it to use
the notebook **actively**: decisions, rules and preferences the user sets, active tasks and their state, partial results; one line per note;
to remove a task only after the **user** confirms it is done.

- **Pin** (`/notes pin <id>`): the note gets `pinned = true`. The model sees `[pinned]` in the block and `apply_notes` refuses to drop it
  (the result says so). Only the user can unpin or remove it.
- **Global pin** (`/notes pin <id> -g` or `--global`): the note moves to the user's global notebook (at most **12**), is shown in **every**
  session in the stable head of the prompt and cannot be changed by the model at all. `/notes unpin gN` returns it to the current session
  as an ordinary note; `/notes remove gN` deletes it.
- Overflow is an *answer* ("Notes full…"), not an error; when everything is pinned the model is told to ask the user for room.
- Notes are copied on `clone`; skills never receive notes. `/clear` keeps them, `/clear -f` and `/compact -f` delete the **session** notes
  (global pins never). Design and decisions: [notes-design.md](notes-design.md).

## Custom prompt

`/prompt` opens a multi-line editor pre-filled with the current text (`/prompt show`, `/prompt set <text>`, `/prompt clear`). The text (at most
4000 characters) is stored per user and **read from the database on every orchestrator iteration**, so a change applies to the next message at once.
It sits right after the assistant prompt, in the stable head of the context. Skills do not get it (they are isolated).

## Dialog map, `/compact` and the session label

`Session::dialog_map(max_chars, max_turns)` shows the last `dialog_map_turns` (30) turns as `[i] user -> assistant`; each side is cut to
`dialog_map_chars` (160) characters (`strip_markdown` + whitespace collapsed). Older turns are marked as omitted and stay reachable through
`read_history`. There is **no automatic compression** (the rolling summary was removed in v0.30): the map and the notes carry the context.

Lines are cached in `Session` (read from Sled once per session activation, then `write_messages` appends the new line;
`clear` and `compact` reset the cache).

**`/compact [n] [-f|--full]`** deletes old messages for good: only the last `n` pairs stay (default `execution.preserve_pairs`), renumbered from 0
(so `read_history` indices change). The kept pairs are written first, the count is updated, then the tail is removed. The title stays; with `-f`
the session notes are deleted too. **`/clear [-f|--full]`** removes all pairs and resets the metadata (the title too); the notes stay unless `-f`.

**Session label.** After the 2nd exchange an untitled session gets a short title (2-6 words, the user's language) from one small background
LLM call (`llm.label_prompt`, `label_temperature`, at most 128 tokens, no tools, the session lock is not held). A title that the user
set with `/rename` (or that appeared meanwhile) is never overwritten; a failed attempt is not repeated until the session is activated again.

## Facts: how RAG works now

`UserFact { id, text, tags, created_at }` + a vector. The legacy `search_text` field was **removed**: old fact databases are not
migrated (the project is young); wipe them with `/facts clear` or re-add the facts.

**Write** (`UserState::save_fact(text, tags, replaces, guard_similar)`):

1. The embedding is computed from the original text plus the tags (`text\ntag1, tag2`, `Search::Document`). No translation, no LLM "normalization".
   `tags` (2-5 keywords: entities and topics) are cleaned (trimmed, deduplicated, at most 8 of 40 characters) and are optional.
2. Up to 5 neighbours above `dedup_similarity` (default 0.92, not below 0.85) are looked up.
3. An exact duplicate (case and whitespace insensitive, Unicode) changes nothing.
4. `replaces = Some(id)` removes exactly that fact.
5. If `guard_similar` and neighbours exist, **nothing is written**: the model gets the similar facts with short IDs (`#3`) and a hint:
   `replaces` (update) or `keep_both = true` (store separately).
6. Otherwise `(id, embedding, UserFact)` is written. The user command `/facts add` writes without the similarity check.

**Short IDs.** Results of `search_fact` and "similar fact" replies use `#n` instead of a 19-digit `u64` (cheaper in tokens). The kernel keeps
the `#n → real ID` mapping per user (the last 64) and resolves `replaces = "#3"`; a full numeric ID is accepted too.
A stale or unknown `#n` returns "Unknown fact ID… search again". The facts block in the prompt carries no IDs at all.

No automatic deletions.

**Read** (`UserState::search_facts`):

1. `utils::fact_query`: no code blocks or markdown, whitespace collapsed, at most 300 characters. The language is kept.
2. Embedding `Search::Query`, then the `cistern` hybrid search ([cistern-search.md](cistern-search.md)): cosine similarity ≥ `fact_similarity`
   and within `fact_margin` of the best hit, plus exact word matches (names, versions, models); ranks are fused by RRF. Limit `search_limit`
   (×2 for an explicit model query). The lexical channel looks at `text` only; tags influence the embedding.

**Usage:**

- *Auto-RAG:* once per user request, skipped for replies like "ok", "thanks"; the `USER FACTS` block (no IDs) is bounded by `search_limit` and `facts_max_chars` (800).
- *Explicit:* `search_fact{query, limit}`; the result lists facts with short IDs. The prompt asks to call it only when a detail is missing.

**Thresholds** (`config.toml`, section `context`) are clamped by the code: `fact_similarity` ∈ [0, 1] (default 0.3, real cosine), `fact_margin` (0.12, 0 = off),
`dedup_similarity` ∈ [0.85, 1] (0.92), `search_limit` ∈ [1, 50]. Calibration: `/facts probe <query>` and `osy facts eval cases.jsonl`.

Plan and status: [rag-facts.md](rag-facts.md).

## Sessions

- Identifier `{user_id}-{timestamp_ms}-{salt}`.
- `init` is idempotent and protected by locks (`init_lock`, `meta_lock`, a `OnceCell` user slot, retry on state eviction).
- `finish` flushes the DB and frees memory; for `uid = 0` it erases the session from disk.
- `clone` copies pairs and notes, and registers the new session.
- `clear` removes pairs and resets metadata (notes stay unless `-f`); `compact` keeps only the last pairs.
