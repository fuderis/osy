//! `apply_notes`: the model's private scratchpad for the current session (see docs/notes-design.md).

use super::{Access, Action, Ctx, Reply};
use crate::prelude::*;

use anylm::Schema;

/// One batch of changes to the notebook.
#[derive(Deserialize, Schema)]
pub struct ApplyNotes {
    /// New notes, one short line each.
    #[serde(default)]
    pub add: Vec<String>,
    /// IDs of notes to delete.
    #[serde(default)]
    pub drop: Vec<u64>,
}

impl Action for ApplyNotes {
    const NAME: &'static str = "apply_notes";
    const DESCRIPTION: &'static str = "Private scratchpad for THIS session. Save short details you will need in later turns \
         and that are not in the last exchange: clarified requirements, decisions, paths, IDs, \
         partial results. One line per note. Drop outdated notes. \
         Long-term facts about the user go to remember_fact instead.";
    const ACCESS: Access = Access::Main;
}

impl ApplyNotes {
    /// Applies the model's changes. A full notebook is an answer for the model, not an error.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        let ApplyNotes { add, drop } = self;

        let Some(session) = ctx.session else {
            return Reply::new("Notes are not available here.");
        };
        if add.is_empty() && drop.is_empty() {
            return Reply::silent("Notes: nothing to change.");
        }

        match session.lock().await.apply_notes(add, &drop).await {
            Ok((text, full)) => {
                ctx.status(text.clone()).await;
                // the model has to react to an overflow (drop something and add again)
                Reply {
                    text,
                    silent: !full,
                }
            }
            Err(e) => Reply::new(format!("Failed to update notes: {e}")),
        }
    }
}
