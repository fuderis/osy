# Self-healing loop

Goal: a failure does not kill the session, a model mistake is corrected on the spot, without a human and without repeating work
that is already done.

> Describes the state **after** the fixes. The code was not compiled (no external crates in the sandbox), see "Verify" at the end.

## Principle

**An execution error is an observation for the model, not an exception.** Any failure of a tool, skill or JS becomes the result text
(`Tool error: …`); the model sees it and corrects the call at the next step. A human is asked only when the plan itself cannot be
obtained (the LLM is unavailable).

```mermaid
flowchart TD
    E["Error"] --> K{"where?"}
    K -->|"LLM / stream<br/>(429, 5xx, drop, empty answer)"| B["pause 0.4→6.4 s + internal message<br/>repeat the same step"]
    K -->|"fatal LLM error<br/>(401/403, no credits, context too large)"| F["no retry: stop with a hint"]
    K -->|"tool / skill / JS / arguments"| O["error text = tool result<br/>the model fixes the call"]
    K -->|"client disconnected"| X["stop, no retries"]
    B -->|"counters exhausted"| FB{"fallback_model set?"}
    FB -->|"yes, not used yet"| B2["switch model, counters reset"]
    FB -->|no| Q{"orchestrator?"}
    Q -->|yes| H["Dialog::Confirm: retry?"]
    Q -->|"skill"| S["skill error → result for the orchestrator (O)"]
```

## Levels

| Level | Where | What it catches | Reaction |
|---|---|---|---|
| **L0. Agent process** | `handlers/tools.rs`, `manager/agent.rs` | IPC request failed | `agent.ensure()` (restart) and **one** retry; if that fails, the error goes to L1 as a tool result |
| **L1. Tool** | `handlers/skills.rs::run_sub_tool`, `handlers/tools.rs` | Tool error, invalid argument JSON, agent `Event::Error`, `js_eval`, a failed or declined `run_script` | The error text goes back to the model as a result; the user sees a status line |
| **L2. LLM in a skill** | `handlers/skills.rs` | Request error, broken stream, empty answer | Internal message + pause + retry. Counters: `max_retries` consecutive, `max_total_errors` per run. Fatal errors are not retried; then the fallback model once |
| **L3. Whole skill** | `builtin/use_skill.rs` | The skill failed (L2 exhausted, etc.) | The error becomes the `use_skill` result; the orchestrator decides: retry with other parameters or report (fatal errors: no retry hint) |
| **L4. LLM in the orchestrator** | `handlers/query.rs` | The same errors during planning, invalid tool arguments | Internal message + pause + retry; fallback model once; then `Dialog::Confirm` (300 s). "Yes" repeats the iteration: nothing has been executed yet |
| **L5. Control round** | `control_prompt` | Results with errors | The model retries once with corrected parameters or honestly reports the failure |

Also: `tx.is_closed()` is checked everywhere (a disconnect stops the chain), agents die together with the kernel.

### Error classification

`anylm` returns error text only, so `utils::classify_error` is heuristic (status codes as whole numbers and well-known phrases):

| Class | Examples | Reaction |
|---|---|---|
| Fatal | 401, 402, 403, 404, "invalid api key", "insufficient_quota", "maximum context length", "model not found" | no retries; the user gets the error plus a hint (check key, balance, model, request size) |
| Retryable | everything else: 429, 5xx, timeouts, dropped streams | pause and retry within the counters |

### Fallback model

`llm.fallback_model = "<model name>"` (same provider, URL and key as `completions`). When retryable errors exhaust the counters, the kernel
switches to this model once per iteration/skill run and resets the counters. Empty value = disabled.

## What was fixed

| Before | Now |
|---|---|
| A `js_eval` error finished the whole request | The text `JS Error: …` is returned to the model |
| Tool errors and invalid argument JSON crashed the skill | Returned as the tool result (`Tool error: …`) |
| An agent's `Event::Error` did not reach the result (the model saw nothing) | Accumulated and appended to the result; the user gets a `Thinking` status |
| Empty tool result | Replaced with `Tool finished without output.` |
| A failed skill → question to the user → repeat of the **whole** iteration, successful tasks included | A skill error is the `use_skill` result; successful tasks are not re-run |
| Memory tools ran inside the stream; on a stream error they were rewritten and executed twice | Run after the plan is fully received; their errors become results |
| An unknown tool was silently ignored (dangling tool call without a result) | The model gets `Unknown tool … Available tools: …` |
| `retry_count` in a skill never reset; a retry ate iterations | The consecutive counter resets after a successful step; iterations count successful steps only; `max_total_errors` limits total failures |
| Instant retries | Pause 0.4 s, 0.8 s, 1.6 s… (`utils::backoff`) |
| One `max_iterations` for everything | `max_iterations` (orchestrator) and `skill_max_iterations` (skill, default 8) |
| The iteration limit was a hard error, work lost | The last step runs **without tools** with the hint "report the result and what failed" |
| Endless identical calls | After `max_identical_calls` (3) identical calls in a skill the tool is not run and the model is told to change approach |
| Retrying hopeless errors (wrong key, no credits) | Classified as fatal: no retry, a hint instead |
| A model outage ended the request | Optional fallback model |
| An action planned together with a confirmation ran before the answer | `ask_user` gates the other calls of the step |

## What remains

- **Typed errors.** Classification is by message text; a real error type from `anylm` would be more reliable.
- **Skill without tools.** The ban on answering "from memory" relies on the prompt only.
- **An `ensure()` error** (L0) is still lost: the message is just "failed to recover".
- Identical calls in the **orchestrator** are not limited separately (the iteration limit is enough).

## Verify after the build

1. `m.role != Role::System` in `handlers/query.rs`: the variant name (`Role::System`) is assumed from `Message::system`.
2. `Completions::tools(..)` takes and returns `Self` (by-value builder), like the other builders of the project.
3. `anylm` appends the assistant answer to the shared `Messages` (the tool call → `push_content` link relies on it).
4. The behaviour of `table.read(.., threshold)` in `cistern` (see [rag-facts.md](rag-facts.md)).
5. `Options::model(..)` exists as a by-value builder (used for the fallback model).
