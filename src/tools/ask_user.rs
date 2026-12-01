//! `ask_user`: lets the model talk to the user directly through an interactive dialog
//! (confirmation before risky actions, missing data, a choice from a list, secrets).

use super::{Access, Action, Ctx, DIALOG_TIMEOUT as ASK_TIMEOUT, Reply};
use crate::{prelude::*, utils::secrets};

use anylm::Schema;
use osy_share::{Dialog, InputOptions};
use rigging::widgets::Confirm;

/// Maximum number of options of a `select` dialog.
const MAX_OPTIONS: usize = 12;

/// The model's request to the user.
#[derive(Deserialize, Schema)]
pub struct AskUser {
    /// Dialog kind: "confirm" (yes/no), "input" (text or secret) or "select" (one of the options).
    #[schema(variants("confirm", "input", "select"))]
    pub kind: String,
    /// The question or request shown to the user (short, in the user's language).
    pub prompt: String,
    /// For kind="select": 2-12 short options.
    #[serde(default)]
    pub options: Vec<String>,
    /// For kind="input": hide the typed characters (passwords, tokens, API keys).
    #[serde(default)]
    pub secret: bool,
    /// For kind="input": allow several lines.
    #[serde(default)]
    pub multiline: bool,
    /// For kind="input": a hint shown in the empty field.
    #[serde(default)]
    pub placeholder: Option<String>,
    /// For kind="input": a pre-filled value. For kind="confirm": "yes" to preselect yes.
    #[serde(default)]
    pub default: Option<String>,
}

impl Action for AskUser {
    const NAME: &'static str = "ask_user";
    const DESCRIPTION: &'static str = "Asks the user a question through an interactive dialog and waits for the answer. \
         kind=\"confirm\": yes/no before an irreversible or risky action (NOT for scripts: run_script asks by itself). \
         kind=\"input\": free text; with secret=true the typing is hidden and you receive a \
         {{secret:...}} placeholder instead of the value: pass it on as is, the kernel substitutes \
         the real value into tool arguments. kind=\"select\": choose one of `options`. \
         Call it ALONE in a step: other tools of the same step are not executed until you have the answer.";
    const ACCESS: Access = Access::Everywhere;
}

impl AskUser {
    /// Shows the dialog and returns the answer as text for the model.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        Reply::new(ask(ctx.tx, self).await)
    }
}

/// Text for the model when the dialog itself failed.
fn dialog_failed(e: impl std::fmt::Display) -> String {
    format!("The dialog failed: {e}. The user could not be asked; do not assume an answer.")
}

const NO_ANSWER: &str =
    "The user did not answer in time. Do not assume an answer; ask again only if it is essential.";

/// Shows the dialog to the user and returns the answer as text for the model.
///
/// Never fails: problems become the result so the model can react.
async fn ask(tx: &Sender<Bytes>, action: AskUser) -> String {
    let AskUser {
        kind,
        prompt,
        options,
        secret,
        multiline,
        placeholder,
        default,
    } = action;

    let prompt = prompt.trim().to_owned();
    if prompt.is_empty() {
        return "Tool error: `prompt` must not be empty.".into();
    }

    let kind = kind.trim().to_lowercase();
    let kind = match kind.as_str() {
        "confirm" | "yes_no" => "confirm",
        "input" | "text" | "prompt" => "input",
        "secret" | "password" => "secret",
        "select" | "choice" => "select",
        other => {
            return format!(
                "Tool error: unknown kind `{other}`. Use \"confirm\", \"input\" or \"select\"."
            );
        }
    };

    // validate before the user is bothered
    let options: Vec<String> = options
        .into_iter()
        .map(|o| o.trim().to_owned())
        .filter(|o| !o.is_empty())
        .collect();
    if kind == "select" && !(2..=MAX_OPTIONS).contains(&options.len()) {
        return format!(
            "Tool error: kind=\"select\" needs 2-{MAX_OPTIONS} non-empty `options`, got {}.",
            options.len()
        );
    }

    match kind {
        "confirm" => {
            let preselect = default
                .as_deref()
                .map(|d| matches!(d.trim().to_lowercase().as_str(), "yes" | "y" | "true"))
                .unwrap_or(false)
                .then_some(Confirm::Yes);

            match Dialog::confirm(tx, prompt, preselect, ASK_TIMEOUT).await {
                Ok(Some(Confirm::Yes)) | Ok(Some(Confirm::Always)) => {
                    "The user answered: YES.".into()
                }
                Ok(Some(_)) => "The user answered: NO. Do not perform the action.".into(),
                Ok(None) => NO_ANSWER.into(),
                Err(e) => dialog_failed(e),
            }
        }

        "input" | "secret" => {
            let secret = secret || kind == "secret";
            let dialog_options = InputOptions {
                placeholder,
                default,
                multiline,
                secret,
            };

            match Dialog::input(tx, prompt, dialog_options, ASK_TIMEOUT).await {
                Ok(Some(value)) if secret && !value.is_empty() => {
                    let placeholder = secrets::store(value);
                    format!(
                        "The user entered the secret. Use {placeholder} wherever the value is needed \
                         (tool arguments, skill queries): the kernel substitutes it. You cannot see the value."
                    )
                }
                Ok(Some(value)) if !secret && !value.trim().is_empty() => {
                    format!("The user's input:\n{value}")
                }
                Ok(Some(_)) => "The user left the input empty.".into(),
                Ok(None) => NO_ANSWER.into(),
                Err(e) => dialog_failed(e),
            }
        }

        _ => {
            // "select"
            match Dialog::select(tx, prompt, options.clone(), ASK_TIMEOUT).await {
                Ok(Some(Some(index))) => match options.get(index) {
                    Some(item) => format!("The user selected: {item}"),
                    None => "The user's selection is out of range; ask again.".into(),
                },
                Ok(Some(None)) => "The user cancelled the selection.".into(),
                Ok(None) => NO_ANSWER.into(),
                Err(e) => dialog_failed(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(kind: &str, prompt: &str, options: &[&str]) -> AskUser {
        AskUser {
            kind: kind.into(),
            prompt: prompt.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            secret: false,
            multiline: false,
            placeholder: None,
            default: None,
        }
    }

    // validation errors are returned before any dialog is sent
    #[tokio::test]
    async fn rejects_invalid_requests_without_asking() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(1);

        let out = ask(&tx, action("confirm", "  ", &[])).await;
        assert!(out.starts_with("Tool error"));

        let out = ask(&tx, action("dance", "q?", &[])).await;
        assert!(out.contains("unknown kind"));

        let out = ask(&tx, action("select", "q?", &["only one", " "])).await;
        assert!(out.contains("needs 2-12"));

        drop(tx);
        assert!(rx.recv().await.is_none(), "no dialog must have been sent");
    }
}
