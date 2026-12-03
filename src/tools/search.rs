//! `web_search`: web search for the orchestrator (**prototype**: the backend is not connected yet).
//!
//! The tool, its schema and the result format are final, so the model already learns to use it;
//! [`search`] is the only place to replace when a real provider appears. Until then every query
//! returns 0 results, and the reply tells the model not to retry.

use super::{Access, Action, Ctx, Reply};
use crate::{prelude::*, utils};

use anylm::Schema;

/// Results returned when the model does not ask for a number.
const DEFAULT_LIMIT: usize = 5;
/// Hard cap of results per query.
const MAX_LIMIT: usize = 10;

/// Web search arguments.
#[derive(Deserialize, Schema)]
pub struct WebSearch {
    /// A short search query (2-8 words). Keep names, versions and numbers; add the year for recent events.
    pub query: String,
    /// How many results are needed (default 5, at most 10).
    #[serde(default)]
    pub limit: Option<usize>,
}

impl Action for WebSearch {
    const NAME: &'static str = "web_search";
    const DESCRIPTION: &'static str = "Searches the web and returns titles, URLs and snippets. \
         Use it for fresh or external information that is not in the context or in your knowledge \
         (news, prices, versions, documentation). PROTOTYPE: the search backend is not connected yet, \
         so it currently always returns 0 results.";
    const ACCESS: Access = Access::Main;
}

/// One search result.
#[derive(Clone, Debug)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

impl WebSearch {
    /// Runs the search. Never fails: problems become text for the model.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            return Reply::new("Tool error: `query` must not be empty.");
        }
        let limit = self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

        ctx.status(format!("Searching the web: {}", utils::preview(&query, 60)))
            .await;

        match search(&query, limit).await {
            Ok(hits) => Reply::new(format_hits(&query, &hits)),
            Err(e) => Reply::new(format!(
                "Web search failed: {e}. Do not retry; answer without it and say that the search is unavailable."
            )),
        }
    }
}

/// The search backend. **Stub**: returns nothing.
///
/// A real provider (an HTTP API, a local SearXNG...) goes here and returns up to `limit` hits.
async fn search(_query: &str, _limit: usize) -> Result<Vec<SearchHit>> {
    Ok(Vec::new())
}

/// Formats the results for the model.
fn format_hits(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!(
            "web_search: 0 results for \"{query}\". The search backend is a prototype and returns nothing yet. \
             Do not retry or rephrase: answer from your own knowledge and tell the user that web search is not available."
        );
    }

    let mut out = format!("web_search: {} result(s) for \"{query}\":\n", hits.len());
    for (i, hit) in hits.iter().enumerate() {
        out.push_str(&format!(
            "{}. {}\n   {}\n   {}\n",
            i + 1,
            hit.title.trim(),
            hit.url.trim(),
            hit.snippet.trim()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_result_tells_the_model_not_to_retry() {
        let text = format_hits("rust 2024", &[]);
        assert!(text.contains("0 results"));
        assert!(text.contains("Do not retry"));
    }

    #[test]
    fn hits_are_numbered() {
        let hit = SearchHit {
            title: " Title ".into(),
            url: "https://example.com".into(),
            snippet: "text".into(),
        };
        let text = format_hits("q", &[hit]);
        assert!(text.starts_with("web_search: 1 result(s)"));
        assert!(text.contains("1. Title"));
        assert!(text.contains("https://example.com"));
    }
}
