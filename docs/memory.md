# Memory and context

The orchestrator's context is deliberately small. What does not fit into the "last pair" is replaced by five mechanisms.

| Mechanism | Written by | Scope | How it reaches the model | Storage |
|---|---|---|---|---|
| **Rules** | the user (`/rules set`) | global (user) or local (session) | always, block "MANDATORY RULES" (no IDs) | Sled (`userdata`, `sessions/{sid}`) |
| **Facts** | the model (`remember_fact`) or the user (`/facts add`) | user, across sessions | auto-RAG before every call + `search_fact` | LanceDB (`context`) |
| **Notes** | the model (`notes`) | session | always, short block "YOUR SESSION NOTES" | Sled (`sessions/{sid}`, key `notes`) |
| **Dialog map** | the kernel, automatically | session | always, system message at the start | computed from history (+ rolling summary) |
| **History** | the kernel | session | last pair + `read_history(index)` | Sled (`sessions/{sid}`) |

Which one to use (the model's rule): *about the user, forever* → fact; *for this conversation* → note; *how to behave* → rule (only the user creates rules).

## Rules

`UserRule { id, text, is_global, created_at }`. Global rules live in the user profile, local ones in the session table.
`load_rules` merges both sets. Local rules are copied on session `clone`.
These are *the user's instructions to the model*: the model neither creates nor changes rules.

## Notes

The model's own scratchpad within one session: at most **12 notes × 240 characters**, one JSON key in the session table.
Notes are always shown (a few dozen tokens; an empty list adds nothing), live until `/clear` or session removal, and are copied on `clone`.
Overflow is an *answer* ("Notes full…"), not an error. The user sees and edits them: `/notes list | remove <id> | promote <id> | clear`
(and `/sessions/{sid}/notes/{list,remove,clear}`). Skills never receive notes. Full design: [notes-design.md](notes-design.md).

## Dialog map and rolling summary

`Session::dialog_map(max_chars, max_turns)` shows the last `dialog_map_turns` (30) turns as `[i] user -> assistant`; each side is cut to
`dialog_map_chars` (160) characters (`strip_markdown` + whitespace collapsed).

Older turns used to be a bare "omitted" marker reachable only through `read_history`. Now they are folded into a **rolling summary**:
once `summary_every_turns` (10) new turns have dropped out of the window, a **background** LLM call (`llm.compress_prompt`,
`compress_temperature`, no tools, the session lock is not held) merges the previous summary with those turns (at most `summary_max_chars`, 1200).
The map then starts with `Summary of turns 0..N: …`; turns that are neither in the window nor in the summary are still marked as omitted.
The summary is stored under the session key `summary`, copied on `clone`, dropped by `clear` (a run that started before `clear` is discarded).
`summary_every_turns = 0` turns the feature off. Cost: one cheap background call per ~10 turns.

Lines are cached in `Session` (read from Sled once per session activation, then `write_messages` appends the new line;
`clear` resets the cache). Every iteration used to read all pairs from the database.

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
A stale or unknown `#n` returns "Unknown fact ID… search again". The blocks of rules and facts in the prompt carry no IDs at all.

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
- `clone` copies pairs, local rules, notes and the summary, and registers the new session.
- `clear` removes pairs, notes and the summary and resets metadata (rules stay).
