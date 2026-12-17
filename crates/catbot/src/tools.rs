//! The tools Catbot gives bots on a chat API (`api.rs`): reading, listing and searching files,
//! writing and editing them, and running commands, in the bot's own folder and the folders it
//! was given (its memory vault, the Codex if allowed).
//!
//! Reading never asks. Writing and editing ask unless the bot's approval level lets it edit
//! freely; commands ask unless it runs everything without asking; in plan mode neither happens.
//! A path outside the bot's folders is refused, whatever the approval level, and so is one that
//! leads outside through a link. Commands can't be fenced in the same way, which is why they ask.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::claude::PermissionMode;

/// Most of a file shown at once, and of a command's output.
const MOST_TEXT: usize = 100_000;
/// Cap on reading a single file into memory for `read_file` or `edit_file`.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MOST_LINES: usize = 2_000;
/// How much of a long file a read shows when it asks for no part (stage 37.9): the start, then
/// the file's headings so the bot can ask for the part it needs.
const FIRST_LINES: usize = 300;
/// The most headings listed for a long file.
const MOST_HEADINGS: usize = 60;
const MOST_ENTRIES: usize = 500;
/// The most files a search lists, and lines shown for each.
const MOST_FILES: usize = 30;
const LINES_PER_FILE: usize = 3;
const COMMAND_TIME: Duration = Duration::from_secs(120);

/// Where a bot may work, and how freely.
#[derive(Debug, Clone)]
pub struct Workspace {
    /// Its own folder: relative paths start here, and commands run here.
    pub folder: PathBuf,
    /// Every folder it may read and write (its own first).
    pub roots: Vec<PathBuf>,
    /// Folders it may read but never change, at any approval level (Moo, 2026-12-16). One inside
    /// a writable root stays read-only.
    pub read_only: Vec<PathBuf>,
    pub mode: PermissionMode,
    /// Catbot's own tools for this turn (`catbot_tools.rs`), if it has any: where, and which.
    pub catbot: Option<(crate::catbot_tools::Access, Vec<Value>)>,
}

/// The tools, as the chat API is told about them: the workspace's own, and Catbot's.
pub fn definitions(ws: &Workspace) -> Value {
    let mut all = base_definitions();
    if let (Some(list), Some((_, tools))) = (all.as_array_mut(), &ws.catbot) {
        list.extend(tools.iter().map(crate::catbot_tools::as_function));
    }
    all
}

/// The tools for a model on this computer, whose memory is short (stage 37.9): the workspace's
/// own in full, and Catbot's on demand — named a line each in `catbot_tool`, looked up with
/// `catbot_tool_details`, run through `catbot_tool` — so their details take room only when used.
pub fn definitions_on_demand(ws: &Workspace) -> Value {
    let mut all = base_definitions();
    let Some((_, tools)) = &ws.catbot else { return all };
    if tools.is_empty() {
        return all;
    }
    let listed: String = tools
        .iter()
        .filter_map(|t| Some(format!("\n- {}: {}", t["name"].as_str()?, first_sentence(t["description"].as_str().unwrap_or("")))))
        .collect();
    if let Some(list) = all.as_array_mut() {
        list.push(tool(
            CATBOT_TOOL,
            &format!(
                "Use one of Catbot's tools. Look it up with {CATBOT_TOOL_DETAILS} first to see what it takes, then give its name and \
                 arguments here. Catbot's tools:{listed}"
            ),
            json!({ "name": { "type": "string" }, "arguments": { "type": "object", "description": "What the tool takes, as its details say." } }),
            &["name"],
        ));
        list.push(tool(
            CATBOT_TOOL_DETAILS,
            &format!("What one of Catbot's tools does and the arguments it takes, before using it with {CATBOT_TOOL}."),
            json!({ "name": { "type": "string" } }),
            &["name"],
        ));
    }
    all
}

/// The tool that runs one of Catbot's tools by name, for models given them on demand.
pub const CATBOT_TOOL: &str = "catbot_tool";
/// The tool that looks one up.
pub const CATBOT_TOOL_DETAILS: &str = "catbot_tool_details";

/// A description's first sentence, at most 100 characters.
fn first_sentence(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let sentence = match line.find(". ") {
        Some(at) => &line[..=at],
        None => line,
    };
    if sentence.chars().count() <= 100 {
        sentence.to_string()
    } else {
        format!("{}…", sentence.chars().take(99).collect::<String>().trim_end())
    }
}

fn base_definitions() -> Value {
    let path = json!({ "type": "string", "description": "A file path, relative to your working folder or absolute inside one of your folders." });
    json!([
        tool("read_file", "Read a text file. A long file shows its start and its headings: then ask for one part, by section (a heading's text) or by offset (the first line, from 1) and limit (how many lines).",
            json!({ "path": path, "section": { "type": "string", "description": "A heading's text: just that part of the file." }, "offset": { "type": "integer" }, "limit": { "type": "integer" } }), &["path"]),
        tool("list_files", "List a folder's files and folders (folders end with /).",
            json!({ "path": { "type": "string", "description": "A folder; your working folder if left out." } }), &[]),
        tool("search_files", "Find files under a folder whose name or lines contain some text (any case): each file with a note's summary and its first matching lines, to choose what to read.",
            json!({ "text": { "type": "string" }, "path": { "type": "string", "description": "A folder; your working folder if left out." } }), &["text"]),
        tool("write_file", "Write a whole text file, making its folders if needed. Replaces the file if it exists.",
            json!({ "path": path, "content": { "type": "string" } }), &["path", "content"]),
        tool("edit_file", "Replace one exact piece of a text file with new text. old_text must appear exactly once.",
            json!({ "path": path, "old_text": { "type": "string" }, "new_text": { "type": "string" } }), &["path", "old_text", "new_text"]),
        tool("run_command", "Run a shell command in your working folder and get what it prints. It stops after two minutes; if it's stopped, whether it finished is unknown, so check before running it again.",
            json!({ "command": { "type": "string" } }), &["command"]),
    ])
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({ "type": "function", "function": { "name": name, "description": description,
        "parameters": { "type": "object", "properties": properties, "required": required } } })
}

/// A call checked and ready: what the person sees (named like Claude's tools, so steps and
/// approval cards read the same), whether it must ask first, and the work itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    /// "Read", "List", "Search", "Write", "Edit" or "Bash".
    pub shown: &'static str,
    /// What the step shows: `file_path`, `path`, `pattern` or `command`.
    pub input: Value,
    pub ask: bool,
    work: Work,
}

/// The part of a file a read asks for.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// Nothing in particular.
    Start,
    Lines { offset: usize, limit: usize },
    Section(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Work {
    /// `part`: what was asked for; none, and a long file shows its start and headings.
    Read { file: PathBuf, part: Part },
    List { dir: PathBuf },
    Search { dir: PathBuf, text: String },
    Write { file: PathBuf, content: String },
    Edit { file: PathBuf, old: String, new: String },
    Run { command: String },
    /// One of Catbot's own tools, answered by `catbot serve`.
    Catbot { name: String, args: Value },
    /// Words Catbot already has (a tool's details).
    Say(String),
}

/// Checks a call: its arguments, its paths, and whether it needs a yes. An error is told to the bot.
pub fn plan(ws: &Workspace, name: &str, args: &Value) -> Result<Planned, String> {
    let text = |key: &str| args[key].as_str().map(str::to_string).ok_or_else(|| format!("{name} needs {key}"));
    let free_edits = matches!(ws.mode, PermissionMode::AcceptEdits | PermissionMode::Auto | PermissionMode::BypassPermissions);
    let planning = ws.mode == PermissionMode::Plan;
    let refuse_in_plan = || Err("This bot is in plan mode: it may look, but change nothing. Describe the change instead.".to_string());
    Ok(match name {
        "read_file" => {
            let file = ws.resolve_read(&text("path")?)?;
            let section = args["section"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.trim_start_matches('#').trim().to_string());
            let part = match (section, args["offset"].as_u64(), args["limit"].as_u64()) {
                (Some(section), _, _) => Part::Section(section),
                (None, None, None) => Part::Start,
                (None, offset, limit) => Part::Lines {
                    offset: offset.unwrap_or(1).max(1) as usize,
                    limit: limit.map(|l| l as usize).unwrap_or(MOST_LINES).clamp(1, MOST_LINES),
                },
            };
            Planned { shown: "Read", input: json!({ "file_path": show(&file) }), ask: false, work: Work::Read { file, part } }
        }
        "list_files" => {
            let dir = ws.resolve_read(args["path"].as_str().unwrap_or("."))?;
            Planned { shown: "List", input: json!({ "path": show(&dir) }), ask: false, work: Work::List { dir } }
        }
        "search_files" => {
            let dir = ws.resolve_read(args["path"].as_str().unwrap_or("."))?;
            let text = text("text")?;
            if text.trim().is_empty() {
                return Err("search_files needs some text to look for".into());
            }
            Planned { shown: "Search", input: json!({ "pattern": text, "path": show(&dir) }), ask: false, work: Work::Search { dir, text } }
        }
        "write_file" => {
            if planning {
                return refuse_in_plan();
            }
            let file = ws.resolve(&text("path")?)?;
            let content = text("content")?;
            Planned { shown: "Write", input: json!({ "file_path": show(&file) }), ask: !free_edits, work: Work::Write { file, content } }
        }
        "edit_file" => {
            if planning {
                return refuse_in_plan();
            }
            let file = ws.resolve(&text("path")?)?;
            let (old, new) = (text("old_text")?, text("new_text")?);
            if old.is_empty() {
                return Err("edit_file needs the old_text to replace".into());
            }
            Planned { shown: "Edit", input: json!({ "file_path": show(&file) }), ask: !free_edits, work: Work::Edit { file, old, new } }
        }
        "run_command" => {
            if planning {
                return refuse_in_plan();
            }
            let command = text("command")?;
            // A command that names a read-only folder always asks: Catbot can't tell from the
            // words whether it would change something there.
            let ask = ws.mode != PermissionMode::BypassPermissions || ws.names_read_only(&command);
            Planned { shown: "Bash", input: json!({ "command": command }), ask, work: Work::Run { command } }
        }
        CATBOT_TOOL | CATBOT_TOOL_DETAILS => {
            let wanted = text("name")?;
            let found = ws.catbot.as_ref().and_then(|(_, tools)| tools.iter().find(|t| t["name"] == wanted.as_str()));
            let Some(found) = found else {
                let names: Vec<&str> = ws.catbot.iter().flat_map(|(_, tools)| tools.iter().filter_map(|t| t["name"].as_str())).collect();
                return Err(match names.is_empty() {
                    true => "Catbot's tools aren't open to this turn.".to_string(),
                    false => format!("Catbot has no tool called {wanted}. Its tools: {}.", names.join(", ")),
                });
            };
            if name == CATBOT_TOOL_DETAILS {
                let details = format!(
                    "{}\n\nArguments (JSON Schema): {}",
                    found["description"].as_str().unwrap_or(""),
                    found["inputSchema"]
                );
                Planned { shown: "Catbot", input: json!({ "tool": CATBOT_TOOL_DETAILS, "input": { "name": wanted } }), ask: false, work: Work::Say(details) }
            } else {
                let args = match &args["arguments"] {
                    Value::Null => json!({}),
                    Value::String(text) => serde_json::from_str(text).map_err(|_| format!("{CATBOT_TOOL}'s arguments must be a JSON object"))?,
                    other => other.clone(),
                };
                Planned { shown: "Catbot", input: json!({ "tool": wanted, "input": args }), ask: false, work: Work::Catbot { name: wanted, args } }
            }
        }
        other => match &ws.catbot {
            Some((_, tools)) if tools.iter().any(|t| t["name"] == other) => {
                Planned { shown: "Catbot", input: json!({ "tool": other, "input": args }), ask: false, work: Work::Catbot { name: other.to_string(), args: args.clone() } }
            }
            _ => return Err(format!("There's no tool called {other}.")),
        },
    })
}

fn show(path: &Path) -> String {
    path.display().to_string()
}

impl Workspace {
    /// A bot's workspace for a turn: its own folder, the memory vault and the Codex (when it has
    /// them) and its read-and-write extra folders to change; its read-only folders to read.
    pub fn for_bot(bot: &crate::store::Bot, memory: Option<PathBuf>, codex: Option<PathBuf>, catbot: Option<(crate::catbot_tools::Access, Vec<Value>)>) -> Self {
        let roots = std::iter::once(bot.folder.clone()).chain(memory).chain(codex).chain(bot.write_folders.iter().cloned()).collect();
        Workspace { folder: bot.folder.clone(), roots, read_only: bot.read_folders.clone(), mode: bot.mode, catbot }
    }

    /// A path the bot gave, made absolute and checked to be inside the folders it may change
    /// (links followed, including dangling symlinks whose target does not exist yet). A path in a
    /// read-only folder is refused here.
    pub fn resolve(&self, given: &str) -> Result<PathBuf, String> {
        let (path, real) = self.locate(given)?;
        if inside(&real, &self.read_only) {
            return Err(format!("{} is in a read-only folder: you can read it but not change it.", given.trim()));
        }
        if inside(&real, &self.roots) {
            Ok(path)
        } else {
            Err(self.outside(given))
        }
    }

    /// Like [`resolve`](Self::resolve), for reading: the read-only folders count too.
    pub fn resolve_read(&self, given: &str) -> Result<PathBuf, String> {
        let (path, real) = self.locate(given)?;
        if inside(&real, &self.roots) || inside(&real, &self.read_only) {
            Ok(path)
        } else {
            Err(self.outside(given))
        }
    }

    /// Whether a command's words name one of the read-only folders (as given, or with links followed).
    pub fn names_read_only(&self, command: &str) -> bool {
        self.read_only.iter().any(|root| {
            let given = root.to_string_lossy();
            let real = root.canonicalize().map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
            (!given.is_empty() && command.contains(given.trim_end_matches('/'))) || (!real.is_empty() && command.contains(&real))
        })
    }

    /// The path made absolute and tidied, and where it really leads.
    fn locate(&self, given: &str) -> Result<(PathBuf, PathBuf), String> {
        let given = given.trim();
        if given.is_empty() {
            return Err("give a path".into());
        }
        let raw = Path::new(given);
        let joined = if raw.is_absolute() { raw.to_path_buf() } else { self.folder.join(raw) };
        let path = tidy(&joined);
        let real = real_path(&path)?;
        Ok((path, real))
    }

    fn outside(&self, given: &str) -> String {
        let mut words = format!("{} is outside your folders; you can only use {}", given.trim(), self.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", "));
        if !self.read_only.is_empty() {
            words.push_str(&format!(", and read {}", self.read_only.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")));
        }
        words.push('.');
        words
    }
}

/// Whether `real` (links already followed) is in one of `roots`.
fn inside(real: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().filter_map(|root| root.canonicalize().ok()).any(|root| real.starts_with(&root))
}

/// `a/./b/../c` → `a/c`, without touching the disk.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolves every symlink component along `path`, including dangling symlinks whose target does
/// not exist yet, with a hop cap to prevent symlink loops.
fn real_path(path: &Path) -> Result<PathBuf, String> {
    const MAX_SYMLINKS: usize = 40;
    let mut current = path.to_path_buf();
    let mut hops = 0usize;
    loop {
        let mut resolved = PathBuf::new();
        let parts: Vec<_> = current.components().collect();
        let mut expanded = None;
        for (idx, part) in parts.iter().enumerate() {
            match part {
                Component::Prefix(p) => resolved.push(p.as_os_str()),
                Component::RootDir => resolved.push(part.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(seg) => {
                    resolved.push(seg);
                    if let Ok(meta) = std::fs::symlink_metadata(&resolved)
                        && meta.file_type().is_symlink()
                    {
                        hops += 1;
                        if hops > MAX_SYMLINKS {
                            return Err("path has too many symbolic links".into());
                        }
                        let target = std::fs::read_link(&resolved).map_err(|e| format!("couldn't follow link: {e}"))?;
                        let mut next = if target.is_absolute() {
                            target
                        } else {
                            resolved.parent().unwrap_or_else(|| Path::new("")).join(target)
                        };
                        for rest in &parts[idx + 1..] {
                            next.push(rest.as_os_str());
                        }
                        expanded = Some(next);
                        break;
                    }
                }
            }
        }
        match expanded {
            Some(next) => current = next,
            None => return Ok(resolved),
        }
    }
}

/// Does the work. `Ok` is what the bot reads back; `Err` is a failure it's told about.
pub async fn run(planned: &Planned, ws: &Workspace) -> Result<String, String> {
    match &planned.work {
        Work::Say(text) => Ok(text.clone()),
        Work::Catbot { name, args } => match &ws.catbot {
            Some((access, _)) => crate::catbot_tools::call(access, name, args).await,
            None => Err("Catbot's tools aren't open to this turn".into()),
        },
        Work::Read { file, part } => {
            let file = ws.resolve_read(&file.to_string_lossy())?;
            let meta = tokio::fs::metadata(&file).await.map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!("{} is too large to read as text ({} bytes)", file.display(), meta.len()));
            }
            let bytes = tokio::fs::read(&file).await.map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
            if bytes.contains(&0) {
                return Err(format!("{} isn't a text file", file.display()));
            }
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            read_part(&lines, part)
        }
        Work::List { dir } => {
            let dir = ws.resolve_read(&dir.to_string_lossy())?;
            let mut read = tokio::fs::read_dir(&dir).await.map_err(|e| format!("couldn't list {}: {e}", dir.display()))?;
            let mut names = Vec::new();
            while let Ok(Some(entry)) = read.next_entry().await {
                let name = entry.file_name().to_string_lossy().into_owned();
                let folder = match entry.file_type().await {
                    Ok(t) if t.is_dir() => true,
                    Ok(t) if t.is_symlink() => tokio::fs::metadata(entry.path()).await.is_ok_and(|m| m.is_dir()),
                    _ => false,
                };
                names.push(if folder { format!("{name}/") } else { name });
            }
            names.sort();
            let total = names.len();
            names.truncate(MOST_ENTRIES);
            let mut out = names.join("\n");
            if total > MOST_ENTRIES {
                out.push_str(&format!("\n… and {} more", total - MOST_ENTRIES));
            }
            Ok(if out.is_empty() { "(empty folder)".into() } else { out })
        }
        Work::Search { dir, text } => {
            let dir = ws.resolve_read(&dir.to_string_lossy())?;
            let text = text.to_lowercase();
            tokio::task::spawn_blocking(move || search(&dir, &text)).await.map_err(|e| e.to_string())
        }
        Work::Write { file, content } => {
            let file = ws.resolve(&file.to_string_lossy())?;
            if let Some(parent) = file.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
            }
            let file = ws.resolve(&file.to_string_lossy())?;
            tokio::fs::write(&file, content).await.map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
            Ok(format!("Wrote {} ({} bytes).", file.display(), content.len()))
        }
        Work::Edit { file, old, new } => {
            let file = ws.resolve(&file.to_string_lossy())?;
            let meta = tokio::fs::metadata(&file).await.map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!("{} is too large to edit as text ({} bytes)", file.display(), meta.len()));
            }
            let text = tokio::fs::read_to_string(&file).await.map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
            match text.matches(old.as_str()).count() {
                0 => Err(format!("old_text isn't in {}; read the file and copy it exactly.", file.display())),
                1 => {
                    tokio::fs::write(&file, text.replacen(old.as_str(), new, 1)).await.map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
                    Ok(format!("Edited {}.", file.display()))
                }
                n => Err(format!("old_text is in {} {n} times; include more around it so it's there once.", file.display())),
            }
        }
        Work::Run { command } => run_command(command, &ws.folder).await,
    }
}

/// The lines of a file a read asked for, numbered.
fn read_part(lines: &[&str], part: &Part) -> Result<String, String> {
    let headings = headings(lines);
    let (start, end, outline) = match part {
        Part::Lines { offset, limit } => {
            let start = (offset - 1).min(lines.len());
            (start, start.saturating_add(*limit).min(lines.len()), false)
        }
        Part::Start if lines.len() > FIRST_LINES && !headings.is_empty() => (0, FIRST_LINES, true),
        Part::Start => (0, lines.len().min(MOST_LINES), false),
        Part::Section(wanted) => {
            let wanted = wanted.to_lowercase();
            let found = headings
                .iter()
                .position(|(_, _, title)| title.to_lowercase() == wanted)
                .or_else(|| headings.iter().position(|(_, _, title)| title.to_lowercase().contains(&wanted)));
            let Some(at) = found else {
                return Err(match headings.is_empty() {
                    true => format!("This file has no headings, so no section \"{wanted}\"; read it by offset and limit."),
                    false => format!("No heading like \"{wanted}\". Its headings:\n{}", outline_of(&headings)),
                });
            };
            let (line, level, _) = headings[at];
            let end = headings[at + 1..].iter().find(|(_, l, _)| *l <= level).map_or(lines.len(), |(next, _, _)| *next);
            (line, end.min(line + MOST_LINES), false)
        }
    };
    let mut out = String::new();
    let mut shown = start;
    for (i, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!("{:>6}\t{line}\n", start + i + 1));
        shown = start + i + 1;
        if out.len() > MOST_TEXT {
            out.push_str("… (cut short; read on with offset)\n");
            break;
        }
    }
    if outline {
        out.push_str(&format!(
            "({} lines in all. Read the part you need: by section, one of its headings, or read on with offset {}.)\nIts headings:\n{}",
            lines.len(),
            shown + 1,
            outline_of(&headings)
        ));
    } else if shown < lines.len() && !matches!(part, Part::Section(_)) {
        out.push_str(&format!("({} lines in all; read on with offset {})\n", lines.len(), shown + 1));
    }
    Ok(if out.is_empty() { "(empty file)".into() } else { out })
}

/// A file's Markdown headings, outside code blocks: where (from 0), how deep, and their words.
fn headings<'a>(lines: &[&'a str]) -> Vec<(usize, usize, &'a str)> {
    let mut found = Vec::new();
    let mut fenced = false;
    for (n, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.starts_with("    ") {
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            let title = trimmed[level..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                found.push((n, level, title));
            }
        }
    }
    found
}

/// Headings as a list a bot can pick a section from.
fn outline_of(headings: &[(usize, usize, &str)]) -> String {
    let mut out: String = headings
        .iter()
        .take(MOST_HEADINGS)
        .map(|(line, level, title)| format!("  line {}: {} {title}\n", line + 1, "#".repeat(*level)))
        .collect();
    if headings.len() > MOST_HEADINGS {
        out.push_str(&format!("  … and {} more headings\n", headings.len() - MOST_HEADINGS));
    }
    out
}

/// What a search found in one file.
struct Found {
    path: PathBuf,
    named: bool,
    lines: Vec<(usize, String)>,
    count: usize,
}

/// Files whose name or lines hold `text` (lower case): each with a note's summary and its first
/// few matching lines, files named for it first (stage 37.9). A pointer to what to read, not the
/// reading itself.
fn search(dir: &Path, text: &str) -> String {
    let mut found: Vec<Found> = Vec::new();
    let mut more = false;
    let mut stack = vec![dir.to_path_buf()];
    let mut files = 0usize;
    'walk: while let Some(here) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&here) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for entry in entries {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            // Never traverse symlinks: prevents escaping workspace roots and symlink cycles.
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            files += 1;
            if files > 20_000 {
                break 'walk;
            }
            let named = name.to_string_lossy().to_lowercase().contains(text);
            let mut here = Found { path: path.clone(), named, lines: Vec::new(), count: 0 };
            if entry.metadata().is_ok_and(|m| m.len() <= 2_000_000)
                && let Ok(content) = std::fs::read_to_string(&path)
            {
                for (n, line) in content.lines().enumerate() {
                    if line.to_lowercase().contains(text) {
                        here.count += 1;
                        if here.lines.len() < LINES_PER_FILE {
                            let short: String = line.trim().chars().take(160).collect();
                            here.lines.push((n + 1, short));
                        }
                    }
                }
            }
            if here.named || here.count > 0 {
                if found.len() >= MOST_FILES {
                    more = true;
                    break 'walk;
                }
                found.push(here);
            }
        }
    }
    if found.is_empty() {
        return "No matches.".into();
    }
    found.sort_by_key(|f| !f.named);
    let mut out = String::new();
    for f in &found {
        let what = match (f.named, f.count) {
            (true, 0) => "name matches".to_string(),
            (true, n) => format!("name matches, {n} line{}", if n == 1 { "" } else { "s" }),
            (false, n) => format!("{n} line{}", if n == 1 { "" } else { "s" }),
        };
        out.push_str(&format!("{} ({what})", f.path.display()));
        if f.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && let Some(summary) = crate::map::summary(&f.path)
        {
            out.push_str(&format!(" — {summary}"));
        }
        out.push('\n');
        for (n, line) in &f.lines {
            out.push_str(&format!("  {n}: {line}\n"));
        }
        if f.count > f.lines.len() {
            out.push_str(&format!("  … {} more\n", f.count - f.lines.len()));
        }
    }
    if more {
        out.push_str(&format!("… more files match than these {MOST_FILES}; narrow the search (more words, or a folder).\n"));
    }
    out
}

/// Kills a child's entire process group on Unix so backgrounded/grandchild processes do not survive
/// timeout or cancellation.
#[cfg(unix)]
fn kill_process_group(pid: u32) {
    if pid > 1 && pid <= i32::MAX as u32 {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `pid > 1`, so `-(pid as i32)` targets only the child's own process group (SIGKILL = 9).
        unsafe {
            kill(-(pid as i32), 9);
        }
    }
}

struct ChildGroupGuard {
    child: tokio::process::Child,
    #[cfg(unix)]
    pgid: Option<u32>,
}

impl ChildGroupGuard {
    fn kill_all(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pgid.take() {
            kill_process_group(pid);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// Reads an output pipe up to `cap` bytes, draining any remaining output so the child cannot block
/// on a full pipe buffer while preventing unbounded memory growth.
/// What a command has printed so far, and whether some was left out: kept outside the read so
/// a command stopped for time still shows what it got to (stage 34.1).
type Printed = std::sync::Arc<std::sync::Mutex<(Vec<u8>, bool)>>;

async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(mut reader: R, cap: usize, into: Printed) {
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let mut printed = into.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (out, truncated) = &mut *printed;
        if out.len() < cap {
            let take = (cap - out.len()).min(n);
            out.extend_from_slice(&chunk[..take]);
            if take < n {
                *truncated = true;
            }
        } else {
            *truncated = true;
        }
    }
}

fn taken(printed: &Printed) -> (Vec<u8>, bool) {
    std::mem::take(&mut *printed.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// What a command printed, out and errors together, cut to fit.
fn printed_text(out_bytes: &[u8], out_cut: bool, err_bytes: &[u8], err_cut: bool) -> String {
    let mut text = String::from_utf8_lossy(out_bytes).into_owned();
    let errors = String::from_utf8_lossy(err_bytes);
    if !errors.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&errors);
    }
    let mut truncated = out_cut || err_cut;
    if text.len() > MOST_TEXT {
        let mut cut = MOST_TEXT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        truncated = true;
    }
    if truncated {
        text.push_str("\n… (output cut short)");
    }
    text
}

/// What the bot is told when a command runs out of time (stage 34.1, after MausBot 0.1.187): it
/// may or may not have done its work, so it looks before running it again.
fn out_of_time(limit: Duration, text: &str) -> String {
    let secs = limit.as_secs();
    let took = if secs.is_multiple_of(60) && secs >= 60 {
        let minutes = secs / 60;
        if minutes == 1 { "a minute".to_string() } else { format!("{minutes} minutes") }
    } else {
        format!("{secs} seconds")
    };
    let mut said = format!(
        "It ran for {took} without finishing, so it was stopped. Whether it did what it was meant to is unknown: it may have \
         finished some or all of its work, or none. Before running it again, check what it would have changed (files, \
         installs, messages sent) so nothing is done twice. For long work, run it in smaller steps."
    );
    if text.trim().is_empty() {
        said.push_str("\nIt printed nothing before it was stopped.");
    } else {
        said.push_str("\nWhat it printed before it was stopped:\n");
        said.push_str(text);
    }
    said
}

async fn run_command(command: &str, folder: &Path) -> Result<String, String> {
    run_command_for(command, folder, COMMAND_TIME).await
}

async fn run_command_for(command: &str, folder: &Path, limit: Duration) -> Result<String, String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", command]);
        c.process_group(0);
        c
    };
    let mut child = cmd
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("couldn't run it: {err}"))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    #[cfg(unix)]
    let pgid = child.id();
    let mut guard = ChildGroupGuard {
        child,
        #[cfg(unix)]
        pgid,
    };

    let cap = MOST_TEXT + 4096;
    let (out, err) = (Printed::default(), Printed::default());
    let run_fut = async {
        let (_, _, status_res) = tokio::join!(read_bounded(stdout, cap, out.clone()), read_bounded(stderr, cap, err.clone()), guard.child.wait());
        status_res
    };

    let status = match tokio::time::timeout(limit, run_fut).await {
        Ok(Ok(done)) => {
            #[cfg(unix)]
            {
                guard.pgid = None;
            }
            done
        }
        Ok(Err(err)) => return Err(format!("couldn't run it: {err}")),
        Err(_) => {
            guard.kill_all();
            let ((out_bytes, out_cut), (err_bytes, err_cut)) = (taken(&out), taken(&err));
            return Err(out_of_time(limit, &printed_text(&out_bytes, out_cut, &err_bytes, err_cut)));
        }
    };

    let ((out_bytes, out_cut), (err_bytes, err_cut)) = (taken(&out), taken(&err));
    let text = printed_text(&out_bytes, out_cut, &err_bytes, err_cut);
    let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
    if status.success() {
        Ok(if text.trim().is_empty() { "(done, nothing printed)".into() } else { text })
    } else {
        Err(format!("It stopped with {code}.\n{text}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catbot_tools_join_the_list_and_need_no_yes() {
        let (_dir, mut ws) = workspace(PermissionMode::Default);
        let mail = json!({ "name": "mail_search", "description": "Search mail", "inputSchema": { "type": "object", "properties": {} } });
        ws.catbot = Some((crate::catbot_tools::Access { url: "http://127.0.0.1:1".into(), key: "k".into() }, vec![mail]));
        let names: Vec<String> = definitions(&ws).as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"read_file".to_string()) && names.contains(&"mail_search".to_string()));
        let planned = plan(&ws, "mail_search", &json!({ "query": "seeds" })).unwrap();
        assert_eq!((planned.shown, planned.ask), ("Catbot", false));
        assert!(plan(&ws, "mail_send", &json!({})).is_err(), "only the tools it was given");
    }

    #[test]
    fn a_local_model_gets_catbots_tools_on_demand() {
        let (_dir, mut ws) = workspace(PermissionMode::Default);
        let mail = json!({ "name": "mail_search", "description": "Search the person's mail. Finds messages by words.", "inputSchema": { "type": "object", "properties": { "query": { "type": "string" } } } });
        let pages = json!({ "name": "pages_make", "description": "Make a page.", "inputSchema": { "type": "object", "properties": {} } });
        ws.catbot = Some((crate::catbot_tools::Access { url: "http://127.0.0.1:1".into(), key: "k".into() }, vec![mail, pages]));
        let tools = definitions_on_demand(&ws);
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["read_file", "list_files", "search_files", "write_file", "edit_file", "run_command", CATBOT_TOOL, CATBOT_TOOL_DETAILS]);
        let listed = tools[6]["function"]["description"].as_str().unwrap();
        assert!(listed.ends_with("Catbot's tools:\n- mail_search: Search the person's mail.\n- pages_make: Make a page."), "{listed}");
        assert!(!tools.to_string().contains("\"query\""), "no tool's arguments until it's looked up");

        let details = plan(&ws, CATBOT_TOOL_DETAILS, &json!({ "name": "mail_search" })).unwrap();
        assert_eq!(details.work, Work::Say("Search the person's mail. Finds messages by words.\n\nArguments (JSON Schema): {\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\"}}}".into()));
        let used = plan(&ws, CATBOT_TOOL, &json!({ "name": "mail_search", "arguments": { "query": "seeds" } })).unwrap();
        assert_eq!(used.work, Work::Catbot { name: "mail_search".into(), args: json!({ "query": "seeds" }) });
        assert_eq!(used.input, json!({ "tool": "mail_search", "input": { "query": "seeds" } }));
        let as_text = plan(&ws, CATBOT_TOOL, &json!({ "name": "mail_search", "arguments": "{\"query\":\"x\"}" })).unwrap();
        assert_eq!(as_text.work, Work::Catbot { name: "mail_search".into(), args: json!({ "query": "x" }) });
        assert!(plan(&ws, CATBOT_TOOL, &json!({ "name": "mail_send" })).unwrap_err().contains("Its tools: mail_search, pages_make."));
        ws.catbot = None;
        assert_eq!(definitions_on_demand(&ws).as_array().unwrap().len(), 6);
    }

    fn workspace(mode: PermissionMode) -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("bot");
        let memory = dir.path().join("memory");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
        let ws = Workspace { folder: folder.clone(), roots: vec![folder, memory], read_only: Vec::new(), mode, catbot: None };
        (dir, ws)
    }

    #[test]
    fn paths_stay_inside_the_bots_folders() {
        let (dir, ws) = workspace(PermissionMode::Default);
        assert_eq!(ws.resolve("notes/a.md").unwrap(), dir.path().join("bot/notes/a.md"));
        assert!(ws.resolve(dir.path().join("memory/Bots/x.md").to_str().unwrap()).is_ok());
        for outside in ["../secret.txt", "/etc/passwd", "notes/../../secret.txt"] {
            assert!(ws.resolve(outside).is_err(), "{outside}");
        }
        #[cfg(unix)]
        {
            // A link inside that leads outside is outside — including dangling links whose target
            // doesn't exist yet.
            std::os::unix::fs::symlink(dir.path(), dir.path().join("bot/way-out")).unwrap();
            assert!(ws.resolve("way-out/secret.txt").is_err());
            std::os::unix::fs::symlink(dir.path().join("outside-new.txt"), dir.path().join("bot/dangling")).unwrap();
            assert!(ws.resolve("dangling").is_err(), "dangling symlink outside workspace must be rejected");
            // Symlink cycles and links pointing outside are skipped during search.
            std::os::unix::fs::symlink(dir.path().join("bot"), dir.path().join("bot/loop")).unwrap();
            assert_eq!(search(&dir.path().join("bot"), "no"), "No matches.");
        }
    }

    #[tokio::test]
    async fn read_only_folders_are_read_but_never_written() {
        let (dir, mut ws) = workspace(PermissionMode::BypassPermissions);
        let pictures = dir.path().join("pictures");
        std::fs::create_dir_all(pictures.join("set")).unwrap();
        std::fs::write(pictures.join("set/prompt.md"), "a red fox").unwrap();
        // One inside a writable root stays read-only too.
        std::fs::create_dir_all(dir.path().join("bot/shelf")).unwrap();
        ws.read_only = vec![pictures.clone(), dir.path().join("bot/shelf")];
        let file = pictures.join("set/prompt.md");
        let path = file.to_str().unwrap();

        // Reading, listing and searching there work.
        let read = plan(&ws, "read_file", &json!({ "path": path })).unwrap();
        assert!(!read.ask);
        assert!(run(&read, &ws).await.unwrap().contains("a red fox"));
        let listed = run(&plan(&ws, "list_files", &json!({ "path": pictures.to_str().unwrap() })).unwrap(), &ws).await.unwrap();
        assert_eq!(listed, "set/");
        let found = run(&plan(&ws, "search_files", &json!({ "path": pictures.to_str().unwrap(), "text": "fox" })).unwrap(), &ws).await.unwrap();
        assert!(found.contains("prompt.md"), "{found}");

        // Writing and editing there are refused, even with nothing asked first.
        for (tool, args) in [
            ("write_file", json!({ "path": path, "content": "changed" })),
            ("write_file", json!({ "path": pictures.join("new.md").to_str().unwrap(), "content": "new" })),
            ("edit_file", json!({ "path": path, "old_text": "red", "new_text": "blue" })),
            ("write_file", json!({ "path": "shelf/x.md", "content": "x" })),
        ] {
            let refused = plan(&ws, tool, &args).unwrap_err();
            assert!(refused.contains("read-only"), "{tool}: {refused}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a red fox");
        assert!(!pictures.join("new.md").exists());
        // A planned write is checked again when it runs.
        let sneaky = Planned { shown: "Write", input: json!({}), ask: false, work: Work::Write { file: file.clone(), content: "changed".into() } };
        assert!(run(&sneaky, &ws).await.unwrap_err().contains("read-only"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a red fox");

        // A command naming a read-only folder asks, at any approval level.
        assert!(plan(&ws, "run_command", &json!({ "command": format!("rm -r {}", pictures.display()) })).unwrap().ask);
        assert!(!plan(&ws, "run_command", &json!({ "command": "ls" })).unwrap().ask);

        // Without the setting, the folder is outside.
        ws.read_only.clear();
        assert!(plan(&ws, "read_file", &json!({ "path": path })).unwrap_err().contains("outside your folders"));
    }

    /// Lens's case (Moo, 2026-12-16): a bot with Generations as a read-and-write folder makes and
    /// changes files there, still can't write anywhere else, and another bot's read-only folder
    /// still refuses writes.
    #[cfg(unix)]
    #[tokio::test]
    async fn read_and_write_folders_take_changes_and_nothing_else_does() {
        let dir = tempfile::tempdir().unwrap();
        let generations = dir.path().join("Generations");
        let own = dir.path().join("bots/lens");
        let memory = dir.path().join("memory");
        for d in [&generations, &own, &memory, &dir.path().join("Projects")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(dir.path().join("Projects/notes.md"), "keep").unwrap();
        let lens = crate::store::Bot {
            id: "lens".into(),
            name: "Lens".into(),
            instructions: String::new(),
            engine: "ollama".into(),
            model: None,
            mode: PermissionMode::AcceptEdits,
            codex: false,
            folder: own.clone(),
            created_at: String::new(),
            mark: crate::store::Mark::default(),
            color: None,
            effort: None,
            read_folders: Vec::new(),
            write_folders: vec![generations.clone()],
        };
        let ws = Workspace::for_bot(&lens, Some(memory.clone()), None, None);
        let go = |name: &str, args: Value| {
            let ws = ws.clone();
            let planned = plan(&ws, name, &args);
            async move {
                let planned = planned?;
                assert!(!planned.ask, "edits don't ask at this level");
                run(&planned, &ws).await
            }
        };

        // (1) It makes a project folder's file in Generations and changes it.
        let prompt = generations.join("Fox Portrait/prompt.md");
        let path = prompt.to_str().unwrap();
        go("write_file", json!({ "path": path, "content": "a red fox" })).await.unwrap();
        go("edit_file", json!({ "path": path, "old_text": "red", "new_text": "silver" })).await.unwrap();
        assert_eq!(std::fs::read_to_string(&prompt).unwrap(), "a silver fox");
        assert!(go("read_file", json!({ "path": path })).await.unwrap().contains("silver fox"));
        // ...and in its own folder, as before.
        go("write_file", json!({ "path": "draft.md", "content": "x" })).await.unwrap();
        assert!(own.join("draft.md").exists());

        // (2) Nowhere else: a neighbour of Generations, a look-alike name, a way out by .., a link out.
        let lookalike = dir.path().join("Generations2/x.md");
        std::fs::create_dir_all(lookalike.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(dir.path().join("Projects"), generations.join("out")).unwrap();
        for outside in [
            dir.path().join("Projects/notes.md"),
            dir.path().join("Projects/new.md"),
            lookalike.clone(),
            generations.join("../Projects/notes.md"),
            generations.join("out/notes.md"),
        ] {
            let refused = plan(&ws, "write_file", &json!({ "path": outside.to_str().unwrap(), "content": "changed" })).unwrap_err();
            assert!(refused.contains("outside your folders"), "{}: {refused}", outside.display());
        }
        assert_eq!(std::fs::read_to_string(dir.path().join("Projects/notes.md")).unwrap(), "keep");
        assert!(!lookalike.exists() && !dir.path().join("Projects/new.md").exists());

        // The approval level still decides what asks there: at Ask, a write in Generations asks.
        let asking = Workspace { mode: PermissionMode::Default, ..ws.clone() };
        assert!(plan(&asking, "write_file", &json!({ "path": path, "content": "y" })).unwrap().ask);

        // (3) Another bot with the same folder read-only still can't change it, even at full access.
        let reader = crate::store::Bot { id: "other".into(), mode: PermissionMode::BypassPermissions, read_folders: vec![generations.clone()], write_folders: Vec::new(), ..lens.clone() };
        let ro = Workspace::for_bot(&reader, Some(memory), None, None);
        assert!(run(&plan(&ro, "read_file", &json!({ "path": path })).unwrap(), &ro).await.unwrap().contains("silver fox"));
        for (tool, args) in [
            ("write_file", json!({ "path": path, "content": "changed" })),
            ("write_file", json!({ "path": generations.join("Other/new.md").to_str().unwrap(), "content": "new" })),
            ("edit_file", json!({ "path": path, "old_text": "silver", "new_text": "blue" })),
        ] {
            assert!(plan(&ro, tool, &args).unwrap_err().contains("read-only"), "{tool}");
        }
        assert_eq!(std::fs::read_to_string(&prompt).unwrap(), "a silver fox");
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_read_only_folders_are_refused() {
        let (dir, mut ws) = workspace(PermissionMode::Default);
        let pictures = dir.path().join("pictures");
        std::fs::create_dir_all(&pictures).unwrap();
        ws.read_only = vec![pictures.clone()];
        // A link in the read-only folder that leads outside every folder is outside.
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), pictures.join("leak")).unwrap();
        assert!(ws.resolve_read(pictures.join("leak").to_str().unwrap()).unwrap_err().contains("outside"));
        // A link in the bot's own folder into the read-only folder reads, but doesn't write.
        std::os::unix::fs::symlink(&pictures, dir.path().join("bot/pics")).unwrap();
        assert!(ws.resolve_read("pics/a.md").is_ok());
        assert!(ws.resolve("pics/a.md").unwrap_err().contains("read-only"));
    }

    #[test]
    fn what_asks_depends_on_the_approval_level() {
        let args = json!({ "path": "a.txt", "content": "x", "command": "ls", "old_text": "x", "new_text": "y" });
        let asks = |mode, tool: &str| {
            let (_dir, ws) = workspace(mode);
            plan(&ws, tool, &args).map(|p| p.ask)
        };
        assert_eq!(asks(PermissionMode::Default, "read_file"), Ok(false));
        assert_eq!(asks(PermissionMode::Default, "write_file"), Ok(true));
        assert_eq!(asks(PermissionMode::AcceptEdits, "edit_file"), Ok(false));
        assert_eq!(asks(PermissionMode::AcceptEdits, "run_command"), Ok(true));
        assert_eq!(asks(PermissionMode::BypassPermissions, "run_command"), Ok(false));
        assert!(asks(PermissionMode::Plan, "write_file").is_err());
        assert!(asks(PermissionMode::Default, "format_disk").is_err());
        let (_dir, ws) = workspace(PermissionMode::Default);
        let planned = plan(&ws, "run_command", &args).unwrap();
        assert_eq!((planned.shown, planned.input["command"].as_str()), ("Bash", Some("ls")));
    }

    #[tokio::test]
    async fn the_tools_do_their_work() {
        let (_dir, ws) = workspace(PermissionMode::BypassPermissions);
        let go = |name: &str, args: Value| {
            let planned = plan(&ws, name, &args).unwrap();
            let ws = ws.clone();
            async move { run(&planned, &ws).await }
        };
        go("write_file", json!({ "path": "garden/plan.md", "content": "carrots\nbeans\n" })).await.unwrap();
        assert!(go("read_file", json!({ "path": "garden/plan.md" })).await.unwrap().contains("2\tbeans"));
        assert_eq!(go("list_files", json!({})).await.unwrap(), "garden/");
        go("edit_file", json!({ "path": "garden/plan.md", "old_text": "beans", "new_text": "peas" })).await.unwrap();
        assert!(go("search_files", json!({ "text": "PEAS" })).await.unwrap().contains("plan.md (1 line)\n  2: peas\n"));
        assert!(go("edit_file", json!({ "path": "garden/plan.md", "old_text": "kale", "new_text": "x" })).await.is_err());
        #[cfg(unix)]
        {
            assert_eq!(go("run_command", json!({ "command": "cat garden/plan.md | wc -l" })).await.unwrap().trim(), "2");
            assert!(go("run_command", json!({ "command": "exit 3" })).await.unwrap_err().contains("stopped with 3"));
        }
    }

    #[test]
    fn a_long_file_shows_its_start_and_headings_and_reads_by_section() {
        let mut text = String::from("# Garden\n\nAbout the garden.\n");
        for bed in 1..=4 {
            text.push_str(&format!("\n## Bed {bed}\n\n"));
            text.push_str(&"Plants and soil.\n".repeat(100));
            if bed == 2 {
                text.push_str("```\n# not a heading\n```\n### Watering\n\nEvery other day.\n");
            }
        }
        let lines: Vec<&str> = text.lines().collect();
        let start = read_part(&lines, &Part::Start).unwrap();
        assert!(start.contains("     1\t# Garden\n") && start.contains("   300\t") && !start.contains("   301\t"), "the start only");
        assert!(start.contains(&format!("({} lines in all. Read the part you need", lines.len())));
        let outline = start.split("Its headings:\n").nth(1).unwrap();
        assert_eq!(outline, "  line 1: # Garden\n  line 5: ## Bed 1\n  line 108: ## Bed 2\n  line 213: ### Watering\n  line 217: ## Bed 3\n  line 320: ## Bed 4\n");

        let bed2 = read_part(&lines, &Part::Section("bed 2".into())).unwrap();
        assert!(bed2.starts_with(&format!("{:>6}\t## Bed 2\n", 108)), "{}", &bed2[..60]);
        assert!(bed2.contains("Every other day.") && !bed2.contains("## Bed 3"), "a section runs to the next heading as deep or deeper");
        let watering = read_part(&lines, &Part::Section("Watering".into())).unwrap();
        assert!(watering.contains("Every other day.") && !watering.contains("## Bed 3"));
        let missing = read_part(&lines, &Part::Section("roses".into())).unwrap_err();
        assert!(missing.starts_with("No heading like \"roses\". Its headings:\n  line 1: # Garden"), "{missing}");

        // A short file, or one without headings, comes whole; a part asked for by lines too.
        let short = ["a", "b"];
        assert_eq!(read_part(&short, &Part::Start).unwrap(), "     1\ta\n     2\tb\n");
        let plain: Vec<String> = (1..=500).map(|n| n.to_string()).collect();
        let plain: Vec<&str> = plain.iter().map(String::as_str).collect();
        assert!(read_part(&plain, &Part::Start).unwrap().contains("   500\t500\n"));
        let middle = read_part(&plain, &Part::Lines { offset: 10, limit: 2 }).unwrap();
        assert_eq!(middle, "    10\t10\n    11\t11\n(500 lines in all; read on with offset 12)\n");
    }

    #[test]
    fn a_search_points_at_files_with_their_first_lines() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Projects")).unwrap();
        std::fs::write(dir.path().join("Projects/Beans.md"), "---\nsummary: Growing beans in the north bed.\n---\n# Beans\n").unwrap();
        std::fs::write(dir.path().join("Projects/Garden.md"), "beans one\nbeans two\nbeans three\nbeans four\nbeans five\n").unwrap();
        let found = search(dir.path(), "beans");
        let beans = format!("{} (name matches, 2 lines) — Growing beans in the north bed.\n", dir.path().join("Projects/Beans.md").display());
        assert!(found.starts_with(&beans), "a file named for it comes first:\n{found}");
        assert!(found.contains("Garden.md (5 lines)\n  1: beans one\n  2: beans two\n  3: beans three\n  … 2 more\n"), "{found}");
        for n in 0..40 {
            std::fs::write(dir.path().join(format!("Projects/Row {n}.txt")), "beans").unwrap();
        }
        let many = search(dir.path(), "beans");
        assert_eq!(many.lines().filter(|l| !l.starts_with(' ')).count(), MOST_FILES + 1);
        assert!(many.ends_with("narrow the search (more words, or a folder).\n"));
    }

    #[test]
    fn a_read_asks_for_a_section_or_lines() {
        let (_dir, ws) = workspace(PermissionMode::Default);
        let part = |args: Value| match plan(&ws, "read_file", &args).unwrap().work {
            Work::Read { part, .. } => part,
            _ => unreachable!(),
        };
        assert_eq!(part(json!({ "path": "a.md" })), Part::Start);
        assert_eq!(part(json!({ "path": "a.md", "section": "## Bed 2" })), Part::Section("Bed 2".into()));
        assert_eq!(part(json!({ "path": "a.md", "offset": 5 })), Part::Lines { offset: 5, limit: MOST_LINES });
        assert_eq!(part(json!({ "path": "a.md", "section": " ", "limit": 3 })), Part::Lines { offset: 1, limit: 3 });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_out_of_time_says_its_outcome_is_unknown_and_what_it_printed() {
        let dir = tempfile::tempdir().unwrap();
        let said = run_command_for("echo started; echo halfway >&2; sleep 30", dir.path(), Duration::from_secs(1)).await.unwrap_err();
        assert!(said.starts_with("It ran for 1 seconds without finishing"), "{said}");
        assert!(said.contains("unknown") && said.contains("Before running it again, check"), "{said}");
        assert!(said.contains("started") && said.contains("halfway"), "{said}");
        let quiet = run_command_for("sleep 30", dir.path(), Duration::from_secs(1)).await.unwrap_err();
        assert!(quiet.ends_with("It printed nothing before it was stopped."), "{quiet}");
        assert!(out_of_time(Duration::from_secs(120), "").starts_with("It ran for 2 minutes"));
    }
}
