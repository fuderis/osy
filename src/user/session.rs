use super::*;
use crate::prelude::*;

use anylm::{
    api::{Message, Messages},
    completions::{Chunk, Completions},
};
use cistern::Storage;
use osy_share::{
    CompactResult, GLOBAL_NOTES_MAX, NotesView, Push, SessionId, SessionInfo, SessionMetadata,
    SessionNotes,
};

pub type SharedSession = Arc<Mutex<Session>>;
pub type MessagePair = (Message, Message);

/// Session table key.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Key {
    /// Session metadata.
    Metadata,
    /// Original message pair (`User -> Assistant`) at turn index.
    Message(usize),
    /// The model's working notes (see `SessionNotes`).
    Notes,
}

/// After how many exchanges the session gets an automatic label.
const LABEL_AFTER_PAIRS: usize = 2;
/// Longest automatic label (characters).
const LABEL_MAX_CHARS: usize = 60;

/// User session manager.
pub struct Session {
    /// Unique session identifier.
    pub id: SessionId,
    /// Session info and properties.
    pub info: SessionInfo,
    /// Key-Value storage for session metadata and history.
    pub kv_db: Arc<Storage>,
    /// User identifier.
    pub user_id: u64,
    /// Session metadata cached in-memory.
    pub metadata: SessionMetadata,
    /// Rendered dialog map lines (lazy cache: `(max_chars, lines)`, one line per turn pair).
    dialog_lines: Option<(usize, Vec<String>)>,
    /// An automatic label was already requested in this activation (a failed one is not retried).
    label_attempted: bool,
}

impl Session {
    /// Returns active session from memory (two map lookups, no I/O).
    pub fn get(sid: &SessionId) -> Option<SharedSession> {
        UserState::get(sid.user_id as u64)?.session(sid)
    }

    /// Returns active session or `UnknownSessionId` error.
    pub fn require(sid: &SessionId) -> Result<SharedSession> {
        Self::get(sid).ok_or_else(|| Error::UnknownSessionId(*sid).into())
    }

    /// Returns active session or initializes it.
    pub async fn get_or_init(sid: SessionId, info: SessionInfo) -> Result<SharedSession> {
        match Self::get(&sid) {
            Some(session) => Ok(session),
            None => Self::init(sid, info).await,
        }
    }

    /// Reads user session from database and returns original history pairs flattened.
    #[log(sid = %sid)]
    pub async fn read(sid: SessionId) -> Result<(SharedSession, Arc<Mutex<Messages>>)> {
        info!("[Session] Reading user session `{sid}`...");

        let session = Self::require(&sid)?;
        let db_messages = session.lock().await.read_messages().await?;
        let messages = Arc::new(Mutex::new(Messages::from(db_messages)));

        Ok((session, messages))
    }

    /// Initializes user session (or returns the already active one).
    #[log(sid = %sid)]
    pub async fn init(sid: SessionId, info: SessionInfo) -> Result<SharedSession> {
        info!("[Session] Initializing session `{sid}`...");

        let uid = sid.user_id as u64;

        loop {
            let user = UserState::get_or_init(uid).await?;

            // concurrent initializations of the same user are serialized
            let _init_guard = user.init_lock.lock().await;
            if let Some(existing) = user.session(&sid) {
                return Ok(existing);
            }

            let user_base = path!("$share$/users/{uid}");
            let session_dir = user_base.join("sessions").join(sid.to_string());
            let kv_db = Arc::new(Storage::connect(session_dir).await?);

            let table_name = str!(sid);
            let table = kv_db.open_table(&table_name).await?;

            let metadata = match table.read(Key::Metadata).await? {
                Some(meta) => meta,
                None => {
                    let new_meta = SessionMetadata {
                        session_id: sid,
                        ..Default::default()
                    };
                    table.write(Key::Metadata, new_meta.clone()).await?;
                    table.flush().await?;
                    new_meta
                }
            };

            let this = Arc::new(Mutex::new(Self {
                id: sid,
                info: info.clone(),
                kv_db,
                user_id: uid,
                metadata,
                dialog_lines: None,
                label_attempted: false,
            }));

            user.sessions.insert(sid, this.clone());

            // the user state could have been evicted while we were initializing: retry on a fresh one
            if !user.is_live() {
                user.sessions.remove(&sid);
                continue;
            }

            user.update_metadata(|meta| {
                if !meta.sessions.contains(&sid) {
                    meta.sessions.push(sid);
                }
                meta.last_session = Some(sid);
            })
            .await?;

            info!("[Session] Session initialized successfully.");
            return Ok(this);
        }
    }

    /// Flushes unsaved session changes to database.
    async fn flush(&self) -> Result<()> {
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;
        table.flush().await?;
        Ok(())
    }

    /// Finishes user session, flushes and cleans up memory.
    /// If session belongs to temporary user (uid == 0), completely purges it from disk.
    #[log(sid = %sid)]
    pub async fn finish(sid: &SessionId) -> Result<()> {
        info!("[Session] Initiating session completion `{sid}`...");

        let uid = sid.user_id as u64;

        // if this is a private user (uid == 0), erase it completely
        if uid == 0 {
            info!("[Session] Ephemeral user detected (uid=0). Purging session files.");
            return Self::remove(sid).await;
        }

        let Some(user) = UserState::get(uid) else {
            return Ok(());
        };

        // remove session from memory and flush unsaved changes to database
        let flushed = match user.sessions.remove(sid) {
            Some((_, session)) => session.lock().await.flush().await,
            None => Ok(()),
        };

        // if no more active sessions - clean up user's state from memory
        drop(user);
        UserState::evict_if_idle(uid);

        flushed?;
        info!("[Session] Session finished successfully.");

        Ok(())
    }

    /// Completely removes user session from memory AND disk.
    #[log(sid = %sid)]
    pub async fn remove(sid: &SessionId) -> Result<()> {
        info!("[Session] Initiating full session removal `{sid}`...");

        let uid = sid.user_id as u64;

        // delete session from user state and clear its ID from metadata
        let removed_session = match UserState::get_or_init(uid).await {
            Ok(user) => {
                let removed = user.sessions.remove(sid).map(|(_, s)| s);

                let res = user
                    .update_metadata(|meta| {
                        meta.sessions.retain(|s| s != sid);
                        if meta.last_session == Some(*sid) {
                            meta.last_session = meta.sessions.last().copied();
                        }
                    })
                    .await;
                if let Err(e) = res {
                    warn!("[Session] Failed to update user metadata: {e}");
                }

                removed
            }
            Err(_) => None,
        };

        // flush session tables and release the lock before deleting files
        if let Some(session) = removed_session {
            session.lock().await.flush().await.ok();
        }

        // delete ONLY folder of this particular session
        let session_dir = path!("$share$/users/{uid}/sessions/{sid}");
        if tokio::fs::metadata(&session_dir).await.is_ok() {
            if let Err(e) = tokio::fs::remove_dir_all(&session_dir).await {
                error!("[Session] Failed to remove session directory `{session_dir:?}`: {e}");
            }
        }

        // free user state from RAM if no active sessions in memory
        UserState::evict_if_idle(uid);

        info!("[Session] Session `{sid}` removed completely.");

        Ok(())
    }
}

impl Session {
    /// Reads session metadata.
    #[log(sid = %self.id)]
    pub async fn read_metadata(&self) -> Result<Option<SessionMetadata>> {
        info!("[Session] Reading session metadata...");
        Ok(Some(self.metadata.clone()))
    }

    /// Reads original `(User, Assistant)` message pair by index.
    #[log(sid = %self.id, index = index)]
    pub async fn read_pair(&self, index: usize) -> Result<Option<MessagePair>> {
        if index >= self.metadata.message_count {
            return Ok(None);
        }

        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        table
            .read::<_, MessagePair>(Key::Message(index))
            .await
            .map_err(Into::into)
    }

    /// Reads the last `(User, Assistant)` message pair if at least one exists.
    pub async fn read_last_pair(&self) -> Result<Option<MessagePair>> {
        match self.metadata.message_count.checked_sub(1) {
            Some(last_idx) => self.read_pair(last_idx).await,
            None => Ok(None),
        }
    }

    /// Reads the last `n` `(User, Assistant)` message pairs in chronological order.
    #[log(sid = %self.id, n = n)]
    pub async fn read_last_pairs(&self, n: usize) -> Result<Vec<MessagePair>> {
        if n == 0 || self.metadata.message_count == 0 {
            return Ok(Vec::new());
        }

        let start = self.metadata.message_count.saturating_sub(n);
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        let mut pairs = Vec::with_capacity(self.metadata.message_count - start);
        for i in start..self.metadata.message_count {
            if let Some(pair) = table.read::<_, MessagePair>(Key::Message(i)).await? {
                pairs.push(pair);
            }
        }

        Ok(pairs)
    }

    /// Reads all original session messages flattened in chronological order (`0..message_count`).
    #[log(sid = %self.id)]
    pub async fn read_messages(&self) -> Result<Vec<Message>> {
        info!("[Session] Reading session messages...");

        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        let count = self.metadata.message_count;
        let mut messages = Vec::with_capacity(count * 2);

        for i in 0..count {
            if let Some((user_msg, assistant_msg)) =
                table.read::<_, MessagePair>(Key::Message(i)).await?
            {
                messages.push(user_msg);
                messages.push(assistant_msg);
            }
        }

        Ok(messages)
    }

    /// Builds a compact dialog map: up to `max_turns` turns excluding the latest `preserve`
    /// pairs, each side truncated to `max_chars`.
    ///
    /// Lines are cached in memory (the database is read once per session activation, then the cache
    /// is extended by `write_messages`). Older turns stay reachable through `read_history`.
    #[log(sid = %self.id, max_chars, exclude_pairs)]
    pub async fn dialog_map(
        &mut self,
        max_chars: usize,
        max_turns: usize,
        exclude_pairs: usize,
    ) -> Result<String> {
        let count = self.metadata.message_count;
        let available_end = count.saturating_sub(exclude_pairs);
        if available_end == 0 {
            return Ok(String::new());
        }

        let fresh = matches!(
            &self.dialog_lines,
            Some((chars, lines)) if *chars == max_chars && lines.len() == count
        );

        if !fresh {
            let table_name = str!(self.id);
            let table = self.kv_db.open_table(&table_name).await?;

            let mut lines = Vec::with_capacity(count);
            for i in 0..count {
                lines.push(match table.read::<_, MessagePair>(Key::Message(i)).await? {
                    Some(pair) => dialog_line(i, &pair, max_chars),
                    None => String::new(),
                });
            }
            self.dialog_lines = Some((max_chars, lines));
        }

        let lines = self
            .dialog_lines
            .as_ref()
            .map(|(_, l)| l.as_slice())
            .unwrap_or(&[]);
        let start = available_end.saturating_sub(max_turns.max(1));

        let mut out = String::from("Dialog map ([ID] User -> Assistant):\n");
        if start > 0 {
            out.push_str(&format!("(turns 0..{} omitted)\n", start - 1));
        }
        for line in lines[start..available_end].iter().filter(|l| !l.is_empty()) {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(
            "Use `read_history` with turn ID to inspect full original messages if needed.",
        );

        Ok(out)
    }

    /// Writes a new original `(User, Assistant)` turn pair and returns its index.
    #[log(sid = %self.id)]
    pub async fn write_messages(&mut self, pair: MessagePair) -> Result<usize> {
        info!("[Session] Writing new session turn pair...");

        let index = self.metadata.message_count;
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        // keep the dialog map cache in sync (rendered before `pair` is moved)
        let new_line = self
            .dialog_lines
            .as_ref()
            .map(|(chars, _)| dialog_line(index, &pair, *chars));

        table.write(Key::Message(index), pair).await?;

        let synced = match (self.dialog_lines.as_mut(), new_line) {
            (Some((_, lines)), Some(line)) if lines.len() == index => {
                lines.push(line);
                true
            }
            _ => false,
        };
        if !synced {
            self.dialog_lines = None;
        }

        self.metadata.message_count += 1;
        table.write(Key::Metadata, self.metadata.clone()).await?;
        table.flush().await?;

        Ok(index)
    }

    /// Clears session messages and resets metadata counters.
    ///
    /// The notes stay unless `full` (the user's `/clear -f`): they are the working memory of the
    /// session, not part of the history. Globally pinned notes are never touched.
    #[log(sid = %self.id)]
    pub async fn clear(&mut self, full: bool) -> Result<()> {
        info!("[Session] Clearing message history (full: {full})...");

        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        for i in 0..self.metadata.message_count {
            table.remove(Key::Message(i)).await?;
        }

        self.metadata = SessionMetadata {
            session_id: self.id,
            ..Default::default()
        };
        self.dialog_lines = None;
        // the session starts over: it may get a new label
        self.label_attempted = false;

        table.write(Key::Metadata, self.metadata.clone()).await?;
        table.flush().await?;

        if full {
            self.clear_notes(false).await?;
        }

        info!("[Session] Message history has been cleared.");

        Ok(())
    }

    /// Deletes old messages: only the last `keep` pairs stay (renumbered from 0).
    ///
    /// The title and the notes stay unless `full` (the user's `/compact -f` deletes the session notes).
    /// The kept pairs are written first and the count is updated before the tail is removed, so an
    /// interruption never loses the pairs that must survive.
    #[log(sid = %self.id, keep = keep)]
    pub async fn compact(&mut self, keep: usize, full: bool) -> Result<CompactResult> {
        let count = self.metadata.message_count;
        let keep = keep.min(count);
        info!("[Session] Compacting: {count} pairs -> last {keep} (full: {full})...");

        let mut removed = 0;
        let mut kept = count;

        if count > keep {
            let pairs = self.read_last_pairs(keep).await?;

            let table_name = str!(self.id);
            let table = self.kv_db.open_table(&table_name).await?;

            for (i, pair) in pairs.iter().enumerate() {
                table.write(Key::Message(i), pair.clone()).await?;
            }

            kept = pairs.len();
            removed = count - kept;
            self.metadata.message_count = kept;
            self.dialog_lines = None;
            table.write(Key::Metadata, self.metadata.clone()).await?;

            for i in kept..count {
                table.remove(Key::Message(i)).await?;
            }
            table.flush().await?;
        }

        if full {
            self.clear_notes(false).await?;
        }

        info!("[Session] Compacted: {removed} pair(s) removed, {kept} kept.");

        Ok(CompactResult {
            removed,
            kept,
            notes_cleared: full,
        })
    }
}

impl Session {
    /// Returns state of the session's owner.
    async fn user(&self) -> Result<Arc<UserState>> {
        UserState::get_or_init(self.user_id).await
    }

    /// The user's custom prompt (empty = none): it is read on every request.
    pub async fn user_prompt(&self) -> Result<String> {
        self.user().await?.load_prompt().await
    }
}

/// "Note `3` not found." for the user.
fn note_not_found(id: u16, global: bool) -> crate::prelude::DynError {
    let prefix = if global { "g" } else { "" };
    Error::Custom(format!("Note `{prefix}{id}` not found.")).into()
}

impl Session {
    /// Loads the model's notes (empty if there are none).
    pub async fn load_notes(&self) -> Result<SessionNotes> {
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        Ok(table
            .read::<_, SessionNotes>(Key::Notes)
            .await?
            .unwrap_or_default())
    }

    async fn save_notes(&self, notes: SessionNotes) -> Result<()> {
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        table.write(Key::Notes, notes).await?;
        table.flush().await?;
        Ok(())
    }

    /// Loads the user's globally pinned notes.
    pub async fn load_global_notes(&self) -> Result<SessionNotes> {
        self.user().await?.load_global_notes().await
    }

    /// Both notebooks (for the user's `/notes list`).
    pub async fn notes_view(&self) -> Result<NotesView> {
        Ok(NotesView {
            session: self.load_notes().await?.items,
            global: self.load_global_notes().await?.items,
        })
    }

    /// Applies the model's `notes` call (pinned notes cannot be dropped by it). Returns the text for
    /// the model and whether the notebook overflowed (overflow is an answer for the model, not an error).
    pub async fn apply_notes(&self, add: Vec<String>, drop: &[u64]) -> Result<(String, bool)> {
        let mut notes = self.load_notes().await?;
        let outcome = notes.apply(add, drop);
        let text = notes.report(outcome);

        self.save_notes(notes).await?;
        Ok((text, outcome.full))
    }

    /// Removes one note by ID, pinned or not (the user's `/notes remove`). `false` = no such note.
    pub async fn remove_note(&self, id: u16, global: bool) -> Result<bool> {
        if global {
            return self
                .user()
                .await?
                .update_global_notes(|notes| notes.remove(id))
                .await;
        }

        let mut notes = self.load_notes().await?;
        if !notes.remove(id) {
            return Ok(false);
        }
        self.save_notes(notes).await?;
        Ok(true)
    }

    /// Removes all notes of one notebook, pinned ones included (IDs are still not reused).
    pub async fn clear_notes(&self, global: bool) -> Result<()> {
        if global {
            return self
                .user()
                .await?
                .update_global_notes(|notes| notes.clear())
                .await;
        }

        let mut notes = self.load_notes().await?;
        notes.clear();
        self.save_notes(notes).await
    }

    /// Pins a note (the user's `/notes pin`): the model can no longer drop it.
    ///
    /// With `global` the note moves to the user's global notebook and applies to every session.
    /// Returns the message for the user.
    pub async fn pin_note(&self, id: u16, global: bool) -> Result<String> {
        let mut notes = self.load_notes().await?;

        if !global {
            if !notes.set_pinned(id, true) {
                return Err(note_not_found(id, false));
            }
            self.save_notes(notes).await?;
            return Ok(format!("Note `{id}` pinned: the model cannot drop it."));
        }

        let Some(note) = notes.take(id) else {
            return Err(note_not_found(id, false));
        };

        // the copy is written first: nothing is lost if the next step fails
        let pushed = self
            .user()
            .await?
            .update_global_notes(|global_notes| global_notes.push_global(&note.text))
            .await?;

        match pushed {
            Push::Added(global_id) => {
                self.save_notes(notes).await?;
                Ok(format!(
                    "Note `{id}` pinned globally as `g{global_id}`: it applies to every session."
                ))
            }
            Push::Skipped => {
                self.save_notes(notes).await?;
                Ok(format!(
                    "The same note is already pinned globally: the session copy `{id}` was removed."
                ))
            }
            Push::Full => Err(Error::Custom(format!(
                "Global pins are full ({GLOBAL_NOTES_MAX}): remove one first (`/notes remove g<id>`)."
            ))
            .into()),
        }
    }

    /// Unpins a note (the user's `/notes unpin`).
    ///
    /// A global note leaves the global notebook and becomes an ordinary note of THIS session.
    /// Returns the message for the user.
    pub async fn unpin_note(&self, id: u16, global: bool) -> Result<String> {
        if !global {
            let mut notes = self.load_notes().await?;
            if !notes.set_pinned(id, false) {
                return Err(note_not_found(id, false));
            }
            self.save_notes(notes).await?;
            return Ok(format!("Note `{id}` unpinned: the model may drop it."));
        }

        let user = self.user().await?;
        let global_notes = user.load_global_notes().await?;
        let Some(note) = global_notes.items.iter().find(|n| n.id == id) else {
            return Err(note_not_found(id, true));
        };

        let mut notes = self.load_notes().await?;
        let moved = notes.push_session(&note.text, false);
        if moved == Push::Full {
            return Err(Error::Custom(
                "The session notes are full: remove a note first, then unpin.".into(),
            )
            .into());
        }

        // the copy is written first: nothing is lost if the next step fails
        if let Push::Added(_) = moved {
            self.save_notes(notes).await?;
        }
        user.update_global_notes(|global_notes| global_notes.remove(id))
            .await?;

        Ok(match moved {
            Push::Added(new_id) => format!(
                "Note `g{id}` is not global anymore: it is note `{new_id}` of this session now."
            ),
            _ => format!("Note `g{id}` is not global anymore (this session already has it)."),
        })
    }

    /// The session block of the prompt (empty string if there are no notes).
    pub async fn notes_prompt(&self) -> Result<String> {
        Ok(self.load_notes().await?.prompt_block())
    }

    /// The block of the globally pinned notes (empty string if there are none).
    pub async fn global_notes_prompt(&self) -> Result<String> {
        Ok(self.load_global_notes().await?.global_prompt_block())
    }
}

impl Session {
    /// Starts a background label generation if the session needs one (see [`Session::label`]).
    pub fn spawn_labeling(shared: &SharedSession) {
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = Session::label(shared).await {
                warn!("[Label] Failed to label the session: {e}");
            }
        });
    }

    /// Gives an untitled session a short label once it has `LABEL_AFTER_PAIRS` exchanges.
    ///
    /// One cheap LLM call without tools; the session lock is NOT held during it. A title that the
    /// user set (or that appeared meanwhile) is never overwritten. A failed attempt is not repeated
    /// until the session is activated again.
    pub async fn label(shared: SharedSession) -> Result<()> {
        let Some(lines) = Self::start_labeling(&shared).await? else {
            return Ok(());
        };

        let label = Self::generate_label(&lines).await?;

        let mut guard = shared.lock().await;
        if guard.metadata.title.is_some() || guard.metadata.message_count < LABEL_AFTER_PAIRS {
            // renamed by the user or cleared while we were working
            return Ok(());
        }
        guard.store_title(label).await
    }

    /// Decides whether a label is needed and collects the first exchanges.
    async fn start_labeling(shared: &SharedSession) -> Result<Option<Vec<String>>> {
        let mut guard = shared.lock().await;

        if guard.label_attempted
            || guard.metadata.title.is_some()
            || guard.metadata.message_count < LABEL_AFTER_PAIRS
        {
            return Ok(None);
        }
        guard.label_attempted = true;

        let mut lines = Vec::with_capacity(LABEL_AFTER_PAIRS);
        for index in 0..LABEL_AFTER_PAIRS {
            if let Some(pair) = guard.read_pair(index).await? {
                lines.push(dialog_line(index, &pair, 300));
            }
        }

        Ok((!lines.is_empty()).then_some(lines))
    }

    /// One LLM call: a short label from the first exchanges.
    async fn generate_label(lines: &[String]) -> Result<String> {
        let cfg = Config::get();

        let prompt = format!(
            "First messages ([index] user -> assistant):\n{}",
            lines.join("\n")
        );
        let mut messages = Messages::new()
            .message(Message::system(vec![
                cfg.llm.label_prompt().to_owned().into(),
            ]))
            .message(Message::user(vec![prompt.into()]));

        let mut stream = Completions::try_from(cfg.llm.label_options())?
            .send(&mut messages)
            .await?;

        let mut text = String::new();
        while let Some(chunk) = stream.next().await {
            if let Chunk::Text(part) = chunk? {
                text.push_str(&part);
            }
        }

        clean_label(&text)
            .ok_or_else(|| Error::Custom("The model returned an empty label.".into()).into())
    }

    /// Stores the title in metadata.
    async fn store_title(&mut self, title: String) -> Result<()> {
        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        info!("[Label] Session label: `{title}`");
        self.metadata.title = Some(title);

        table.write(Key::Metadata, self.metadata.clone()).await?;
        table.flush().await?;
        Ok(())
    }
}

impl Session {
    /// Renames the session by updating its title in metadata.
    #[log(sid = %self.id)]
    pub async fn rename(&mut self, title: impl Into<String>) -> Result<()> {
        let new_title = title.into();
        info!("[Session] Renaming session to `{new_title}`...");

        let table_name = str!(self.id);
        let table = self.kv_db.open_table(&table_name).await?;

        self.metadata.title = Some(new_title);

        table.write(Key::Metadata, self.metadata.clone()).await?;
        table.flush().await?;

        info!("[Session] Session renamed successfully.");

        Ok(())
    }

    /// Duplicates session with all message pairs & notes.
    #[log(sid = %self.id)]
    pub async fn duplicate(&self) -> Result<SessionId> {
        info!("[Session] Cloning session...");

        let new_id = SessionId::new(self.id.user_id);

        let user_base = path!("$share$/users/{}", new_id.user_id);
        let new_session_dir = user_base.join("sessions").join(new_id.to_string());
        let new_kv_db = Arc::new(Storage::connect(new_session_dir).await?);

        let src_table_name = str!(self.id);
        let dst_table_name = str!(new_id);

        let src_table = self.kv_db.open_table(&src_table_name).await?;
        let dst_table = new_kv_db.open_table(&dst_table_name).await?;

        let mut new_meta = self.metadata.clone();
        new_meta.session_id = new_id;

        for i in 0..new_meta.message_count {
            let msg_key = Key::Message(i);
            if let Some(pair) = src_table.read::<_, MessagePair>(msg_key.clone()).await? {
                dst_table.write(msg_key, pair).await?;
            }
        }

        dst_table.write(Key::Metadata, new_meta.clone()).await?;

        // the model's notes belong to the conversation: copy them too
        if let Some(notes) = src_table.read::<_, SessionNotes>(Key::Notes).await? {
            dst_table.write(Key::Notes, notes).await?;
        }
        dst_table.flush().await?;

        let new_session = Arc::new(Mutex::new(Self {
            id: new_id,
            info: self.info.clone(),
            kv_db: new_kv_db,
            user_id: self.user_id,
            metadata: new_meta,
            dialog_lines: None,
            label_attempted: false,
        }));

        let user = self.user().await?;
        user.sessions.insert(new_id, new_session);
        user.update_metadata(|meta| {
            if !meta.sessions.contains(&new_id) {
                meta.sessions.push(new_id);
            }
            meta.last_session = Some(new_id);
        })
        .await?;

        info!("[Session] Session cloned to `{new_id}`.");

        Ok(new_id)
    }
}

/// Renders one dialog map line.
fn dialog_line(index: usize, pair: &MessagePair, max_chars: usize) -> String {
    let u = utils::truncate_inline(&pair.0.extract_texts().join(" "), max_chars);
    let a = utils::truncate_inline(&pair.1.extract_texts().join(" "), max_chars);
    format!("[{index}] {u} -> {a}")
}

/// Turns the model's answer into a label: the first line without quotes, markdown and a trailing dot.
fn clean_label(raw: &str) -> Option<String> {
    let mut line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    line = line.trim_start_matches(['#', '*', ' ']);

    for prefix in ["title:", "label:", "name:"] {
        if let Some(head) = line.get(..prefix.len()) {
            if head.eq_ignore_ascii_case(prefix) {
                line = line[prefix.len()..].trim();
                break;
            }
        }
    }

    let line = line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '«' | '»' | '“' | '”'))
        .trim()
        .trim_end_matches(['.', '!'])
        .trim();

    let label: String = line.chars().take(LABEL_MAX_CHARS).collect();
    let label = label.trim().to_owned();
    (!label.is_empty()).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_is_the_first_clean_line() {
        assert_eq!(
            clean_label("  Rust async basics.  "),
            Some("Rust async basics".into())
        );
        assert_eq!(
            clean_label("\"Backup script\"\nbecause ..."),
            Some("Backup script".into())
        );
        assert_eq!(
            clean_label("Title: «Настройка nginx»"),
            Some("Настройка nginx".into())
        );
        assert_eq!(
            clean_label("## **Disk cleanup**"),
            Some("Disk cleanup".into())
        );
    }

    #[test]
    fn empty_label_is_rejected() {
        assert_eq!(clean_label(""), None);
        assert_eq!(clean_label(" \n \"\" "), None);
    }

    #[test]
    fn label_is_cut_by_chars() {
        let label = clean_label(&"ы".repeat(LABEL_MAX_CHARS + 30)).unwrap();
        assert_eq!(label.chars().count(), LABEL_MAX_CHARS);
    }
}
