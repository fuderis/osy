//! `run_script`: executes a shell script on the user's client machine via an interactive dialog.
//!
//! Confirmation is NOT a parameter of the tool: the model must not be able to switch it off.
//! The client decides by itself (see `utils::guard`): read-only scripts run right away,
//! everything else (and everything dangerous, always) waits for the user's "yes".

use super::{Access, Action, Ctx, Reply};
use crate::{prelude::*, utils};

use anylm::Schema;
use osy_share::{CommandResult, Dialog};

/// How long the user may take to confirm the script or to type the sudo password.
const USER_WAIT: Duration = Duration::from_secs(300);
/// How many characters of one output stream the model gets (the head and the tail are kept).
const MODEL_STREAM_CHARS: usize = 6000;

/// Arguments for running a script on the client.
#[derive(Deserialize, Schema)]
pub struct RunScript {
    /// Shell script code to execute (bash on Unix, cmd on Windows). A fresh shell on every call.
    pub code: String,
}

impl Action for RunScript {
    const NAME: &'static str = "run_script";
    const DESCRIPTION: &'static str = "Executes a shell script (bash on Unix, cmd on Windows) on the user's machine and returns \
         the exit code, stdout and stderr. The client itself asks the user to confirm every script that changes \
         something or looks dangerous (read-only scripts run without a question), so do NOT ask for confirmation \
         with ask_user first. Every call is a fresh shell: variables and `cd` are not kept between calls. \
         Prefer small, clear scripts; inspect first, change second. \
         Use it for exact calculations and any non-trivial processing too: write `python3` (stdlib only: math, \
         decimal, datetime, zoneinfo, json, re, statistics...) instead of estimating results, e.g. \
         `python3 -c \"print(2**64)\"` or a heredoc `python3 - <<'PY' ... PY`. Print the result to stdout.";
    const ACCESS: Access = Access::Main;
    const GATED: bool = true;
}

impl RunScript {
    /// Sends the script to the client and formats the `CommandResult` for the model.
    ///
    /// Never fails: errors and declines become descriptive text so the model can react.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        let RunScript { code } = self;

        if code.trim().is_empty() {
            return Reply::new("Tool error: `code` must not be empty.");
        }

        ctx.status(format!("Running script: {}", utils::preview(&code, 80)))
            .await;

        // the client waits for the user AND runs the script: both limits are added up
        let wait = USER_WAIT + Duration::from_secs(Config::get().execution.script_timeout_secs);

        // `needs_confirm = true`: the client classifies the script and asks when it is not
        // provably read-only (the model has no way to turn this off)
        let res = Dialog::run_script(ctx.tx, code, true, wait).await;

        Reply::new(match res {
            Ok(Some(output)) => format_command_result(&output),
            Ok(None) => {
                "The user did not respond or the script timed out. Do not assume an outcome.".into()
            }
            Err(e) => {
                format!("Script execution failed: {e}. Do not assume the command succeeded.")
            }
        })
    }
}

fn format_command_result(output: &CommandResult) -> String {
    // never started, declined, timed out...: the reason is in `stderr`
    if !output.success && output.exit_code < 0 && output.stdout.trim().is_empty() {
        return format!("The script did not complete: {}", output.stderr.trim());
    }

    let mut parts = vec![format!("exit_code: {}", output.exit_code)];

    if !output.stdout.trim().is_empty() {
        parts.push(format!(
            "stdout:\n{}",
            clip(output.stdout.trim_end(), MODEL_STREAM_CHARS)
        ));
    }
    if !output.stderr.trim().is_empty() {
        parts.push(format!(
            "stderr:\n{}",
            clip(output.stderr.trim_end(), MODEL_STREAM_CHARS)
        ));
    }
    if output.success && output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
        parts.push("(no output)".into());
    }

    parts.join("\n")
}

/// Keeps the first quarter and the last three quarters of an overlong text (the result of a
/// command is usually at the end) and marks the cut.
fn clip(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }

    let head_len = max_chars / 4;
    let tail_len = max_chars - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(total - tail_len).collect();
    format!(
        "{head}\n[... {} characters omitted ...]\n{tail}",
        total - max_chars
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(stdout: &str, stderr: &str, exit_code: i16, success: bool) -> CommandResult {
        CommandResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            success,
        }
    }

    #[test]
    fn clip_keeps_head_and_tail() {
        assert_eq!(clip("short", 100), "short");

        let text: String = ('a'..='z').cycle().take(1000).collect();
        let clipped = clip(&text, 100);
        assert!(clipped.starts_with(&text[..25]));
        assert!(clipped.ends_with(&text[925..]));
        assert!(clipped.contains("900 characters omitted"));
    }

    #[test]
    fn clip_is_utf8_safe() {
        let text = "ы".repeat(500);
        assert!(clip(&text, 100).contains("400 characters omitted"));
    }

    #[test]
    fn refusals_are_explained() {
        let out = format_command_result(&result("", "The user declined.", -1, false));
        assert_eq!(out, "The script did not complete: The user declined.");
    }

    #[test]
    fn normal_result_has_exit_code_and_streams() {
        let out = format_command_result(&result("hi\n", "warn\n", 2, false));
        assert_eq!(out, "exit_code: 2\nstdout:\nhi\nstderr:\nwarn");

        let out = format_command_result(&result("", "", 0, true));
        assert!(out.contains("(no output)"));
    }
}
