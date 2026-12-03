# Request processing algorithms

Three entry points, three token "prices".

| Entry | Command | Path | LLM calls |
|---|---|---|---|
| Direct tool | `osy skill.tool {json}` or `key=value` | CLI → `/skills/{skill}/call/{tool}` → agent | **0** |
| One skill | `osy do skill "text"`, `osy chat -s skill` | `/sessions/{sid}/skills/{skill}/query` → `handle_skill` | ≥ 2 (tool call + final text) |
| Orchestrator | `osy chat` | `/sessions/{sid}/query` → `handle_query` | ≥ 1; one skill action: ≥ 3 |

## 1. Orchestrator (`handlers/query.rs`)

### Preparation (once per request)

`handle_user_query` loads **only the last pair** `(User, Assistant)` from the session and starts the recursive
`handle_query(iteration = 0)` with a fresh token meter (`Usage`).

### One `handle_query` iteration

```mermaid
flowchart TD
    A([iteration N]) --> B["1. Context assembly<br/>custom prompt · global pins · session notes · dialog map (cached, last N turns) · facts (once per request)"]
    B --> C["2. Planning: LLM stream with tools<br/>(no tools on the last round; retry with a pause, fallback model)"]
    C -->|error / empty| C
    C -->|retries exhausted| R{"Dialog::Confirm<br/>retry?"}
    R -->|yes| A
    R -->|no| X([Error])
    C --> D["3. Built-in tools in the model's order — after a valid plan<br/>(memory, notes, ask_user, run_script, web_search; errors → result for the model;<br/>ask_user gates run_script of the step)"]
    D --> F["4. use_skill × K in parallel<br/>(skill error → use_skill result)"]
    F --> G{"next round needed?"}
    G -->|no| H["Usage + Finish + persist the pair"]
    G -->|"yes, N+1 < max_iterations"| I["Control prompt<br/>→ handle_query(N+1)"]
    G -->|"yes, limit reached"| H
    I --> A
```

**Order of messages sent to the LLM** (stable → volatile, friendly to provider prompt caching)

```
[system, Internal]  assist prompt + skill list + USER PROMPT + PINNED NOTES (global) + Dialog map (last N turns)
[history]           last User → Assistant pair (+ steps of the current turn when recursing)
[system, Internal]  base prompt (OS, path, time to the minute) + SESSION NOTES (with [pinned]) + USER FACTS
[user]              current message (or the control prompt on iterations > 0)
```

System blocks are **rebuilt on every iteration** and are filtered out of the carried history (`Role::System`):
they used to pile up during recursion. The note blocks and the custom prompt are empty (zero tokens) until something is written. The custom prompt (`/prompt`) is read from the database on every iteration.

**Step by step**

1. **Context.** The custom prompt, global pins and session notes, the dialog map (cached in `Session`, last `dialog_map_turns` turns; older ones via `read_history`), facts.
   Facts are searched **once per request** by the user's own words (no translation; empty replies like "ok" are skipped)
   and reused by control rounds. The block is limited by `search_limit` and `facts_max_chars`.
2. **Planning.** A stream with tools (`use_skill`, `remember_fact`, `search_fact`, `read_history`, `apply_notes`, `ask_user`, `run_script`, `web_search`):
   - `Chunk::Text` → immediately `Event::Answer`, accumulated;
   - tool calls are only **collected**; on the last round no tools are passed and stray calls are ignored
     (the last round is also forced when `max_tokens_per_turn` is used up);
   - request/stream errors and an empty answer → an internal message, a pause, a retry (counters `max_retries`, `max_total_errors`).
     Fatal errors (401/403, no credits, context too large…) are not retried; after the retries are exhausted the configured
     `llm.fallback_model` is tried once.
3. **Built-in tools** (`builtin::Builtin::run`) run in the order the model called them, after the whole plan is received. Their errors and unknown
   tools are returned to the model as text. Each result carries a `silent` flag: `remember_fact` and a successful `apply_notes` call are silent,
   they need no extra LLM round if the model already answered. `ask_user`, `run_script` and `web_search` are never silent.
   **`ask_user`** gates the actions of the step: a `run_script` planned together with a question are **not run**
   and get "Not executed: ask_user was called in the same step…"; the next round acts on the answer ([dialogs.md](dialogs.md)).
   **`run_script`** sends a `Dialog::Script` to the CLI, which decides whether to ask ([scripts.md](scripts.md)). Calculations go there too (`python3`, stdlib). **`web_search`** is a prototype: it returns "0 results" and tells the model not to retry. Dropping a **pinned** note through `apply_notes` is refused in the result.
4. **Skills** in parallel. A failed skill writes the error into the `use_skill` result; the other tasks are unaffected.
5. **Next round** is needed if there were skills or any non-silent tool result (questions, **scripts**, searches, "a similar fact exists"), or tools ran and the model wrote nothing.
   (Forgetting `run_script` in this condition used to end the turn with an empty answer right after the script.)
   **Exception (direct finalize):** if exactly one skill succeeded and the model did not set `finalize = "llm"`, its text is streamed to the user
   as the answer and **no control round is made** (saves a full LLM call). Before the last round the control prompt warns that no tools are left.
6. **Finish.** `Event::Usage` (tokens counted by the `anylm` tokenizer: context + tool schemas per request, plus streamed output), `Finish`, `persist_turn_pair(root_user_msg, final_text)`: history receives only the original
   question and the final text. A background task may give an untitled session a label after its second exchange ([memory.md](memory.md)).

### Reading the code

- Client disconnected (`tx.is_closed()`) → all workers are aborted (`abort_all`), an open dialog fails.
- `ask_retry` is used only when no plan could be obtained; there are no side effects at that stage yet.
- Call costs are in the table at the end.

## 2. Skill (`handlers/skills.rs::handle_skill`)

An isolated LLM loop of one skill. Called by the orchestrator (`stream_answer = false`) or directly (`stream_answer = true`, the answer
is streamed to the user).

```mermaid
flowchart TD
    S([skill_name, query]) --> L["Manager::get_by_skill → agent<br/>tool schemas from the cache (IPC on first use)"]
    L --> P["Context: system prompt + skill prompt + agent prompt<br/>+ «MUST use tools» + query"]
    P --> I{"steps ≥ max?"}
    I -->|yes| E([Error: limit])
    I -->|no| C["LLM stream with tools = ask_user, [facts], agent tools"]
    C -->|error / empty| RT["retry / fallback model / give up"]
    RT --> I
    C --> T{"tool calls?"}
    T -->|no| OUT([return the text])
    T -->|yes| W["in parallel: ask_user, facts,<br/>the rest → handle_tool (UDS)"]
    W --> I
```

Features:

- A skill does not see the chat history, only the `query` written by the orchestrator.
- Tool schemas of an agent are fetched over IPC **once** and cached until `osy refresh` or an agent restart.
- Tool errors (including invalid arguments and agent errors) are returned to the model as a result; the model fixes the call.
- LLM errors: retried with a pause while retryable; the consecutive counter resets after a good step; fatal errors stop at once;
  the fallback model is tried once.
- Step limit `skill_max_iterations` (8) or the token budget: the last step runs without tools, the model reports the result and what failed.
- An identical call (tool + arguments) runs at most `max_identical_calls` (3) times per run.
- If `ask_user` is among the calls of a step, the other calls of that step are not executed.
- `remember_fact` / `search_fact` are offered only to skills declared with `#[skill(facts = true)]`.
- The first answer without tool calls is the result, even if the model answered "from memory" (only the prompt forbids it).
- A direct run (`osy do skill …`) stores the pair *(query, skill answer)* in the session.

## 3. Tool call (`handlers/tools.rs::handle_tool`)

1. `POST /skills/{skill}/call/{tool}` over UDS, the response is an `Event` stream. Placeholders of user secrets in the arguments
   are replaced with the real values here, and only here.
2. Agent unavailable → `agent.ensure()` → **one** retry of the request.
3. Reading the stream:
   - `Answer` accumulates into the result;
   - `Dialog` is relayed to the client, the kernel waits for the answer (callback, 120 s) and forwards it to the agent;
   - an agent `Error` on a call **from the model** goes into the result (`Tool error: …`), the user gets a `Thinking` status;
     on a direct CLI call the error is forwarded as is;
   - `Thinking` is passed through to the client.
4. Invalid argument JSON from the model is returned to it as a result instead of aborting the skill.
5. An empty result becomes `Tool finished without output.`; known secret values in the result are masked.
6. The "Calling …" status and the log line show arguments with secret-looking names as `***`.

## 4. Direct tool call (0 tokens)

`osy test.hello name=Bob` → `skill.tool` is split by the dot → arguments are parsed (`{json}` or `key=value`) → the SSE stream of the agent
is rendered as is. No LLM is involved; the kernel only routes.

## Cost of typical scenarios

| Scenario | LLM / embeddings |
|---|---|
| Simple question | 1 completion + 1 embedding (if facts are searched) |
| "Remember: …" with an answer | **1 completion** + 1 embedding |
| "Remember" without answer text | 2 completions (control round) |
| Writing a note together with the answer | **1 completion** |
| One action through a skill (direct finalize) | planning (1) + skill (≥ 2) = ≥ 3 completions |
| One action through a skill with `finalize = "llm"` | planning (1) + skill (≥ 2) + control (1) = ≥ 4 |
| N parallel skills | as above + N·(≥ 2), control round included |
| A question to the user (`ask_user`) | +1 round after the answer (the model must act on it) |
| The 2nd exchange of an untitled session | +1 small background completion (the session label), no waiting; once per session |
| A calculation | 1 `run_script` round (`python3`); the CLI asks for confirmation, see [scripts.md](scripts.md) |
| `osy skill.tool` | 0 |

Query translation and fact "normalization" no longer use an LLM. The dialog map does not read the database on every iteration (cache).
