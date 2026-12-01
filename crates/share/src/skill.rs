use crate::ToolQuery;

use anylm::api::Tool;
use pearce::stream::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use tokio::sync::mpsc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Sync + Send>>;

/// Global DTO structure of the skill
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub prompt: String,
    /// Give the skill's LLM the long-term memory tools (`remember_fact`, `search_fact`).
    /// Off by default: the schemas cost tokens on every step and skills rarely need them.
    #[serde(default)]
    pub facts: bool,
}

impl Skill {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            prompt: prompt.into(),
            facts: false,
        }
    }

    /// Enables the fact tools for this skill (`#[skill(facts = true)]`).
    pub fn with_facts(mut self, enabled: bool) -> Self {
        self.facts = enabled;
        self
    }
}

/// A trait for obtaining tool diagrams
pub trait SkillExt {
    fn tools_list(&self) -> Vec<Tool>;

    fn tool_call(
        &self,
        tx: mpsc::Sender<Bytes>,
        tool: String,
        payload: ToolQuery<JsonValue>,
    ) -> impl Future<Output = Result<()>> + Send;
}
