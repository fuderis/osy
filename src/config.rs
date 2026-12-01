use crate::prelude::*;

use anylm::options::Options;
use rigging::Color;
use std::collections::BTreeMap;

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

Tools Usage:
- `js_eval`: Sandboxed pure math and date/time conversion only (no OS, network, files, user context).
- `search_fact`: Call only for missing personal details not already in context (2–6 words in user's language).
- `use_skill`: Use only declared skills; if missing, say so directly. Single skill output goes as-is unless `finalize = \"llm\"` is needed to combine/explain/post-process.
- `apply_notes`: Session scratchpad shown each turn. Store clarifications or key decisions (one line per note); drop stale notes; don't duplicate facts/rules.
- `ask_user`: Confirm/input/select before risky or irreversible actions (delete, overwrite, install, send, spend) or missing required data. Use `secret = true` for secrets and pass `{{secret:...}}` untouched to the kernel. Call alone in a step; act after reply.
- `run_script`: Run shell commands on the user's OS (per System Info) for files, state, apps, routines. Client handles confirmation on mutating/risky scripts—do not double-ask via `ask_user`. Read-only inspection first, then changes. Check exit code/stderr; fix and retry once on failure, else report. Each call is a fresh shell (no `cd`/env persistence). If declined, don't retry—ask what to do instead.\
";

/// Default skill prompt.
const SKILL_PROMPT: &'static str = "\
You are a task executor in Osy. Output goes to another assistant or directly to the user.

Rules:
- Return only the result: facts, values, status, errors. No greetings, questions, or fluff.
- Keep it minimal; use compact Markdown only when helpful.
- On tool error, fix arguments and retry once; if it persists, report the failure.

Tools:
- `js_eval`: Sandboxed math and date/time conversion only.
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

/// Default compression prompt.
const COMPRESSION_PROMPT: &'static str = "\
Summarize the dialogue history into a clear, structured summary.

Requirements:
* Preserve essential decisions, facts, user constraints, and active task states.
* Output ONLY the summary formatted as a numbered list.
* Omit meta-commentary, introductory text, or explanations about compression.\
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
    /// Number of last message pairs that are always loaded without trimming the length.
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

/// A text marker that makes a script dangerous.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Marker {
    /// Text to look for (case-insensitive).
    pub pattern: String,
    /// Shown in the warning of the confirmation dialog.
    pub reason: String,
}

/// Command lists of the script safety check (`utils::guard`).
///
/// Built-in checks of flags and subcommands (`rm -r`, `sed -i`, `git push --force`, `find -delete`...)
/// always win: adding a command to `safe` cannot make a dangerous use of it safe.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandOptions {
    /// Read-only commands: run without a question (unless `execution.script_confirm = "always"`).
    pub safe: Vec<String>,
    /// Always dangerous commands: `name = "reason"` (lowercase names).
    pub dangerous: BTreeMap<String, String>,
    /// Dangerous markers in the whitespace-normalised lowercase text of a script.
    pub spaced_markers: Vec<Marker>,
    /// Dangerous markers in the lowercase text of a script without any whitespace.
    pub compact_markers: Vec<Marker>,
    /// Interpreters that are dangerous when data is piped into them (`curl ... | sh`).
    pub pipe_interpreters: Vec<String>,
    /// Wrappers: the wrapped command is judged, the script is at least reviewed.
    pub wrappers: Vec<String>,
    /// Parts of paths and names that usually hold secrets (even reading them is confirmed).
    pub secret_markers: Vec<String>,
}

impl Default for CommandOptions {
    fn default() -> Self {
        let mut dangerous = BTreeMap::new();
        let mut add = |names: &[&str], reason: &str| {
            for name in names {
                dangerous.insert((*name).to_owned(), reason.to_owned());
            }
        };
        add(&["sudo", "su", "doas", "pkexec"], "escalates privileges");
        add(
            &[
                "shred", "wipefs", "fdisk", "sfdisk", "parted", "gdisk", "mkswap", "dd", "format",
                "diskpart",
            ],
            "low-level disk operation",
        );
        add(
            &["shutdown", "reboot", "poweroff", "halt", "telinit"],
            "shuts down or reboots the machine",
        );

        Self {
            safe: strings(&[
                "ls",
                "dir",
                "pwd",
                "cd",
                "chdir",
                "echo",
                "printf",
                "cat",
                "head",
                "tail",
                "wc",
                "cal",
                "whoami",
                "id",
                "uname",
                "uptime",
                "df",
                "du",
                "free",
                "ps",
                "which",
                "whereis",
                "type",
                "file",
                "stat",
                "grep",
                "egrep",
                "fgrep",
                "uniq",
                "cut",
                "tr",
                "diff",
                "cmp",
                "basename",
                "dirname",
                "realpath",
                "readlink",
                "nproc",
                "lscpu",
                "lsblk",
                "lsusb",
                "lspci",
                "lsof",
                "ss",
                "sleep",
                "true",
                "false",
                "test",
                "[",
                "seq",
                "bc",
                "expr",
                "jq",
                "md5sum",
                "sha1sum",
                "sha256sum",
                "sha512sum",
                "nl",
                "tac",
                "rev",
                "column",
                "fold",
                "paste",
                "comm",
                "od",
                "xxd",
                "hexdump",
                "strings",
                "ver",
                "where",
                "systeminfo",
                "tasklist",
                "findstr",
                "vol",
                "find",
            ]),
            dangerous,
            spaced_markers: markers(&[
                (":(){", "looks like a fork bomb"),
                ("rm -rf", "removes files recursively and forcefully"),
                ("rm -fr", "removes files recursively and forcefully"),
                ("--no-preserve-root", "removes the root directory"),
                ("drop database", "drops a database"),
                ("drop table", "drops a table"),
                ("truncate table", "empties a table"),
                ("mkfs", "formats a disk"),
                ("format c:", "formats a disk"),
                ("diskpart", "partitions a disk"),
                ("del /s", "deletes files recursively"),
                ("del /q", "deletes files silently"),
                ("rd /s", "removes folders recursively"),
                ("rmdir /s", "removes folders recursively"),
                ("reg delete", "edits the registry"),
                ("chmod -r", "changes permissions recursively"),
                ("chmod 777", "opens permissions to everyone"),
                ("chown -r", "changes owners recursively"),
                ("git push --force", "force-pushes"),
                ("git push -f", "force-pushes"),
                ("git reset --hard", "discards local changes"),
                ("git clean -f", "deletes untracked files"),
            ]),
            compact_markers: markers(&[
                ("of=/dev/", "writes to a device"),
                (">/dev/sd", "writes to a disk"),
                (">/dev/hd", "writes to a disk"),
                (">/dev/nvme", "writes to a disk"),
            ]),
            pipe_interpreters: strings(&[
                "sh",
                "bash",
                "zsh",
                "dash",
                "fish",
                "ksh",
                "csh",
                "tcsh",
                "eval",
                "source",
                ".",
                "exec",
                "python",
                "python3",
                "perl",
                "ruby",
                "node",
                "php",
                "powershell",
                "pwsh",
            ]),
            wrappers: strings(&[
                "xargs", "nohup", "time", "nice", "ionice", "env", "command", "timeout", "watch",
                "stdbuf", "setsid",
            ]),
            secret_markers: strings(&[
                ".ssh",
                "id_rsa",
                "id_ed25519",
                ".gnupg",
                ".aws",
                ".kube",
                "/etc/shadow",
                "/etc/sudoers",
                ".netrc",
                ".pgpass",
                ".git-credentials",
                ".npmrc",
                ".pypirc",
                ".env",
                "credential",
                "secret",
                "token",
                "wallet",
                "keychain",
                "private",
            ]),
        }
    }
}

impl CommandOptions {
    fn contains(list: &[String], name: &str) -> bool {
        list.iter().any(|s| s.eq_ignore_ascii_case(name))
    }

    /// Is the command on the read-only list?
    pub fn is_safe(&self, name: &str) -> bool {
        Self::contains(&self.safe, name)
    }

    /// Why the command is always dangerous (`None` = it is not on the list).
    pub fn danger_reason(&self, name: &str) -> Option<&str> {
        self.dangerous
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, reason)| reason.as_str())
    }

    /// Is it an interpreter that must not receive piped data?
    pub fn is_pipe_interpreter(&self, name: &str) -> bool {
        Self::contains(&self.pipe_interpreters, name)
    }

    /// Is it a wrapper (`xargs`, `nohup`...)?
    pub fn is_wrapper(&self, name: &str) -> bool {
        Self::contains(&self.wrappers, name)
    }

    /// Does the word look like a path or a name that holds secrets?
    pub fn looks_secret(&self, word: &str) -> bool {
        let word = word.to_lowercase();
        self.secret_markers
            .iter()
            .any(|m| !m.is_empty() && word.contains(&m.to_lowercase()))
    }
}

/// JavaScript runtime options.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeOptions {
    /// Maximum number of VM instructions per run.
    pub instruction_limit: Option<u64>,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            instruction_limit: Some(5_000_000), // ~20-50ms
        }
    }
}

/// LLM completions/embeddings options.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LLMOptions {
    /// Base system prompt template.
    pub system_prompt: String,
    /// Primary assistant role and behavior prompt.
    pub assist_prompt: String,
    /// Primary skill role and behavior prompt.
    pub skill_prompt: String,
    /// Control prompt for evaluating agent task execution.
    pub control_prompt: String,
    /// Prompt used for summarizing and compressing context.
    pub compress_prompt: String,

    /// Assistant temperature.
    pub assist_temperature: f32,
    /// Agent skill temperature.
    pub skill_temperature: f32,
    /// Chat compession temperature.
    pub compress_temperature: f32,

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
            compress_prompt: COMPRESSION_PROMPT.trim().into(),

            assist_temperature: 0.6,
            skill_temperature: 0.2,
            compress_temperature: 0.4,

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
    pub fn compress_prompt(&self) -> &str {
        self.compress_prompt.trim()
    }

    pub fn assist_options(&self) -> Options {
        self.completions
            .clone()
            .temperature(self.assist_temperature)
    }

    pub fn skill_options(&self) -> Options {
        self.completions.clone().temperature(self.skill_temperature)
    }

    pub fn compress_options(&self) -> Options {
        self.completions
            .clone()
            .temperature(self.compress_temperature)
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
    /// How many latest turns are shown in the dialog map (older ones are available via `read_history`).
    pub dialog_map_turns: usize,
    /// Maximum characters per side (user / assistant) of one dialog map line.
    pub dialog_map_chars: usize,
    /// Fold turns that left the dialog map into a rolling summary (a background LLM call with
    /// `llm.compress_prompt`) once this many new turns have dropped out. `0` = off.
    pub summary_every_turns: usize,
    /// Character limit of the rolling summary.
    pub summary_max_chars: usize,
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
            summary_every_turns: 10,
            summary_max_chars: 1200,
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
    /// Command lists of the script safety check.
    pub command: CommandOptions,
    /// JavaScript runtime options.
    pub runtime: RuntimeOptions,
    /// LLM prompts & provider options.
    pub llm: LLMOptions,
    /// RAG memory and context settings.
    pub context: ContextOptions,
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn markers(items: &[(&str, &str)]) -> Vec<Marker> {
    items
        .iter()
        .map(|(pattern, reason)| Marker {
            pattern: (*pattern).to_owned(),
            reason: (*reason).to_owned(),
        })
        .collect()
}
