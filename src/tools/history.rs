use super::{Access, Action, Ctx, Reply};
use crate::{prelude::*, user::Session};

use anylm::Schema;

#[derive(Deserialize, Schema)]
pub struct ReadHistory {
    /// Turn pair index (0-based `User -> Assistant` pair index from the dialog map).
    pub index: usize,
}

impl Action for ReadHistory {
    const NAME: &'static str = "read_history";
    const DESCRIPTION: &'static str = "Reads the full original User -> Assistant message pair by turn index \
        from the session history. Use this when the dialog map is not detailed enough \
        and you need exact wording, parameters, or full context of a specific turn.";
    const ACCESS: Access = Access::Main;
}

impl ReadHistory {
    /// Reads a specific original `(User, Assistant)` pair by index from the session history.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        ctx.status(format!("Reading history turn #{}", self.index)).await;
        match read(ctx.sid, self.index).await {
            Ok(text) => Reply::new(text),
            Err(e) => Reply::new(format!("Failed to read history: {e}")),
        }
    }
}

async fn read(sid: SessionId, index: usize) -> Result<String> {
    let Some(session_arc) = Session::get(&sid) else {
        return Err(Error::UnknownSessionId(sid).into());
    };

    let pair = {
        let session_guard = session_arc.lock().await;
        if index >= session_guard.metadata.message_count {
            return Ok(format!(
                "Turn index {index} is out of range (total pairs: {}).",
                session_guard.metadata.message_count
            ));
        }

        session_guard.read_pair(index).await?
    };

    let Some((user_msg, assistant_msg)) = pair else {
        return Ok(format!("No messages found for turn index {index}."));
    };

    let user_text = user_msg.extract_texts().join("\n");
    let assistant_text = assistant_msg.extract_texts().join("\n");

    info!("Read history pair at index {index} for session `{sid}`");

    Ok(format!(
        "History — Turn #{index} (Session `{sid}`):\n\
         User:\n{user_text}\n\n\
         Assistant:\n{assistant_text}"
    ))
}
