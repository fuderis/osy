//! `js_eval`: exact calculations in a sandboxed JavaScript engine (no OS, files or network).

use super::{Access, Action, Ctx, Reply};
use crate::{prelude::*, runtime::Runtime, utils};

use anylm::Schema;

/// JavaScript evaluation data.
#[derive(Deserialize, Schema)]
pub struct JsEval {
    /// Plain JS code. No TS types, no markdown, no console.log. (The last line/expression is returned as the result).
    pub code: String,
}

impl Action for JsEval {
    const NAME: &'static str = "js_eval";
    const DESCRIPTION: &'static str = "Executes JS code for exact calculations (math, date/time formatting, timezone conversions, string/array transforms) \
         instead of estimating results. Sandboxed: no files, network or OS (use run_script for those). \
         Returns the evaluated value of the last expression.";
    const ACCESS: Access = Access::Everywhere;
    const GATED: bool = true;
}

impl JsEval {
    /// Evaluates the code. An error is a result: the model fixes the code.
    pub async fn run(self, ctx: &Ctx<'_>) -> Reply {
        let preview = utils::preview(&self.code, 80);
        info!("Executing JavaScript: {preview}");
        ctx.status(format!("Executing JavaScript: {preview}")).await;

        // the engine is synchronous: keep it off the async executor threads
        let code = self.code;
        let result = tokio::task::spawn_blocking(move || Runtime::new().eval(&code)).await;

        match result {
            Ok(Ok(value)) => Reply::new(format!("JS Result:\n{value}")),
            Ok(Err(e)) => {
                warn!("JavaScript failed, returning the error to the model: {e}");
                ctx.status(format!("JavaScript error: {e}")).await;
                Reply::new(format!(
                    "JS Error: {e}\nFix the code and call js_eval again, or answer without it."
                ))
            }
            Err(e) => Reply::new(format!("JS Error: the evaluator crashed: {e}")),
        }
    }
}
