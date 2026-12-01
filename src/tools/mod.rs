//! Built-in tools: the model's own capabilities (memory, notes, questions, scripts, calculations).
//!
//! Not to be confused with *skills*: those are external agents (`osy-*` binaries) reached over IPC.
//!
//! # Adding a tool
//!
//! 1. Create `builtin/<tool_name>.rs`: an argument struct (`Deserialize + Schema`), an [`Action`]
//!    impl (name, description, access) and `async fn run(self, &Ctx) -> Reply`.
//! 2. Add the type to the `builtin!` list below.
//!
//! Parsing, the schema, scopes, dispatch and the "unknown tool" hint are generated from that list.

pub mod apply_notes;
pub use apply_notes::ApplyNotes;

pub mod ask_user;
pub use ask_user::AskUser;

pub mod facts;
pub use facts::{RememberFact, SearchFact};

pub mod js_eval;
pub use js_eval::JsEval;

pub mod read_history;
pub use read_history::ReadHistory;

pub mod run_script;
pub use run_script::RunScript;

pub mod use_skill;
pub use use_skill::{SkillOutcome, UseSkill, handle_skill};

use crate::{prelude::*, user::Session, utils::secrets};

use anylm::{Tool, api::ToolCall};
use osy_share::Event;

/// How long the user has to answer a dialog (a question, a retry offer, an agent's dialog).
pub const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

/// Who may call a tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// Only the main orchestrator.
    Main,
    /// The orchestrator and every skill.
    Everywhere,
    /// The orchestrator and skills declared with `#[skill(facts = true)]`.
    WithFacts,
}

impl Access {
    /// May a skill (`facts`: it is declared with `facts = true`) call such a tool?
    pub fn in_skill(self, facts: bool) -> bool {
        match self {
            Access::Main => false,
            Access::Everywhere => true,
            Access::WithFacts => facts,
        }
    }
}

/// Static description of a built-in tool.
pub trait Action {
    /// Tool name as the model sees it.
    const NAME: &'static str;
    /// Description for the model.
    const DESCRIPTION: &'static str;
    /// Who may call it.
    const ACCESS: Access;
    /// Must not run in the same step as `ask_user`: the user's answer may change or cancel it.
    const GATED: bool = false;
}

/// Everything a tool needs to run.
pub struct Ctx<'a> {
    pub sid: SessionId,
    pub tx: &'a Sender<Bytes>,
    /// The session (`None` inside skills: they are isolated and have no session tools).
    pub session: Option<&'a Arc<Mutex<Session>>>,
}

impl Ctx<'_> {
    /// Shows a status line to the user.
    pub async fn status(&self, text: impl Into<String>) {
        self.tx.send(Event::Thinking(text.into()).into()).await.ok();
    }
}

/// Result of a tool for the model.
pub struct Reply {
    /// Text for the model.
    pub text: String,
    /// The model has nothing more to do with it (it may answer the user right away).
    pub silent: bool,
}

impl Reply {
    /// The model has to react to this result.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            silent: false,
        }
    }

    /// The model needs no further round.
    pub fn silent(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            silent: true,
        }
    }
}

macro_rules! builtin {
    ($($tool:ident),* $(,)?) => {
        /// A parsed call of a built-in tool.
        pub enum Builtin {
            $($tool($tool),)*
            /// The model called a tool that does not exist (it must be told, not ignored).
            Unknown(String),
        }

        impl Builtin {
            /// Names of all built-in tools.
            pub const NAMES: &'static [&'static str] = &[$(<$tool as Action>::NAME),*];

            /// True if `name` is a built-in tool.
            pub fn exists(name: &str) -> bool {
                Self::NAMES.contains(&name)
            }

            /// Parses the arguments of a call. An unknown name is not an error here.
            pub fn parse(call: &ToolCall) -> StdResult<Self, String> {
                let name = call.func.name.as_str();
                $(
                    if name == <$tool as Action>::NAME {
                        return call
                            .parse_args::<$tool>()
                            .map(Self::$tool)
                            .map_err(|e| format!("Failed to parse {name}: {e}"));
                    }
                )*
                Ok(Self::Unknown(name.to_owned()))
            }

            /// Who may call this tool.
            pub fn access(&self) -> Access {
                match self {
                    $(Self::$tool(_) => <$tool as Action>::ACCESS,)*
                    Self::Unknown(_) => Access::Main,
                }
            }

            /// True if the tool must wait for the answer to an `ask_user` of the same step.
            pub fn gated(&self) -> bool {
                match self {
                    $(Self::$tool(_) => <$tool as Action>::GATED,)*
                    Self::Unknown(_) => false,
                }
            }

            /// Runs the tool. Never fails: errors become text for the model.
            pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
                let mut reply = match self {
                    $(Self::$tool(action) => action.run(ctx).await,)*
                    Self::Unknown(name) => Reply::new(format!(
                        "Unknown tool `{name}`. Available tools: {}, {}.",
                        UseSkill::NAME,
                        Self::NAMES.join(", ")
                    )),
                };
                // a tool could have echoed a secret: the model must never see it
                reply.text = secrets::mask(&reply.text);
                reply
            }
        }

        /// Schemas of all built-in tools with their scopes (`use_skill` is added by [`schemas`]).
        fn tool_schemas() -> Vec<(Access, Tool)> {
            vec![$((
                <$tool as Action>::ACCESS,
                Tool::typed::<$tool>(<$tool as Action>::NAME, <$tool as Action>::DESCRIPTION),
            ),)*]
        }
    };
}

builtin! {
    ReadHistory,
    JsEval,
    RememberFact,
    SearchFact,
    ApplyNotes,
    AskUser,
    RunScript,
}

/// Schemas of all tools of the orchestrator (built-ins and `use_skill`) with their scopes.
pub fn schemas() -> Vec<(Access, Tool)> {
    let mut all = tool_schemas();
    all.push((
        UseSkill::ACCESS,
        Tool::typed::<UseSkill>(UseSkill::NAME, UseSkill::DESCRIPTION),
    ));
    all
}
