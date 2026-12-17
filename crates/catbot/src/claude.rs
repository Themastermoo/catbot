//! The Claude driver: runs the `claude` CLI for one turn and turns its stream into [`Event`]s.
//!
//! One process per turn. The conversation continues across turns through Claude's own
//! session id (`--session-id` on the first turn, `--resume` after), so nothing has to stay
//! running between messages.
//!
//! The CLI speaks JSON Lines: we write the person's message to its stdin and read events from
//! stdout until the `result` line. Stdin stays open while the turn runs, so the person can steer
//! it (stage 29.14): another user line, which the CLI takes in at its next step, or runs straight
//! after as its next native turn (OpenMausBot's finding, CLI 2.1.282). Stdin closes at each
//! `result`: the CLI still reads what was already written, and exits once it has answered it.

use std::{path::{Path, PathBuf}, process::Stdio};

use serde::Serialize;
use serde_json::{Value, json};
use crate::approval::{Answerer, Broker, Decision};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};

/// How much the agent may do without asking. With no approval channel yet, anything that
/// would need a "yes" is refused, so `Default` is the safe setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PermissionMode {
    /// Ask for anything risky (refused for now, since nothing can answer yet).
    Default,
    /// Edit files in the working folder without asking.
    AcceptEdits,
    /// Claude decides what is low-risk enough to run.
    Auto,
    /// Plan only, change nothing.
    Plan,
    /// Run everything without asking. Never on your own computer.
    BypassPermissions,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
        }
    }
}

/// Which conversation a turn belongs to.
#[derive(Debug, Clone)]
pub enum Session {
    /// Start a conversation under this id (a UUID we choose, so we know it before Claude answers).
    New(String),
    /// Continue a conversation Claude already has.
    Resume(String),
}

/// Everything one turn needs.
#[derive(Debug, Clone)]
pub struct Turn {
    pub prompt: String,
    pub session: Session,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub cwd: PathBuf,
    /// Added to Claude Code's own system prompt: the bot's personality and instructions.
    pub system_prompt: Option<String>,
    /// The program to run and any leading arguments: normally just `["claude"]`.
    pub cli: Vec<String>,
    /// Keep the machine's own Claude settings, CLAUDE.md and MCP servers out of the bot.
    pub isolated: bool,
    /// The program that runs `catbot` (normally this very binary). When given, anything that
    /// needs a yes becomes an [`Event::ApprovalRequested`]; without it, such steps are refused.
    pub approval_helper: Option<Vec<String>>,
    /// More folders the bot may use besides `cwd` (the Codex vault). Writes there still ask.
    pub extra_dirs: Vec<PathBuf>,
    /// Folders the bot may read but never change (Moo, 2026-12-16): added like `extra_dirs`, with
    /// a deny rule for editing that holds at every approval level, bypass too.
    pub read_only_dirs: Vec<PathBuf>,
    /// Catbot's own tools for this turn, served through the approval helper (`catbot_tools.rs`).
    pub catbot_tools: Option<crate::catbot_tools::Access>,
    /// How hard to think (`--effort`): None leaves it to Claude Code and the model.
    pub effort: Option<String>,
}

/// What a turn reports while it runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The CLI is up: which conversation, which model.
    Started { session_id: String, model: Option<String> },
    /// A piece of the reply, as it is written.
    TextDelta { text: String },
    /// A piece of the model's visible reasoning.
    ThinkingDelta { text: String },
    /// A finished block of reply text (the complete copy of what the deltas spelled out).
    Text { text: String },
    /// A tool call began.
    ToolStarted { id: String, name: String, input: Value },
    /// A tool call ended.
    ToolFinished { id: String, ok: bool, output: String },
    /// The bot wants to do something that needs a yes. Answer with [`Running::answer`];
    /// the bot waits until then.
    ApprovalRequested { id: String, tool: String, input: Value },
    /// Something went wrong that the person should see (signed out, usage limit, API error).
    Error { message: String },
    /// Something the person should know that doesn't stop the turn (stage 32.7: Catbot's tools
    /// didn't start, so the bot goes on without them).
    Notice { text: String },
    /// How full the model's context was on its latest call, in tokens, and how much it holds,
    /// as far as the AI says (stage 34.5): for `/context`.
    Context { tokens: Option<u64>, window: Option<u64> },
    /// The chat's earlier messages, up to and including stored message `through`, were
    /// summarised to fit a local model's memory (stage 37.10): from now on the summary stands in
    /// for them.
    Compacted { summary: String, through: i64 },
    /// The turn is over.
    Finished(Outcome),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Outcome {
    pub ok: bool,
    pub session_id: Option<String>,
    pub result: Option<String>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
    pub stop_reason: Option<String>,
    /// Tool calls refused because they needed approval.
    pub permission_denials: Vec<Value>,
    /// What the turn used, if the AI said (or Catbot could guess).
    pub tokens: Option<Tokens>,
}

/// Tokens a turn used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Tokens {
    /// Sent to the model, not counting what it re-read from its cache.
    pub input: u64,
    pub output: u64,
    /// Re-read from the provider's cache (cheap, and not new work).
    pub cache_read: u64,
    /// Written to the provider's cache.
    pub cache_write: u64,
    /// Guessed by Catbot from the text (about four characters a token): the AI didn't say.
    pub estimated: bool,
}

impl Tokens {
    /// New tokens: what limits count (cache re-reads are left out).
    pub fn new_tokens(&self) -> u64 {
        self.input + self.output + self.cache_write
    }

    pub fn add(&mut self, other: Tokens) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.estimated |= other.estimated;
    }

    /// A guess from text: about four characters a token.
    pub fn guess(sent: usize, written: usize) -> Tokens {
        Tokens { input: sent.div_ceil(4) as u64, output: written.div_ceil(4) as u64, estimated: true, ..Tokens::default() }
    }
}

/// The command line for a turn, after the program name.
pub fn args(turn: &Turn) -> Vec<String> {
    args_with(turn, None)
}

/// The arguments, with the system prompt in `prompt_file` instead of on the command line when
/// it's given (a long prompt, which a command line can't hold: stage 37.9).
fn args_with(turn: &Turn, prompt_file: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose", // stream-json output requires it
        "--include-partial-messages",
        "--permission-mode",
        turn.permission_mode.as_str(),
    ]
    .map(String::from)
    .to_vec();
    if turn.isolated {
        // Without these a bot inherits this machine's MCP servers, plugins, hooks and CLAUDE.md.
        args.extend(["--strict-mcp-config", "--setting-sources", "project"].map(String::from));
    }
    if let Some(model) = &turn.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = &turn.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    for dir in &turn.extra_dirs {
        args.extend(["--add-dir".into(), dir.to_string_lossy().into_owned()]);
    }
    for dir in &turn.read_only_dirs {
        args.extend(["--add-dir".into(), dir.to_string_lossy().into_owned()]);
    }
    for rule in read_only_rules(&turn.read_only_dirs) {
        args.extend(["--disallowedTools".into(), rule]);
    }
    match (prompt_file, &turn.system_prompt) {
        (Some(file), Some(_)) => args.extend(["--append-system-prompt-file".into(), file.to_string_lossy().into_owned()]),
        (None, Some(system)) => args.extend(["--append-system-prompt".into(), system.clone()]),
        (_, None) => {}
    }
    match &turn.session {
        Session::New(id) => args.extend(["--session-id".into(), id.clone()]),
        Session::Resume(id) => args.extend(["--resume".into(), id.clone()]),
    }
    args
}

/// Claude Code's deny rules for read-only folders: `Edit(//path/**)` covers every tool that edits
/// files (Write and Edit rules on their own aren't checked against paths). A folder reached by a
/// link gets a rule for where it leads too.
pub fn read_only_rules(dirs: &[PathBuf]) -> Vec<String> {
    let mut rules = Vec::new();
    for dir in dirs {
        let real = dir.canonicalize().ok();
        for path in std::iter::once(dir.clone()).chain(real.filter(|r| r != dir)) {
            let path = path.to_string_lossy().trim_end_matches('/').to_string();
            let rule = format!("Edit(/{path}/**)");
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
    }
    rules
}

/// The one stdin line that carries the person's message.
pub fn user_message(prompt: &str) -> String {
    json!({ "type": "user", "message": { "role": "user", "content": prompt } }).to_string()
}

/// The note for tool servers that didn't start: Catbot's own (pages, connected apps, approvals),
/// or another by name.
pub fn tools_missing(names: &[String]) -> String {
    let theirs: Vec<&str> = names.iter().map(String::as_str).filter(|n| *n != crate::approval::SERVER_NAME).collect();
    let ours = theirs.len() < names.len();
    match (ours, theirs.as_slice()) {
        (true, []) => "Catbot's tools didn't start for this turn, so it goes on without them: no pages, connected apps or asking you first (a step that needs a yes is refused).".into(),
        (true, others) => format!("Catbot's tools and {} didn't start for this turn, so it goes on without them.", others.join(", ")),
        (false, others) => format!("{} didn't start for this turn, so it goes on without {}.", others.join(", "), if others.len() == 1 { "it" } else { "them" }),
    }
}

/// Turns one stdout line into the events it carries (often none: the CLI also reports
/// housekeeping we don't need).
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(o) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let s = |v: &Value| v.as_str().map(str::to_string);
    match o["type"].as_str() {
        Some("system") if o["subtype"] == "init" => {
            let mut events = vec![Event::Started { session_id: s(&o["session_id"]).unwrap_or_default(), model: s(&o["model"]) }];
            // A server that didn't start: Claude Code goes on without it, and the chat is told
            // which (stage 32.7).
            let failed: Vec<String> = o["mcp_servers"]
                .as_array()
                .map(|all| all.iter().filter(|m| m["status"] == "failed").filter_map(|m| s(&m["name"])).collect())
                .unwrap_or_default();
            if !failed.is_empty() {
                events.push(Event::Notice { text: tools_missing(&failed) });
            }
            events
        }
        Some("stream_event") => {
            // A subagent's narration would interleave with the main reply.
            if !o["parent_tool_use_id"].is_null() {
                return Vec::new();
            }
            let ev = &o["event"];
            if ev["type"] != "content_block_delta" {
                return Vec::new();
            }
            let d = &ev["delta"];
            match d["type"].as_str() {
                Some("text_delta") => s(&d["text"]).filter(|t| !t.is_empty()).map(|text| Event::TextDelta { text }),
                Some("thinking_delta") => {
                    s(&d["thinking"]).filter(|t| !t.is_empty()).map(|text| Event::ThinkingDelta { text })
                }
                _ => None,
            }
            .into_iter()
            .collect()
        }
        Some("assistant") => {
            let content = o["message"]["content"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let text: String = content.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
            // Signed out, out of usage, or an API failure: the CLI says so as an assistant message.
            if o["is_api_error_message"] == true || o["error"].is_string() {
                let message = if text.trim().is_empty() { s(&o["error"]).unwrap_or_else(|| "API error".into()) } else { text };
                return vec![Event::Error { message }];
            }
            let mut events = Vec::new();
            // What this model call was given: how full its context is (the main bot's, not a
            // subagent's).
            let usage = &o["message"]["usage"];
            if o["parent_tool_use_id"].is_null() && usage["input_tokens"].is_u64() {
                let given = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().map(|k| usage[*k].as_u64().unwrap_or(0)).sum::<u64>();
                events.push(Event::Context { tokens: Some(given), window: None });
            }
            for block in content {
                match block["type"].as_str() {
                    Some("text") => {
                        if let Some(text) = s(&block["text"]).filter(|t| !t.trim().is_empty()) {
                            events.push(Event::Text { text });
                        }
                    }
                    Some("tool_use") => events.push(Event::ToolStarted {
                        id: s(&block["id"]).unwrap_or_default(),
                        name: s(&block["name"]).unwrap_or_default(),
                        input: block["input"].clone(),
                    }),
                    _ => {}
                }
            }
            events
        }
        Some("user") => {
            // With --replay-user-messages the CLI echoes our own message back; it is not news.
            if o["isReplay"] == true {
                return Vec::new();
            }
            let content = o["message"]["content"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            content
                .iter()
                .filter(|b| b["type"] == "tool_result")
                .map(|b| Event::ToolFinished {
                    id: s(&b["tool_use_id"]).unwrap_or_default(),
                    ok: b["is_error"] != true,
                    output: flatten_tool_output(&b["content"]),
                })
                .collect()
        }
        Some("result") => {
            // How much the model holds, where Claude Code says (`modelUsage`, one per model used).
            let window = o["modelUsage"].as_object().and_then(|models| models.values().filter_map(|m| m["contextWindow"].as_u64()).max());
            let mut events: Vec<Event> = window.map(|w| Event::Context { tokens: None, window: Some(w) }).into_iter().collect();
            // A failed turn with no words may say why in `errors` (stage 36.20: Moo's turns failed
            // "without saying why" after a limit, 2026-12-07); else see `failed_kind`.
            if o["is_error"] == true && s(&o["result"]).is_none_or(|r| r.trim().is_empty()) {
                let errors: Vec<String> = o["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str().or_else(|| e["message"].as_str())).map(str::trim).filter(|e| !e.is_empty()).map(str::to_string).collect();
                if !errors.is_empty() {
                    events.push(Event::Error { message: errors.join("; ") });
                }
            }
            events.push(Event::Finished(Outcome {
            ok: o["is_error"] != true,
            session_id: s(&o["session_id"]),
            result: s(&o["result"]),
            cost_usd: o["total_cost_usd"].as_f64(),
            duration_ms: o["duration_ms"].as_u64(),
            stop_reason: s(&o["terminal_reason"]).or_else(|| s(&o["stop_reason"])),
            permission_denials: o["permission_denials"].as_array().cloned().unwrap_or_default(),
            tokens: o["usage"].as_object().map(|_| Tokens {
                input: o["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output: o["usage"]["output_tokens"].as_u64().unwrap_or(0),
                cache_read: o["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0),
                cache_write: o["usage"]["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                estimated: false,
            }),
            }));
            events
        }
        _ => Vec::new(),
    }
}

/// What kind of failure a result line with no words was, if it says (`subtype`): the last word
/// on a failed turn, when Claude Code wrote nothing to its error output either.
fn failed_kind(line: &str) -> Option<String> {
    let o: Value = serde_json::from_str(line).ok()?;
    match o["subtype"].as_str()? {
        "error_max_turns" => Some("Claude Code reached the most steps it takes in one turn".into()),
        "error_max_budget_usd" => Some("Claude Code reached its spending cap for the turn".into()),
        "error_during_execution" => Some("Claude Code hit an error while working, and gave no details (error_during_execution)".into()),
        other if other.starts_with("error") => Some(format!("Claude Code ended the turn with {other}, and gave no details")),
        _ => None,
    }
}

/// Truncates tool output safely at a UTF-8 character boundary for UI display.
pub(crate) fn truncate_output(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{} … [{} more bytes]", &text[..cut], text.len() - cut)
}

/// Aborts the wrapped task when dropped so background readers/watchers never leak on exit or abort.
pub(crate) struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads a child process's stderr in fixed chunks, retaining only a rolling tail capped at
/// `max_bytes` (so verbose subprocesses cannot OOM the server).
pub(crate) async fn read_stderr_tail(mut stderr: tokio::process::ChildStderr, max_bytes: usize) -> String {
    let cap = max_bytes.max(4096);
    let mut tail: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = stderr.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if n >= cap {
            tail.clear();
            tail.extend_from_slice(&chunk[n - cap..n]);
        } else {
            let overflow = (tail.len() + n).saturating_sub(cap);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            tail.extend_from_slice(&chunk[..n]);
        }
    }
    let text = String::from_utf8_lossy(&tail).trim().to_string();
    let start = text.len().saturating_sub(max_bytes);
    let start = (start..text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
    text[start..].to_string()
}

/// A tool's result as plain text, cut short: it is for showing, not for keeping.
fn flatten_tool_output(content: &Value) -> String {
    const MAX: usize = 2000;
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") => p["text"].as_str().unwrap_or("").to_string(),
                Some(other) => format!("[{other}]"),
                None => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    truncate_output(&text, MAX)
}

/// A turn in progress. Dropping it stops the CLI.
/// A way into a running turn (stage 29.14): words the person adds while the bot works. Errs
/// when the turn can't take them now (it's ending, or its AI can't be steered).
#[derive(Clone)]
pub struct Steer(std::sync::Arc<SteerFn>);

type SteerFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;
type SteerFn = dyn Fn(String) -> SteerFuture + Send + Sync;

impl Steer {
    pub fn new<F, Fut>(f: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        Steer(std::sync::Arc::new(move |text| Box::pin(f(text))))
    }

    pub async fn send(&self, text: String) -> Result<(), String> {
        (self.0)(text).await
    }
}

pub struct Running {
    pub events: mpsc::Receiver<Event>,
    /// How to steer it, for AIs that take words mid-turn.
    steer: Option<Steer>,
    child: Option<Child>,
    broker: Option<Broker>,
    /// A turn Catbot runs itself (a chat API, `api.rs`): its task and its own questions.
    task: Option<tokio::task::JoinHandle<()>>,
    answers: Option<Answerer>,
    /// The file a long system prompt was given in, kept until the turn is done with, then removed.
    _prompt_file: Option<PromptFile>,
}

/// Past this many bytes, the system prompt goes to Claude Code in a file.
const LONG_PROMPT: usize = 8_000;

/// A system prompt in a file in a folder only this user can open, removed with it.
struct PromptFile {
    dir: PathBuf,
    path: PathBuf,
}

impl PromptFile {
    fn write(text: &str) -> std::io::Result<PromptFile> {
        let dir = crate::approval::private_dir()?;
        let path = dir.join("instructions.md");
        let file = PromptFile { dir, path };
        crate::approval::write_private(&file.path, text.as_bytes())?;
        Ok(file)
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Running {
    /// A turn driven inside Catbot rather than by a program: its events, the task making them,
    /// and the answerer its approval questions wait on.
    pub fn in_process(events: mpsc::Receiver<Event>, task: tokio::task::JoinHandle<()>, answers: Answerer) -> Self {
        Self { events, steer: None, child: None, broker: None, task: Some(task), answers: Some(answers), _prompt_file: None }
    }

    /// With a way to steer it.
    pub fn with_steer(mut self, steer: Steer) -> Self {
        self.steer = Some(steer);
        self
    }

    /// How to steer the turn, if its AI can be.
    pub fn steer(&self) -> Option<Steer> {
        self.steer.clone()
    }

    /// The private folder holding this turn's approval socket, if approvals are on.
    pub fn approval_dir(&self) -> Option<&std::path::Path> {
        self.broker.as_ref().map(Broker::dir)
    }

    /// A handle for answering this turn's questions from elsewhere, if approvals are on.
    pub fn answerer(&self) -> Option<Answerer> {
        self.broker.as_ref().map(Broker::answerer).or_else(|| self.answers.clone())
    }

    /// Answers an [`Event::ApprovalRequested`]. Returns false if it was already answered.
    pub fn answer(&self, id: &str, decision: Decision) -> bool {
        match (&self.broker, &self.answers) {
            (Some(broker), _) => broker.answer(id, decision),
            (None, Some(answers)) => answers.answer(id, decision),
            (None, None) => false,
        }
    }

    /// Stops the turn now.
    pub async fn stop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill().await;
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The command that runs Claude Code, given the `--cli` program. On Windows, `claude` is found
/// the way its installers put it: `claude.exe` on the PATH or in `~\.local\bin` (the native
/// installer), else npm's `cli.js` run by `node` (a `claude.cmd` can't safely carry Catbot's
/// arguments). Elsewhere, and for any other program, it's used as given.
pub fn locate(program: &str) -> Vec<String> {
    if cfg!(windows) && program == "claude" {
        let path: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        let home = crate::store::user_home();
        let native = path.iter().map(|d| d.join("claude.exe")).chain([home.join(".local").join("bin").join("claude.exe")]).find(|p| p.is_file());
        if let Some(exe) = native {
            return vec![exe.to_string_lossy().into_owned()];
        }
        let npm = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("npm").join("node_modules").join("@anthropic-ai").join("claude-code").join("cli.js"));
        let node = path.iter().map(|d| d.join("node.exe")).find(|p| p.is_file());
        if let (Some(cli), Some(node)) = (npm.filter(|c| c.is_file()), node) {
            return vec![node.to_string_lossy().into_owned(), cli.to_string_lossy().into_owned()];
        }
    }
    // Claude Code's installer puts it in ~/.local/bin, which a desktop menu's PATH may not have
    // (stage 29.3): found there too.
    if program == "claude"
        && let Some(found) = crate::engines::find_program(program)
    {
        return vec![found.to_string_lossy().into_owned()];
    }
    vec![program.to_string()]
}

/// Whether the Claude Code program Catbot runs is on this computer.
pub fn installed(cli: &[String]) -> bool {
    cli.last().is_some_and(|p| crate::engines::find_program(p).is_some())
}

/// Starts a turn. Events arrive on [`Running::events`]; the last one is always [`Event::Finished`].
pub async fn start(turn: &Turn) -> std::io::Result<Running> {
    let (program, leading) = turn
        .cli
        .split_first()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no claude program given"))?;
    let (tx, events) = mpsc::channel(256);
    let broker = match &turn.approval_helper {
        Some(helper) => Some(Broker::start(helper, tx.downgrade(), turn.catbot_tools.as_ref())?),
        None => None,
    };
    // A long system prompt (a vault's map can run to a hundred thousand characters) goes in a
    // file of its own; a command line holds far less, on Windows least of all.
    let prompt_file = match &turn.system_prompt {
        Some(system) if system.len() > LONG_PROMPT => Some(PromptFile::write(system)?),
        _ => None,
    };
    let mut command_args = args_with(turn, prompt_file.as_ref().map(|f| f.path.as_path()));
    if let Some(broker) = &broker {
        command_args.extend(broker.args());
    }
    let mut command = Command::new(program);
    // The subscription wins over a stray key (stage 36.1): with a sign-in of its own, Claude
    // Code never sees an Anthropic key, so it can't bill by use what the plan covers.
    if crate::engines::claude_subscription() {
        command.env_remove("ANTHROPIC_API_KEY");
    }
    // A tool may wait while the person has the bot's computer (stage 36.3).
    command.env("MCP_TOOL_TIMEOUT", (crate::catbot_tools::TOOL_WAIT_SECONDS * 1000).to_string());
    // No console window flashing up for each turn on Windows.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .args(leading)
        .args(command_args)
        .current_dir(&turn.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                std::io::Error::new(err.kind(), format!("`{program}` was not found: is Claude Code installed?"))
            } else {
                err
            }
        })?;

    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut line = user_message(&turn.prompt);
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    // Kept open for steering; closed at the turn's `result` (or when the reader stops).
    let input = std::sync::Arc::new(tokio::sync::Mutex::new(Some(stdin)));
    let steer = {
        let input = input.clone();
        Steer::new(move |text: String| {
            let input = input.clone();
            async move {
                let mut held = input.lock().await;
                let stdin = held.as_mut().ok_or("the turn is ending")?;
                let mut line = user_message(&text);
                line.push('\n');
                stdin.write_all(line.as_bytes()).await.map_err(|e| format!("Claude Code stopped listening ({e})"))?;
                stdin.flush().await.map_err(|e| format!("Claude Code stopped listening ({e})"))
            }
        })
    };

    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let task = tokio::spawn(async move {
        let mut stderr_tail = AbortOnDrop(tokio::spawn(read_stderr_tail(stderr, 2000)));
        let mut lines = BufReader::new(stdout).lines();
        let mut finished = false;
        let mut said_why = false;
        while let Ok(Some(line)) = lines.next_line().await {
            for event in parse_line(&line) {
                said_why |= matches!(event, Event::Error { .. });
                if let Event::Finished(outcome) = &event {
                    finished = true;
                    // End of input: the CLI answers what it has (a steer included) and exits.
                    input.lock().await.take();
                    // Failed without a word: what it wrote to its error output, as it exits.
                    if !outcome.ok && !said_why && outcome.result.as_deref().is_none_or(|r| r.trim().is_empty()) {
                        let tail = tokio::time::timeout(std::time::Duration::from_secs(3), &mut stderr_tail.0).await.ok().and_then(|r| r.ok()).unwrap_or_default();
                        let why = Some(tail.trim().to_string()).filter(|t| !t.is_empty()).or_else(|| failed_kind(&line));
                        if let Some(message) = why {
                            said_why = true;
                            let _ = tx.send(Event::Error { message }).await;
                        }
                    }
                }
                if tx.send(event).await.is_err() {
                    return; // nobody is listening any more
                }
            }
        }
        input.lock().await.take();
        if !finished && !said_why {
            // The CLI ended without a result line: crashed, killed, or refused its arguments.
            let tail = tokio::time::timeout(std::time::Duration::from_secs(2), &mut stderr_tail.0)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let message = if tail.is_empty() { "Claude Code stopped without finishing the turn".to_string() } else { tail };
            let _ = tx.send(Event::Error { message }).await;
            let _ = tx.send(Event::Finished(Outcome { ok: false, ..Outcome::default() })).await;
        }
    });

    Ok(Running { events, steer: Some(steer), child: Some(child), broker, task: Some(task), answers: None, _prompt_file: prompt_file })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn() -> Turn {
        Turn {
            prompt: "hi".into(),
            session: Session::New("11111111-2222-4333-8444-555555555555".into()),
            model: Some("sonnet".into()),
            permission_mode: PermissionMode::Default,
            cwd: ".".into(),
            system_prompt: Some("You are Assistant.".into()),
            cli: vec!["claude".into()],
            isolated: true,
            approval_helper: None,
            extra_dirs: vec!["/home/moo/VaultCodex".into()],
            read_only_dirs: vec!["/home/moo/Generations".into()],
            catbot_tools: None,
            effort: None,
        }
    }

    #[test]
    fn command_line_matches_the_reference_driver() {
        let a = args(&turn()).join(" ");
        assert!(a.starts_with("-p --output-format stream-json --input-format stream-json --verbose"));
        assert!(a.contains("--permission-mode default"));
        assert!(a.contains("--strict-mcp-config --setting-sources project"));
        assert!(a.contains("--model sonnet"));
        assert!(!a.contains("--effort"), "no level: Claude Code's own");
        assert!(args(&Turn { effort: Some("high".into()), ..turn() }).join(" ").contains("--effort high"));
        assert!(a.contains("--add-dir /home/moo/VaultCodex"));
        // A read-only folder is added, and editing in it denied.
        assert!(a.contains("--add-dir /home/moo/Generations"));
        assert!(a.contains("--disallowedTools Edit(//home/moo/Generations/**)"), "{a}");
        assert!(a.contains("--append-system-prompt You are Assistant."));
        let filed = args_with(&turn(), Some(Path::new("/tmp/catbot-x/instructions.md"))).join(" ");
        assert!(filed.contains("--append-system-prompt-file /tmp/catbot-x/instructions.md") && !filed.contains("You are Assistant."));
        assert!(a.ends_with("--session-id 11111111-2222-4333-8444-555555555555"));

        let mut resumed = turn();
        resumed.session = Session::Resume("abc".into());
        resumed.isolated = false;
        let a = args(&resumed).join(" ");
        assert!(a.ends_with("--resume abc"));
        assert!(!a.contains("--strict-mcp-config"));
    }

    #[test]
    fn user_message_is_one_json_line() {
        let line = user_message("say \"hi\"\nplease");
        assert!(!line.contains('\n'));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["message"]["content"], "say \"hi\"\nplease");
    }

    #[test]
    fn init_and_deltas() {
        assert_eq!(
            parse_line(r#"{"type":"system","subtype":"init","session_id":"s1","model":"claude-sonnet-5"}"#),
            vec![Event::Started { session_id: "s1".into(), model: Some("claude-sonnet-5".into()) }]
        );
        assert_eq!(
            parse_line(r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#),
            vec![Event::TextDelta { text: "Hel".into() }]
        );
        // A subagent's narration is dropped.
        assert!(parse_line(r#"{"type":"stream_event","parent_tool_use_id":"t1","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}}}"#).is_empty());
        // Housekeeping lines carry nothing.
        assert!(parse_line(r#"{"type":"autocompact_state","value":{}}"#).is_empty());
        assert!(parse_line("not json").is_empty());
    }

    #[test]
    fn a_tool_server_that_didnt_start_is_told() {
        let line = r#"{"type":"system","subtype":"init","session_id":"s1","mcp_servers":[{"name":"catbot","status":"failed"},{"name":"github","status":"connected"}]}"#;
        assert_eq!(parse_line(line)[1], Event::Notice { text: tools_missing(&["catbot".into()]) });
        assert!(tools_missing(&["catbot".into()]).starts_with("Catbot's tools didn't start"));
        assert_eq!(tools_missing(&["github".into()]), "github didn't start for this turn, so it goes on without it.");
        assert_eq!(parse_line(r#"{"type":"system","subtype":"init","session_id":"s1","mcp_servers":[{"name":"catbot","status":"connected"}]}"#).len(), 1);
    }

    #[test]
    fn tools_start_and_finish() {
        let started = parse_line(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#);
        assert_eq!(started[0], Event::Text { text: "Looking.".into() });
        assert_eq!(started[1], Event::ToolStarted { id: "t1".into(), name: "Bash".into(), input: json!({"command":"ls"}) });
        let finished = parse_line(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":[{"type":"text","text":"denied"}]}]}}"#);
        assert_eq!(finished, vec![Event::ToolFinished { id: "t1".into(), ok: false, output: "denied".into() }]);
        assert!(parse_line(r#"{"type":"user","isReplay":true,"message":{"content":"hi"}}"#).is_empty());
    }

    /// Captured from Claude Code 2.1.325 with no login.
    #[test]
    fn signed_out_is_an_error() {
        let line = r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"Authentication error · This may be a temporary network issue, please try again"}]},"parent_tool_use_id":null,"session_id":"s","error":"authentication_failed","is_api_error_message":true}"#;
        assert_eq!(
            parse_line(line),
            vec![Event::Error { message: "Authentication error · This may be a temporary network issue, please try again".into() }]
        );
    }

    #[test]
    fn a_failed_result_without_words_says_why() {
        let events = parse_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["API Error: 529 Overloaded"],"session_id":"s"}"#);
        assert!(matches!(events.as_slice(), [Event::Error { message }, Event::Finished(o)] if message == "API Error: 529 Overloaded" && !o.ok), "{events:?}");
        let quiet = r#"{"type":"result","subtype":"error_max_turns","is_error":true,"session_id":"s"}"#;
        assert!(matches!(parse_line(quiet).as_slice(), [Event::Finished(_)]), "its error output is read first");
        assert!(failed_kind(quiet).is_some_and(|k| k.contains("most steps")));
        assert_eq!(failed_kind(r#"{"type":"result","subtype":"success"}"#), None);
        // Words in the result say it already (a limit's, say), and a turn that went well says nothing.
        let events = parse_line(r#"{"type":"result","is_error":true,"result":"You've hit your limit","session_id":"s"}"#);
        assert!(matches!(events.as_slice(), [Event::Finished(_)]), "{events:?}");
        assert!(matches!(parse_line(r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#).as_slice(), [Event::Finished(_)]));
    }

    #[test]
    fn result_ends_the_turn() {
        let line = r#"{"type":"result","is_error":false,"result":"Hi!","session_id":"s1","total_cost_usd":0.0123,"duration_ms":4200,"stop_reason":"end_turn","permission_denials":[{"tool_name":"Bash"}]}"#;
        let events = parse_line(line);
        let [Event::Finished(outcome)] = events.as_slice() else { panic!("expected one Finished, got {events:?}") };
        assert!(outcome.ok);
        assert_eq!(outcome.session_id.as_deref(), Some("s1"));
        assert_eq!(outcome.result.as_deref(), Some("Hi!"));
        assert_eq!(outcome.cost_usd, Some(0.0123));
        assert_eq!(outcome.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(outcome.permission_denials.len(), 1);
    }
}
