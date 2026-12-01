//! Token accounting of one user query.
//!
//! Numbers come from the tokenizer of `anylm` (`anylm::utils::count_tokens`, `Messages::tokens_count`),
//! the same one that fills `tokens_count` of every message, so they are real token counts of the
//! text that is sent and received. They are still counted **locally**: the provider's own numbers
//! (its tokenizer, cached tokens, cost) are not available, hence `estimated` in `Event::Usage`.
//!
//! Per request the kernel adds: the whole context (`Messages::tokens_count`) + the tool schemas
//! (their serialized JSON) to the prompt side, and the streamed text and
//! tool calls to the completion side.

use crate::prelude::*;

use anylm::{api::Messages, utils::count_tokens};
use osy_share::Event;
use std::sync::atomic::{AtomicU64, Ordering};

/// Tokens of a text, counted by the `anylm` tokenizer (`cl100k_base`).
pub fn text_tokens(text: &str) -> u64 {
    count_tokens(text) as u64
}

/// Tokens of the whole context (`Messages::tokens_count`, kept up to date by `anylm`).
pub async fn messages_tokens(messages: &Arc<Mutex<Messages>>) -> u64 {
    messages.lock().await.tokens_count as u64
}

/// Tokens of the serialized tool schemas (they are sent with every request).
pub fn tools_tokens<T: Serialize>(tools: &T) -> u64 {
    serde_json::to_string(tools)
        .map(|json| text_tokens(&json))
        .unwrap_or(0)
}

/// Sends the usage summary of a finished query to the client and writes it to the log (`osy trace`).
pub async fn send_usage(tx: &Sender<Bytes>, usage: &Usage) {
    info!(
        "[usage] {} prompt + {} completion tokens (local tokenizer)",
        usage.prompt(),
        usage.completion()
    );

    tx.send(
        Event::Usage {
            prompt_tokens: usage.prompt(),
            completion_tokens: usage.completion(),
            estimated: true,
        }
        .into(),
    )
    .await
    .ok();
}

#[derive(Default)]
struct Inner {
    prompt: AtomicU64,
    completion: AtomicU64,
}

/// Shared token counter of one query (cheap to clone, shared by the orchestrator and its skills).
#[derive(Clone, Default)]
pub struct Usage(Arc<Inner>);

impl Usage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the tokens of everything that was sent to the model in one request.
    pub fn add_prompt(&self, tokens: u64) {
        self.0.prompt.fetch_add(tokens, Ordering::Relaxed);
    }

    /// Adds the tokens of everything that came back (text and tool calls).
    pub fn add_completion(&self, tokens: u64) {
        self.0.completion.fetch_add(tokens, Ordering::Relaxed);
    }

    pub fn prompt(&self) -> u64 {
        self.0.prompt.load(Ordering::Relaxed)
    }

    pub fn completion(&self) -> u64 {
        self.0.completion.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.prompt() + self.completion()
    }

    /// True if the per-turn budget (`0` = unlimited) is used up.
    pub fn exceeded(&self, limit: u64) -> bool {
        limit > 0 && self.total() >= limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_and_budget() {
        let usage = Usage::new();
        usage.add_prompt(100);
        usage.add_completion(10);
        assert_eq!((usage.prompt(), usage.completion(), usage.total()), (100, 10, 110));
        assert!(!usage.exceeded(0), "0 means unlimited");
        assert!(!usage.exceeded(111));
        assert!(usage.exceeded(110));
    }

    #[test]
    fn clones_share_the_counter() {
        let a = Usage::new();
        let b = a.clone();
        b.add_prompt(10);
        assert_eq!(a.prompt(), 10);
    }

    #[test]
    fn empty_text_costs_nothing_and_longer_text_costs_more() {
        assert_eq!(text_tokens(""), 0);
        let short = text_tokens("hello");
        let long = text_tokens(&"hello world, this is a longer sentence. ".repeat(20));
        assert!(short > 0);
        assert!(long > short);
    }
}
