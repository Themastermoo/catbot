//! Import from MausBot (stage 36.10): Catbot reads the MausBot installation on this computer
//! (its data folder, `~/.openmausbot`, or `OMB_DATA_DIR`) and, after a review, makes a bot of each
//! of its bots with what surrounds it.
//!
//! Moo's choices (2026-12-04): setup and memory only, no chats; each bot's work folder is copied
//! in (MausBot's stays as it is); a bot keeps its AI where Catbot has the same one (else Catbot's
//! default) and starts out asking before it acts; running the import again skips what it already
//! brought over (a bot deleted here since is offered again).
//!
//! What comes over, per bot: name, role, description, instructions, colour and picture; its AI;
//! its work folder (copied, leaving out sign-ins, caches and anything that can hold a key); its
//! MEMORY.md, into its memory note; its skills, into the skills library and switched on for it;
//! its routines on a clock, as paused schedules (the rest go in its memory note). Then the rooms
//! become channels (members, lead, shared instructions), the sidebar sections become departments
//! (with their chiefs and their team memory), and a Chief of Staff outside any section can become
//! Catbot's. About me goes into the memory vault. Chats, keys, connected apps and approvals never
//! come over. MausBot's data is only read: nothing in it changes.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::http::{Method, StatusCode};
use chrono::{Local, TimeZone};
use serde_json::{Value, json};

use super::triggers::Schedule;
use super::{Answer, App, bad, fail};

/// Settings key: what was brought over, MausBot id → Catbot id, for bots and channels.
const KEPT: &str = "mausbot-imported";
/// The most a file read from MausBot's records may be.
const MOST_RECORD: u64 = 64 * 1024 * 1024;
/// The most of a MEMORY.md (or About me) taken into a note, in characters.
const MOST_NOTE: usize = 40_000;
/// Files the review counts in a work folder before it stops counting.
const MOST_COUNTED: usize = 200_000;
/// Folders in a work folder never copied: sign-ins, caches, what MausBot keeps for itself.
const SKIPPED_FOLDERS: [&str; 6] = [".browser-profiles", ".cache", "node_modules", "home", "container", "elsewhere"];
/// Files in a work folder never copied: MausBot's own bookkeeping, and sign-ins.
const SKIPPED_FILES: [&str; 6] = ["lockfile", "sessions.json", "mcp-oauth.json", "x.json", "lent.json", "webhooks.json"];

/// MausBot's data folder: `CATBOT_MAUSBOT_DIR` (tests), else MausBot's own `OMB_DATA_DIR`, else
/// `.openmausbot` in the home folder (on every system).
pub fn folder() -> PathBuf {
    for key in ["CATBOT_MAUSBOT_DIR", "OMB_DATA_DIR"] {
        if let Some(dir) = std::env::var_os(key).filter(|d| !d.is_empty()) {
            return PathBuf::from(dir);
        }
    }
    crate::store::user_home().join(".openmausbot")
}

/// A file that can hold a key or password, by its name.
fn holds_keys(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx", ".keystore", ".jks"].iter().any(|e| lower.ends_with(e))
        || lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || lower.starts_with("id_ecdsa")
        || [".netrc", ".npmrc", ".pypirc", ".git-credentials", "credentials.json", "credentials"].contains(&lower.as_str())
}

/// One of MausBot's JSON records, when it's there and reads.
fn record(dir: &Path, name: &str) -> Option<Value> {
    let path = dir.join(name);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MOST_RECORD {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A text file, at most `most` characters of it.
fn text_file(path: &Path, most: usize) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MOST_RECORD {
        return None;
    }
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(if text.chars().count() > most { format!("{}\n\n…", text.chars().take(most).collect::<String>()) } else { text })
}

fn text(value: &Value) -> String {
    value.as_str().map(str::trim).unwrap_or_default().to_string()
}

fn about(bot: &MausBot) -> String {
    let source = if bot.description.is_empty() { &bot.soul } else { &bot.description };
    let words: Vec<&str> = source.split_whitespace().collect();
    if words.len() > 40 { format!("{}…", words[..40].join(" ")) } else { words.join(" ") }
}

/// A MausBot id as safe to use in a path.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// ---- Reading MausBot ----

#[derive(Debug, Clone, Default)]
struct Routine {
    name: String,
    prompt: String,
    schedule: Option<Schedule>,
    /// How MausBot said when, for one Catbot can't schedule.
    when: String,
    enabled: bool,
    /// A routine that runs in a room, which Catbot's schedules can't do.
    room: bool,
}

#[derive(Debug, Clone, Default)]
struct MausBot {
    id: String,
    name: String,
    title: String,
    description: String,
    soul: String,
    color: Option<String>,
    picture: Option<PathBuf>,
    zoom: Option<f64>,
    focus: (Option<f64>, Option<f64>),
    /// Catbot's AI and model for it, when Catbot has the same AI.
    ai: Option<(String, Option<String>)>,
    /// The AI it ran on in MausBot, in words.
    was: String,
    section: String,
    chief: bool,
    workspace: PathBuf,
    skills: Vec<PathBuf>,
    routines: Vec<Routine>,
}

#[derive(Debug, Clone, Default)]
struct Room {
    id: String,
    name: String,
    members: Vec<String>,
    lead: Option<String>,
    bulletin: String,
    description: String,
}

#[derive(Debug, Default)]
struct Install {
    bots: Vec<MausBot>,
    rooms: Vec<Room>,
    /// Section name → its accepted team-memory lines.
    team_memory: BTreeMap<String, Vec<String>>,
    about_me: Option<String>,
}

/// MausBot's AI as Catbot's: the agent programs both run, and the chat APIs.
fn ai_of(selection: &Value) -> (Option<(String, Option<String>)>, String) {
    let instance = text(&selection["instanceId"]);
    let model = text(&selection["model"]);
    let was = match (instance.is_empty(), model.is_empty()) {
        (true, _) => String::new(),
        (false, true) => instance.clone(),
        (false, false) => format!("{instance} ({model})"),
    };
    let lower = instance.to_lowercase();
    let base = lower.split([':', '/']).next().unwrap_or_default();
    let candidates = [base.to_string(), base.split('-').next().unwrap_or_default().to_string()];
    let engine = candidates.iter().find_map(|c| {
        let id = match c.as_str() {
            "claude" | "claude-code" => crate::engines::CLAUDE,
            "codex" => crate::engines::CODEX,
            "grok" => crate::engines::GROK_CLI,
            other => other,
        };
        crate::engines::find(id)
    });
    let plain = |m: &str| !m.is_empty() && m.len() <= 128 && m.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/@[]".contains(c));
    let ai = engine.map(|e| (e.id.to_string(), plain(&model).then(|| model.clone())));
    (ai, was)
}

/// A schedule of MausBot's as Catbot's. Days: MausBot counts Sunday 0, Catbot Monday 1 … Sunday 7.
fn schedule_of(schedule: &Value) -> Option<Schedule> {
    let days = |v: &Value| -> Option<Vec<u32>> {
        let mut days: Vec<u32> = v.as_array()?.iter().filter_map(Value::as_u64).filter(|d| *d < 7).map(|d| if d == 0 { 7 } else { d as u32 }).collect();
        days.sort_unstable();
        days.dedup();
        (!days.is_empty()).then_some(days)
    };
    let local = |ms: i64| Local.timestamp_millis_opt(ms).single().map(|t| t.format("%Y-%m-%dT%H:%M").to_string());
    let made = match schedule["type"].as_str()? {
        "daily" => Schedule::Weekly { time: text(&schedule["time"]), days: days(&schedule["weekdays"]).unwrap_or_else(|| (1..=7).collect()) },
        "once" => Schedule::Once { at: local(schedule["at"].as_i64()?)? },
        "interval" => {
            let days = days(&schedule["weekdays"]).filter(|d| d.len() < 7);
            let window = &schedule["window"];
            Schedule::Interval {
                every_minutes: u32::try_from(schedule["everyMinutes"].as_u64()?).ok()?,
                start: local(schedule["anchorAt"].as_i64().unwrap_or_else(|| Local::now().timestamp_millis()))?,
                days,
                from: window["start"].as_str().map(str::to_string),
                to: window["end"].as_str().map(str::to_string),
            }
        }
        "cron" => super::grok_move::from_cron(schedule["expression"].as_str()?, schedule["timeZone"].as_str().and_then(|z| z.parse().ok()))?,
        _ => return None,
    };
    made.check().ok().map(|_| made)
}

/// How MausBot said when, for the review and the memory note.
fn when_words(schedule: &Value) -> String {
    match schedule["type"].as_str().unwrap_or_default() {
        "cron" => format!("cron {}", text(&schedule["expression"])),
        "limit-reset" | "limitReset" => "when a usage limit resets".into(),
        "" => "no schedule".into(),
        other => other.to_string(),
    }
}

/// The skill folders in a work folder: `.claude/skills/<name>/SKILL.md` and `skills/<name>/SKILL.md`.
fn skill_folders(workspace: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in [workspace.join(".claude").join("skills"), workspace.join("skills")] {
        let mut here: Vec<PathBuf> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .filter(|p| p.join("SKILL.md").is_file())
            .collect();
        here.sort();
        for path in here {
            let name = path.file_name().map(|n| n.to_os_string());
            if !found.iter().any(|f: &PathBuf| f.file_name().map(|n| n.to_os_string()) == name) {
                found.push(path);
            }
        }
    }
    found
}

fn read_install(dir: &Path) -> Result<Install, String> {
    let bots_file = record(dir, "bots.json").ok_or_else(|| format!("no MausBot bots in {}", dir.display()))?;
    let list = bots_file.as_array().or(bots_file["bots"].as_array()).ok_or("MausBot's bots.json doesn't read")?;
    let mut routines_by_bot: BTreeMap<String, Vec<Routine>> = BTreeMap::new();
    if let Some(file) = record(dir, "routines.json") {
        for r in file["routines"].as_array().or(file.as_array()).into_iter().flatten() {
            let prompt = text(&r["prompt"]);
            let bot = text(&r["botId"]);
            if prompt.is_empty() || bot.is_empty() {
                continue;
            }
            let room = r["groupId"].is_string() || r["target"] == "room-goal";
            routines_by_bot.entry(bot).or_default().push(Routine {
                name: text(&r["name"]),
                prompt,
                schedule: if room { None } else { schedule_of(&r["schedule"]) },
                when: when_words(&r["schedule"]),
                enabled: r["enabled"] != false,
                room,
            });
        }
    }
    let mut bots = Vec::new();
    for b in list {
        let id = text(&b["id"]);
        // Stand-ins for bots that live elsewhere, and bots moved away, aren't this computer's.
        if !safe_id(&id) || b["home"].is_object() || b["movedTo"].is_object() || text(&b["name"]).is_empty() {
            continue;
        }
        let (ai, was) = ai_of(&b["modelSelection"]);
        let picture = b["avatarUrl"]
            .as_str()
            .and_then(|u| u.strip_prefix("/api/attachments/"))
            .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !n.contains(".."))
            .map(|n| dir.join("attachments").join(n))
            .filter(|p| p.is_file());
        let workspace = dir.join("workspaces").join(&id);
        let soul = {
            let saved = text(&b["soul"]);
            if saved.is_empty() { text_file(&dir.join("bots").join(&id).join("SOUL.md"), 24_000).unwrap_or_default() } else { saved }
        };
        bots.push(MausBot {
            name: text(&b["name"]),
            title: text(&b["title"]),
            description: text(&b["description"]),
            soul,
            color: b["color"].as_str().filter(|c| crate::store::COLORS.contains(c)).map(str::to_string),
            picture,
            zoom: b["avatarZoom"].as_f64(),
            focus: (b["avatarFocusX"].as_f64(), b["avatarFocusY"].as_f64()),
            ai,
            was,
            section: text(&b["section"]),
            chief: b["chiefOfStaff"] == true,
            skills: skill_folders(&workspace),
            routines: routines_by_bot.remove(&id).unwrap_or_default(),
            workspace,
            id,
        });
    }
    let mut rooms = Vec::new();
    if let Some(groups) = record(dir, "groups.json") {
        for g in groups.as_array().or(groups["groups"].as_array()).into_iter().flatten() {
            // Direct messages between bots are made again here as they're needed.
            if g["dm"] == true {
                continue;
            }
            let members: Vec<String> = g["memberIds"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|m| bots.iter().any(|b| &b.id == m)).map(str::to_string).collect();
            let responder = &g["defaultResponder"];
            let lead = (responder["kind"] == "member").then(|| text(&responder["botId"])).or_else(|| (responder["kind"] == "auto").then(|| text(&responder["fallbackBotId"]))).filter(|l| members.contains(l));
            rooms.push(Room { id: text(&g["id"]), name: text(&g["name"]), members, lead, bulletin: text(&g["bulletin"]), description: text(&g["description"]) });
        }
    }
    let mut team_memory = BTreeMap::new();
    if let Some(file) = record(dir, "team-memory.json") {
        for (section, entries) in file["sections"].as_object().into_iter().flatten() {
            let lines: Vec<String> = entries
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| e["status"] == "accepted")
                .map(|e| {
                    let detail = text(&e["detail"]);
                    format!("- **{}** ({}){}", text(&e["name"]), text(&e["kind"]), if detail.is_empty() { String::new() } else { format!(": {}", detail.split_whitespace().collect::<Vec<_>>().join(" ")) })
                })
                .collect();
            if !lines.is_empty() {
                team_memory.insert(section.clone(), lines);
            }
        }
    }
    let about_me = std::fs::read_dir(dir.join("people"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| record(&e.path(), "about.json"))
        .map(|v| text(&v["aboutMe"]))
        .find(|t| !t.is_empty())
        .map(|t| t.chars().take(MOST_NOTE).collect());
    Ok(Install { bots, rooms, team_memory, about_me })
}

// ---- Work folders ----

#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    files: usize,
    bytes: u64,
    /// Files left behind because they can hold a key.
    keys: usize,
}

/// Walks a work folder as the copy would, calling `each` with every file to copy and where it goes.
fn walk(from: &Path, inside: &Path, tally: &mut Tally, each: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(from)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if tally.files >= MOST_COUNTED {
            return Ok(());
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let kind = entry.file_type()?;
        let at = inside.join(&name);
        // Links could reach anywhere: never followed.
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            let skills = (inside.as_os_str().is_empty() && name == "skills") || (inside == Path::new(".claude") && name == "skills");
            if (inside.as_os_str().is_empty() && SKIPPED_FOLDERS.contains(&name.as_str())) || skills {
                continue;
            }
            walk(&entry.path(), &at, tally, each)?;
        } else if kind.is_file() {
            if inside.as_os_str().is_empty() && SKIPPED_FILES.contains(&name.as_str()) {
                continue;
            }
            if holds_keys(&name) {
                tally.keys += 1;
                continue;
            }
            tally.files += 1;
            tally.bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            each(&entry.path(), &at)?;
        }
    }
    Ok(())
}

fn measure(workspace: &Path) -> Tally {
    let mut tally = Tally::default();
    if workspace.is_dir() {
        let _ = walk(workspace, Path::new(""), &mut tally, &mut |_, _| Ok(()));
    }
    tally
}

/// Copies a work folder into a bot's folder; files already there are left as they are.
fn copy_in(workspace: &Path, to: &Path) -> std::io::Result<Tally> {
    let mut tally = Tally::default();
    if !workspace.is_dir() {
        return Ok(tally);
    }
    walk(workspace, Path::new(""), &mut tally, &mut |from, inside| {
        let target = to.join(inside);
        if target.exists() {
            return Ok(());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(from, target).map(|_| ())
    })?;
    Ok(tally)
}

// ---- What was brought over ----

fn kept(app: &App) -> Value {
    app.with_store(|store| store.setting(KEPT)).flatten().unwrap_or_else(|| json!({ "bots": {}, "channels": {} }))
}

/// The Catbot bot a MausBot bot became, while it's still here.
fn brought(app: &App, kept: &Value, maus_id: &str) -> Option<String> {
    let id = kept["bots"][maus_id].as_str()?;
    app.with_store(|store| store.bot_by_id(id)).flatten().map(|b| b.id)
}

fn brought_channel(app: &App, kept: &Value, maus_id: &str) -> bool {
    kept["channels"][maus_id].as_str().is_some_and(|id| app.with_store(|store| store.channel(id)).flatten().is_some())
}

// ---- The review ----

fn ai_words(bot: &MausBot) -> String {
    match &bot.ai {
        Some((engine, model)) => {
            let name = crate::engines::find(engine).map(|e| e.name).unwrap_or(engine.as_str());
            match model {
                Some(m) => format!("{name} ({m})"),
                None => name.to_string(),
            }
        }
        None if bot.was.is_empty() => "Catbot's default AI".into(),
        None => format!("Catbot's default AI (MausBot used {}, which Catbot doesn't have)", bot.was),
    }
}

fn plan(app: &App, dir: &Path, install: &Install) -> Value {
    let kept = kept(app);
    let taken: Vec<String> = app.with_store(|store| store.bots()).unwrap_or_default().into_iter().map(|b| b.name.to_lowercase()).collect();
    let name_of = |id: &str| install.bots.iter().find(|b| b.id == id).map(|b| b.name.clone()).unwrap_or_else(|| id.to_string());
    let bots: Vec<Value> = install
        .bots
        .iter()
        .map(|b| {
            let tally = measure(&b.workspace);
            json!({
                "key": b.id,
                "name": b.name,
                "title": b.title,
                "about": about(b),
                "color": b.color,
                "picture": b.picture.is_some(),
                "ai": ai_words(b),
                "team": (!b.section.is_empty()).then(|| b.section.clone()),
                "chief": b.chief,
                "memory": b.workspace.join("MEMORY.md").is_file(),
                "files": tally.files,
                "bytes": tally.bytes,
                "keyFiles": tally.keys,
                "skills": b.skills.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).collect::<Vec<_>>(),
                "schedules": b.routines.iter().filter(|r| r.schedule.is_some()).map(|r| json!({ "name": r.name, "when": r.schedule.as_ref().map(super::grok_move::in_words) })).collect::<Vec<_>>(),
                "otherRoutines": b.routines.iter().filter(|r| r.schedule.is_none()).count(),
                "imported": brought(app, &kept, &b.id).is_some(),
                "nameTaken": taken.contains(&b.name.to_lowercase()),
            })
        })
        .collect();
    let channels: Vec<Value> = install
        .rooms
        .iter()
        .filter(|r| !r.members.is_empty())
        .map(|r| json!({ "key": r.id, "name": r.name, "members": r.members.iter().map(|m| name_of(m)).collect::<Vec<_>>(), "lead": r.lead.as_deref().map(name_of), "imported": brought_channel(app, &kept, &r.id) }))
        .collect();
    let mut teams: Vec<String> = install.bots.iter().filter(|b| !b.section.is_empty()).map(|b| b.section.clone()).collect();
    teams.dedup();
    teams.sort();
    teams.dedup();
    let chief = install.bots.iter().find(|b| b.chief && b.section.is_empty()).or_else(|| install.bots.iter().find(|b| b.chief));
    json!({
        "found": true,
        "folder": dir.display().to_string(),
        "bots": bots,
        "channels": channels,
        "teams": teams,
        "chief": chief.map(|c| json!({ "key": c.id, "name": c.name })),
        "aboutMe": install.about_me.is_some(),
        "safety": "Brought-over bots start out asking before they act. Each one's work folder is copied, leaving out sign-ins, caches and files that can hold keys; MausBot's own folders aren't changed. Schedules come in paused, so a routine doesn't run in both apps: switch on the ones you want. Chats, keys, connected apps and approvals never come over.",
    })
}

// ---- The import ----

/// Its memory note: what MausBot's MEMORY.md held, and the routines Catbot can't schedule.
fn note_for(bot: &MausBot, unscheduled: &[&Routine]) -> Option<String> {
    let mut text = String::new();
    if let Some(memory) = text_file(&bot.workspace.join("MEMORY.md"), MOST_NOTE) {
        text.push_str(&format!("### What I remembered\n\n{memory}\n\n"));
        if bot.workspace.join("memory").is_dir() {
            text.push_str("My topic notes from MausBot are in my folder, under `memory/`.\n\n");
        }
    }
    if !unscheduled.is_empty() {
        text.push_str("### Routines to set up again (in Triggers)\n\n");
        for r in unscheduled {
            let name = if r.name.is_empty() { "routine" } else { &r.name };
            let why = if r.room { "ran in a room".to_string() } else { r.when.clone() };
            let prompt: String = r.prompt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(600).collect();
            text.push_str(&format!("- **{name}** ({why}{}): {prompt}\n", if r.enabled { "" } else { "; paused in MausBot" }));
        }
        text.push('\n');
    }
    (!text.is_empty()).then(|| format!("\n## Brought over from MausBot ({})\n\n{}", Local::now().format("%Y-%m-%d"), text.trim_end()))
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(format!("{text}\n").as_bytes())
}

/// A skill folder into the library. The same skill already there is shared; another of the same
/// name keeps the library's, and None says so.
fn add_skill(app: &App, from: &Path) -> Result<Option<String>, String> {
    let text = std::fs::read_to_string(from.join("SKILL.md")).map_err(|e| e.to_string())?;
    let wanted = super::skills::parse(&text)?;
    let library = app.with_store(|store| Ok(super::skills::library(store))).unwrap_or_default();
    match library.iter().find(|s| s.name == wanted.name) {
        Some(have) if have.body == wanted.body && have.description == wanted.description => Ok(Some(wanted.name)),
        Some(_) => Ok(None),
        None => {
            app.try_store(|store| super::skills::save_folder(store, from).map_err(Into::into)).map_err(|e| e.to_string())?;
            Ok(Some(wanted.name))
        }
    }
}

fn import(app: &Arc<App>, dir: &Path, install: &Install, leave: &[String], make_chief: bool) -> Result<Value, (StatusCode, String)> {
    let mut kept = kept(app);
    let mut made: Vec<(String, crate::store::Bot)> = Vec::new();
    let mut report = Vec::new();
    for maus in install.bots.iter().filter(|b| !leave.contains(&b.id)) {
        if brought(app, &kept, &maus.id).is_some() {
            continue;
        }
        let mut wanted = json!({ "name": maus.name, "soul": maus.soul, "approvalMode": "ask" });
        if let Some(color) = &maus.color {
            wanted["color"] = json!(color);
        }
        if let Some((engine, model)) = &maus.ai {
            wanted["modelSelection"] = json!({ "instanceId": engine, "model": model });
        }
        let made_bot = match super::make_bot(app, &wanted) {
            Ok(bot) => bot,
            // An AI Catbot can't run here: the default one instead.
            Err(_) if maus.ai.is_some() => {
                wanted.as_object_mut().map(|w| w.remove("modelSelection"));
                super::make_bot(app, &wanted)?
            }
            Err(err) => return Err(err),
        };
        let bot = made_bot;
        let mut profile = json!({});
        if !maus.title.is_empty() {
            profile["title"] = json!(maus.title.chars().take(super::profiles::TITLE_MAX).collect::<String>());
        }
        if !maus.description.is_empty() {
            profile["description"] = json!(maus.description.chars().take(super::profiles::DESCRIPTION_MAX).collect::<String>());
        }
        if let Err((_, err)) = super::profiles::patch(app, &bot.id, &profile) {
            eprintln!("catbot: couldn't give {} its role from MausBot: {err}", bot.name);
        }
        let mut pictured = false;
        if let Some(bytes) = maus.picture.as_ref().and_then(|p| std::fs::read(p).ok()) {
            match super::profiles::keep_picture(app, &bot.id, &bytes) {
                Ok(_) => {
                    pictured = true;
                    let framing = json!({ "avatarZoom": maus.zoom.map(|z| z.clamp(1.0, 3.0)), "avatarFocusX": maus.focus.0.map(|x| x.clamp(0.0, 1.0)), "avatarFocusY": maus.focus.1.map(|y| y.clamp(0.0, 1.0)) });
                    let framing: serde_json::Map<String, Value> = framing.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
                    let _ = super::profiles::patch(app, &bot.id, &Value::Object(framing));
                }
                Err((_, err)) => eprintln!("catbot: couldn't give {} its picture from MausBot: {err}", bot.name),
            }
        }

        // Its work folder.
        let copied = match copy_in(&maus.workspace, &bot.folder) {
            Ok(tally) => tally,
            Err(err) => {
                eprintln!("catbot: couldn't copy all of {}'s folder from MausBot: {err}", bot.name);
                Tally::default()
            }
        };

        // Its skills, switched on for it as they were.
        let mut skills = Vec::new();
        let mut clashes = Vec::new();
        for folder in &maus.skills {
            match add_skill(app, folder) {
                Ok(Some(name)) => skills.push(name),
                Ok(None) => clashes.push(folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                Err(err) => eprintln!("catbot: couldn't bring over {}'s skill {}: {err}", bot.name, folder.display()),
            }
        }
        if !skills.is_empty() {
            let mut using = app.with_store(|store| Ok(super::skills::of(store, &bot.id))).unwrap_or_default();
            using.extend(skills.iter().cloned());
            using.dedup();
            if let Err(err) = app.try_store(|store| super::skills::set(store, &bot.id, &json!(using)).map_err(Into::into)) {
                eprintln!("catbot: couldn't switch on {}'s skills: {err}", bot.name);
            }
        }

        // Its routines: those on a clock as paused schedules, the rest in its memory note.
        let mut schedules = 0;
        let mut unscheduled: Vec<&Routine> = Vec::new();
        for routine in &maus.routines {
            let Some(schedule) = &routine.schedule else {
                unscheduled.push(routine);
                continue;
            };
            let name: String = if routine.name.is_empty() { "Routine from MausBot".to_string() } else { routine.name.chars().take(80).collect() };
            let body = json!({ "botId": bot.id, "kind": "schedule", "name": name, "prompt": routine.prompt.chars().take(20_000).collect::<String>(), "schedule": schedule, "enabled": false });
            match super::triggers::create(app, &body, "mausbot-import") {
                Ok(_) => schedules += 1,
                Err(err) => {
                    eprintln!("catbot: couldn't bring over {}'s routine {name}: {err}", bot.name);
                    unscheduled.push(routine);
                }
            }
        }

        let mut noted = false;
        if let Some(text) = note_for(maus, &unscheduled) {
            let path = match &app.memory {
                Some(memory) => memory.join(crate::memory::bot_note(&bot)),
                None => bot.folder.join("MAUSBOT-NOTES.md"),
            };
            match append(&path, &text) {
                Ok(()) => noted = true,
                Err(err) => eprintln!("catbot: couldn't write {}'s notes from MausBot: {err}", bot.name),
            }
        }

        kept["bots"][&maus.id] = json!(bot.id);
        report.push(json!({
            "id": bot.id, "name": bot.name, "ai": ai_words(maus), "picture": pictured, "files": copied.files, "bytes": copied.bytes,
            "keyFiles": copied.keys, "skills": skills, "skillClashes": clashes, "schedules": schedules, "otherRoutines": unscheduled.len(), "noted": noted,
        }));
        made.push((maus.id.clone(), bot));
    }
    // Kept as each import ends, so a second one skips what came over.
    app.try_store(|store| store.set_setting(KEPT, &kept)).map_err(fail)?;

    // Every bot of this import or an earlier one, by MausBot id.
    let earlier = kept.clone();
    let id_of = |maus_id: &str| made.iter().find(|(m, _)| m == maus_id).map(|(_, b)| b.id.clone()).or_else(|| brought(app, &earlier, maus_id));

    // Rooms as channels.
    let mut channels = Vec::new();
    for room in &install.rooms {
        if room.id.is_empty() || brought_channel(app, &kept, &room.id) {
            continue;
        }
        let members: Vec<String> = room.members.iter().filter_map(|m| id_of(m)).collect();
        // Only a room some of this import's bots are in: one wholly left out stays left out.
        if members.is_empty() || !room.members.iter().any(|m| made.iter().any(|(id, _)| id == m)) {
            continue;
        }
        let lead = room.lead.as_deref().and_then(id_of).filter(|l| members.contains(l));
        let name = if room.name.is_empty() { "Channel from MausBot".to_string() } else { room.name.clone() };
        let (_, answer) = super::channels::create(app, &json!({ "name": name, "members": members, "lead": lead }))?;
        if let Some(id) = answer["bot"]["id"].as_str() {
            let mut shared = room.bulletin.clone();
            if !room.description.is_empty() && !shared.contains(&room.description) {
                shared = if shared.is_empty() { room.description.clone() } else { format!("{}\n\n{shared}", room.description) };
            }
            if !shared.is_empty()
                && let Some(channel) = app.try_store(|store| store.channel(id)).map_err(fail)?
            {
                super::channels::change(app, channel, json!({ "soul": shared }))?;
            }
            kept["channels"][&room.id] = json!(id);
        }
        channels.push(name);
    }
    app.try_store(|store| store.set_setting(KEPT, &kept)).map_err(fail)?;

    // Sections as departments, with their chiefs and their team memory.
    let mut teams: BTreeMap<String, (Vec<String>, Option<String>)> = BTreeMap::new();
    for (maus_id, bot) in &made {
        let Some(maus) = install.bots.iter().find(|b| &b.id == maus_id) else { continue };
        if maus.section.is_empty() {
            continue;
        }
        let entry = teams.entry(maus.section.clone()).or_default();
        entry.0.push(bot.id.clone());
        if maus.chief {
            entry.1 = Some(bot.id.clone());
        }
    }
    let mut departments = Vec::new();
    for (section, (bots, chief)) in &teams {
        match super::departments::bring_in(app, section, bots, chief.as_deref()) {
            Ok(name) => {
                if let (Some(vault), Some(lines)) = (&app.memory, install.team_memory.get(section)) {
                    let _ = append(&vault.join(super::departments::memory_note(&name)), &format!("\n## Team memory from MausBot ({})\n\n{}", Local::now().format("%Y-%m-%d"), lines.join("\n")));
                }
                departments.push(name);
            }
            Err((_, err)) => eprintln!("catbot: couldn't make the department {section}: {err}"),
        }
    }
    // The whole team's memory, and About me, in the vault.
    if let Some(vault) = &app.memory
        && !made.is_empty()
    {
        if let Some(lines) = install.team_memory.get("") {
            let _ = append(&vault.join(super::departments::memory_note(super::departments::GENERAL)), &format!("\n## Team memory from MausBot ({})\n\n{}", Local::now().format("%Y-%m-%d"), lines.join("\n")));
        }
        if let Some(about) = &install.about_me {
            let path = vault.join("About me.md");
            if !path.exists() {
                let _ = append(&path, "---\ntags: [catbot, person]\n---\n\n# About me\n\nWhat the bots know about the person they work for.\n");
            }
            let _ = append(&path, &format!("\n## From MausBot ({})\n\n{about}", Local::now().format("%Y-%m-%d")));
        }
    }

    // The Chief of Staff: one outside any section, when asked for.
    let mut chief = None;
    if make_chief
        && let Some((_, bot)) = made.iter().find(|(m, _)| install.bots.iter().any(|b| &b.id == m && b.chief && b.section.is_empty()))
    {
        super::chief::make_chief(app, &bot.id);
        chief = Some(bot.name.clone());
    }
    if !made.is_empty() {
        app.hub.send(json!({ "kind": "skills" }));
        app.hub.send(json!({ "kind": "triggers" }));
    }
    eprintln!("catbot: brought over {} bot(s), {} channel(s) and {} department(s) from MausBot in {}", made.len(), channels.len(), departments.len(), dir.display());
    Ok(json!({ "bots": report, "channels": channels, "departments": departments, "chief": chief, "aboutMe": install.about_me.is_some() && app.memory.is_some() && !made.is_empty() }))
}

/// `GET /api/mausbot`: what's in the MausBot installation on this computer, for the review
/// (`found: false` when there's none).
/// `POST /api/mausbot/import` `{ leaveOut: [MausBot bot ids], makeChief }`: brings it over.
pub async fn route(app: &Arc<App>, method: &Method, rest: &[&str], body: Option<Value>) -> Answer {
    let dir = folder();
    match (method, rest) {
        (&Method::GET, []) => {
            let app = app.clone();
            let found = tokio::task::spawn_blocking(move || match read_install(&dir) {
                Ok(install) => plan(&app, &dir, &install),
                Err(why) => json!({ "found": false, "folder": dir.display().to_string(), "why": why }),
            })
            .await
            .map_err(|e| fail(e.to_string()))?;
            Ok((StatusCode::OK, found))
        }
        (&Method::POST, ["import"]) => {
            let body = body.unwrap_or(Value::Null);
            let leave: Vec<String> = body["leaveOut"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            let make_chief = body["makeChief"] == true;
            let app = app.clone();
            tokio::task::spawn_blocking(move || {
                let install = read_install(&dir).map_err(bad)?;
                if install.bots.iter().all(|b| leave.contains(&b.id)) {
                    return Err(bad("every bot is left out"));
                }
                import(&app, &dir, &install, &leave, make_chief).map(|made| (StatusCode::CREATED, made))
            })
            .await
            .map_err(|e| fail(e.to_string()))?
        }
        _ => Err((StatusCode::NOT_FOUND, "no such MausBot route".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mausbot_ais_become_catbots_where_it_has_them() {
        assert_eq!(ai_of(&json!({ "instanceId": "claude", "model": "opus" })).0, Some(("claude".into(), Some("opus".into()))));
        assert_eq!(ai_of(&json!({ "instanceId": "codex-2", "model": "gpt-5" })).0.map(|a| a.0), Some("codex".into()));
        assert_eq!(ai_of(&json!({ "instanceId": "openrouter", "model": "x/y" })).0.map(|a| a.0), Some("openrouter".into()));
        assert_eq!(ai_of(&json!({ "instanceId": "nowhere-ai", "model": "m" })).0, None);
        assert_eq!(ai_of(&json!({ "instanceId": "claude", "model": "bad model; rm" })).0, Some(("claude".into(), None)));
    }

    #[test]
    fn mausbot_schedules_become_catbots() {
        // Sunday is 0 there, 7 here.
        assert_eq!(schedule_of(&json!({ "type": "daily", "time": "09:30", "weekdays": [0, 1, 6] })), Some(Schedule::Weekly { time: "09:30".into(), days: vec![1, 6, 7] }));
        assert_eq!(schedule_of(&json!({ "type": "daily", "time": "07:00", "weekdays": [] })), Some(Schedule::Weekly { time: "07:00".into(), days: (1..=7).collect() }));
        let Some(Schedule::Interval { every_minutes, days, from, to, .. }) = schedule_of(&json!({ "type": "interval", "everyMinutes": 30, "anchorAt": 1_700_000_000_000i64, "weekdays": [1, 2, 3, 4, 5], "window": { "start": "09:00", "end": "17:00" } })) else { panic!() };
        assert_eq!((every_minutes, days, from.as_deref(), to.as_deref()), (30, Some(vec![1, 2, 3, 4, 5]), Some("09:00"), Some("17:00")));
        assert!(matches!(schedule_of(&json!({ "type": "cron", "expression": "0 8 * * 1-5", "timeZone": "UTC" })), Some(Schedule::Weekly { .. })));
        assert_eq!(schedule_of(&json!({ "type": "limit-reset" })), None);
    }

    #[test]
    fn files_that_can_hold_keys_stay_behind() {
        for name in [".env", ".env.local", "server.pem", "id_ed25519", ".npmrc", "credentials.json"] {
            assert!(holds_keys(name), "{name}");
        }
        for name in ["notes.md", "env.md", "keys.txt", "report.csv"] {
            assert!(!holds_keys(name), "{name}");
        }
    }
}
