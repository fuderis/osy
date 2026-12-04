use super::{Access, Action};
use crate::{
    handlers,
    prelude::*,
    utils::{self, Usage, secrets},
};

use anylm::{Content, Message, Messages, Schema};
use osy_share::{Event, SessionInfo};

#[derive(Deserialize, Schema)]
pub struct UseSkill {
    #[schema(skip)]
    #[serde(default)]
    pub tool_call_id: String,

    /// The existing skill required for this task.
    pub skill: String,
    /// The detailed task prompt, parameters, and input context.
    pub query: String,
    /// What happens with the result: "direct" (default) shows the skill's answer to the user as is
    /// and saves a model call; "llm" returns it to you so you can combine, explain or post-process it.
    #[serde(default)]
    pub finalize: Option<String>,
}

impl Action for UseSkill {
    const NAME: &'static str = "use_skill";
    const DESCRIPTION: &'static str = "Delegates a task using a specific skill. Use only declared skills; if missing, say so directly.";
    const ACCESS: Access = Access::Main;
}

impl UseSkill {
    /// True if the skill's answer may be shown to the user without another model round.
    pub fn is_direct(&self) -> bool {
        !self
            .finalize
            .as_deref()
            .is_some_and(|f| f.trim().eq_ignore_ascii_case("llm"))
    }
}

/// Result of one skill task.
pub struct SkillOutcome {
    /// The skill's answer (or the error text if it failed).
    pub text: String,
    /// The skill failed: the orchestrator must see the error, a direct answer is not possible.
    pub failed: bool,
    /// The orchestrator allowed to show the answer as is.
    pub direct: bool,
}

/// Handles agent skill (isolated).
///
/// A failed skill does not abort the user's query: the error is written into the tool result,
/// so the orchestrator can retry with other parameters or honestly report the failure.
/// Successfully finished sibling tasks are never re-run because of it.
#[log(skill = %task.skill)]
pub async fn handle_skill(
    tx: Sender<Bytes>,
    session_info: SessionInfo,
    messages: Arc<Mutex<Messages>>,
    current_path: Option<PathBuf>,
    task: UseSkill,
    usage: Usage,
) -> Result<SkillOutcome> {
    let skill_name = task.skill.clone();
    let direct = task.is_direct();

    let (skill_response, failed) = match handlers::handle_skill(
        tx.clone(),
        session_info,
        &task.skill,
        Message::user(vec![task.query.clone().into()]),
        current_path,
        false,
        usage,
    )
    .await
    {
        // a tool could have echoed a secret: the model must never see it
        Ok(text) => (secrets::mask(&text), false),
        // the client has gone: nothing to heal
        Err(e) if tx.is_closed() => return Err(e),
        Err(e) => {
            warn!("Skill `{skill_name}` failed: {e}");
            tx.send(Event::Thinking(format!("Skill `{skill_name}` failed: {e}")).into())
                .await
                .ok();
            let hint = if utils::is_retryable(&e.to_string()) {
                "You may retry once with corrected parameters. If it fails again, tell the user what went wrong."
            } else {
                "This error will not go away by retrying. Tell the user what went wrong."
            };
            (format!("Skill `{skill_name}` failed: {e}\n{hint}"), true)
        }
    };

    // recording result of skill execution in the parent message context
    let for_model = if failed {
        skill_response.clone()
    } else {
        format!("Skill `{skill_name}` response:\n{skill_response}")
    };
    messages
        .lock()
        .await
        .push_content(Some(&task.tool_call_id), Content::text(for_model));

    Ok(SkillOutcome {
        text: skill_response,
        failed,
        direct,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(finalize: Option<&str>) -> UseSkill {
        UseSkill {
            tool_call_id: String::new(),
            skill: "s".into(),
            query: "q".into(),
            finalize: finalize.map(str::to_owned),
        }
    }

    #[test]
    fn direct_is_the_default() {
        assert!(action(None).is_direct());
        assert!(action(Some("direct")).is_direct());
        assert!(action(Some("whatever")).is_direct());
        assert!(!action(Some(" LLM ")).is_direct());
    }
}
