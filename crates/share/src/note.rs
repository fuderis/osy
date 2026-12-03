use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Maximum number of notes per session (pinned ones included).
pub const NOTES_MAX: usize = 24;
/// Maximum number of globally pinned notes (they are shown in every session of the user).
pub const GLOBAL_NOTES_MAX: usize = 12;
/// Maximum length of one note (in characters).
pub const NOTE_MAX_CHARS: usize = 300;

/// One note: a line of the model's working memory (or a pinned instruction of the user).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionNote {
    /// Short ID (cheap in the prompt, never reused within one notebook).
    pub id: u16,
    pub text: String,
    pub created_at: DateTime<Utc>,
    /// Pinned by the user: the model cannot drop such a note (only the user can).
    #[serde(default)]
    pub pinned: bool,
}

/// A notebook: the notes of one session, or the globally pinned notes of one user
/// (stored under a single key, see `Session` and `UserState`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionNotes {
    /// Counter of the next ID: IDs are not reused.
    pub next_id: u16,
    pub items: Vec<SessionNote>,
}

/// Both notebooks as the user sees them (`/notes list`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NotesView {
    /// Notes of this session (pinned ones included).
    pub session: Vec<SessionNote>,
    /// Notes pinned globally: they apply to every session of the user.
    pub global: Vec<SessionNote>,
}

/// Result of [`SessionNotes::apply`].
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct NotesOutcome {
    pub added: usize,
    pub dropped: usize,
    /// The model tried to drop pinned notes: they were kept.
    pub pinned_kept: usize,
    /// The notebook is full: some of the new notes were not stored.
    pub full: bool,
}

/// Result of adding one note.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Push {
    /// The note was stored under this ID.
    Added(u16),
    /// The note is empty or already exists: nothing was changed.
    Skipped,
    /// The notebook is full.
    Full,
}

/// Trims a note and cuts it by characters.
///
/// Not `strip_markdown`: it would eat `_`, `*` and backticks in paths.
fn clean(text: &str) -> String {
    text.trim().chars().take(NOTE_MAX_CHARS).collect()
}

impl SessionNotes {
    fn push(&mut self, text: &str, max: usize, pinned: bool) -> Push {
        let text = clean(text);
        if text.is_empty() || self.items.iter().any(|n| n.text == text) {
            return Push::Skipped;
        }
        if self.items.len() >= max {
            return Push::Full;
        }

        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.items.push(SessionNote {
            id,
            text,
            created_at: Utc::now(),
            pinned,
        });
        Push::Added(id)
    }

    /// Adds a session note (`NOTES_MAX`).
    pub fn push_session(&mut self, text: &str, pinned: bool) -> Push {
        self.push(text, NOTES_MAX, pinned)
    }

    /// Adds a globally pinned note (`GLOBAL_NOTES_MAX`, always pinned).
    pub fn push_global(&mut self, text: &str) -> Push {
        self.push(text, GLOBAL_NOTES_MAX, true)
    }

    /// The model's batch: drops notes by ID (pinned ones are kept), then adds new ones
    /// (empty and duplicate notes are skipped).
    ///
    /// Overflow is not an error: the caller reports it to the model, which decides what is outdated.
    pub fn apply(&mut self, add: Vec<String>, drop: &[u64]) -> NotesOutcome {
        let mut outcome = NotesOutcome::default();

        let before = self.items.len();
        let mut pinned_kept = 0;
        self.items.retain(|n| {
            if !drop.contains(&(n.id as u64)) {
                return true;
            }
            if n.pinned {
                pinned_kept += 1;
                return true;
            }
            false
        });
        outcome.dropped = before - self.items.len();
        outcome.pinned_kept = pinned_kept;

        for text in add {
            match self.push_session(&text, false) {
                Push::Added(_) => outcome.added += 1,
                Push::Skipped => {}
                Push::Full => {
                    outcome.full = true;
                    break;
                }
            }
        }

        outcome
    }

    /// Removes a note by ID, pinned or not (the user's command). `false` = no such note.
    pub fn remove(&mut self, id: u16) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() != before
    }

    /// Takes a note out by ID (to move it to another notebook).
    pub fn take(&mut self, id: u16) -> Option<SessionNote> {
        let pos = self.items.iter().position(|n| n.id == id)?;
        Some(self.items.remove(pos))
    }

    /// Pins or unpins a note. `false` = no such note.
    pub fn set_pinned(&mut self, id: u16, pinned: bool) -> bool {
        match self.items.iter_mut().find(|n| n.id == id) {
            Some(note) => {
                note.pinned = pinned;
                true
            }
            None => false,
        }
    }

    /// Removes all notes (IDs are still not reused).
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Text for the model after an `apply` call.
    pub fn report(&self, outcome: NotesOutcome) -> String {
        let mut text = if outcome.full {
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
        };

        if outcome.pinned_kept > 0 {
            text.push_str(&format!(
                " {} pinned note(s) were kept: the user pinned them, only the user can remove them.",
                outcome.pinned_kept
            ));
        }
        if outcome.full && self.items.iter().all(|n| n.pinned) {
            text.push_str(" All notes are pinned: ask the user to unpin or remove some.");
        }
        text
    }

    /// The session block of the prompt (empty if there are no notes: zero tokens).
    pub fn prompt_block(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }

        let mut out = String::from(
            "SESSION NOTES (your notebook for this session; [pinned] = set by the user, you cannot drop it):\n",
        );
        for note in &self.items {
            let pin = if note.pinned { "[pinned] " } else { "" };
            out.push_str(&format!("  [{}] {pin}{}\n", note.id, note.text));
        }
        out
    }

    /// The block of the globally pinned notes (empty if there are none). No IDs: the model cannot touch them.
    pub fn global_prompt_block(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }

        let mut out = String::from(
            "PINNED NOTES (set by the user, they apply to EVERY session; always follow them):\n",
        );
        for note in &self.items {
            out.push_str(&format!("  * {}\n", note.text));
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
        assert!(SessionNotes::default().global_prompt_block().is_empty());
        let block = notes(&["tables only"]).prompt_block();
        assert!(block.contains("[1] tables only"));
    }

    #[test]
    fn the_model_cannot_drop_a_pinned_note() {
        let mut n = notes(&["keep me", "drop me"]);
        assert!(n.set_pinned(1, true));

        let out = n.apply(vec![], &[1, 2]);
        assert_eq!(out.dropped, 1);
        assert_eq!(out.pinned_kept, 1);
        assert_eq!(n.items.len(), 1);
        assert_eq!(n.items[0].text, "keep me");
        assert!(n.report(out).contains("pinned"));
        assert!(n.prompt_block().contains("[1] [pinned] keep me"));
    }

    #[test]
    fn the_user_can_remove_a_pinned_note() {
        let mut n = notes(&["a"]);
        n.set_pinned(1, true);
        assert!(n.remove(1));
        assert!(!n.remove(1));
    }

    #[test]
    fn a_notebook_of_pinned_notes_asks_the_user_for_room() {
        let mut n = SessionNotes::default();
        for i in 0..NOTES_MAX {
            n.push_session(&format!("n{i}"), true);
        }
        let out = n.apply(vec!["more".into()], &[]);
        assert!(out.full);
        assert!(n.report(out).contains("All notes are pinned"));
    }

    #[test]
    fn global_notes_are_pinned_limited_and_have_no_ids_in_the_prompt() {
        let mut g = SessionNotes::default();
        for i in 0..GLOBAL_NOTES_MAX {
            assert!(matches!(g.push_global(&format!("g{i}")), Push::Added(_)));
        }
        assert_eq!(g.push_global("one more"), Push::Full);
        assert_eq!(g.push_global("g0"), Push::Skipped);
        assert!(g.items.iter().all(|n| n.pinned));

        let block = g.global_prompt_block();
        assert!(block.contains("* g0"));
        assert!(!block.contains("[1]"));
    }

    #[test]
    fn take_moves_a_note_out() {
        let mut n = notes(&["a", "b"]);
        let note = n.take(1).unwrap();
        assert_eq!(note.text, "a");
        assert_eq!(n.items.len(), 1);
        assert!(n.take(1).is_none());
    }

    #[test]
    fn old_notes_without_the_pinned_field_still_load() {
        let json =
            r#"{"next_id":1,"items":[{"id":1,"text":"a","created_at":"2026-01-01T00:00:00Z"}]}"#;
        let n: SessionNotes = serde_json::from_str(json).unwrap();
        assert!(!n.items[0].pinned);
    }
}
