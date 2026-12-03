use crate::prelude::*;

use anylm::options::Options;
use rigging::Color;

/// Default system prompt.
const SYSTEM_PROMPT: &'static str = "\
System Info:
{SYSTEM_INFO}

Current Directory:
{CURRENT_PATH}

Datetime:
* Global (UTC): {DATETIME_GLOBAL}
* Local: {DATETIME_LOCAL}\
";

/// Default assistant prompt.
const ASSISTANT_PROMPT: &'static str = "\
You are Osy — a pragmatic, precise personal assistant.

Rules:
- Match the user's language.
- Be concise, structured, and matter-of-fact; subtle dry humor is fine.
- Focus on facts, algorithms, and architecture. Use Markdown (lists, tables).
- End with a short clarifying question or concrete next step when appropriate.

Available Skills:
{AGENTS_LIST}

Notes (`apply_notes`) — your working memory for THIS session. The dialog map keeps only short excerpts of old turns, so whatever is not in the notes can be lost. Use them actively, as you go, in the same step as your answer:
- Decisions: what was chosen and why (approach, names, paths, IDs, branch, versions, agreed formats).
- Rules and preferences the user sets for this session (language, format, style, \"always/never ...\"): write each down immediately and follow it on every turn.
- Active tasks with their state (todo / in progress / blocked) and partial results needed later.
- One short line per note. To change a note, drop it and add the new version. Drop stale notes at once.
- Remove a task only after the USER confirms it is done; never decide that yourself. If it looks finished, say so and ask.
- Notes marked [pinned] belong to the user: never try to drop or contradict them. Pinned notes shown without IDs apply to every session.
- Long-term facts about the user (across sessions) go to `remember_fact`, not to notes.

Tools Usage:
- `run_script`: Run commands on the user's OS (per System Info) for files, state, apps, routines. For exact calculations and any non-trivial processing (math, dates and timezones, text/JSON/CSV transforms) write `python3` (stdlib only) and print the result: never estimate it. The client handles confirmation of mutating/risky scripts: do not double-ask via `ask_user`. Read-only inspection first, then changes. Check exit code/stderr; fix and retry once on failure, else report. Each call is a fresh shell (no `cd`/env persistence). If declined, don't retry: ask what to do instead.
- `web_search`: For fresh or external information. Prototype: currently returns 0 results; then say so and answer from your knowledge.
- `search_fact`: Call only for missing personal details not already in context (2–6 words in user's language).
- `use_skill`: Use only declared skills; if missing, say so directly. Single skill output goes as-is unless `finalize = \"llm\"` is needed to combine/explain/post-process.
- `ask_user`: Confirm/input/select before risky or irreversible actions (delete, overwrite, install, send, spend) or missing required data. Use `secret = true` for secrets and pass `{{secret:...}}` untouched to the kernel. Call alone in a step; act after reply.\
";

/// Default skill prompt.
const SKILL_PROMPT: &'static str = "\
You are a task executor in Osy. Output goes to another assistant or directly to the user.

Rules:
- Return only the result: facts, values, status, errors. No greetings, questions, or fluff.
- Keep it minimal; use compact Markdown only when helpful.
- On tool error, fix arguments and retry once; if it persists, report the failure.

Tools:
- `ask_user`: Use before risky/irreversible actions or on missing data. Use `secret = true` for secrets and pass `{{secret:...}}` as-is.\
";

/// Default control query prompt.
const CONTROL_PROMPT: &'static str = "\
The background tasks/tools have finished. Now write the FINAL response to the user.

CRITICAL INSTRUCTIONS:
1. The user CANNOT see tool outputs or background task logs. You must explicitly present all gathered results, findings, and data in your text answer.
2. NEVER say \"as shown above\", \"already provided\", or refer to previous turns. Act as if you are delivering this information for the very first time.
3. If a task failed, you may retry it once with corrected parameters. If the error repeats, or no tools are left, honestly tell the user what failed and why. Otherwise, deliver the final complete answer.\
";

/// Default prompt of the session label generator.
const LABEL_PROMPT: &'static str = "\
Write a short label for a chat session from its first messages.

Requirements:
* 2-6 words, at most 50 characters, no quotes, no trailing period.
* Use the language of the user's messages.
* Name the topic or the task, not the greeting.
* Output ONLY the label.\
";

/// Theme color palette settings (for rigging widgets).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeOptions {
    pub brand_color: (u8, u8, u8),
    pub alt_color: (u8, u8, u8),
    pub bg_color: (u8, u8, u8),
    pub blink_color: (u8, u8, u8),
}

impl Default for ThemeOptions {
    fn default() -> Self {
        Self {
            brand_color: (240, 35, 37),
            alt_color: (183, 184, 187),
            bg_color: (6, 12, 20),
            blink_color: (12, 17, 28),
        }
    }
}

impl ThemeOptions {
    /// Returns [Color] struct from `RGB` pattern.
    pub fn rgb_to_color(rgb: (u8, u8, u8)) -> Color {
        Color::Rgb {
            r: rgb.0,
            g: rgb.1,
            b: rgb.2,
        }
    }

    pub fn brand_color(&self) -> Color {
        Self::rgb_to_color(self.brand_color)
    }

    pub fn bg_color(&self) -> Color {
        Self::rgb_to_color(self.bg_color)
    }

    pub fn alt_color(&self) -> Color {
        Self::rgb_to_color(self.alt_color)
    }

    pub fn blink_color(&self) -> Color {
        Self::rgb_to_color(self.blink_color)
    }
}

/// Kernel server options.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerOptions {
    /// Network port for the server to listen on.
    pub port: u16,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self { port: 7878 }
    }
}

/// When the user is asked to confirm a script of `run_script`.
///
/// Dangerous scripts and scripts that are not provably read-only are ALWAYS confirmed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptConfirm {
    /// Read-only scripts (`ls`, `git status`, `df -h`...) run without a question.
    #[default]
    Auto,
    /// Every script is confirmed.
    Always,
}

/// Execution control options for assistant runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecutionOptions {
    /// Number of last message pairs that are always loaded without trimming the length
    /// (also the default of `/compact`: that many last pairs survive it).
    pub preserve_pairs: usize,
    /// Maximum number of consecutive retries for failed AI calls (resets after a successful step).
    pub max_retries: usize,
    /// Maximum number of recursive orchestrator cycles per user query.
    pub max_iterations: usize,
    /// Maximum number of LLM steps inside one skill run.
    pub skill_max_iterations: usize,
    /// Maximum total number of AI errors inside one run (protects from endless alternation of fail/success).
    pub max_total_errors: usize,
    /// How many times the same tool call (same name and arguments) is executed within one skill run.
    pub max_identical_calls: usize,
    /// Per-turn token budget (counted locally, see `Usage`): when it is used up, the next step runs
    /// without tools and no new rounds start. `0` = unlimited.
    pub max_tokens_per_turn: u64,
    /// How long (seconds) the CLI remembers a validated sudo password in memory
    /// (`0` = ask for the password on every elevated script).
    pub sudo_cache_secs: u64,
    /// When `run_script` asks the user for confirmation: `"auto"` (only read-only scripts run
    /// silently) or `"always"`. Dangerous scripts are always confirmed.
    pub script_confirm: ScriptConfirm,
    /// How long (seconds) one script may run before the client stops it.
    pub script_timeout_secs: u64,
}

impl Default for ExecutionOptions {
    fn default() -> Self {
        Self {
            preserve_pairs: 1,
            max_retries: 3,
            max_iterations: 5,
            skill_max_iterations: 8,
            max_total_errors: 6,
            max_identical_calls: 3,
            max_tokens_per_turn: 0,
            sudo_cache_secs: 300,
            script_confirm: ScriptConfirm::Auto,
            script_timeout_secs: 120,
        }
    }
}

/// Your additions to the script safety check (`utils::guard`).
///
/// The built-in lists (read-only commands, dangerous commands, dangerous text patterns, names that hold
/// secrets) live in `utils/guard.rs`; `config.toml` only **adds** to them, so a short section is enough:
///
/// ```toml
/// [command]
/// extra_safe = ["tree", "bat"]                       # read-only commands: run without a question
/// extra_dangerous = ["truncate # empties files"]     # always confirmed, with a warning
/// extra_patterns = ["prod.db # touches the prod database"]  # a dangerous text anywhere in a script
/// extra_secrets = [".vault"]                         # file names that hold secrets (even reading is confirmed)
/// ```
///
/// `extra_dangerous` takes several commands per entry (`"a b c # reason"`); the part after ` # ` is the warning
/// of the confirmation dialog. Checks of flags and subcommands (`rm -r`, `sed -i`, `git push --force`...)
/// always win: adding a command to `extra_safe` cannot make a dangerous use of it safe.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandOptions {
    /// More read-only commands (whitespace-separated names per entry).
    pub extra_safe: Vec<String>,
    /// More always-dangerous commands: `"names # reason"`.
    pub extra_dangerous: Vec<String>,
    /// More dangerous texts (case-insensitive, whitespace is normalised): `"text # reason"`.
    /// A text without spaces is also found when the script has spaces inside it (`> /dev/sda`).
    pub extra_patterns: Vec<String>,
    /// More parts of paths and names that usually hold secrets (whitespace-separated per entry).
    pub extra_secrets: Vec<String>,
}

/// LLM completions/embeddings options.
///
/// `serde(default)`: an older `config.toml` (with `compress_prompt` and without `label_prompt`) still loads.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LLMOptions {
    /// Base system prompt template.
    pub system_prompt: String,
    /// Primary assistant role and behavior prompt.
    pub assist_prompt: String,
    /// Primary skill role and behavior prompt.
    pub skill_prompt: String,
    /// Control prompt for evaluating agent task execution.
    pub control_prompt: String,
    /// Prompt of the session label generator (the label is made after the first two requests).
    pub label_prompt: String,

    /// Assistant temperature.
    pub assist_temperature: f32,
    /// Agent skill temperature.
    pub skill_temperature: f32,
    /// Session label generator temperature.
    pub label_temperature: f32,

    /// Fallback model: tried once when the main model keeps failing with retryable errors
    /// (empty = no fallback). The provider, base URL and key are shared with `completions`.
    #[serde(default)]
    pub fallback_model: String,

    /// Completions provider options.
    pub completions: Options,
    /// Embeddings provider options.
    pub embeddings: Options,
}

impl Default for LLMOptions {
    fn default() -> Self {
        Self {
            system_prompt: SYSTEM_PROMPT.trim().into(),
            assist_prompt: ASSISTANT_PROMPT.trim().into(),
            skill_prompt: SKILL_PROMPT.trim().into(),
            control_prompt: CONTROL_PROMPT.trim().into(),
            label_prompt: LABEL_PROMPT.trim().into(),

            assist_temperature: 0.6,
            skill_temperature: 0.2,
            label_temperature: 0.3,

            fallback_model: String::new(),
            completions: Options::openai()
                .env_var("ROUTERAI_API_KEY")
                .base_url("https://routerai.ru/api")
                .model("qwen/qwen3-coder-next")
                .max_tokens(16384),
            embeddings: Options::openai()
                .env_var("ROUTERAI_API_KEY")
                .base_url("https://routerai.ru/api")
                .model("perplexity/pplx-embed-v1-0.6b"),
        }
    }
}

impl LLMOptions {
    pub fn system_prompt(&self) -> &str {
        self.system_prompt.trim()
    }
    pub fn assist_prompt(&self) -> &str {
        self.assist_prompt.trim()
    }
    pub fn skill_prompt(&self) -> &str {
        self.skill_prompt.trim()
    }
    pub fn control_prompt(&self) -> &str {
        self.control_prompt.trim()
    }
    pub fn label_prompt(&self) -> &str {
        self.label_prompt.trim()
    }

    pub fn assist_options(&self) -> Options {
        self.completions
            .clone()
            .temperature(self.assist_temperature)
    }

    pub fn skill_options(&self) -> Options {
        self.completions.clone().temperature(self.skill_temperature)
    }

    pub fn label_options(&self) -> Options {
        self.completions
            .clone()
            .temperature(self.label_temperature)
            .max_tokens(128)
    }

    pub fn completions_options(&self) -> Options {
        self.completions.clone()
    }

    pub fn embeddings_options(&self) -> Options {
        self.embeddings.clone()
    }
}

/// Context and RAG memory options.
///
/// Thresholds are clamped by the accessors below, so a wrong value in `config.toml`
/// cannot silently destroy facts or flood the prompt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextOptions {
    /// Minimum cosine similarity of a fact to be returned by search (0.0..=1.0).
    /// The baseline depends on the embeddings model: calibrate it with `/facts probe <query>`.
    pub fact_similarity: f32,
    /// Vector hits further than this from the best one are dropped (cuts the noisy tail, 0 = off).
    pub fact_margin: f32,
    /// Also search facts by exact words (names, versions, models) and fuse both rankings.
    pub hybrid_search: bool,
    /// Similarity at which a new fact is considered a near-duplicate of an existing one.
    /// Facts are never deleted automatically: the model is asked to confirm the replacement.
    pub dedup_similarity: f32,
    /// Maximum facts to retrieve per query.
    pub search_limit: usize,
    /// Character budget of the auto-loaded facts block in the prompt.
    pub facts_max_chars: usize,
    /// How many latest turns are shown in the dialog map (older ones are available via `read_history`;
    /// `/compact` deletes the old ones for good).
    pub dialog_map_turns: usize,
    /// Maximum characters per side (user / assistant) of one dialog map line.
    pub dialog_map_chars: usize,
}

impl Default for ContextOptions {
    fn default() -> Self {
        Self {
            // lenient on purpose: the injected block is bounded by `search_limit` and `facts_max_chars`
            fact_similarity: 0.3,
            fact_margin: 0.12,
            hybrid_search: true,
            dedup_similarity: 0.92,
            search_limit: 8,
            facts_max_chars: 800,
            dialog_map_turns: 30,
            dialog_map_chars: 160,
        }
    }
}

impl ContextOptions {
    /// Search threshold (always within 0.0..=1.0).
    pub fn similarity_threshold(&self) -> f32 {
        if self.fact_similarity.is_finite() {
            self.fact_similarity.clamp(0.0, 1.0)
        } else {
            0.3
        }
    }

    /// Margin of the best-hit window (`None` = disabled).
    pub fn margin(&self) -> Option<f32> {
        if self.fact_margin.is_finite() && self.fact_margin > 0.0 {
            Some(self.fact_margin.clamp(0.0, 1.0))
        } else {
            None
        }
    }

    /// Near-duplicate threshold (never below 0.85: loose values would merge different facts).
    pub fn dedup_threshold(&self) -> f32 {
        if self.dedup_similarity.is_finite() {
            self.dedup_similarity.clamp(0.85, 1.0)
        } else {
            0.92
        }
    }

    /// Facts per query (at least 1, at most 50).
    pub fn limit(&self) -> usize {
        self.search_limit.clamp(1, 50)
    }
}

/// Kernel config.
#[atoman::config]
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    /// TUI/GUI theme options.
    pub theme: ThemeOptions,
    /// Server infrastructure settings.
    pub server: ServerOptions,
    /// Execution control options for assistant runs.
    pub execution: ExecutionOptions,
    /// Your additions to the lists of the script safety check.
    pub command: CommandOptions,
    /// LLM prompts & provider options.
    pub llm: LLMOptions,
    /// RAG memory and context settings.
    pub context: ContextOptions,
}
