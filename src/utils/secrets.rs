//! Secrets that must not reach the language model, and log redaction.
//!
//! When the model asks the user for a secret (`ask_user` with `secret = true`), the value is stored
//! here and the model receives only a placeholder such as `{{secret:3f9a1c2b7d10}}`. The kernel
//! substitutes the real value into the arguments of agent tools right before the call, and masks it
//! again if a tool echoes it back, so the provider never sees the secret.

use crate::prelude::*;

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex as StdMutex},
    time::Instant,
};

/// Placeholders that are kept at the same time (the oldest is dropped).
const MAX_SECRETS: usize = 16;
/// Lifetime of a stored secret.
const SECRET_TTL: Duration = Duration::from_secs(30 * 60);
/// Values shorter than this are not masked in tool output (too many false matches).
const MIN_MASK_LEN: usize = 4;

const PREFIX: &str = "{{secret:";
const SUFFIX: &str = "}}";

struct Entry {
    value: String,
    created: Instant,
}

static VAULT: LazyLock<StdMutex<HashMap<String, Entry>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn placeholder(handle: &str) -> String {
    format!("{PREFIX}{handle}{SUFFIX}")
}

fn purge(map: &mut HashMap<String, Entry>) {
    map.retain(|_, e| e.created.elapsed() < SECRET_TTL);

    while map.len() > MAX_SECRETS {
        let oldest = map
            .iter()
            .min_by_key(|(_, e)| e.created)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(key) => {
                map.remove(&key);
            }
            None => break,
        }
    }
}

/// Stores a secret and returns its placeholder.
pub fn store(value: String) -> String {
    // the tail of a UUIDv7 is random (the head is a timestamp)
    let id = Id::new().to_short_string();
    let handle = id[id.len().saturating_sub(12)..].to_owned();
    let ph = placeholder(&handle);

    if let Ok(mut map) = VAULT.lock() {
        map.insert(
            handle,
            Entry {
                value,
                created: Instant::now(),
            },
        );
        purge(&mut map);
    }

    ph
}

/// Replaces placeholders in a text with the real values.
pub fn resolve(text: &str) -> String {
    if !text.contains(PREFIX) {
        return text.to_owned();
    }

    let mut out = text.to_owned();
    if let Ok(map) = VAULT.lock() {
        for (handle, entry) in map.iter() {
            out = out.replace(&placeholder(handle), &entry.value);
        }
    }
    out
}

/// Replaces placeholders in all string values of a JSON document (tool arguments).
pub fn resolve_json(value: &mut JsonValue) {
    match value {
        JsonValue::String(s) if s.contains(PREFIX) => *s = resolve(s),
        JsonValue::Array(items) => items.iter_mut().for_each(resolve_json),
        JsonValue::Object(map) => map.values_mut().for_each(resolve_json),
        _ => {}
    }
}

/// Replaces known secret values in a text with their placeholders (tool results for the model).
pub fn mask(text: &str) -> String {
    let mut out = text.to_owned();
    if let Ok(map) = VAULT.lock() {
        for (handle, entry) in map.iter() {
            if entry.value.len() >= MIN_MASK_LEN {
                out = out.replace(&entry.value, &placeholder(handle));
            }
        }
    }
    out
}

/// True for argument names that usually hold secrets.
fn is_sensitive_key(key: &str) -> bool {
    const MARKERS: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "authorization",
        "credential",
        "private_key",
    ];
    let key = key.to_lowercase();
    MARKERS.iter().any(|m| key.contains(m))
}

fn redact_value(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            for (key, val) in map.iter_mut() {
                if is_sensitive_key(key) {
                    *val = JsonValue::String("***".into());
                } else {
                    redact_value(val);
                }
            }
        }
        JsonValue::Array(items) => items.iter_mut().for_each(redact_value),
        _ => {}
    }
}

/// Hides secret-looking arguments of a tool call before the text goes to logs or to the client.
/// Text that is not JSON is returned as is.
pub fn redact_args(raw: &str) -> String {
    match serde_json::from_str::<JsonValue>(raw) {
        Ok(mut value) => {
            redact_value(&mut value);
            value.to_string()
        }
        Err(_) => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_round_trip() {
        let ph = store("s3cr3t-token".into());
        assert!(ph.starts_with("{{secret:") && ph.ends_with("}}"));

        assert_eq!(resolve(&format!("Authorization: {ph}")), "Authorization: s3cr3t-token");
        assert_eq!(mask("server said s3cr3t-token ok"), format!("server said {ph} ok"));

        let mut args = json!({ "headers": ["x", ph], "n": 1 });
        resolve_json(&mut args);
        assert_eq!(args["headers"][1], "s3cr3t-token");
    }

    #[test]
    fn unknown_placeholder_is_left_untouched() {
        let text = "use {{secret:000000000000}} here";
        assert_eq!(resolve(text), text);
    }

    #[test]
    fn redacts_sensitive_arguments_recursively() {
        let raw = r#"{"user":"bob","Password":"x","nested":{"api_key":"k","ok":1},"list":[{"token":"t"}]}"#;
        let out: JsonValue = serde_json::from_str(&redact_args(raw)).unwrap();
        assert_eq!(out["user"], "bob");
        assert_eq!(out["Password"], "***");
        assert_eq!(out["nested"]["api_key"], "***");
        assert_eq!(out["nested"]["ok"], 1);
        assert_eq!(out["list"][0]["token"], "***");
    }

    #[test]
    fn non_json_is_returned_as_is() {
        assert_eq!(redact_args("name=Bob"), "name=Bob");
    }
}
