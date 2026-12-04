use super::{Access, Action, Ctx, Reply};
use crate::{
    prelude::*,
    user::{SaveFact, UserState},
};

use anylm::Schema;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex as StdMutex},
};

/// Short IDs remembered per user.
const SHORT_IDS_KEEP: usize = 64;

static SHORT_IDS: LazyLock<StdMutex<HashMap<u64, ShortIds>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Per-user mapping `#n -> real fact ID`: a 19-digit u64 costs many tokens in every result.
#[derive(Default)]
struct ShortIds {
    next: u32,
    items: Vec<(u32, u64)>,
}

#[derive(Deserialize, Schema)]
pub struct RememberFact {
    /// One self-contained statement about the user, in the user's language (name the subject explicitly,
    /// keep names, numbers and versions).
    pub text: String,
    /// 2-5 short keywords (entities and topics, e.g. "RTX 4070", "neovim") that make the fact easier to find.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Short ID (like "#3") of an existing fact that this one updates or replaces (taken from a "similar fact exists" reply).
    #[serde(default)]
    pub replaces: Option<String>,
    /// Set to true to store this as a separate fact even if a similar one exists.
    #[serde(default)]
    pub keep_both: bool,
}

#[derive(Deserialize, Schema)]
pub struct SearchFact {
    /// A short search query (2-6 words) in the user's language.
    pub query: String,
    /// A limit on number of facts that must be found.
    #[serde(default)]
    pub limit: Option<usize>,
}

impl Action for RememberFact {
    const NAME: &'static str = "remember_fact";
    const DESCRIPTION: &'static str = "Saves a new persistent fact or memory about the user into long-term memory. \
        Use this when the user explicitly asks to remember something or discloses important user-specific information \
        (e.g., preferences, personal facts, project settings, tech stack).";
    const ACCESS: Access = Access::WithFacts;
}

impl Action for SearchFact {
    const NAME: &'static str = "search_fact";
    const DESCRIPTION: &'static str = "Searches long-term user memory by meaning and by exact words. Relevant facts are usually preloaded in context already: \
        use this only when a specific detail is missing. Returns matching facts with short IDs like #3.";
    const ACCESS: Access = Access::WithFacts;
}

impl RememberFact {
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        let user = match UserState::get_or_init(ctx.sid.user_id).await {
            Ok(user) => user,
            Err(e) => return Reply::new(format!("Memory is unavailable: {e}")),
        };

        let reply = match save(&user, self).await {
            Ok(reply) => reply,
            Err(e) => Reply::new(format!("Failed to save the fact: {e}")),
        };
        ctx.status(reply.text.clone()).await;
        Reply {
            text: format!("Memory Operation Result:\n{}", reply.text),
            silent: reply.silent,
        }
    }
}

impl SearchFact {
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        ctx.status(format!("Searching facts: \"{}\"", self.query))
            .await;

        let user = match UserState::get_or_init(ctx.sid.user_id).await {
            Ok(user) => user,
            Err(e) => return Reply::new(format!("Memory is unavailable: {e}")),
        };

        match search(&user, self).await {
            Ok(text) => Reply::new(format!("Memory Operation Result:\n{text}")),
            Err(e) => Reply::new(format!("Failed to search facts: {e}")),
        }
    }
}

/// Saves a new fact to the user's vector storage (near-duplicates are returned to the model).
#[log(uid = %user.id)]
async fn save(user: &UserState, data: RememberFact) -> Result<Reply> {
    let RememberFact {
        text,
        tags,
        replaces,
        keep_both,
    } = data;

    // the model passes a short ID (`#3`): translate it into the real one
    let replaces = match replaces.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        Some(raw) => match resolve_fact_id(user.id, raw) {
            Ok(id) => Some(id),
            Err(text) => return Ok(Reply::new(text)),
        },
        None => None,
    };

    let outcome = match user
        .save_fact(text.clone(), tags, replaces, !keep_both)
        .await
    {
        Ok(res) => res,
        Err(e) => {
            error!("Failed to save user fact: {e}");
            return Err(e);
        }
    };

    Ok(match outcome {
        SaveFact::Saved(_) => {
            info!("Saved new user fact: `{text}`");
            Reply::silent(format!("Fact saved: \"{text}\""))
        }
        SaveFact::Duplicate => Reply::silent("This fact is already stored. Nothing changed."),
        SaveFact::Similar(similar) => {
            let mut msg = String::from("Not saved: similar fact(s) already exist:\n");
            for fact in similar {
                msg.push_str(&format!("* {} {}\n", short_id(user.id, fact.id), fact.text));
            }
            msg.push_str(
                "If the new fact updates one of them, call remember_fact again with `replaces` set to its ID (e.g. \"#1\"). \
                 If it is a different fact, call it again with `keep_both` = true. Otherwise ignore this.",
            );
            Reply::new(msg)
        }
    })
}

/// Searches for relevant user facts.
#[log(uid = %user.id)]
async fn search(user: &UserState, data: SearchFact) -> Result<String> {
    let SearchFact { query, limit } = data;

    let records = match user.search_facts(&query, limit).await {
        Ok(res) => res,
        Err(e) => {
            error!("Failed to search user's facts: {e}");
            return Err(e);
        }
    };

    if records.is_empty() {
        info!("Search for fact `{query}` returned no results.");
        return Ok(format!("No relevant facts found for query: \"{query}\""));
    }
    info!("Found {} facts for query `{query}`", records.len());

    let mut response = format!(
        "Found {} relevant facts for query \"{query}\":\n",
        records.len()
    );
    for record in records {
        response.push_str(&format!(
            "* {} {}\n",
            short_id(user.id, record.id),
            record.data.text
        ));
    }

    Ok(response)
}

/// Returns the short ID (`#3`) of a fact for the model; the same fact keeps its number.
pub fn short_id(uid: u64, fact_id: u64) -> String {
    let Ok(mut map) = SHORT_IDS.lock() else {
        return fact_id.to_string();
    };
    let ids = map.entry(uid).or_default();

    if let Some((n, _)) = ids.items.iter().find(|(_, id)| *id == fact_id) {
        return format!("#{n}");
    }

    ids.next += 1;
    let n = ids.next;
    ids.items.push((n, fact_id));
    if ids.items.len() > SHORT_IDS_KEEP {
        ids.items.remove(0);
    }
    format!("#{n}")
}

/// Resolves what the model passed as `replaces`: a short ID (`#3`) or a full numeric ID.
pub fn resolve_fact_id(uid: u64, raw: &str) -> StdResult<u64, String> {
    let raw = raw.trim();

    if let Some(short) = raw.strip_prefix('#') {
        let n: u32 = short
            .trim()
            .parse()
            .map_err(|_| format!("Invalid fact ID `{raw}`."))?;

        return SHORT_IDS
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&uid)
                    .and_then(|ids| ids.items.iter().find(|(k, _)| *k == n).map(|(_, id)| *id))
            })
            .ok_or_else(|| {
                format!("Unknown fact ID `{raw}`. Search for the fact again to get its current ID.")
            });
    }

    raw.parse::<u64>().map_err(|_| {
        format!("Invalid fact ID `{raw}`: use an ID like `#3` from the search results.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_ids_round_trip_and_are_stable() {
        let uid = 987_654_321; // unique user: the registry is global
        let a = short_id(uid, 111_111_111_111_111_111);
        let b = short_id(uid, 222_222_222_222_222_222);
        assert_ne!(a, b);
        assert_eq!(
            short_id(uid, 111_111_111_111_111_111),
            a,
            "the same fact keeps its number"
        );

        assert_eq!(resolve_fact_id(uid, &a), Ok(111_111_111_111_111_111));
        assert_eq!(
            resolve_fact_id(uid, &format!(" {b} ")),
            Ok(222_222_222_222_222_222)
        );
    }

    #[test]
    fn full_ids_and_garbage_are_handled() {
        assert_eq!(resolve_fact_id(1, "42"), Ok(42));
        assert_eq!(
            resolve_fact_id(1, "17321000000000000001"),
            Ok(17_321_000_000_000_000_001)
        );
        assert!(
            resolve_fact_id(1, "99999999999999999999").is_err(),
            "u64 overflow"
        );
        assert!(resolve_fact_id(1, "abc").is_err());
        assert!(resolve_fact_id(1, "#abc").is_err());
        assert!(
            resolve_fact_id(555_000_555, "#9999")
                .unwrap_err()
                .starts_with("Unknown fact ID")
        );
    }
}
