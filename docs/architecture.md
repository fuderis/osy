# Osy Kernel architecture

## Idea

Osy is an **orchestrating kernel**, not "yet another agent framework". The user talks to one AI (the orchestrator).
All real work is done by **agents**: separate processes with small atomic tools.
The orchestrator sees only a short final text, not raw JSON and tool logs.

The project optimizes two things:

1. **Token economy.** Heavy context does not accumulate: tool traces are not stored, history is replaced by a "dialog map"
   and the model's own notes, user knowledge is pulled through RAG, calculations go to `python3` through `run_script`, and direct calls
   (`osy skill.tool {...}`) use no LLM at all. A single skill result is shown to the user as is, without a rewriting round.
2. **Agent ergonomics.** An agent is one binary and one `enum` with the `Skill` derive macro.
   Transport, tool schemas, lifecycle and dialogs are handled by the kernel ([agent-guide.md](agent-guide.md)).

## Topology

A star: all agents talk only to the kernel, never to each other.

```mermaid
flowchart LR
    CLI["osy CLI / chat<br/>(TUI, rigging)"] -- "HTTP + SSE<br/>127.0.0.1:7878" --> K
    subgraph K["Kernel (osy serve)"]
        direction TB
        H["handlers"] --> Q["handle_query<br/>(orchestrator)"]
        Q --> S["handle_skill<br/>(skill loop)"]
        Q --> M["Memory: facts · notes · history · custom prompt"]
        MG["Manager (agent processes)"]
    end
    S -- "UDS / SSE" --> A1["osy-system"]
    S -- "UDS / SSE" --> A2["osy-forge"]
    S -- "UDS / SSE" --> A3["osy-home"]
    Q -. "completions / embeddings" .-> LLM[("LLM provider")]
    S -. "completions" .-> LLM
```

- CLI ↔ kernel: **TCP on localhost** (`Client::tcp()`), the response is an SSE stream of `Event`.
- Kernel ↔ agents: **Unix Domain Socket** `$cache/osy-{name}/socket.sock`.

## Repository layout

| Path | Role |
|---|---|
| `src/` | The `osy` kernel binary (CLI + the `serve` server) |
| `crates/share` | DTOs and protocol: `Event`, `Dialog`, `Skill`, `AgentMeta`, queries, `SessionId`, `UserFact`, `SessionNotes`, `PromptData`, the `SkillExt` trait |
| `crates/skill` | proc-macro `#[derive(Skill)]`: generates `skills_list()`, `tools_list()`, `tool_call()` |
| `crates/agent` | Agent template (`osy agent new`), embedded into the binary via `include_dir!` |

External ecosystem crates (not in the repository): `rigging` (TUI/CLI), `anylm` (LLM and embeddings client),
`cistern` (Sled + LanceDB), `pearce` (Axum, UDS, SSE, callbacks), `atoman` (state, config, logger), `macron` (macros).

### Kernel modules (`src/`)

| Module | Contents |
|---|---|
| `main.rs` | CLI command table and server routes |
| `handlers/query.rs` | **The orchestrator loop** (`handle_query`) |
| `handlers/skills.rs` | **The skill loop** (`handle_skill`) and the direct skill query endpoint |
| `handlers/tools.rs` | Calling one agent tool over IPC, agent auto-recovery, dialog relay, secret substitution |
| `handlers/sessions.rs`, `users.rs` | Sessions (rename, clear, **compact**, clone), notes and pins, facts, the custom prompt |
| `tools/` | Built-in tools, one file per tool, registered in `tools/mod.rs` (`builtin!` list: parsing, schemas, scopes, dispatch): `use_skill`, `remember_fact`, `search_fact`, `read_history`, `apply_notes`, `ask_user`, `run_script`, `web_search` (prototype: always 0 results) |
| `user/mod.rs` | `UserState`: Sled (metadata, **global pinned notes, custom prompt**) and LanceDB (facts), saving and searching facts |
| `user/session.rs` | `Session`: pairs history, `clear` / **`compact`**, **notes and pins**, dialog map (cached), **automatic label**, cloning |
| `manager/` | Starting, checking and restarting agents, building the skill list and tool lists, the agent tool-schema cache |
| `commands/` | CLI command implementations (`chat`, `do`, `server`, `agent`, `trace`, `status`, `facts eval`) |
| `utils/` | Embeddings, fact query building, backoff, error classification, token accounting, script runner (sudo, timeout), **script safety guard** (`guard.rs`), secrets vault, TUI widgets, event rendering |

## Storage

```
$share$/users/{uid}/
├── userdata/            Sled: user_metadata, pinned_notes (global pins), user_prompt
├── context/             LanceDB: table facts (vector + UserFact)
└── sessions/{sid}/      Sled: metadata, message(0..N) User→Assistant pairs, notes
```

- `uid = 0` is an **ephemeral** user: the session is erased from disk on `finish`.
- History keeps only pairs *(original user message, final answer)*. Tool calls and intermediate messages are not stored.
- `UserState` and `Session` live in memory while there are active sessions (`evict_if_idle`).

## Kernel HTTP API

| Group | Routes |
|---|---|
| Health | `GET /ping`, `/status`, `/refresh`, `/options` |
| Users | `POST /users/{uid}/sessions`; `facts/{list,set,remove,clear,search,probe,reindex}`; `prompt/{get,set}` |
| Sessions | `POST /sessions/{sid}/{metadata,init,finish,rename,clear,compact,remove,clone}`; `notes/{list,pin,unpin,remove,clear}` |
| Queries | `POST /sessions/{sid}/query` (orchestrator), `/sessions/{sid}/skills/{skill}/query` (one skill), `/skills/{skill}/call/{tool}` (direct tool) |
| Callback | `/callback/{id}`: answers to `Dialog` |

## Event protocol

The stream from kernel to client is SSE with JSON `Event`:

| Event | Purpose |
|---|---|
| `Thinking(String)` | Execution status |
| `Answer(String)` | Answer tokens |
| `Error(String)` | An error (not necessarily fatal) |
| `Dialog(Dialog)` | An interactive request to the user |
| `Usage { prompt_tokens, completion_tokens, estimated }` | Token usage of the finished query, counted locally with the `anylm` tokenizer (right before `Finish`; `estimated = true` means not reported by the provider) |
| `Finish` | End of stream |

`Dialog`: `Script`, `Confirm`, `Input` (single line, multiline or `secret`), `Select`. Details, sudo and the model-facing
`ask_user` tool: [dialogs.md](dialogs.md). `Dialog::Script` is executed **on the CLI side** and returns a `CommandResult`;
the CLI classifies the script and asks unless it is provably read-only (`needs_confirm = true`, the default); see [scripts.md](scripts.md).

## Agent contract

```
osy-<n> metadata    → JSON AgentMeta (name, description, version, skills{name→Skill}, sock_path)
osy-<n> serve       → HTTP on UDS:
    GET  /ping, /refresh
    POST /skills/list
    POST /skills/{skill}/tools            → Vec<Tool> (JSON schemas)
    POST /skills/{skill}/call/{tool}      → SSE Event (Answer / Thinking / Dialog / Error / Finish)
```

The agent template is a single `enum` with `Skill` and one handler per tool ([agent-guide.md](agent-guide.md)).
The macro generates the skill system prompt ("Your domain responsibility: …"), tool schemas from `#[derive(Schema)]` structs and
the `tool_call` dispatcher. `Skill` carries `name`, `description`, `prompt` and `facts` (`#[skill(facts = true)]`).

### Agent lifecycle (`manager/`)

1. `Manager::init` scans the kernel directory (`$/`) for `osy-*` binaries.
2. For each: `osy-x metadata` → `AgentMeta`; start `osy-x serve`; wait for `/ping` over UDS (50 tries, 100 ms each).
3. An agent is bound to the kernel: `PR_SET_PDEATHSIG=SIGKILL` on Linux, exit on stdin close on macOS.
4. `Manager::gen_doc` builds the skill list for the orchestrator system prompt.
5. `osy refresh` → `Manager::update`: dead agents and agents with a newer binary (mtime) are restarted, the rest get `/refresh`
   (re-read config). Liveness is checked with an IPC `/ping`, not a raw Unix socket. The tool-schema cache is cleared.

## What each participant sees

| | Orchestrator | Skill (agent LLM loop) |
|---|---|---|
| Chat history | last pair + dialog map | none |
| Custom prompt, global pins, session notes, facts (auto-RAG) | yes | no |
| Skill list | yes | no |
| Tools | `use_skill`, `remember_fact`, `search_fact`, `read_history`, `apply_notes`, `ask_user`, `run_script`, `web_search` | `ask_user` + the agent's tools (+ `remember_fact`, `search_fact` only with `facts = true`). Who may use a built-in tool is declared by its `Access` |
| Input | the user's message | only the `query` written by the orchestrator |

Agents "have no access to the user context". Precisely: they do not see the **dialog history** or the notes; a skill declared
with `facts = true` can reach long-term facts through `search_fact` and `remember_fact`.

## Configuration (`$config$/config.toml`)

| Section | Keys (defaults) |
|---|---|
| `server` | `port = 7878` |
| `execution` | `max_retries = 3` (consecutive), `max_total_errors = 6`, `max_iterations = 5` (orchestrator), `skill_max_iterations = 8`, `max_identical_calls = 3`, `max_tokens_per_turn = 0` (local token count, 0 = unlimited), `sudo_cache_secs = 300`, `preserve_pairs = 1`, `script_confirm = "auto"` (`"always"` also confirms read-only scripts), `script_timeout_secs = 120` |
| `command` | **additions** to the built-in lists of the script guard: `extra_safe`, `extra_dangerous`, `extra_patterns`, `extra_secrets` (all empty by default, see [scripts.md](scripts.md)) |
| `llm` | prompts (`system`, `assist`, `skill`, `control`, `label`), temperatures (`assist`, `skill`, `label`), `fallback_model` (empty = none), providers `completions` and `embeddings` |
| `context` | `fact_similarity = 0.3` (cosine), `fact_margin = 0.12`, `hybrid_search = true`, `dedup_similarity = 0.92`, `search_limit = 8`, `facts_max_chars = 800`, `dialog_map_turns = 30`, `dialog_map_chars = 160` |

Default models: `qwen/qwen3-coder-next` (completions) and `perplexity/pplx-embed-v1-0.6b` (embeddings) via the OpenAI-compatible `routerai.ru`.

> The config is read from disk and the default prompts are written to `config.toml` on first start. A prompt that was changed in
> code (`assist`, `skill`, `control`; v0.29 added the Notes, `ask_user` and `finalize` rules, v0.30 the active use of notes and `python3`) is applied only after the old
> value is removed from your `config.toml` (or the whole file). New numeric options are picked up automatically (`#[serde(default)]`);
> obsolete keys (`translate_*`, `normalize_*`, `compress_*`, `summary_*`, `[runtime]`, the old `[command]` lists) are ignored.
