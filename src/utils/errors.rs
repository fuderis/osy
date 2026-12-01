//! Classification of LLM provider errors.
//!
//! `anylm` gives us only error text, so classification is heuristic: authentication, billing and
//! context-size problems are fatal (a retry cannot help and only burns time), everything else
//! (rate limits, 5xx, timeouts, broken streams) is retried with a pause.

use crate::prelude::*;

use anylm::options::Options;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorClass {
    /// A retry may help.
    Retryable,
    /// A retry cannot help (wrong key, no credits, request too large, unknown model).
    Fatal,
}

/// True if `haystack` contains `code` as a whole number (not a part of a longer number).
fn has_number(haystack: &str, code: &str) -> bool {
    haystack.match_indices(code).any(|(i, _)| {
        let before = haystack[..i].chars().next_back();
        let after = haystack[i + code.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_digit()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// Classifies an error message of a provider request.
pub fn classify_error(message: &str) -> ErrorClass {
    const FATAL_WORDS: &[&str] = &[
        "unauthorized",
        "invalid api key",
        "invalid_api_key",
        "incorrect api key",
        "api key not",
        "authentication",
        "permission denied",
        "insufficient_quota",
        "insufficient quota",
        "insufficient credit",
        "payment required",
        "context length",
        "context_length",
        "maximum context",
        "context window",
        "too many tokens",
        "model not found",
        "model_not_found",
        "unknown model",
    ];
    const FATAL_CODES: &[&str] = &["401", "402", "403", "404"];

    let m = message.to_lowercase();

    if FATAL_WORDS.iter().any(|w| m.contains(w)) || FATAL_CODES.iter().any(|c| has_number(&m, c))
    {
        ErrorClass::Fatal
    } else {
        ErrorClass::Retryable
    }
}

/// Convenience: true for errors worth retrying.
pub fn is_retryable(message: &str) -> bool {
    classify_error(message) == ErrorClass::Retryable
}

/// Provider options with the fallback model (`llm.fallback_model`), if it is configured.
pub fn fallback_options(cfg: &Config, base: &Options) -> Option<Options> {
    let model = cfg.llm.fallback_model.trim();
    if model.is_empty() {
        return None;
    }
    Some(base.clone().model(model))
}

/// What to do after a failed LLM step.
pub enum Heal {
    /// Pause and repeat the same step.
    Retry,
    /// The main model keeps failing: switch to the fallback model and start the counters over.
    Fallback(Options),
    /// Nothing more can be done automatically.
    GiveUp,
}

/// Decides how to react to a failed LLM step: retry within the limits, then try the fallback model
/// once, otherwise give up. Fatal errors (see [`classify_error`]) are never retried.
pub fn heal(
    message: &str,
    retries: usize,
    max_retries: usize,
    total_errors: usize,
    max_total_errors: usize,
    fallback_used: bool,
    cfg: &Config,
    current: &Options,
) -> Heal {
    if !is_retryable(message) {
        return Heal::GiveUp;
    }
    if retries < max_retries && total_errors <= max_total_errors {
        return Heal::Retry;
    }
    if !fallback_used {
        if let Some(options) = fallback_options(cfg, current) {
            return Heal::Fallback(options);
        }
    }
    Heal::GiveUp
}

/// The error text for the user when healing gave up (fatal errors get a hint).
pub fn give_up_message(message: &str) -> String {
    if is_retryable(message) {
        message.to_owned()
    } else {
        fatal_hint(message)
    }
}

/// A short hint for the user about a fatal error.
pub fn fatal_hint(message: &str) -> String {
    format!("{message}\nThis error will not go away by retrying: check the API key, the balance, the model name and the request size (`osy config`).")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_errors_are_retryable() {
        for m in [
            "HTTP 429 Too Many Requests",
            "503 Service Unavailable",
            "connection reset by peer",
            "stream ended unexpectedly",
            "request id 4011 failed",
        ] {
            assert_eq!(classify_error(m), ErrorClass::Retryable, "{m}");
        }
    }

    #[test]
    fn auth_billing_and_size_errors_are_fatal() {
        for m in [
            "HTTP 401 Unauthorized",
            "Error [403]: forbidden",
            "Incorrect API key provided",
            "You exceeded your current quota: insufficient_quota",
            "This model's maximum context length is 32768 tokens",
            "model not found: qwen/x",
        ] {
            assert_eq!(classify_error(m), ErrorClass::Fatal, "{m}");
        }
    }

    #[test]
    fn number_match_respects_boundaries() {
        assert!(has_number("status 401.", "401"));
        assert!(!has_number("id 14012", "401"));
    }
}
