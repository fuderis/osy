pub mod test;

use crate::prelude::*;

use anylm::Tool;
use osy_skill::Skill;

/// System agent skills.
///
/// * The doc comment of a variant is the skill description that the orchestrator sees.
/// * `#[skill(prompt = "...")]` adds instructions for the skill's own LLM (its domain rules).
///   `#[skill(facts = true)]` would also give it the long-term memory tools.
/// * `#[tool(name = "x", ...)]` needs the module `test` (the snake_case variant name) with
///   `XAction` (a `Deserialize + Schema` struct) and `handle_x(tx, ToolQuery<XAction>)`.
#[derive(Skill, Clone, Copy, Debug, Display, Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
#[display(rename_all = "snake_case")]
pub enum SkillKind {
    /// Demo skill: greetings, progress, confirmations and the working directory.
    #[skill(
        prompt = "Call exactly one tool per request and report its result in one short sentence."
    )]
    #[tool(name = "hello", description = "Prints hello.")]
    #[tool(name = "progress", description = "Shows a progress status while working.")]
    #[tool(
        name = "confirm_demo",
        description = "Asks the user for confirmation, then prints a text on the user's machine."
    )]
    #[tool(
        name = "where",
        description = "Returns the directory where the user started the CLI (optionally lists it)."
    )]
    Test,
}
