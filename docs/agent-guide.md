# Writing agents

An agent is a separate binary `osy-<name>` with one `enum` and one handler per tool. Transport, schemas, the process lifecycle,
dialogs and self-healing are the kernel's job.

```bash
osy agent new weather "Weather agent"   # scaffolds agents/weather from crates/agent
make install-agent name=weather
```

## Anatomy

```rust
#[derive(Skill, Clone, Copy, Debug, Display, Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
#[display(rename_all = "snake_case")]
pub enum SkillKind {
    /// Weather and forecasts.                       // <- description the orchestrator sees
    #[skill(prompt = "Prefer metric units.")]        // <- optional rules for the skill's own LLM
    #[tool(name = "now", description = "Weather for a city.")]
    #[tool(name = "forecast", description = "Forecast for N days.")]
    Weather,
}
```

* A variant maps to the module `weather` (snake_case of the variant) and a tool `x_y` maps to `XYAction` (a `Deserialize + Schema`
  struct, its doc comments become the argument descriptions) and `handle_x_y(tx, ToolQuery<XYAction>)`.
  `no_action` in `#[tool(..)]` means no arguments: `handle_x(tx)`.
* `#[skill(facts = true)]` gives the skill's LLM the long-term memory tools (`remember_fact`, `search_fact`).
  They are **off by default**: their schemas cost tokens on every step.
* The skill's LLM always gets `ask_user` plus your tools (`run_script` and `web_search` are not given to skills; there is no calculator: compute in your own code).

## Handler contract

```rust
pub async fn handle_now(tx: Sender<Bytes>, query: ToolQuery<NowAction>) -> Result<()> {
    let ToolQuery { current_path, payload } = query;
    tx.send(Event::Answer("...".into()).into()).await?;   // the result the model reads
    Ok(())
}
```

| You send | Who sees it |
|---|---|
| `Event::Answer(text)` | Accumulated into the **tool result** (the model reads it; a direct CLI call prints it) |
| `Event::Thinking(text)` | A status line for the user only |
| `Event::Dialog(..)` / `Dialog::*` helpers | The user, who answers; you get the value back |
| `Err(..)` or `Event::Error(..)` | Becomes `Tool error: …` in the result: the model fixes the call or reports the failure |

Return an error text that helps the model to correct the call (which argument is wrong and why).
Keep answers short: the orchestrator sees only the final text, never raw logs.

## Examples (all in the template, `crates/agent/src/skills/test.rs`)

**Status stream** (`progress`): `Event::Thinking` lines while working, then one `Answer`.

**Confirmation before a risky action** (`confirm_demo`):

```rust
let answer = Dialog::confirm(&tx, "Delete 12 files?", None, Duration::from_secs(60)).await?;
if !matches!(answer, Some(Confirm::Yes) | Some(Confirm::Always)) {
    tx.send(Event::Answer("Cancelled by the user.".into()).into()).await?;
    return Ok(());
}
let res = Dialog::confirmed_script(&tx, "rm -f ./tmp/*.log", false, Duration::from_secs(30)).await?;
```

* `Dialog::script` / `sudo_script` show the script and ask by themselves; `confirmed_script` does not (use it after your own question).
* `use_sudo = true` runs the whole script as root; the CLI asks for the password, it never reaches you ([dialogs.md](dialogs.md)).
* Ask for input with `Dialog::input(&tx, "API key", InputOptions { secret: true, ..Default::default() }, timeout)`.
  Never log what the user typed into a secret field.

**Working directory** (`where`): `query.current_path` is where the user started the CLI. Resolve relative paths against it,
never against the agent's own working directory.

**Own skill prompt**: `#[skill(prompt = "...")]` is appended to the generic skill prompt of the kernel. State domain rules there
(units, safety limits, "never touch /etc"), not persona.

## Rules of thumb

* One atomic action per tool; let the model combine them.
* A tool must be idempotent or confirm first: the kernel may repeat a call after an agent crash (one retry).
* Tool arguments named `password`, `token`, `api_key`, `secret`… are hidden in logs and status lines by the kernel.
* The kernel refuses to run the same tool call with identical arguments more than 3 times per skill run.

## Platform notes

Agents live behind a Unix socket (`$cache/osy-{name}/socket.sock`). Linux and macOS are supported; Windows is not.
