# Osy Kernel documentation

| Document | What it covers |
|---|---|
| [architecture.md](architecture.md) | Idea, topology, modules, storage, API, event protocol, agent contract, config |
| [request-flow.md](request-flow.md) | Request algorithms: orchestrator, skill, tool, direct call; cost of scenarios in LLM calls |
| [scripts.md](scripts.md) | `run_script`: `python3` calculations, the safety guard (safe / review / dangerous), compact command lists, confirmation policy, timeouts |
| [dialogs.md](dialogs.md) | Interactive dialogs: `Dialog` types, scripts and sudo, `ask_user`, secrets that never reach the model |
| [agent-guide.md](agent-guide.md) | Writing agents: tools, `Thinking` streams, confirmations, `current_path`, skill prompts |
| [self-healing.md](self-healing.md) | How recovery works, remaining gaps |
| [memory.md](memory.md) | Facts, notes and pins, the custom prompt, dialog map, history, `/compact`, session label; the RAG algorithm |
| [notes-design.md](notes-design.md) | Notes: the model's working notebook within a session, pins (session and global) (implemented) |
| [rag-facts.md](rag-facts.md) | Fact retrieval redesign and status |
| [cistern-search.md](cistern-search.md) | Search and indexing in `cistern`: cosine, hybrid search, index maintenance, calibration |
| [improvements.md](improvements.md) | Prioritized improvement list with status |

Start with `architecture.md`, then `request-flow.md` and `self-healing.md`.

> **Build status.** The documents describe the code as it is in this repository. The sandbox in which the latest changes
> (v0.29 and v0.30 work: pins, `/compact`, session label, custom prompt, compact guard lists, `web_search` stub, notes, `ask_user`, `Dialog::Input`, sudo rework, token accounting, fallback model,
> `facts eval`) were made had no Rust toolchain and none of the external crates (`anylm`, `cistern`, `pearce`, `rigging`, `atoman`),
> so **that code was never compiled or run**. Places that depend on the behaviour of those crates are marked "verify";
> the checklist is in [improvements.md](improvements.md#verify-after-the-first-build).
