use crate::{CommandResult, Id};

use atoman::Result;
use pearce::{Bytes, Callback};
use rigging::widgets::Confirm;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc;

fn default_true() -> bool {
    true
}

/// Interactive request sent from the kernel (or an agent) to the user's client.
///
/// Every dialog carries an `id`: the sender registers a `Callback` for it and waits until
/// the client posts the answer to `/callback/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
pub enum Dialog {
    /// A script that is executed on the client machine (bash, or cmd on Windows).
    Script {
        id: String,
        code: String,
        /// Run the whole script as root (`sudo`). The client asks for the password itself:
        /// it never travels through the kernel.
        #[serde(default)]
        use_sudo: bool,
        /// `true` (default): the client decides by itself whether to ask: scripts that are
        /// provably read-only run silently (`execution.script_confirm = "auto"`), everything else
        /// and every dangerous script is shown to the user first. `false`: the sender has already
        /// obtained an explicit confirmation, the client runs the script without asking.
        /// The model's own `run_script` always sends `true`.
        #[serde(default = "default_true")]
        needs_confirm: bool,
    },
    /// A yes/no question.
    Confirm {
        id: String,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Confirm>,
    },
    /// Text input: a single line, several lines or a secret (hidden characters).
    #[serde(alias = "Prompt")]
    Input {
        id: String,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        /// Pre-filled value (ignored for secrets).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        #[serde(default)]
        multiline: bool,
        /// Hide the typed characters (passwords, tokens, API keys).
        #[serde(default)]
        secret: bool,
    },
    /// Choose one item from a list.
    Select {
        id: String,
        prompt: String,
        items: Vec<String>,
    },
}

/// Options of the [`Dialog::Input`] dialog.
#[derive(Debug, Clone, Default)]
pub struct InputOptions {
    pub placeholder: Option<String>,
    pub default: Option<String>,
    pub multiline: bool,
    pub secret: bool,
}

impl Dialog {
    /// Returns dialog event ID.
    pub fn get_id(&self) -> &str {
        match self {
            Self::Confirm { id, .. } => id,
            Self::Input { id, .. } => id,
            Self::Select { id, .. } => id,
            Self::Script { id, .. } => id,
        }
    }

    /// Universal method for sending any dialogue and waiting for the result.
    pub async fn dispatch<T>(self, tx: &mpsc::Sender<Bytes>, timeout: Duration) -> Result<Option<T>>
    where
        T: serde::de::DeserializeOwned + Send + 'static,
    {
        let id = self.get_id().to_string();
        let mut callback = Callback::register(&id);
        tx.send(Event::Dialog(self).into()).await?;

        use atoman::error::Error;

        let output = tokio::select! {
            _ = tx.closed() => return Err(Error::Custom(format!("Channel is already closed.")).into()),
            res = callback.recv::<T>(timeout) => {
                res.map_err(|e| Error::Custom(format!("Dialog action failed: {e}")))?
            }
        };

        Ok(output)
    }

    /// Sends a script for execution in the CLI (the client asks the user unless the script is
    /// provably read-only).
    pub async fn script(
        tx: &mpsc::Sender<Bytes>,
        code: impl Into<String>,
        timeout: Duration,
    ) -> Result<Option<CommandResult>> {
        Self::run_script(tx, code, false, true, timeout).await
    }

    /// Sends a script that must run as root (the CLI asks for the sudo password itself
    /// and the user is asked to confirm the script first).
    pub async fn sudo_script(
        tx: &mpsc::Sender<Bytes>,
        code: impl Into<String>,
        timeout: Duration,
    ) -> Result<Option<CommandResult>> {
        Self::run_script(tx, code, true, true, timeout).await
    }

    /// Sends a script that the user has ALREADY explicitly confirmed (for example with
    /// [`Dialog::confirm`]): the CLI will not ask a second time.
    pub async fn confirmed_script(
        tx: &mpsc::Sender<Bytes>,
        code: impl Into<String>,
        use_sudo: bool,
        timeout: Duration,
    ) -> Result<Option<CommandResult>> {
        Self::run_script(tx, code, use_sudo, false, timeout).await
    }

    /// Sends a script for execution in the CLI (with `CommandResult` waiting).
    pub async fn run_script(
        tx: &mpsc::Sender<Bytes>,
        code: impl Into<String>,
        use_sudo: bool,
        needs_confirm: bool,
        timeout: Duration,
    ) -> Result<Option<CommandResult>> {
        let id = Id::new().to_string();
        let dialog = Self::Script {
            id,
            code: code.into(),
            use_sudo,
            needs_confirm,
        };

        dialog.dispatch(tx, timeout).await
    }

    /// Sends confirmation request [y/n].
    pub async fn confirm(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        default: Option<Confirm>,
        timeout: Duration,
    ) -> Result<Option<Confirm>> {
        let id = Id::new().to_string();
        let dialog = Self::Confirm {
            id,
            prompt: prompt.into(),
            default,
        };

        dialog.dispatch(tx, timeout).await
    }

    /// Sends a text input request (single line, multiline or secret).
    pub async fn input(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        options: InputOptions,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let id = Id::new().to_string();
        let InputOptions {
            placeholder,
            default,
            multiline,
            secret,
        } = options;
        let dialog = Self::Input {
            id,
            prompt: prompt.into(),
            placeholder,
            // a secret is never pre-filled
            default: if secret { None } else { default },
            // hidden input is always a single line
            multiline: multiline && !secret,
            secret,
        };

        dialog.dispatch(tx, timeout).await
    }

    /// Sends input prompt.
    pub async fn prompt(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        placeholder: Option<String>,
        default: Option<String>,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let options = InputOptions {
            placeholder,
            default,
            ..Default::default()
        };
        Self::input(tx, prompt, options, timeout).await
    }

    /// Sends multiline input prompt.
    pub async fn multiline_prompt(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        placeholder: Option<String>,
        default: Option<String>,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let options = InputOptions {
            placeholder,
            default,
            multiline: true,
            ..Default::default()
        };
        Self::input(tx, prompt, options, timeout).await
    }

    /// Sends secret input prompt (passwords, tokens, etc.).
    pub async fn secret(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        placeholder: Option<String>,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let options = InputOptions {
            placeholder,
            secret: true,
            ..Default::default()
        };
        Self::input(tx, prompt, options, timeout).await
    }

    /// Sends drop‑down menu for selecting from a list.
    pub async fn select(
        tx: &mpsc::Sender<Bytes>,
        prompt: impl Into<String>,
        items: Vec<String>,
        timeout: Duration,
    ) -> Result<Option<Option<usize>>> {
        let id = Id::new().to_string();
        let dialog = Self::Select {
            id,
            prompt: prompt.into(),
            items,
        };

        dialog.dispatch(tx, timeout).await
    }
}

/// Assistant stream event
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum Event {
    Thinking(String),
    Answer(String),
    Error(String),
    Dialog(Dialog),
    /// Token usage of the finished query (sent right before `Finish`).
    Usage {
        /// Tokens sent to the model (all requests of the query).
        prompt_tokens: u64,
        /// Tokens received from the model.
        completion_tokens: u64,
        /// `true` if the numbers were counted locally by the kernel (with the `anylm` tokenizer),
        /// `false` if they come from the provider.
        estimated: bool,
    },
    Finish,
}

impl From<Dialog> for Event {
    fn from(dialog: Dialog) -> Self {
        Event::Dialog(dialog)
    }
}

impl From<Dialog> for Bytes {
    fn from(dialog: Dialog) -> Self {
        Event::from(dialog).into()
    }
}

impl From<Event> for String {
    fn from(event: Event) -> Self {
        serde_json::to_string(&event).expect("Event serialization should not fail")
    }
}

impl From<Event> for Bytes {
    fn from(event: Event) -> Self {
        String::from(event).into()
    }
}
