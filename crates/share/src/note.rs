use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Maximum number of notes per session.
pub const NOTES_MAX: usize = 12;
/// Maximum length of one note (in characters).
pub const NOTE_MAX_CHARS: usize = 240;

/// One working note of the model (lives as long as the session).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionNote {
    /// Short ID (cheap in the prompt, never reused within a session).
    pub id: u16,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

/// The whole notebook of a session (stored under a single key).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionNotes {
    /// Counter of the next ID: IDs are not reused.
    pub next_id: u16,
    pub items: Vec<SessionNote>,
}

/// Result of [`SessionNotes::apply`].
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct NotesOutcome {
    pub added: usize,
    pub dropped: usize,
    /// The notebook is full: some of the new notes were not stored.
    pub full: bool,
}

impl SessionNotes {
    /// Drops notes by ID, then adds new ones (empty and duplicate notes are skipped).
    ///
    /// Overflow is not an error: the caller reports it to the model, which decides what is outdated.
    pub fn apply(&mut self, add: Vec<String>, drop: &[u64]) -> NotesOutcome {
        let mut outcome = NotesOutcome::default();

        let before = self.items.len();
        self.items.retain(|n| !drop.contains(&(n.id as u64)));
        outcome.dropped = before - self.items.len();

        for text in add {
            // not `strip_markdown`: it would eat `_`, `*` and backticks in paths
            let text: String = text.trim().chars().take(NOTE_MAX_CHARS).collect();
            if text.is_empty() || self.items.iter().any(|n| n.text == text) {
                continue;
            }
            if self.items.len() >= NOTES_MAX {
                outcome.full = true;
                break;
            }

            self.next_id = self.next_id.saturating_add(1);
            self.items.push(SessionNote {
                id: self.next_id,
                text,
                created_at: Utc::now(),
            });
            outcome.added += 1;
        }

        outcome
    }

    /// Text for the model after an `apply` call.
    pub fn report(&self, outcome: NotesOutcome) -> String {
        if outcome.full {
            format!(
                "Notes full ({NOTES_MAX}): added {}. Drop outdated ones, then add the rest.",
                outcome.added
            )
        } else {
            format!(
                "Notes: +{} -{} ({}/{NOTES_MAX})",
                outcome.added,
                outcome.dropped,
                self.items.len()
            )
        }
    }

    /// The prompt block (empty if there are no notes: zero tokens).
    pub fn prompt_block(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }

        let mut out =
            String::from("YOUR SESSION NOTES (written by you; keep short, drop outdated):\n");
        for note in &self.items {
            out.push_str(&format!("  [{}] {}\n", note.id, note.text));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(texts: &[&str]) -> SessionNotes {
        let mut n = SessionNotes::default();
        n.apply(texts.iter().map(|t| t.to_string()).collect(), &[]);
        n
    }

    #[test]
    fn adds_trims_and_skips_duplicates_and_empty() {
        let mut n = SessionNotes::default();
        let out = n.apply(vec![" a ".into(), "a".into(), "  ".into(), "b".into()], &[]);
        assert_eq!(out.added, 2);
        assert!(!out.full);
        assert_eq!(n.items.len(), 2);
        assert_eq!(n.items[0].text, "a");
    }

    #[test]
    fn ids_are_not_reused_after_drop() {
        let mut n = notes(&["a", "b"]);
        n.apply(vec![], &[2]);
        n.apply(vec!["c".into()], &[]);
        let ids: Vec<u16> = n.items.iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![1, 3]);
    }

    #[test]
    fn overflow_is_reported_not_an_error() {
        let mut n = SessionNotes::default();
        let many: Vec<String> = (0..NOTES_MAX + 1).map(|i| format!("note {i}")).collect();
        let out = n.apply(many, &[]);
        assert!(out.full);
        assert_eq!(out.added, NOTES_MAX);
        assert!(n.report(out).starts_with("Notes full"));

        // after dropping one, the add goes through
        let out = n.apply(vec!["fresh".into()], &[1]);
        assert!(!out.full);
        assert_eq!(out.added, 1);
        assert_eq!(n.items.len(), NOTES_MAX);
    }

    #[test]
    fn note_text_is_truncated_by_chars() {
        let mut n = SessionNotes::default();
        n.apply(vec!["ы".repeat(NOTE_MAX_CHARS + 50)], &[]);
        assert_eq!(n.items[0].text.chars().count(), NOTE_MAX_CHARS);
    }

    #[test]
    fn prompt_block_is_empty_without_notes() {
        assert!(SessionNotes::default().prompt_block().is_empty());
        let block = notes(&["tables only"]).prompt_block();
        assert!(block.contains("[1] tables only"));
    }
}
