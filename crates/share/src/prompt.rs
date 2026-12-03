use serde::{Deserialize, Serialize};

/// Maximum length of the user's custom prompt (in characters): it is sent with every request.
pub const USER_PROMPT_MAX_CHARS: usize = 4000;

/// The user's custom prompt (`/prompt`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromptData {
    /// The prompt text (empty = no custom prompt).
    #[serde(default)]
    pub text: String,
}
