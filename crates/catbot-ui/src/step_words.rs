//! A tool step in plain words, for the working line (stage 33): "Running scrape.py" while it
//! runs, "Ran scrape.py" once it's done. Ported from OpenMausBot's `server/step-summary.ts`
//! (`commandTarget`) and `src/lib/live-activity.ts` (the phrases and their alternates),
//! Apache-2.0, see NOTICE.
//!
//! A command is named by what it's really for: the first part that isn't setting up (`cd`,
//! `export`) or plumbing (`echo`, `grep`), past wrappers (`sudo`, `timeout`) and variable
//! assignments, so `cd web && API_KEY=… python3 scrape.py --pages 40` reads "scrape.py". An
//! assignment's value is never shown.

/// The longest a step's name runs before it's cut with "…".
const TARGET_MAX: usize = 60;
/// The longest one argument runs inside it.
const ARG_MAX: usize = 40;

/// What kind of step a tool call is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Command,
    Web,
    Fetch,
    Read,
    Write,
    Edit,
    Search,
    Screen,
    Computer,
    OpenPage,
    WhosAround,
    Rooms,
    PostRoom,
    MessagePerson,
    Handoff,
    AskTeammate,
    Other,
}

/// A step's words: `now` while it runs, `done` after (a failed step says the same, marked ✕),
/// and the phrases the working line may rotate through while it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub now: String,
    pub done: String,
    pub alternates: &'static [&'static str],
}

/// While the bot thinks between steps.
pub const THINKING: &str = "Thinking";
pub const THINKING_ALTERNATES: &[&str] =
    &["Mulling it over", "Piecing it together", "Working it out", "Weighing options", "Chipping away", "Digging in", "Lining things up", "Making progress"];

/// A step as `title` (the tool's name) and `summary` (the server's one-line gist of its input:
/// the command, file, pattern, address or query) say it.
pub fn step_words(title: &str, summary: &str) -> Words {
    let tool = title.trim();
    let tool = tool.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")).map_or(tool, |(_, name)| name);
    let kind = kind_of(tool);
    let summary = summary.trim();
    let target = match kind {
        Kind::Command => command_target(summary),
        Kind::Web => Some(cut(summary, TARGET_MAX)).filter(|t| !t.is_empty()),
        Kind::Fetch => site_of(summary),
        Kind::Read | Kind::Write | Kind::Edit => Some(cut(base_name(summary), TARGET_MAX)).filter(|t| !t.is_empty()),
        _ => None,
    };
    let (now, done) = match (kind, target) {
        (Kind::Command, Some(t)) => (format!("Running {t}"), format!("Ran {t}")),
        (Kind::Web, Some(t)) => (format!("Searching the web for “{t}”"), format!("Searched the web for “{t}”")),
        (Kind::Fetch, Some(t)) => (format!("Reading {t}"), format!("Read {t}")),
        (Kind::Read, Some(t)) => (format!("Reading {t}"), format!("Read {t}")),
        (Kind::Write, Some(t)) => (format!("Writing {t}"), format!("Wrote {t}")),
        (Kind::Edit, Some(t)) => (format!("Editing {t}"), format!("Edited {t}")),
        (Kind::Command, None) => ("Running a command".into(), "Ran a command".into()),
        (Kind::Web, None) => ("Searching the web".into(), "Searched the web".into()),
        (Kind::Fetch, None) => ("Reading a page".into(), "Read a page".into()),
        (Kind::Read, None) => ("Reading a file".into(), "Read a file".into()),
        (Kind::Write, None) => ("Writing a file".into(), "Wrote a file".into()),
        (Kind::Edit, None) => ("Editing a file".into(), "Edited a file".into()),
        (Kind::Search, _) => ("Searching".into(), "Searched files".into()),
        (Kind::Screen, _) => ("Looking at the screen".into(), "Looked at the screen".into()),
        (Kind::Computer, _) => ("Using the screen".into(), "Used the screen".into()),
        (Kind::OpenPage, _) => ("Opening a page".into(), "Opened a page".into()),
        (Kind::WhosAround, _) => ("Checking who's around".into(), "Checked who's around".into()),
        (Kind::Rooms, _) => ("Checking the groups".into(), "Checked the groups".into()),
        (Kind::PostRoom, _) => ("Posting in a group".into(), "Posted in a group".into()),
        (Kind::MessagePerson, _) => ("Passing on a message".into(), "Passed on a message".into()),
        (Kind::Handoff, _) => ("Handing off a task".into(), "Handed off a task".into()),
        (Kind::AskTeammate, _) => ("Asking a teammate".into(), "Asked a teammate".into()),
        // A tool with no words of its own goes by its name: "Using list files".
        (Kind::Other, _) => {
            let name = tool.replace(['_', '-'], " ");
            let name = name.trim();
            if name.is_empty() {
                ("Working".into(), "Worked".into())
            } else {
                (format!("Using {name}"), format!("Used {name}"))
            }
        }
    };
    Words { now, done, alternates: alternates(kind) }
}

fn alternates(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Command => &["Checking the output"],
        Kind::Read => &["Reading through", "Looking it over"],
        Kind::Write => &["Drafting it"],
        Kind::Edit => &["Making changes"],
        Kind::Web => &["Looking it up", "Going through results"],
        Kind::Fetch => &["Skimming the page"],
        Kind::Search => &["Narrowing it down"],
        Kind::Screen => &["Taking a look"],
        Kind::Computer => &["Clicking through"],
        Kind::Handoff => &["Passing it along"],
        Kind::Other => &["Chipping away", "Making progress", "Lining things up"],
        _ => &[],
    }
}

/// The tool's name, lower-cased with its separators gone ("WebSearch", "web_search" and
/// "web-search" are all "websearch"), matched against what each kind is called.
fn kind_of(tool: &str) -> Kind {
    let name: String = tool.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let n = name.as_str();
    let any = |words: &[&str]| words.contains(&n);
    let has = |parts: &[&str]| parts.iter().any(|p| n.contains(p));
    if any(&["bash", "shell", "terminal", "exec", "command", "runcommand", "localshell", "execcommand", "runshellcommand", "powershell"]) {
        Kind::Command
    } else if has(&["websearch", "searchweb", "searchtheweb", "googlesearch", "bravesearch", "bingsearch", "tavily", "exasearch", "duckduckgo", "perplexity", "internetsearch"]) {
        Kind::Web
    } else if has(&["webfetch", "fetch", "readpage", "readurl", "getpage", "scrape", "crawl"]) {
        Kind::Fetch
    } else if any(&["write", "writefile", "createfile"]) {
        Kind::Write
    } else if any(&["edit", "multiedit", "notebookedit", "strreplace", "replace", "applypatch", "strreplacebasededittool"]) {
        Kind::Edit
    } else if any(&["read", "readfile", "view", "openfile"]) {
        Kind::Read
    } else if any(&["grep", "glob", "find", "search", "ls", "list", "listfiles", "listdir", "filesearch", "codesearch"]) {
        Kind::Search
    } else if has(&["screenshot", "screencapture"]) {
        Kind::Screen
    } else if any(&["click", "type", "keypress", "press", "scroll", "computer"]) {
        Kind::Computer
    } else if any(&["openurl", "navigate"]) {
        Kind::OpenPage
    } else if any(&["listbots", "listagents"]) {
        Kind::WhosAround
    } else if any(&["listrooms", "listchannels"]) {
        Kind::Rooms
    } else if any(&["posttoroom", "posttochannel"]) {
        Kind::PostRoom
    } else if any(&["messageperson"]) {
        Kind::MessagePerson
    } else if any(&["delegatebot", "handoff", "task", "agent"]) {
        Kind::Handoff
    } else if any(&["askbot", "sendmessage"]) {
        Kind::AskTeammate
    } else {
        Kind::Other
    }
}

/// `text` on one line, at most `limit` characters, ending in "…" when cut.
fn cut(text: &str, limit: usize) -> String {
    let clean = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if clean.chars().count() > limit {
        let kept: String = clean.chars().take(limit - 1).collect();
        format!("{}…", kept.trim_end())
    } else {
        clean
    }
}

/// A command split where the shell would run its parts one after another: on `;`, `|`, `&` and
/// new lines, but not inside quotes or brackets, nor in a redirect like `2>&1`.
fn split_segments(command: &str) -> Vec<String> {
    let c: Vec<char> = command.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            } else if ch == '\\' && q == '"' && i + 1 < c.len() {
                i += 1;
                current.push(c[i]);
            }
            i += 1;
            continue;
        }
        if matches!(ch, '\'' | '"' | '`') {
            quote = Some(ch);
            current.push(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < c.len() {
            current.push(ch);
            current.push(c[i + 1]);
            i += 2;
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
        }
        let prev = i.checked_sub(1).map(|p| c[p]);
        let redirect = ch == '&' && (matches!(prev, Some('>' | '<')) || c.get(i + 1) == Some(&'>'));
        if depth == 0 && !redirect && matches!(ch, ';' | '|' | '&' | '\n') {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
        i += 1;
    }
    out.push(current);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// One part of a command split into its words, quotes taken off. A backslash escapes only what
/// a POSIX shell would otherwise read as syntax, so a Windows path keeps its separators.
fn split_words(segment: &str) -> Vec<String> {
    const IN_QUOTES: &[char] = &['"', '\\', '$', '`'];
    const BARE: &[char] = &['"', '\\', '$', '`', '\'', ' ', '&', '|', ';', '(', ')', '<', '>'];
    let c: Vec<char> = segment.chars().collect();
    let mut out = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if ch == '\\' && q == '"' && c.get(i + 1).is_some_and(|n| IN_QUOTES.contains(n)) {
                i += 1;
                word.push(c[i]);
            } else {
                word.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            started = true;
        } else if ch == '\\' && c.get(i + 1).is_some_and(|n| BARE.contains(n)) {
            i += 1;
            word.push(c[i]);
            started = true;
        } else if ch.is_whitespace() {
            if started {
                out.push(std::mem::take(&mut word));
            }
            word.clear();
            started = false;
        } else {
            word.push(ch);
            started = true;
        }
        i += 1;
    }
    if started {
        out.push(word);
    }
    out
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_flag(word: &str) -> bool {
    word.starts_with('-') && word.len() > 1
}

/// `-x`: one letter.
fn short_flag(word: &str) -> Option<char> {
    let mut chars = word.chars();
    (chars.next() == Some('-')).then(|| chars.next()).flatten().filter(|c| c.is_ascii_alphabetic() && chars.next().is_none())
}

/// A word that reads as a number: `8`, `300`, `1.5`, `2x`.
fn numberish(word: Option<&String>) -> bool {
    word.is_some_and(|w| {
        let mut chars = w.chars();
        chars.next().is_some_and(|c| c.is_ascii_digit()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    })
}

/// `timeout`'s length: `300`, `1.5`, `10s`, `2m`.
fn duration(word: Option<&String>) -> bool {
    word.is_some_and(|w| {
        let body = w.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(w);
        let (whole, part) = body.split_once('.').unwrap_or((body, "0"));
        !whole.is_empty() && whole.chars().all(|c| c.is_ascii_digit()) && !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())
    })
}

fn base_name(word: &str) -> &str {
    let trimmed = word.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

fn program_name(word: &str) -> String {
    let name = base_name(word);
    match name.len().checked_sub(4).filter(|&at| name.is_char_boundary(at)) {
        Some(at) if name[at..].eq_ignore_ascii_case(".exe") => name[..at].to_string(),
        _ => name.to_string(),
    }
}

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];

/// A wrapper's flags that take a value of their own (`sudo -u www-data`).
fn wrapper_value_flags(name: &str) -> Option<&'static str> {
    Some(match name {
        "sudo" => "ugCDhprtUT",
        "doas" => "uC",
        "env" => "uSC",
        "nice" => "n",
        "ionice" => "cnp",
        "timeout" => "sk",
        "stdbuf" => "ioe",
        _ => return None,
    })
}

fn is_wrapper(name: &str) -> bool {
    wrapper_value_flags(name).is_some() || matches!(name, "nohup" | "time" | "exec" | "command" | "builtin" | "caffeinate" | "xvfb-run" | "chronic" | "unbuffer")
}

const PREPARING: &[&str] = &[
    "cd", "pushd", "popd", "export", "set", "unset", "source", ".", "alias", "true", ":", "shopt", "ulimit", "umask", "trap", "mkdir", "touch", "clear", "nvm", "pyenv",
    "conda", "deactivate", "chmod", "eval",
];
const PLUMBING: &[&str] = &[
    "echo", "printf", "cat", "tee", "head", "tail", "grep", "egrep", "rg", "sort", "uniq", "wc", "sed", "awk", "cut", "tr", "jq", "xargs", "less", "more", "column", "sleep", "date",
    "wait", "test", "[", "ls", "pwd", "which",
];
const RUNNERS: &[&str] = &["npm", "pnpm", "yarn", "bun", "uv", "poetry", "pdm", "hatch", "deno", "pipenv", "rye"];
const RUNNER_VERBS: &[&str] = &["run", "exec", "x", "dlx", "run-script", "task"];

fn is_interpreter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let versioned = |prefix: &str| n.strip_prefix(prefix).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'));
    versioned("python")
        || versioned("pypy")
        || matches!(
            n.as_str(),
            "node" | "nodejs" | "deno" | "bun" | "ruby" | "perl" | "php" | "rscript" | "tsx" | "ts-node" | "osascript" | "pwsh" | "powershell" | "cmd" | "lua" | "julia" | "java"
        )
        || SHELLS.contains(&n.as_str())
}

fn is_script(word: &str) -> bool {
    const EXTENSIONS: &[&str] = &["py", "js", "mjs", "cjs", "ts", "mts", "tsx", "sh", "bash", "zsh", "rb", "pl", "php", "lua", "r", "jl", "ps1", "jar"];
    word.rsplit_once('.').is_some_and(|(_, ext)| EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}

/// The program a part of a command runs, past its variable assignments and wrappers, and the
/// words after it.
fn program_of(words: &[String]) -> Option<(String, Vec<String>)> {
    let mut i = 0;
    loop {
        while words.get(i).is_some_and(|w| is_assignment(w)) {
            i += 1;
        }
        let name = program_name(words.get(i)?);
        if !is_wrapper(&name) {
            return Some((name, words[i + 1..].to_vec()));
        }
        i += 1;
        while words.get(i).is_some_and(|w| is_flag(w) || is_assignment(w)) {
            let flag = short_flag(&words[i]);
            i += 1;
            if let Some(letter) = flag
                && (wrapper_value_flags(&name).is_some_and(|f| f.contains(letter)) || numberish(words.get(i)))
            {
                i += 1;
            }
        }
        if name == "timeout" && duration(words.get(i)) {
            i += 1;
        }
    }
}

/// The words that aren't flags (nor a one-letter flag's number), assignments or `--`.
fn plain_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let word = &args[i];
        if word == "--" || is_assignment(word) || word.trim().is_empty() {
        } else if is_flag(word) {
            if short_flag(word).is_some() && numberish(args.get(i + 1)) {
                i += 1;
            }
        } else {
            out.push(word.clone());
        }
        i += 1;
    }
    out
}

/// A web address's site: "https://www.example.com/a?b" is "example.com".
fn site_of(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &raw[8..]
    } else if lower.starts_with("http://") {
        &raw[7..]
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') { host.split_inclusive(']').next().unwrap_or(host) } else { host.split(':').next().unwrap_or(host) };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':' | '_'));
    ok.then(|| host.to_string())
}

fn short_arg(word: &str) -> String {
    if let Some(site) = site_of(word) {
        return site;
    }
    let name = if word.contains(['/', '\\']) { base_name(word) } else { word };
    if name.chars().count() > ARG_MAX {
        format!("{}…", name.chars().take(ARG_MAX - 1).collect::<String>())
    } else {
        name.to_string()
    }
}

/// What an interpreter runs: its script, its module (`-m pytest`), or the command it was given
/// inline (`bash -c '…'`).
fn interpreter_target(name: &str, args: &[String]) -> String {
    let lower = name.to_ascii_lowercase();
    let inline_flag = |word: &str| -> bool {
        if SHELLS.contains(&lower.as_str()) {
            word.strip_prefix('-').is_some_and(|f| !f.is_empty() && f.contains('c') && f.chars().all(|c| c.is_ascii_lowercase()))
        } else if lower == "pwsh" || lower == "powershell" {
            word.eq_ignore_ascii_case("-c") || word.eq_ignore_ascii_case("-command")
        } else if lower == "cmd" {
            word.eq_ignore_ascii_case("/c")
        } else {
            false
        }
    };
    if let Some(at) = args.iter().position(|w| inline_flag(w))
        && at + 1 < args.len()
    {
        return command_target(&args[at + 1..].join(" ")).unwrap_or_else(|| name.to_string());
    }
    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        let next = args.get(i + 1);
        match word {
            "-m" if next.is_some() => return next.cloned().unwrap_or_default(),
            "-c" | "-e" | "--eval" | "-p" | "--print" => return name.to_string(),
            "-jar" if next.is_some() => return base_name(next.map(String::as_str).unwrap_or_default()).to_string(),
            "-W" | "-X" | "-I" => {
                i += 2;
                continue;
            }
            _ if is_flag(word) => {
                i += 1;
                continue;
            }
            _ => {}
        }
        if (name == "deno" || name == "bun") && matches!(word, "run" | "test" | "task") {
            let rest = plain_args(&args[i + 1..]);
            return match rest.first() {
                Some(first) if is_script(first) => base_name(first).to_string(),
                Some(first) => format!("{name} {word} {}", short_arg(first)),
                None => format!("{name} {word}"),
            };
        }
        return if is_script(word) || word.contains(['/', '\\']) {
            base_name(word).to_string()
        } else if name == "bun" {
            format!("bun {}", short_arg(word))
        } else {
            base_name(word).to_string()
        };
    }
    name.to_string()
}

fn segment_target(segment: &str) -> Option<String> {
    let trimmed = segment.trim();
    if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return command_target(inner);
    }
    let (name, args) = program_of(&split_words(segment))?;
    if name.is_empty() {
        return None;
    }
    if is_script(&name) {
        return Some(name);
    }
    if is_interpreter(&name) {
        return Some(interpreter_target(&name, &args));
    }
    // `git -C /work/repo status`: the folder isn't what it's doing.
    let args: Vec<String> = if name == "git" {
        args.iter().enumerate().filter(|(i, _)| !i.checked_sub(1).is_some_and(|p| args[p] == "-C" || args[p] == "-c")).map(|(_, w)| w.clone()).collect()
    } else {
        args
    };
    let plain = plain_args(&args);
    if let Some(site) = plain.iter().find_map(|w| site_of(w)) {
        return Some(format!("{name} {site}"));
    }
    let Some(first) = plain.first() else { return Some(name) };
    if RUNNERS.contains(&name.as_str())
        && RUNNER_VERBS.contains(&first.as_str())
        && let Some(second) = plain.get(1)
    {
        return Some(format!("{name} {first} {}", short_arg(second)));
    }
    Some(format!("{name} {}", short_arg(first)))
}

fn segment_program(segment: &str) -> String {
    program_of(&split_words(segment.strip_prefix('(').unwrap_or(segment))).map(|(name, _)| name).unwrap_or_default()
}

/// What a shell command is for, in a few words: "scrape.py", "git status", "curl api.github.com".
pub fn command_target(command: &str) -> Option<String> {
    let segments = split_segments(command);
    if segments.is_empty() {
        return None;
    }
    let names: Vec<String> = segments.iter().map(|s| segment_program(s)).collect();
    let main = names.iter().position(|n| !n.is_empty() && !PREPARING.contains(&n.as_str()) && !PLUMBING.contains(&n.as_str()));
    let fallback = names.iter().position(|n| !n.is_empty() && !PREPARING.contains(&n.as_str()));
    let target = segment_target(&segments[main.or(fallback).unwrap_or(0)])?;
    Some(cut(&target, TARGET_MAX)).filter(|t| !t.is_empty())
}

fn hash(value: &str) -> u32 {
    // FNV-1a over UTF-16, as their `hash` does, so both apps rotate the same way.
    let mut h: u32 = 2_166_136_261;
    for unit in value.encode_utf16() {
        h ^= u32::from(unit);
        h = h.wrapping_mul(16_777_619);
    }
    h
}

/// How long the working line holds its `step`th phrase: 4 to 6 seconds.
pub fn phrase_hold_ms(seed: &str, step: usize) -> f64 {
    f64::from(4000 + hash(&format!("{seed}#{step}")) % 2001)
}

/// The phrase shown at `step`: the first, then the alternates in an order of `seed`'s, then
/// round again.
pub fn phrase_at<'a>(phrases: &[&'a str], seed: &str, step: usize) -> &'a str {
    if phrases.len() < 2 || step == 0 {
        return phrases.first().copied().unwrap_or_default();
    }
    let mut rest: Vec<(u32, &str)> = phrases[1..].iter().enumerate().map(|(i, p)| (hash(&format!("{seed}|{i}")), *p)).collect();
    rest.sort_by_key(|(rank, _)| *rank);
    let mut cycle: Vec<&str> = rest.into_iter().map(|(_, p)| p).collect();
    cycle.push(phrases[0]);
    cycle[(step - 1) % cycle.len()]
}

/// Which phrase is up after `held_ms` in this phase.
pub fn phrase_step(seed: &str, held_ms: f64) -> usize {
    let mut step = 0;
    let mut until = phrase_hold_ms(seed, 0);
    while held_ms >= until && step < 100_000 {
        step += 1;
        until += phrase_hold_ms(seed, step);
    }
    step
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_read_as_what_they_are_for() {
        // Their table (`step-summary.test.ts`), case for case.
        for (command, target) in [
            ("python3 scrape.py --pages 40", "scrape.py"),
            ("cd ~/projects/acme && python3 scrape.py --pages 40 --out leads.csv", "scrape.py"),
            ("pnpm test", "pnpm test"),
            ("npm run build", "npm run build"),
            ("uv run scripts/report.py", "uv run report.py"),
            ("python -m pytest tests/unit -x", "pytest"),
            ("node ./scripts/build.mjs --prod", "build.mjs"),
            ("bash scripts/deploy.sh staging", "deploy.sh"),
            ("./scrape.py", "scrape.py"),
            ("/bin/zsh -lc 'cd /work && make -j 8 build'", "make build"),
            ("git -C /work/repo status --short", "git status"),
            ("sudo -u www-data python3 /srv/app/migrate.py", "migrate.py"),
            ("timeout -s KILL 300 node crawl.js", "crawl.js"),
            ("cat leads.csv | python analyze.py", "analyze.py"),
            ("curl -sS -H 'Accept: application/json' https://api.github.com/repos/x/y", "curl api.github.com"),
            ("sleep 600", "sleep 600"),
            ("ls -la", "ls"),
            ("(cd web && pnpm build)", "pnpm build"),
            ("powershell.exe -Command \"python C:\\work\\scrape.py\"", "scrape.py"),
            ("python app.py 2>&1 | tee run.log", "app.py"),
            // Catbot's own.
            ("cargo test -q -p catbot", "cargo test"),
            ("for f in *.png; do echo $f; done", "for f"),
        ] {
            assert_eq!(command_target(command).as_deref(), Some(target), "{command}");
        }
    }

    #[test]
    fn an_assignment_never_shows() {
        assert_eq!(command_target("DATABASE_URL=postgres://ada:hunter2@db/leads REGION=eu python3 scrape.py").as_deref(), Some("scrape.py"));
        assert_eq!(command_target("export API_HOST=internal.example && env -i FOO=bar node run.js").as_deref(), Some("run.js"));
        assert_eq!(command_target("make deploy STAGE=prod").as_deref(), Some("make deploy"));
        assert_eq!(command_target("   "), None);
    }

    #[test]
    fn a_long_name_is_cut() {
        let target = command_target(&format!("python3 {}.py", "very_long_script_name_".repeat(6))).unwrap();
        assert!(target.chars().count() <= TARGET_MAX && target.ends_with('…'), "{target}");
    }

    #[test]
    fn steps_in_plain_words() {
        let words = |t: &str, s: &str| {
            let w = step_words(t, s);
            (w.now, w.done)
        };
        assert_eq!(words("Bash", "python3 scrape.py --pages 40"), ("Running scrape.py".into(), "Ran scrape.py".into()));
        assert_eq!(words("Bash", ""), ("Running a command".into(), "Ran a command".into()));
        assert_eq!(words("Read", "/home/moo/notes/plan.md"), ("Reading plan.md".into(), "Read plan.md".into()));
        assert_eq!(words("Write", "src/main.rs"), ("Writing main.rs".into(), "Wrote main.rs".into()));
        assert_eq!(words("Edit", "C:\\work\\app.py"), ("Editing app.py".into(), "Edited app.py".into()));
        assert_eq!(words("WebSearch", "rust dioxus signals"), ("Searching the web for “rust dioxus signals”".into(), "Searched the web for “rust dioxus signals”".into()));
        assert_eq!(words("WebFetch", "https://www.example.com/a?b=1"), ("Reading example.com".into(), "Read example.com".into()));
        assert_eq!(words("Grep", "TODO"), ("Searching".into(), "Searched files".into()));
        assert_eq!(words("mcp__catbot__delegate_bot", "Kiwi"), ("Handing off a task".into(), "Handed off a task".into()));
        assert_eq!(words("mcp__notes__list_open_items", ""), ("Using list open items".into(), "Used list open items".into()));
        assert_eq!(step_words("Bash", "ls").alternates, &["Checking the output"]);
    }

    #[test]
    fn phrases_rotate_through_their_alternates() {
        let phrases = ["Running scrape.py", "Checking the output"];
        assert_eq!(phrase_at(&phrases, "s", 0), "Running scrape.py");
        assert_eq!(phrase_at(&phrases, "s", 1), "Checking the output");
        assert_eq!(phrase_at(&phrases, "s", 2), "Running scrape.py");
        assert_eq!(phrase_at(&["Only"], "s", 5), "Only");
        let hold = phrase_hold_ms("s", 0);
        assert!((4000.0..=6000.0).contains(&hold));
        assert_eq!(phrase_step("s", 0.0), 0);
        assert_eq!(phrase_step("s", hold), 1);
        // All eight of thinking's alternates come round before the first does again.
        let mut thinking = vec![THINKING];
        thinking.extend_from_slice(THINKING_ALTERNATES);
        let seen: std::collections::HashSet<_> = (1..=thinking.len()).map(|s| phrase_at(&thinking, "x", s)).collect();
        assert_eq!(seen.len(), thinking.len());
    }
}
