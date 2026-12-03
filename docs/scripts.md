# Scripts: `run_script` and the safety guard

`run_script` is a built-in tool of the **orchestrator** (skills do not get it). It sends a `Dialog::Script` to the user's CLI, which runs
the script on the user's machine (bash, `cmd /C` on Windows) and returns `CommandResult { stdout, stderr, exit_code, success }`.
Code: `src/tools/run_script.rs` (tool), `src/utils/guard.rs` (classification), `src/utils/script.rs` (execution, sudo), `src/utils/response.rs` (dialog).

## Who decides whether the user is asked

**Not the model.** The tool has no `needs_confirm` argument (it used to: the model could switch the question off). The kernel always sends
`needs_confirm = true`, and the CLI classifies the script itself (`utils::assess`):

| Class | Definition | Behaviour |
|---|---|---|
| `Safe` | every command is on a short list of **read-only** commands (`ls`, `cat`, `grep`, `df`, `git status/log/diff`, `docker ps`, `systemctl status`, …); no redirect into a file (only `/dev/null` and `2>&1`), no `$(…)`/backticks/heredoc/background, no secret-looking path (`.ssh`, `.env`, `token`, …) | runs silently |
| `Review` | anything that cannot be proven harmless: an unknown command, a file change, a download, a syntax the checker cannot parse | the user is asked |
| `Dangerous` | `rm -rf`/`rm -r`, `dd`, `mkfs`, disk tools, piping into a shell/interpreter (`curl … \| sh`), `git reset --hard`/`push --force`/`clean -f`/`checkout .`/`branch -D`, `shutdown`/`reboot`, `chmod -R`, `find -delete`, `DROP DATABASE`, fork bombs, `sudo` of any kind, **every script with `use_sudo`** | the user is asked, the dialog starts with `⚠ Dangerous: <reason>` |

The check is an **allowlist**: unknown means "ask". Dangerous markers are also searched in the raw text, so `bash -c "rm -rf /"` is caught.
It is a safety net against the model's mistakes, not a sandbox against a hostile model: whoever confirms a script is responsible for reading it.

`execution.script_confirm` (`config.toml`): `"auto"` (default, see above) or `"always"` (read-only scripts are asked too). Review and Dangerous are
asked in both modes; there is deliberately no "never".

A sender that has already asked the user itself (an agent, `Dialog::confirmed_script`) sends `needs_confirm = false` and is trusted: the user is asked once.

## Calculations: `python3` instead of a JS engine

The embedded JS runtime (`js_eval`) is gone. For exact calculations and non-trivial processing (math, dates and time zones, text/JSON/CSV)
the model writes a small `python3` script (stdlib only) and calls `run_script`; the tool description and the prompt say so.
`python3` is **not** on the read-only list (it can do anything), so such a script is `Review`: the CLI shows it and asks. Do not add
`python3` to `extra_safe` unless you accept that the model's code then runs without a question. Skills do not get `run_script`, so they
have no calculator (do arithmetic in the agent's own code).

## Command lists (compact)

The lists are tables at the top of `src/utils/guard.rs`: `SAFE` (read-only commands), `DANGEROUS` (`names # warning`), `PATTERNS`
(`text # warning`), `PIPE_INTERPRETERS`, `WRAPPERS`, `SECRETS`. Checks of flags and subcommands (`rm -r`, `sed -i`, `git push --force`,
`find -delete`…) are code and always win over the lists.

`config.toml` only **adds** to the built-ins (defaults: nothing), so a short section is enough:

```toml
[command]
extra_safe = ["tree", "bat"]                              # more read-only commands
extra_dangerous = ["truncate # empties files"]            # always confirmed, with this warning
extra_patterns = ["prod.db # touches the prod database"]  # dangerous text anywhere in a script
extra_secrets = [".vault"]                                # names that hold secrets (even reading is confirmed)
```

An entry may have several whitespace-separated commands (`"a b c # reason"`); without ` # reason` a default warning is shown.
A pattern without spaces (`>/dev/sd`) is also found when the script has spaces inside it (`> /dev/sda`). The old `[command]` lists
(`safe`, `dangerous`, `spaced_markers`, …) are ignored: move your entries to the `extra_*` keys.

## Result for the model

* exit code, `stdout`, `stderr` (each stream: the first quarter and the last three quarters of 6000 characters, the cut is marked);
* `The script did not complete: <reason>` when it was declined, not started, timed out or sudo failed. A decline says not to run the script again;
* the user's `ask_user` is **not** needed before a script (the tool description and the prompt say so): the CLI asks by itself;
* secrets known to the vault are masked in every built-in tool result.

## Limits

| Option | Default | Meaning |
|---|---|---|
| `execution.script_timeout_secs` | 120 | the CLI stops a longer script (`kill_on_drop`); a script started with `sudo` may keep running as root, the model is told so |
| kernel wait | 300 s + `script_timeout_secs` | time for the confirmation / sudo password plus the run |
| output cap in the CLI | 64 KiB per stream | the tail is kept |

Every call is a fresh shell: variables and `cd` are not kept.

## Known gaps

* `{{secret:…}}` placeholders inside `code` are **not** substituted (the vault lives in the kernel, the script runs in the CLI, and the confirmation
  dialog would show the real value). A way to pass them needs a protocol change.
* The guard knows Unix shells well and `cmd` only roughly.
