# Improvement proposals

Effort estimate: **S** up to an hour or two, **M** a day, **L** several days.
Observations are based on the code in the repository. External crates (`anylm`, `cistern`, `pearce`, `rigging`, `atoman`) are not part of it, and the
sandbox in which the v0.29 changes were made had no Rust toolchain: **the changes were never compiled or run**. Items marked "verify" need a first build.

## Summary and status

| ID | What | Status |
|---|---|---|
| P0-1 | Tool errors are returned to the model instead of crashing | ✅ |
| P0-2 | A retry does not repeat finished tasks | ✅ (a skill error is a result, the iteration is not restarted) |
| P0-3 | Auto-RAG does not search by the control prompt | ✅ |
| P0-4 | Fact deduplication does not delete data | ✅ |
| P0-5 | System messages piling up during recursion | ✅ fixed, **verify** with a dump (see [self-healing.md](self-healing.md#verify-after-the-build)) |
| P0-6 | Context dump in `warn!` | ✅ replaced with a line carrying the message count |
| T-1 | Silent operations without a control round | ✅ |
| T-2 | A skill result goes straight to the user | ✅ `use_skill{finalize: "direct" \| "llm"}`, default direct for a single successful skill |
| T-3 | Context order for prompt caching, time to the minute | ✅ |
| T-4 | Dialog map: cache, limit, rolling summary | ✅ (summary: background LLM call, `Key::Summary`, `summary_every_turns`) |
| T-5 | Short IDs | ✅ no IDs in rules/facts blocks; `#n` in `search_fact` results and similar-fact replies, `replaces = "#n"` |
| T-6 | Concise skill prompt | ✅ (in the code defaults, see the `config.toml` note in [architecture.md](architecture.md#configuration-configconfigtoml)) |
| T-7 | Fact tools for skills on demand | ✅ `#[skill(facts = true)]`, off by default |
| T-8 | Cache of agent tool schemas | ✅ cleared by `refresh` and on agent restart |
| T-9 | RAG rework ([rag-facts.md](rag-facts.md), [cistern-search.md](cistern-search.md)) | ✅ metric, hybrid search, indexing, `/facts probe`, `/facts reindex`, `tags`, `osy facts eval` |
| T-10 | Token and cost accounting | ◐ token counts from the `anylm` tokenizer (`tokens_count`): `Event::Usage`, chat footer, `osy trace`, `execution.max_tokens_per_turn`; the provider's own numbers, cached tokens and cost ⏳ |
| E-1 | Notes ([notes-design.md](notes-design.md)) | ✅ |
| E-2 | Self-healing v2 ([self-healing.md](self-healing.md)) | ◐ errors as results, budgets, backoff, repeat limit, last step without tools, error classification, fallback model; typed errors from `anylm` ⏳ |
| E-3 | Config: separate limits | ✅ (dead `preserve_messages` is `preserve_pairs`; `compress_prompt` is now used by the rolling summary) |
| E-4 | Tests | ◐ unit tests for the pure logic; scenario tests with a mock LLM ⏳ (see below) |
| E-5 | Security of `Script`, network, secrets | ◐ script confirmation, secrets vault, log redaction, Windows build fix ✅; server bind address ⏳ verify |
| E-6 | Documentation for agent authors | ✅ [agent-guide.md](agent-guide.md), template with four examples |
| S-1 | Dynamic sudo password | ✅ whole script runs as root, password via stdin ([dialogs.md](dialogs.md)) |
| S-2 | `ask_user` tool, one `Dialog::Input` with `secret` | ✅ |
| S-3 | Legacy `search_text` removed from `UserFact` | ✅ (old databases are not migrated) |

## What the v0.29 round changed

- **sudo.** The script itself now runs as root (`sudo -S -p '' -k -- bash -c`, password on stdin, in-memory cache with a TTL), instead of caching with `sudo -v`,
  which could not work without a terminal and never elevated the script. See [dialogs.md](dialogs.md).
- **Dialogs.** `Dialog::Prompt` + `Dialog::Secret` → `Dialog::Input { multiline, secret }`; `Dialog::Script` has `needs_confirm` (default `true`).
  `Event::Usage` was added.
- **`ask_user`** for the orchestrator and for skills, with gating of the other calls of the step and secrets that never reach the model.
- **Notes**, **rolling summary**, **direct finalize**, **tags** and **short IDs**, **tool-schema cache**, **`facts = true`**, **error classification and fallback model**,
  **token accounting and budget**, **`osy facts eval`**, `search_text` removal.
- Windows: the raw `UnixStream` liveness check was replaced with an IPC `/ping`, so `manager/agent.rs` no longer pulls in a Unix-only import.

## What the scripts round changed

- **Bug: `run_script` returned an empty answer.** `needs_followup` in `handlers/query.rs` ignored scripts, so the turn ended right after the script ran and the
  model never saw the result. Now every non-silent tool result (JS, questions, scripts) forces a control round. A retry of the planning step also clears
  the collected scripts (they used to run twice).
- **Script safety.** The model can no longer switch the confirmation off (`needs_confirm` left the tool schema). The CLI classifies each script
  (`utils/guard.rs`: safe / review / dangerous): read-only scripts run silently, the rest asks, dangerous ones with a warning; `execution.script_confirm`,
  `execution.script_timeout_secs`. See [scripts.md](scripts.md).
- **Structure.** `src/skills/` → `src/builtin/` (a *skill* is now only an agent), one file per tool, one registry (`builtin!` in `builtin/mod.rs`) instead of
  three copies of the dispatch (`handle_query`, `handle_skill`, `Manager`) and the `MemoryCall` enum. A skill cannot call a built-in tool it was not given.
  The derive macro `AgentSkill` is now `Skill` (`osy_skill::Skill`).
- Status lines used `{:80}` (pads, never truncates): replaced by `utils::preview`. Output of a script is clipped for the model (6000 characters per stream).
  `ask_retry` was a copy of `Dialog::confirm`. Dialog timeouts are one constant (`builtin::DIALOG_TIMEOUT`, 300 s). `js_eval` runs in `spawn_blocking`;
  the unused `eval_json`/`reset` are gone.
- **`js_eval` stays**: it is instant, sandboxed, works on every OS and inside skills (which get no `run_script`); the cost is the `boa_engine` dependency.
  Revisit if it turns out to be rarely used.

**Verify after the build:** `cargo test` (new tests: `utils/guard.rs`, `builtin/run_script.rs`, `utils/text.rs::preview`, `utils/script.rs`); a manual run of
`ls`, `touch x`, `rm -rf x`, and a script with `sudo`; a model that calls `run_script` together with `ask_user`.

## Breaking changes

- `osy-share` wire format: `Dialog::Prompt` is now `Dialog::Input` (old payloads still parse thanks to a serde alias), `Dialog::Secret` is gone, `Dialog::Script` has `needs_confirm`,
  `Event::Usage` is new, `Skill` has `facts`. **Rebuild all agents.**
- `remember_fact.replaces` is a string (`"#3"`), `search_fact` results show `#n` instead of `[ID: …]`.
- Skills no longer get `remember_fact`/`search_fact` unless declared with `#[skill(facts = true)]`.
- `UserFact.search_text` is removed; databases written by older versions are not supported (clear facts or re-add them).
- A built-in `Dialog::Script` now asks the user for confirmation unless the sender used `confirmed_script` or the script is provably read-only (see [scripts.md](scripts.md)).
- The derive macro `AgentSkill` is renamed to `Skill`: in agents `use osy_skill::Skill;` and `#[derive(Skill, …)]`. The built-in tool `notes` was `apply_notes` all along; the module `skills/` is `builtin/`.
- Changed prompts apply only to a fresh `config.toml` (see [architecture.md](architecture.md#configuration-configconfigtoml)).

## Not done (and why)

| Item | Reason |
|---|---|
| **Provider-reported usage** (its tokenizer, cached tokens, cost) | `anylm` exposes only `Chunk::Text`/`Chunk::Tool`; the kernel counts locally with the `anylm` tokenizer (`anylm::utils::count_tokens`, `Messages::tokens_count`). Replace the `Usage::add_*` calls when `anylm` reports usage |
| **Typed LLM errors** | Same: only message text is available, classification is heuristic (`utils/errors.rs`) |
| **Scenario tests with a mock LLM** (stream error retry, JS error, one of two skills failing, iteration limit, client disconnect) | Needs a seam over `anylm::Completions` (a trait or a constructor that takes a scripted stream); the crate source was not available. The pure parts are unit-tested instead |
| **Server bind address** | The `127.0.0.1` binding lives in `pearce`; check it with `ss -ltnp \| grep 7878` (must not be `0.0.0.0`) |
| **Per-role models, config validation, loop-depth/time limits for the JS runtime** (E-3 extras) | Not started |
| `search_fact` with several `queries`, embedding LRU cache, lexical channel over `tags` | Planned in [rag-facts.md](rag-facts.md) |
| Windows support | Agents use Unix sockets; the project supports Linux and macOS |

## Verify after the first build

Spots where the code relies on the behaviour of crates that were not available. A compile error or a wrong guess is most likely here:

1. `rigging`: `Block<Input>::secret(bool)` accepts `false` too; `show_sub_widget(input_block, ..)` returns something that has `is_empty()` / `trim_end_matches(..)` (a `String`); `Confirmation` has `Yes`, `Always` (and a third variant covered by `_`).
2. `pearce`: `Callback::recv::<T>` returns `Result<Option<T>>`; `Response`/`Json<RemoveQuery>` usage in the new notes handlers mirrors the rules handlers.
3. `anylm`: `Tool: Serialize` (used to count schema tokens), `anylm::utils::count_tokens` and `Messages::tokens_count` are public (sources checked), `Options::model(&str)` is a by-value builder, `#[derive(Schema)]` accepts `Vec<u64>`, `Vec<String>`, `Option<String>`, `Option<u8>` fields.
4. `atoman`: `Result`/`StdResult` aliases, `warn!`/`info!` usable outside `#[log]` functions, `Config::get()` derefs to `Config` (`&cfg` is passed as `&Config`).
5. `cistern`: removing `search_text` from the stored `UserFact` is compatible with an empty/new database (an old database may fail to deserialize).
6. `serde`: `#[serde(alias = "Prompt")]` on an enum variant inside an externally tagged enum.
7. The `Skill` macro: `with_facts(bool)` is emitted in `skills_list()`; the template with four `#[tool]` attributes expands correctly (`WhereAction`, `ConfirmDemoAction`, …).
8. Run `cargo test`: new unit tests are in `share/note.rs`, `share/fact.rs`, `utils/{script,secrets,usage,errors,text}.rs`, `skills/{ask,fact,skill}.rs`, `commands/facts.rs`.
9. Manual checks: `/notes` round trip; `ask_user` confirm/input/select/secret in the TUI; an elevated script with and without a cached sudo timestamp, with a wrong password (3 attempts)
   and with a declined confirmation; `osy facts eval`; a long session crossing 40 turns (rolling summary); `fallback_model` by pointing `completions` at a dead model.
