# Interactive dialogs

A dialog is a question that travels from the kernel (or an agent) to the user's client and back. The sender registers
`Callback::register(id)`, sends `Event::Dialog(..)` and waits until the client posts the answer to `/callback/{id}`.
Dialogs of an agent are relayed by the kernel (`handlers/tools.rs`, 300 s, the same `builtin::DIALOG_TIMEOUT` as `ask_user`) and the answer is returned to the agent over IPC.

## Dialog types (`crates/share/src/event.rs`)

| Variant | Fields | Answer |
|---|---|---|
| `Confirm` | `prompt`, `default?` | `Confirm` (`Yes`, `No`, `Always`) |
| `Input` | `prompt`, `placeholder?`, `default?`, `multiline`, **`secret`** | `String` (empty = `None`) |
| `Select` | `prompt`, `items` | `usize` |
| `Script` | `code`, `use_sudo`, **`needs_confirm`** | `CommandResult { stdout, stderr, exit_code, success }` |

`Input` replaces the former `Prompt` and `Secret` variants: a secret is simply `secret: true` (hidden characters,
single line, never pre-filled). `#[serde(alias = "Prompt")]` keeps old payloads readable; `Dialog::prompt`,
`Dialog::multiline_prompt` and `Dialog::secret` stay as thin helpers over `Dialog::input(tx, prompt, InputOptions, timeout)`.

> **Wire change.** The `Secret` variant is gone and `Prompt` is now `Input`. Agents must be rebuilt against the new `osy-share`.

## Scripts and privileges

`Dialog::Script` runs on the **client machine** (bash, `cmd /C` on Windows) and returns the captured result
(each stream is capped at 64 KiB, the tail is kept; a script that runs longer than `execution.script_timeout_secs` is stopped).
The model-facing tool `run_script`, the safety check and the confirmation policy: [scripts.md](scripts.md).

**Confirmation.** `needs_confirm` defaults to `true`: the CLI classifies the script (`utils/guard.rs`, see [scripts.md](scripts.md)). A provably
read-only script runs silently, anything else is shown first (a dangerous one with a warning, root scripts always) and runs only after a "yes".
An agent that has already asked the user itself uses `Dialog::confirmed_script(..)` (`needs_confirm = false`): the CLI trusts it and the user is asked once.
`Dialog::script` and `Dialog::sudo_script` ask unless the script is read-only (`sudo_script` always asks: root is dangerous).

**sudo (`use_sudo = true`).** The old flow asked for a password, ran `sudo -v` and then started the script *without* sudo;
sudo credentials are per terminal, so the privileges never reached the command. Now the **whole script runs as root**:

1. `sudo -n true` tells whether a password is needed (NOPASSWD or a fresh timestamp: no prompt at all).
2. If it is, the CLI asks through a hidden input (3 attempts). The password is validated with `sudo -S -p '' -k true`.
3. The script runs as `sudo -S -p '' -k -- bash -c <code>` (or `sudo -n -- bash -c <code>`). The password is written to
   sudo's **stdin**: no terminal is needed and it never appears in argv, the environment, logs or on disk.
4. The password is kept in memory only for `execution.sudo_cache_secs` (default 300, `0` = ask every time) and is
   overwritten with zeros when dropped. A rejected password is forgotten immediately.

Inside such a script every command is root, so `sudo` calls in the script are harmless. A script that is *not* marked `use_sudo`
and calls `sudo` itself fails (no terminal): set `use_sudo` instead. On Windows `use_sudo` is refused with a clear error.

## `ask_user`: the model asks the user itself

A built-in tool for the orchestrator and for skills (`src/builtin/ask_user.rs`). Arguments:

| Field | Meaning |
|---|---|
| `kind` | `confirm`, `input` or `select` |
| `prompt` | The question |
| `options` | For `select`: 2-12 options |
| `secret`, `multiline`, `placeholder`, `default` | For `input` (`default = "yes"` preselects yes for `confirm`) |

Results are plain text for the model (`The user answered: YES.`, `The user selected: …`, `The user did not answer in time…`).
Timeout: 300 s. Problems (bad arguments, a failed dialog) are results too, never failures.

**Gating.** A question gates everything else planned in the same step: if the model calls `ask_user` together with `use_skill`,
`js_eval` or `run_script`, those calls are *not executed* and receive "Not executed: ask_user was called in the same step…" (both in the
orchestrator and in skills). This keeps "confirm, then delete" from turning into "delete while asking". Several dialogs are shown
one at a time (a global lock), also when parallel skills ask at once.

**When to ask** (from the prompts): before irreversible or risky actions (deleting, overwriting, installing, sending, spending)
and when required data is missing; not when the request is clear.

## Secrets never reach the model

When `ask_user` is called with `secret = true`, the typed value is stored in an in-memory vault (`src/utils/secrets.rs`,
at most 16 entries, 30 minutes) and the model receives only a placeholder such as `{{secret:3f9a1c2b7d10}}`:

* The model passes the placeholder as is, in a skill query or in tool arguments.
* `handlers/tools.rs::handle_tool` replaces placeholders with the real value **only on the way to the agent**.
* If a tool echoes the value back, the result is masked again before the model sees it (values of 4+ characters).
* The tool-call line that goes to logs and to the user as `Thinking` hides arguments whose names look like secrets
  (`password`, `token`, `api_key`, `secret`, `authorization`, `credential`, `private_key`, …).

Limits: a secret that the user pastes into the ordinary chat is outside this protection; the vault is process memory
(a kernel restart forgets it); the handle is random but not cryptographic: use it on a machine you trust.
