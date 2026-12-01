use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The user context fact stored in the vector database
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UserFact {
    /// Internal unique identifier matching LanceDB entry
    pub id: u64,
    /// Raw text content of the fact
    pub text: String,
    /// Optional keywords (entities, topics) that were embedded together with the text
    #[serde(default)]
    pub tags: Vec<String>,
    /// Unix timestamp (in seconds, UTC) when the fact was stored
    pub created_at: DateTime<Utc>,
}

impl UserFact {
    /// Text that is embedded for this fact: the statement and, on a separate line, its tags.
    pub fn embedding_text(&self) -> String {
        embedding_text(&self.text, &self.tags)
    }
}

/// Builds the text that is embedded for a fact (`text` + `\n` + `tag1, tag2`).
pub fn embedding_text(text: &str, tags: &[String]) -> String {
    let tags: Vec<&str> = tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();

    if tags.is_empty() {
        text.trim().to_owned()
    } else {
        format!("{}\n{}", text.trim(), tags.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedding_text_appends_tags_on_a_new_line() {
        let tags = vec!["rust".to_owned(), " ".to_owned(), "neovim".to_owned()];
        assert_eq!(
            embedding_text(" User codes in Rust ", &tags),
            "User codes in Rust\nrust, neovim"
        );
    }

    #[test]
    fn embedding_text_without_tags_is_plain_text() {
        assert_eq!(embedding_text("  hello ", &[]), "hello");
    }
}
