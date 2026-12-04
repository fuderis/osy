<p align="center">
  <img src="https://raw.githubusercontent.com/fuderis/osy-kernel/main/assets/logo.png" alt="Logo" width="80" />
</p>

<h1 align="center">Osy Kernel</h1>
<p align="center">
  <strong>A lean AI orchestrator: one conversation, many isolated agents, minimum tokens.</strong><br>
  <code>rust</code> • <code>process-isolated agents</code> • <code>token-efficient</code>
</p>

<img src="https://raw.githubusercontent.com/fuderis/osy-kernel/main/assets/cover.png" alt="Cover" width="100%" />

**Osy** is a kernel for AI-powered toolkits. You talk to a single orchestrator; the actual work is done by
**agents**: separate processes that expose small, atomic tools. The orchestrator sees only short final results,
never raw JSON or tool logs, so context stays small and cost stays predictable.

Two goals drive every design decision:

* **Save tokens.** No tool traces in history, a compact dialog map instead of full transcripts, facts retrieved on demand,
  calculations in `python3` through `run_script`, and direct CLI calls that use no LLM at all.
* **Keep agents simple.** An agent is one binary and one `enum`. Transport, tool schemas, process lifecycle,
  dialogs and self-healing are the kernel's job.

> ⚠️ **Experimental.** IPC contracts and internals change quickly. LanceDB and Sled run inside the kernel process and may use noticeable RAM and I/O.

---

## How it works

<img src="https://raw.githubusercontent.com/fuderis/osy-kernel/main/assets/scheme.png" alt="Scheme" width="100%" />

* **Star topology.** Agents talk only to the kernel, never to each other, so there are no agent-to-agent loops.
* **Three ways to run**, from cheapest to richest:
  `osy skill.tool key=value` (no LLM) → `osy do skill "task"` (one isolated skill) → `osy chat` (full orchestrator).
* **Isolated skills.** A skill gets only the task text written by the orchestrator: no chat history. Its output returns as a short result.
* **Bounded loops.** Retries and iterations are capped; when automatic recovery runs out, the user decides via a dialog.
* **Interactive dialogs.** Agents and the model itself (`ask_user`) can ask the user to confirm, type, pick, enter a secret, or run a script
  (optionally as root) on the client machine. Secrets entered this way never reach the model. See [docs/dialogs.md](docs/dialogs.md).

### Memory

| Layer | Written by | Scope | In context |
|---|---|---|---|
| **Facts** | model or user | user, across sessions | hybrid search: meaning (cosine) + exact words |
| **Notes** | model (user pins) | session | always, ≤ 24 short lines: decisions, the user's session rules, active tasks (`/notes`) |
| **Pins** | user | session or global (`-g`) | always; the model cannot drop a pinned note, a global pin applies to every session |
| **Custom prompt** | user | user | always, edited with `/prompt`, read from the database on every request |
| **Dialog map** | kernel | session | always, one truncated line per turn; `/compact` deletes old turns for good |
| **History** | kernel | session | last exchange + `read_history` on demand |

Sessions get a short label automatically after the second request (`/rename` overrides it).

### Self-healing

Process crashes are repaired (agent restarted, request retried). Errors of tools and skills become tool results, so the model
fixes the call itself and finished tasks are never re-run. Transport errors are retried with a pause within limits; the last step
runs without tools to report honestly. Only if no plan can be obtained at all, the user is asked whether to retry.
Details and known gaps: [docs/self-healing.md](docs/self-healing.md).

---

## Quickstart

**Requirements:** Rust (2024 edition), `jq` (used by `make build`), Linux / macOS / BSD.
Windows is not supported: agents live behind Unix sockets.

```bash
git clone https://github.com/fuderis/osy-kernel.git osy && cd osy
make install-all
export ROUTERAI_API_KEY=...        # default provider; change it in `osy config`
```

```bash
osy chat                      # interactive chat with the orchestrator
osy do <skill> "your task"   # run one skill with a text task
osy test.hello name=Bob       # call a tool directly, no LLM
osy status                    # check the kernel and agents
```

Inside the chat:

| Command | Purpose |
|---|---|
| `/notes list \| pin <id> [-g] \| unpin <id> \| remove <id> \| clear` | The model's notes; `pin` protects a note from the model, `-g`/`--global` pins it for all sessions |
| `/compact [n] [-f]` | Delete old messages, keep the last `n` pairs (default `preserve_pairs`); `-f`/`--full` also deletes the session notes |
| `/clear [-f]` | Clear the history; `-f`/`--full` also deletes the session notes |
| `/prompt` | Edit your custom prompt (`show`, `set <text>`, `clear`) |
| `/facts`, `/rename`, `/clone`, `/new`, `/remove`, `/help`, `/exit` | Facts, session management |

Calculations and complex actions run as `python3` scripts through `run_script` (the CLI asks before running anything that is not provably read-only);
the script guard's lists are short tables in `src/utils/guard.rs`, you only add to them in `config.toml` (`[command] extra_safe = [...]`, see [docs/scripts.md](docs/scripts.md)).

| Command | Purpose |
|---|---|
| `chat` | Interactive AI chat |
| `do` / `{skill} {payload..}` | Run a skill or tool |
| `agent list` / `agent new` | List agents / scaffold a new one |
| `server start\|stop\|restart\|status` | Kernel server control |
| `facts eval <cases.jsonl>` | Measure fact retrieval quality (recall, MRR, noise) |
| `status`, `refresh`, `config`, `trace` | Health, reload, edit config, live logs |

## Writing an agent

```bash
osy agent new weather "Weather agent"
```

```rust
#[derive(Skill, Clone, Copy, Debug, Display, Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
#[display(rename_all = "snake_case")]
pub enum SkillKind {
    /// Current weather and forecasts.
    #[tool(name = "now", description = "Weather for a city.")]
    Weather,
}
```

The macro generates the skill prompt, tool schemas and dispatch. You implement the handler and stream `Event`s back
(see [docs/agent-guide.md](docs/agent-guide.md): confirmations, status streams, `current_path`, skill prompts).

## Official Agents

* **[osy-media](https://github.com/fuderis/osy-media.git)**: Local media library management.
* **[osy-forge](https://github.com/fuderis/osy-forge.git)**: Development tools and project management.
* **[osy-home](https://github.com/fuderis/osy-home.git)**: Arduino smart home management.
* **[osy-infra](https://github.com/fuderis/osy-infra.git)**: Remote VPS infrastructure management.

## Ecosystem Crates

* **rigging**: Terminal UI framework.
* **anylm**: LLM and embeddings client.
* **cistern**: Sled + LanceDB database.
* **pearce**: Web framework (Axum, Unix sockets, SSE).
* **atoman**: Global state, config, logging.

## Documentation

Architecture, request algorithms, dialogs, agent guide, self-healing, memory and improvement proposals: **[docs/](docs/README.md)**.

## Roadmap

* [x] Isolated agents over Unix sockets, parallel skill execution
* [x] Long-term facts (RAG), dialog map, custom prompt
* [x] Interactive dialogs; `python3` through `run_script` instead of an embedded JS runtime
* [x] Tool errors returned to the model, no duplicate retries, loop guard
* [x] Session notes (the model's own notebook), pins (session and global), `/compact`, automatic session labels
* [x] `ask_user`: the model asks for confirmation, data, a choice or a secret; sudo scripts
* [x] `run_script`: shell scripts on the user's machine; read-only ones run silently, changes and dangerous commands need a confirmation
* [x] Fact retrieval without translation round trips; hybrid search (cosine + exact words)
* [x] Estimated token accounting and per-turn budget (exact provider usage: pending)
* [ ] Native web search (the `web_search` tool exists as a prototype: always 0 results)

Contributions are welcome, especially in Rust systems code, IPC design and agent orchestration.

## License

[GNU GPL v3.0](LICENSE.md). A commercial license is available for use in proprietary products.
Contact: **Bulat Sharipov** ([@fuderis](https://github.com/fuderis) / `synapdrake@ya.ru`).
