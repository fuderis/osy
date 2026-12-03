use anylm::api::Message;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandleQuery {
    pub current_path: Option<PathBuf>,
    pub message: Message,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolQuery<T> {
    pub current_path: Option<PathBuf>,
    #[serde(flatten)]
    pub payload: T,
}

impl ToolQuery<serde_json::Value> {
    pub fn parse_payload<T: serde::de::DeserializeOwned>(
        self,
    ) -> Result<ToolQuery<T>, serde_json::Error> {
        let typed_payload = serde_json::from_value(self.payload)?;
        Ok(ToolQuery {
            current_path: self.current_path,
            payload: typed_payload,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetQuery {
    #[serde(default)]
    pub id: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveQuery {
    pub id: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenameQuery {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchQuery {
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One hit of the fact search with relevance details (for calibration, `/facts probe`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactProbe {
    pub id: u64,
    pub text: String,
    /// Final relevance (0..=1).
    pub score: f32,
    /// Cosine similarity, if the fact is among the nearest vectors.
    pub similarity: Option<f32>,
    /// Lexical match strength (0..=1).
    pub lexical: f32,
}

/// A note in one of the two notebooks: the session's or the global one (`-g`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteQuery {
    pub id: u16,
    /// `true`: the global notebook (for `pin` it means "pin globally").
    #[serde(default)]
    pub global: bool,
}

/// Which notebook a command is about.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScopeQuery {
    /// `true`: the global notebook.
    #[serde(default)]
    pub global: bool,
}

/// `/clear [-f]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClearQuery {
    /// Also delete the session notes.
    #[serde(default)]
    pub full: bool,
}

/// `/compact [n] [-f]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompactQuery {
    /// How many last pairs to keep (`None` = `execution.preserve_pairs`).
    #[serde(default)]
    pub keep: Option<usize>,
    /// Also delete the session notes.
    #[serde(default)]
    pub full: bool,
}

/// Result of `/compact`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactResult {
    /// Pairs that were deleted.
    pub removed: usize,
    /// Pairs that are left.
    pub kept: usize,
    /// The session notes were deleted too.
    pub notes_cleared: bool,
}
