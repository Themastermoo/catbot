//! Expansions: optional downloads, like game DLC, that add to Catbot (expansion stages E1 to E6,
//! from 2026-12-09). The first is Catbot Studio (github.com/Themastermoo/catbot-studio).
//!
//! Each expansion is its own program, built and released in its own repo. Catbot lists the ones
//! it knows, downloads one from its GitHub release, checks it, keeps it in `expansions/<id>/`
//! beside Catbot's data, and starts its engine beside Catbot's server. An expansion describes
//! itself in an `expansion.toml` (`catbot_expansion::Manifest`), with the Catbot versions it
//! works with; one that doesn't fit the running Catbot is switched off, not let break.
//!
//! Moo's choices (2026-12-09): an installed expansion's engine runs whenever Catbot runs; it may
//! reach bots, chats and approvals through a key of its own, never secrets; when a new version is
//! out Catbot says so and Moo presses Update, with the old version kept; any paired device may
//! install and remove expansions.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::App;
use catbot_expansion::{Manifest, semver};

/// An expansion Catbot knows where to find.
pub struct Known {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    /// Its GitHub repo, where its releases are.
    pub repo: &'static str,
}

/// The expansions Settings › Expansions offers.
pub const KNOWN: &[Known] = &[Known {
    id: "studio",
    name: "Catbot Studio",
    summary: "A Studio tab with its own bot team, led by the Studio Producer, that makes pictures, sound and video from start to finish, with ComfyUI doing the work underneath.",
    repo: "Themastermoo/catbot-studio",
}];

/// What's installed: the version in use, and the one before it, kept to go back to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub version: String,
    #[serde(default)]
    pub previous: Option<String>,
}

const SETTING: &str = "expansions";

/// Where expansions are kept: `<Catbot's data>/expansions/<id>/<version>/`.
pub fn dir(app: &App) -> PathBuf {
    app.with_store(|store| Ok(store.home().join("expansions"))).unwrap_or_else(|| PathBuf::from("expansions"))
}

/// The folder of one installed version.
pub fn version_dir(app: &App, id: &str, version: &str) -> PathBuf {
    dir(app).join(id).join(version)
}

/// Every installed expansion, by id.
pub fn installed(app: &App) -> std::collections::BTreeMap<String, Installed> {
    app.with_store(|store| store.setting(SETTING)).flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// An installed version's own description, read from its folder.
pub fn manifest(app: &App, id: &str, version: &str) -> Result<Manifest, String> {
    let file = version_dir(app, id, version).join(catbot_expansion::FILE);
    let text = std::fs::read_to_string(&file).map_err(|_| format!("its {} is missing", catbot_expansion::FILE))?;
    let manifest = Manifest::parse(&text)?;
    if manifest.id != id {
        return Err(format!("its {} names \"{}\", not \"{id}\"", catbot_expansion::FILE, manifest.id));
    }
    Ok(manifest)
}

/// How an expansion shows in Settings › Expansions.
fn shown(app: &App, known: &Known, installed: Option<&Installed>) -> Value {
    let installed = installed.map(|i| {
        let mut shown = json!({ "version": i.version, "previous": i.previous });
        match manifest(app, known.id, &i.version) {
            Ok(m) => {
                let fits = m.fits(super::version::VERSION);
                shown["fits"] = json!(fits);
                shown["worksWith"] = json!(m.works_with.to_string());
                shown["licence"] = json!(m.licence);
                if !fits {
                    shown["problem"] = json!(format!("{} needs an update: this version works with Catbot {}, and this is Catbot {}.", known.name, m.works_with, super::version::VERSION));
                }
            }
            Err(why) => {
                shown["fits"] = json!(false);
                shown["problem"] = json!(format!("{} can't be read: {why}. Remove it and install it again.", known.name));
            }
        }
        shown
    });
    let latest = LATEST.lock().ok().and_then(|l| l.get(&slot(app, known.id)).cloned());
    let latest = match latest {
        Some((_, Ok(Some(latest)))) => {
            let newer = installed.as_ref().and_then(|i| i["version"].as_str()).is_none_or(|v| newer(&latest.version, v));
            let fits = latest.works_with.as_deref().and_then(|w| semver::VersionReq::parse(w).ok()).is_none_or(|w| {
                semver::Version::parse(super::version::VERSION).is_ok_and(|v| w.matches(&v))
            });
            json!({ "version": latest.version, "newer": newer, "worksWith": latest.works_with, "fits": fits, "notes": latest.notes, "bytes": latest.bytes })
        }
        Some((_, Ok(None))) => json!({ "none": true }),
        Some((_, Err(why))) => json!({ "problem": why }),
        None => Value::Null,
    };
    let work = WORK.lock().ok().and_then(|w| w.get(&slot(app, known.id)).cloned()).unwrap_or(Value::Null);
    json!({
        "id": known.id,
        "name": known.name,
        "summary": known.summary,
        "repo": known.repo,
        "page": format!("https://github.com/{}", known.repo),
        "installed": installed,
        "latest": latest,
        "work": work,
        "engine": engine_shown(app, known.id),
    })
}

/// `GET /api/expansions`: what can be added, and what's added.
pub fn list(app: &App) -> Value {
    let installed = installed(app);
    json!({
        "catbot": super::version::VERSION,
        "expansions": KNOWN.iter().map(|k| shown(app, k, installed.get(k.id))).collect::<Vec<_>>(),
    })
}

/// `/api/expansions/…`, at home and from paired devices alike (Moo's choice: any paired device
/// may install and remove expansions).
pub async fn route(app: &Arc<App>, method: &axum::http::Method, rest: &[&str], _body: Value, who: Option<&str>) -> super::Answer {
    use axum::http::Method;
    let known = |id: &str| KNOWN.iter().find(|k| k.id == id).ok_or((StatusCode::NOT_FOUND, format!("Catbot doesn't know an expansion called \"{id}\"")));
    match (method, rest) {
        (&Method::GET, []) => Ok((StatusCode::OK, list(app))),
        // Looks for new versions now (Settings › Expansions does when it opens).
        (&Method::POST, ["check"]) => {
            for k in KNOWN {
                // What it found, or why it couldn't, shows in the list.
                let _ = look(app, k).await;
            }
            Ok((StatusCode::OK, list(app)))
        }
        (&Method::POST, [id, "install"]) => install(app, known(id)?).await,
        (&Method::POST, [id, "back"]) => back(app, known(id)?),
        (&Method::POST, [id, "page"]) => page_ticket(app, known(id)?, who),
        (&Method::DELETE, [id]) => remove(app, known(id)?),
        _ => Err((StatusCode::NOT_FOUND, "expansions don't do that".into())),
    }
}

// ---- Engines (stage E3) -------------------------------------------------------------------------
//
// An installed expansion that fits this Catbot and names an engine has it started whenever
// Catbot runs (Moo's choice, 2026-12-09), beside Catbot's server, on this computer only, behind a
// key of its own (`catbot_expansion::engine`). One that stops is started again, a little later
// each time; after five stops in ten minutes it's left stopped, with its last words to show why.

use catbot_expansion::engine as plug;

/// The last lines an engine wrote, kept to show why it stopped.
const LAST_WORDS: usize = 40;
/// How long an engine has to answer `/health` after starting.
const READY_IN: std::time::Duration = std::time::Duration::from_secs(20);
/// Stops within `CRASH_WINDOW` after which an engine is left stopped.
const MOST_CRASHES: usize = 5;
const CRASH_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);

/// An engine as Catbot runs it.
#[derive(Clone)]
pub struct Engine {
    pub version: String,
    /// "starting", "running", "restarting", "stopped" (by Catbot) or "crashed" (left stopped).
    pub state: String,
    /// Where it listens, and the key it wants, once started.
    pub port: u16,
    pub key: String,
    /// The engine's own token for Catbot (E4), and the tools it offers bots.
    pub token: String,
    pub tools: Vec<Value>,
    pub last_words: std::collections::VecDeque<String>,
    pub problem: Option<String>,
    /// Ends the supervisor and the program.
    stop: Option<Arc<tokio::sync::Notify>>,
}

static ENGINES: LazyLock<Mutex<HashMap<String, Engine>>> = LazyLock::new(Default::default);

/// An expansion's running engine: where it listens and the key it wants (the pass-through, E4).
pub fn engine(app: &App, id: &str) -> Option<Engine> {
    ENGINES.lock().ok()?.get(&slot(app, id)).cloned()
}

fn set_engine(app: &App, id: &str, change: impl FnOnce(&mut Engine)) {
    if let Ok(mut all) = ENGINES.lock()
        && let Some(engine) = all.get_mut(&slot(app, id))
    {
        change(engine);
    }
    app.hub.send(json!({ "kind": "expansions" }));
}

fn engine_shown(app: &App, id: &str) -> Value {
    match engine(app, id) {
        Some(e) => json!({ "state": e.state, "version": e.version, "problem": e.problem, "lastWords": e.last_words }),
        None => Value::Null,
    }
}

/// At Catbot's start: every installed expansion's engine.
pub fn start_all(app: &Arc<App>) {
    for id in installed(app).keys() {
        start(app, id);
    }
}

/// Starts an expansion's engine (after stopping one already running), if it's installed, fits
/// this Catbot and has one.
pub fn start(app: &Arc<App>, id: &str) {
    stop(app, id);
    let Some(now) = installed(app).get(id).cloned() else { return };
    let Ok(manifest) = manifest(app, id, &now.version) else { return };
    let Some(program) = manifest.engine.clone() else { return };
    if !manifest.fits(super::version::VERSION) {
        return;
    }
    let signal = Arc::new(tokio::sync::Notify::new());
    let engine = Engine { version: now.version.clone(), state: "starting".into(), port: 0, key: String::new(), token: String::new(), tools: Vec::new(), last_words: Default::default(), problem: None, stop: Some(signal.clone()) };
    if let Ok(mut all) = ENGINES.lock() {
        all.insert(slot(app, id), engine);
    }
    let folder = version_dir(app, id, &now.version);
    let data = dir(app).join(id).join(DATA);
    let (app, id) = (app.clone(), id.to_string());
    tokio::spawn(async move { supervise(app, id, folder, program, data, signal).await });
}

/// Stops an expansion's engine, if it's running.
pub fn stop(app: &App, id: &str) {
    let was = ENGINES.lock().ok().and_then(|mut all| all.remove(&slot(app, id)));
    if let Some(signal) = was.and_then(|e| e.stop) {
        signal.notify_one();
        app.hub.send(json!({ "kind": "expansions" }));
    }
}

/// Runs the engine, starting it again when it stops, until told to stop or it stops too often.
async fn supervise(app: Arc<App>, id: String, folder: PathBuf, program: String, data: PathBuf, signal: Arc<tokio::sync::Notify>) {
    let mut crashes: Vec<Instant> = Vec::new();
    loop {
        let port = match std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()) {
            Ok(addr) => addr.port(),
            Err(e) => {
                set_engine(&app, &id, |en| {
                    en.state = "crashed".into();
                    en.problem = Some(format!("no free port on this computer: {e}"));
                });
                return;
            }
        };
        let key = super::devices::new_key();
        let token = super::devices::new_key();
        let _ = std::fs::create_dir_all(&data);
        let mut command = tokio::process::Command::new(folder.join(&program));
        // Nothing of Catbot's own environment but the computer's ordinary settings: keys that
        // Catbot was started with never reach an expansion (Moo: "never secrets").
        command.env_clear();
        for (name, value) in std::env::vars_os() {
            if passed_on(&name.to_string_lossy()) {
                command.env(name, value);
            }
        }
        command
            .current_dir(&folder)
            .env(plug::LISTEN, format!("127.0.0.1:{port}"))
            .env(plug::KEY, &key)
            .env(plug::DATA, &data)
            .env(plug::CATBOT_VERSION, super::version::VERSION)
            .env(plug::CATBOT_URL, catbot_url(&app))
            .env(plug::TOKEN, &token)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        // SAFETY: prctl only asks Linux to stop the engine when Catbot ends, even if Catbot crashes.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                set_engine(&app, &id, |en| {
                    en.state = "crashed".into();
                    en.problem = Some(format!("its engine couldn't start: {e}"));
                });
                return;
            }
        };
        set_engine(&app, &id, |en| {
            en.state = "starting".into();
            en.port = port;
            en.key = key.clone();
            en.token = token.clone();
            en.tools = Vec::new();
            en.problem = None;
        });
        for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let (app, id) = (app.clone(), id.clone());
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line: String = line.chars().take(400).collect();
                    eprintln!("catbot: expansion {id}: {line}");
                    if let Ok(mut all) = ENGINES.lock()
                        && let Some(engine) = all.get_mut(&slot(&app, &id))
                    {
                        engine.last_words.push_back(line);
                        while engine.last_words.len() > LAST_WORDS {
                            engine.last_words.pop_front();
                        }
                    }
                }
            });
        }
        // Ready when it answers /health with its key.
        let ready = tokio::select! {
            ready = wait_ready(port, &key) => ready,
            _ = child.wait() => false,
            _ = signal.notified() => {
                let _ = child.kill().await;
                return;
            }
        };
        if ready {
            let tools = offered_tools(port, &key).await;
            set_engine(&app, &id, |en| {
                en.state = "running".into();
                en.tools = tools;
            });
            tokio::select! {
                _ = child.wait() => {}
                _ = signal.notified() => {
                    let _ = child.kill().await;
                    return;
                }
            }
        } else {
            let _ = child.kill().await;
        }
        // It stopped, or never got ready: again, a little later each time, a few times.
        let now = Instant::now();
        crashes.retain(|at| now.duration_since(*at) < CRASH_WINDOW);
        crashes.push(now);
        let why = if ready { "its engine stopped" } else { "its engine didn't get ready" };
        if crashes.len() >= MOST_CRASHES {
            set_engine(&app, &id, |en| {
                en.state = "crashed".into();
                en.problem = Some(format!("{why} {MOST_CRASHES} times in ten minutes, so Catbot left it stopped. Its last words are below; restarting Catbot tries again."));
            });
            return;
        }
        set_engine(&app, &id, |en| {
            en.state = "restarting".into();
            en.problem = Some(format!("{why}; starting it again"));
        });
        let wait = [1u64, 5, 30, 60][crashes.len().min(4) - 1];
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(wait)) => {}
            _ = signal.notified() => return,
        }
    }
}

/// The environment an engine gets from Catbot's: where programs and home are, the language and
/// time zone, temporary folders, the desktop session and which graphics cards to use.
fn passed_on(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LANGUAGE", "TZ", "TMPDIR", "TEMP", "TMP", "DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS",
        "CUDA_VISIBLE_DEVICES", "HIP_VISIBLE_DEVICES", "ROCR_VISIBLE_DEVICES", "SYSTEMROOT", "WINDIR", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PROGRAMFILES", "COMSPEC", "PATHEXT",
    ];
    NAMES.iter().any(|n| n.eq_ignore_ascii_case(name)) || name.starts_with("LC_") || name.starts_with("XDG_")
}

/// Catbot's own address on this computer, for an engine to reach it.
fn catbot_url(app: &App) -> String {
    match app.local.get() {
        Some(addr) if addr.ip().is_unspecified() => format!("http://127.0.0.1:{}", addr.port()),
        Some(addr) => format!("http://{addr}"),
        None => String::new(),
    }
}

/// The tools an engine offers bots (`GET /tools`), checked: lowercase names, a description and
/// an input schema each, at most 32. An engine with none answers 404, or nothing.
async fn offered_tools(port: u16, key: &str) -> Vec<Value> {
    let answer = crate::http::client().get(format!("http://127.0.0.1:{port}{}", plug::TOOLS)).header(plug::KEY_HEADER, key).timeout(std::time::Duration::from_secs(10)).send().await;
    let Ok(answer) = answer else { return Vec::new() };
    if !answer.status().is_success() {
        return Vec::new();
    }
    let listed: Value = answer.json().await.unwrap_or(Value::Null);
    listed["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["name"].as_str().is_some_and(|n| (1..=48).contains(&n.len()) && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')))
        .filter(|t| t["description"].is_string() && t["inputSchema"].is_object())
        .take(32)
        .map(|t| json!({ "name": t["name"], "description": t["description"].as_str().unwrap_or_default().chars().take(1000).collect::<String>(), "inputSchema": t["inputSchema"] }))
        .collect()
}

// ---- Tools for bots, and the engine's way into Catbot (stage E4b) ----------------------------------
//
// Moo's choices (2026-12-09/10): an engine reaches bots, chats and approvals through a key of its
// own, never secrets; every tool it offers asks through Catbot's approval cards and audit log;
// expansions are trusted like an installed app (on the home PC any program can reach Catbot, so
// the token is the expansion's proper route, not a wall).

/// The name a bot sees for an engine's tool: `<id>_<name>`.
fn tool_name(id: &str, name: &str) -> String {
    format!("{}_{name}", id.replace('-', "_"))
}

/// The running engines' tools, for a bot (`bot_tools::tools_for`).
pub fn tools_for(app: &App, _bot_id: &str) -> Vec<Value> {
    let mut tools = Vec::new();
    for known in KNOWN {
        let Some(engine) = engine(app, known.id).filter(|e| e.state == "running") else { continue };
        for tool in &engine.tools {
            let description = format!("{}: {} The person approves each use first; you hear how it went with their next message.", known.name, tool["description"].as_str().unwrap_or_default());
            tools.push(json!({ "name": tool_name(known.id, tool["name"].as_str().unwrap_or_default()), "description": description, "inputSchema": tool["inputSchema"] }));
        }
    }
    tools
}

/// The expansion and its own name for a bot's tool name, if a running engine offers it.
fn find_tool(app: &App, name: &str) -> Option<(&'static Known, String)> {
    KNOWN.iter().find_map(|known| {
        let engine = engine(app, known.id).filter(|e| e.state == "running")?;
        engine.tools.iter().filter_map(|t| t["name"].as_str()).find(|t| tool_name(known.id, t) == name).map(|t| (known, t.to_string()))
    })
}

pub fn knows(app: &App, name: &str) -> bool {
    find_tool(app, name).is_some()
}

/// A bot's call to an expansion's tool: it waits for the person's yes in the chat.
pub async fn call(app: &Arc<App>, grant: &super::bot_tools::Grant, name: &str, args: &Value) -> Result<String, String> {
    let (known, tool) = find_tool(app, name).ok_or_else(|| format!("there's no tool {name} for you"))?;
    let bot = app.with_store(|store| store.bot_by_id(&grant.bot_id)).flatten().ok_or("the bot is gone")?;
    let shown = serde_json::to_string_pretty(args).unwrap_or_default();
    let shown: String = if shown.chars().count() > 4000 { shown.chars().take(4000).collect::<String>() + "\n…" } else { shown };
    let description = engine(app, known.id).and_then(|e| e.tools.iter().find(|t| t["name"] == tool.as_str()).and_then(|t| t["description"].as_str().map(str::to_string))).unwrap_or_default();
    let mut lines = vec![format!("Expansion: {}", known.name), format!("Tool: {tool}")];
    if !description.is_empty() {
        lines.push(description.chars().take(300).collect());
    }
    lines.push(shown);
    let detail = json!({
        "kind": "team-change",
        "heading": format!("{} wants to use {}", bot.name, known.name),
        "askedBy": bot.name,
        "title": format!("{} › {tool}", known.name),
        "why": args["why"].as_str(),
        "lines": lines,
        "action": "app_call",
        "target": bot.id,
        "body": { "expansion": known.id, "tool": tool, "arguments": args, "bot": bot.id, "thread": grant.thread },
        "state": "asking",
    });
    super::turns::save_and_send(app, &grant.thread, crate::store::Role::Step, &format!("{}: {tool}", known.name), Some(&detail));
    Ok("It's waiting for the person's approval in the chat; they see exactly what you asked for. You'll hear how it went with their next message. Don't ask again.".into())
}

/// Runs an approved expansion tool call (`apps::run_approved`, from the approval card).
pub async fn run_approved(app: &App, body: &Value) -> Result<String, String> {
    let id = body["expansion"].as_str().unwrap_or_default();
    let known = KNOWN.iter().find(|k| k.id == id).ok_or("that expansion is gone")?;
    let engine = engine(app, id).filter(|e| e.state == "running").ok_or_else(|| format!("{}'s engine isn't running", known.name))?;
    let tool = body["tool"].as_str().unwrap_or_default();
    if !engine.tools.iter().any(|t| t["name"] == tool) {
        return Err(format!("{} no longer offers {tool}", known.name));
    }
    let ask = json!({ "arguments": body["arguments"], "botId": body["bot"], "threadId": body["thread"] });
    let answer = crate::http::client()
        .post(format!("http://127.0.0.1:{}{}/{tool}", engine.port, plug::TOOLS))
        .header(plug::KEY_HEADER, &engine.key)
        .json(&ask)
        .timeout(std::time::Duration::from_secs(600))
        .send()
        .await
        .map_err(|e| format!("{}'s engine didn't answer: {e}", known.name))?;
    let ok = answer.status().is_success();
    let said: Value = answer.json().await.unwrap_or(Value::Null);
    let text: String = said["text"].as_str().unwrap_or_default().chars().take(1500).collect();
    audit(app, &format!("{}: {tool} ran after the person approved it", known.name));
    if !ok || said["isError"] == true {
        return Err(if text.is_empty() { format!("{} couldn't do it", known.name) } else { text });
    }
    Ok(if text.is_empty() { "Done.".into() } else { format!("Done. It answered: {text}") })
}

/// The expansion whose engine holds this token.
fn by_token(app: &App, token: &str) -> Option<&'static Known> {
    if token.len() != 64 {
        return None;
    }
    KNOWN.iter().find(|k| engine(app, k.id).is_some_and(|e| e.state == "running" && e.token == token))
}

/// `/api/from-expansion/…`: an engine's way into Catbot, with its token (home door only).
pub async fn from_engine(app: &Arc<App>, rest: &[&str], req: axum::extract::Request) -> super::Answer {
    use axum::http::Method;
    let token = req.headers().get(plug::TOKEN_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let known = by_token(app, &token).ok_or((StatusCode::UNAUTHORIZED, "that isn't a running expansion's token".to_string()))?;
    let method = req.method().clone();
    let query = req.uri().query().map(str::to_string);
    let body: Value = if method == Method::POST {
        let bytes = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024).await.map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "too big".to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| (StatusCode::BAD_REQUEST, format!("body is not JSON: {e}")))?
    } else {
        Value::Null
    };
    match (&method, rest) {
        (&Method::GET, ["bots"]) => {
            let bots = app.with_store(|store| store.bots()).unwrap_or_default();
            let shown: Vec<Value> = bots
                .iter()
                .map(|b| {
                    let thread = app.with_store(|store| store.current_conversation(&b.id)).flatten().map(|c| c.id);
                    json!({ "id": b.id, "name": b.name, "threadId": thread })
                })
                .collect();
            Ok((StatusCode::OK, json!({ "bots": shown })))
        }
        (&Method::POST, ["bots", bot, "messages"]) => message_bot(app, known, bot, &body),
        (&Method::POST, ["notices"]) => notice(app, known, &body),
        (&Method::GET, ["threads", thread, "messages"]) => {
            let limit = query.as_deref().and_then(|q| q.split('&').find_map(|p| p.strip_prefix("limit="))).and_then(|l| l.parse::<usize>().ok()).unwrap_or(50).min(200);
            let messages = app.with_store(|store| store.messages(thread, limit)).ok_or((StatusCode::NOT_FOUND, "no such chat".to_string()))?;
            let shown: Vec<Value> = messages
                .iter()
                .filter(|m| matches!(m.role, crate::store::Role::Person | crate::store::Role::Bot))
                .map(|m| json!({ "id": m.id, "role": if m.role == crate::store::Role::Person { "person" } else { "bot" }, "text": m.body, "at": m.at }))
                .collect();
            Ok((StatusCode::OK, json!({ "messages": shown })))
        }
        _ => Err((StatusCode::NOT_FOUND, "an expansion can't do that through Catbot".into())),
    }
}

/// A notice from an expansion for the person's Inbox: `{text, level?, key?}`, or `{key, clear:
/// true}` once what it said is well again.
fn notice(app: &Arc<App>, known: &Known, body: &Value) -> super::Answer {
    let key = match body.get("key") {
        None | Some(Value::Null) => None,
        Some(k) => Some(
            k.as_str()
                .filter(|k| !k.is_empty() && k.len() <= 100 && k.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c)))
                .ok_or((StatusCode::BAD_REQUEST, "a key is up to 100 letters, digits, - _ . or :".to_string()))?,
        ),
    };
    if body["clear"] == true {
        let key = key.ok_or((StatusCode::BAD_REQUEST, "which notices (\"key\")".to_string()))?;
        let cleared = super::inbox::expansion_clear(app, known.id, key);
        return Ok((StatusCode::OK, json!({ "cleared": cleared })));
    }
    let text = body["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or((StatusCode::BAD_REQUEST, "say what (\"text\")".to_string()))?;
    let level = match body["level"].as_str() {
        None => "warning",
        Some(l @ ("info" | "warning" | "trouble")) => l,
        Some(_) => return Err((StatusCode::BAD_REQUEST, "level is info, warning or trouble".into())),
    };
    let id = super::inbox::expansion_notice(app, known.id, level, text, key).map_err(|e| (StatusCode::TOO_MANY_REQUESTS, e))?;
    let first: String = text.lines().next().unwrap_or_default().chars().take(120).collect();
    audit(app, &format!("{} put a notice in the Inbox: {first}", known.name));
    Ok((StatusCode::CREATED, json!({ "id": id })))
}

/// A message from an expansion to a bot: shown as from it, and the bot's turn starts.
fn message_bot(app: &Arc<App>, known: &Known, bot_id: &str, body: &Value) -> super::Answer {
    let text = body["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or((StatusCode::BAD_REQUEST, "say what (\"text\")".to_string()))?.to_string();
    let bot = app.with_store(|store| store.bot_by_id(bot_id)).flatten().ok_or((StatusCode::NOT_FOUND, "no such bot".to_string()))?;
    let conversation = match body["threadId"].as_str() {
        Some(thread) => app.with_store(|store| store.conversation(thread)).flatten().filter(|c| c.bot_id == bot.id),
        None => app.with_store(|store| store.current_conversation(&bot.id)).flatten(),
    };
    let conversation = conversation.ok_or((StatusCode::NOT_FOUND, "that chat isn't the bot's".to_string()))?;
    let thread = conversation.id.clone();
    if app.turns.busy(&thread) || app.channel_busy(&thread) {
        return Err((StatusCode::CONFLICT, format!("{} is already working there", bot.name)));
    }
    let from = format!("expansion:{}", known.name);
    let message = super::turns::save_and_send(app, &thread, crate::store::Role::Person, &text, Some(&json!({ "fromCatbot": from }))).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "couldn't write to the chat".to_string()))?;
    let request_id = message["id"].as_str().and_then(super::wire::parse_message_id).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "couldn't write to the chat".to_string()))?;
    super::runs::started_by(app, &thread, json!({ "kind": "expansion", "name": known.name }));
    super::turns::start(app.clone(), bot.clone(), conversation, request_id, text).map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
    audit(app, &format!("{} sent {} a message", known.name, bot.name));
    Ok((StatusCode::ACCEPTED, json!({ "threadId": thread, "messageId": message["id"] })))
}

/// Waits for an engine to answer `/health` with 200.
async fn wait_ready(port: u16, key: &str) -> bool {
    let client = crate::http::client();
    let until = Instant::now() + READY_IN;
    while Instant::now() < until {
        let answer = client.get(format!("http://127.0.0.1:{port}{}", plug::HEALTH)).header(plug::KEY_HEADER, key).timeout(std::time::Duration::from_secs(2)).send().await;
        if answer.is_ok_and(|a| a.status().is_success()) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    false
}

// ---- The pass-through (stage E4) ------------------------------------------------------------------
//
// `/x/<id>/<path>` reaches the expansion's engine at `/<path>`, through Catbot's own doors: at
// home as Catbot's own pages are, and from a paired device with its key, so Studio works from
// the phone and the work PC too. The engine gets its key with every request, and never a
// device's key or cookies.

/// The most a request to an engine may carry.
const MOST_BODY: usize = 64 * 1024 * 1024;

/// Headers that belong to one hop, not the whole way.
fn hop_only(name: &str) -> bool {
    matches!(name, "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "te" | "trailer" | "proxy-authorization" | "proxy-authenticate" | "host" | "content-length")
}

/// `<any> /x/<id>/<path>`: passed to the expansion's engine.
pub async fn pass_through(app: &Arc<App>, id: &str, rest: &[&str], req: axum::extract::Request) -> axum::response::Response {
    use axum::response::IntoResponse;
    let refuse = |status: StatusCode, why: String| (status, [(axum::http::header::CONTENT_TYPE, "application/json")], json!({ "error": why }).to_string()).into_response();
    let Some(known) = KNOWN.iter().find(|k| k.id == id) else {
        return refuse(StatusCode::NOT_FOUND, format!("Catbot doesn't know an expansion called \"{id}\""));
    };
    let Some(engine) = engine(app, id).filter(|e| e.state == "running") else {
        let why = if installed(app).contains_key(id) { format!("{}'s engine isn't running; Settings › Expansions says why", known.name) } else { format!("{} isn't installed", known.name) };
        return refuse(StatusCode::SERVICE_UNAVAILABLE, why);
    };
    let (parts, body) = req.into_parts();
    let mut url = format!("http://127.0.0.1:{}/{}", engine.port, rest.join("/"));
    // The question as asked, without a page ticket (E5), which is Catbot's alone.
    let query: Vec<&str> = parts.uri.query().unwrap_or_default().split('&').filter(|p| !p.is_empty() && !p.starts_with(&format!("{TICKET}="))).collect();
    if !query.is_empty() {
        url.push('?');
        url.push_str(&query.join("&"));
    }
    let body = match axum::body::to_bytes(body, MOST_BODY).await {
        Ok(body) => body,
        Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "that's too big to pass on (64 MB at most)".into()),
    };
    let mut ask = crate::http::client().request(parts.method.clone(), &url).timeout(std::time::Duration::from_secs(600));
    for (name, value) in &parts.headers {
        let lower = name.as_str();
        if hop_only(lower) || matches!(lower, "authorization" | "cookie" | "origin" | "referer") || lower == plug::KEY_HEADER {
            continue;
        }
        ask = ask.header(name, value);
    }
    // Who's asking, and where the engine's pages live, so it can make its own links.
    let away = parts.extensions.get::<super::remote::Away>().map(|a| a.0.clone());
    ask = ask.header(plug::KEY_HEADER, &engine.key).header(plug::PREFIX_HEADER, format!("/x/{id}")).header(plug::DEVICE_HEADER, away.as_deref().unwrap_or("home"));
    let answer = match ask.body(body).send().await {
        Ok(answer) => answer,
        Err(e) => return refuse(StatusCode::BAD_GATEWAY, format!("{}'s engine didn't answer: {e}", known.name)),
    };
    let mut reply = axum::response::Response::builder().status(answer.status().as_u16());
    for (name, value) in answer.headers() {
        if !hop_only(name.as_str()) {
            reply = reply.header(name.as_str(), value.as_bytes());
        }
    }
    reply.body(axum::body::Body::from_stream(answer.bytes_stream())).unwrap_or_else(|_| refuse(StatusCode::BAD_GATEWAY, "the engine's answer couldn't be passed on".into()))
}

// ---- Pages on a paired device (stage E5) ---------------------------------------------------------
//
// The Studio tab shows the expansion's page inside Catbot's window. At home it's simply
// `/x/<id>/`. A paired device's page can't carry the device's key, so the app asks for a ticket
// (good for a minute, once), opens `/x/<id>/?catbot-page=<ticket>`, and the remote door trades it
// for a cookie that opens only that expansion's pages, for twelve hours.

/// The query word a page ticket comes in, and the cookie it's traded for.
pub const TICKET: &str = "catbot-page";
pub const COOKIE: &str = "catbot-x";
const TICKET_FOR: std::time::Duration = std::time::Duration::from_secs(60);
const SESSION_FOR: std::time::Duration = std::time::Duration::from_secs(12 * 60 * 60);

/// Tickets and sessions, by their value: (this Catbot's slot for the expansion, the device's
/// name, until when).
type Passes = HashMap<String, (String, String, Instant)>;
static TICKETS: LazyLock<Mutex<Passes>> = LazyLock::new(Default::default);
static SESSIONS: LazyLock<Mutex<Passes>> = LazyLock::new(Default::default);

/// `POST /api/expansions/<id>/page`: a ticket for the expansion's page, for the device asking.
fn page_ticket(app: &App, known: &Known, who: Option<&str>) -> super::Answer {
    let ticket = super::devices::new_key();
    if let Ok(mut all) = TICKETS.lock() {
        all.retain(|_, (_, _, until)| *until > Instant::now());
        all.insert(ticket.clone(), (slot(app, known.id), who.unwrap_or("home").to_string(), Instant::now() + TICKET_FOR));
    }
    Ok((StatusCode::OK, json!({ "path": format!("/x/{}/?{TICKET}={ticket}", known.id) })))
}

/// At the remote door, a request for `/x/<id>/…` without a device's key: let in if it carries a
/// ticket (spent, and traded for a cookie: the `Set-Cookie` to send back) or the cookie. The
/// device's name, and the cookie to set, if any.
pub fn page_pass(app: &App, id: &str, req: &axum::extract::Request) -> Option<(String, Option<String>)> {
    let wanted = slot(app, id);
    let now = Instant::now();
    let ticket = req.uri().query().and_then(|q| q.split('&').find_map(|p| p.strip_prefix(&format!("{TICKET}="))));
    if let Some(ticket) = ticket {
        let taken = TICKETS.lock().ok()?.remove(ticket)?;
        if taken.0 != wanted || taken.2 < now {
            return None;
        }
        let session = super::devices::new_key();
        SESSIONS.lock().ok()?.insert(session.clone(), (wanted, taken.1.clone(), now + SESSION_FOR));
        let cookie = format!("{COOKIE}={session}; Path=/x/{id}/; Max-Age={}; HttpOnly; Secure; SameSite=None", SESSION_FOR.as_secs());
        return Some((taken.1, Some(cookie)));
    }
    let cookies = req.headers().get_all(axum::http::header::COOKIE).iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join("; ");
    let session = cookies.split(';').find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")))?;
    let mut all = SESSIONS.lock().ok()?;
    all.retain(|_, (_, _, until)| *until > now);
    let (slot_of, device, _) = all.get(session)?;
    (*slot_of == wanted).then(|| (device.clone(), None))
}

// ---- New versions, downloads and installs (stage E2) ------------------------------------------

/// This computer, as an expansion's downloads name it: `linux-x86_64`, `windows-x86_64`.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// An expansion's download for this computer, in its GitHub release:
/// `<id>-<version>-<platform>.zip`, with `expansion.toml` at its top. The release also holds
/// `SHA256SUMS`, which Catbot checks the download against, and may hold `expansion.toml` itself,
/// so Catbot knows which Catbot versions it works with before downloading it.
pub fn package_name(id: &str, version: &str) -> String {
    format!("{id}-{version}-{}.zip", platform())
}

/// An expansion's newest release, as Catbot found it.
#[derive(Clone, Debug)]
pub struct Latest {
    pub version: String,
    url: String,
    bytes: u64,
    sha: String,
    works_with: Option<String>,
    notes: Option<String>,
}

/// Where an expansion's state is kept in this file's maps: per Catbot (its data folder), so two
/// Catbots in one process (the tests) don't share it.
fn slot(app: &App, id: &str) -> String {
    format!("{}#{id}", dir(app).display())
}

/// What Catbot found when it last looked: the newest release, none yet, or why it couldn't tell.
type Found = Result<Option<Latest>, String>;
/// What Catbot last found for each expansion, and when.
static LATEST: LazyLock<Mutex<HashMap<String, (Instant, Found)>>> = LazyLock::new(Default::default);
/// Downloads and installs under way, or the last one's problem, by id.
static WORK: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(Default::default);

fn set_work(app: &App, id: &str, work: Option<Value>) {
    if let Ok(mut all) = WORK.lock() {
        match work {
            Some(w) => all.insert(slot(app, id), w),
            None => all.remove(&slot(app, id)),
        };
    }
    app.hub.send(json!({ "kind": "expansions" }));
}

fn busy(app: &App, id: &str) -> bool {
    WORK.lock().is_ok_and(|w| w.get(&slot(app, id)).is_some_and(|w| w["doing"].is_string()))
}

/// `a` is a newer version than `b`.
fn newer(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a > b,
        _ => a != b,
    }
}

/// Looks for an expansion's newest release, and keeps what it found.
async fn look(app: &App, known: &Known) -> Found {
    let found = find_latest(app, known).await;
    if let Ok(mut all) = LATEST.lock() {
        all.insert(slot(app, known.id), (Instant::now(), found.clone()));
    }
    found
}

/// The installed expansions' new versions, every few hours with Catbot's own (`updates.rs`).
pub async fn check_installed(app: &App) {
    let installed = installed(app);
    for known in KNOWN.iter().filter(|k| installed.contains_key(k.id)) {
        if let Err(why) = look(app, known).await {
            eprintln!("catbot: couldn't look for a new {}: {why}", known.name);
        }
    }
    app.hub.send(json!({ "kind": "expansions" }));
}

async fn find_latest(app: &App, known: &Known) -> Found {
    let (status, release) = super::version::github(app, &format!("{}/releases/latest", known.repo)).await?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(format!("GitHub answered {status}"));
    }
    let tag = release["tag_name"].as_str().unwrap_or_default();
    let version = tag.trim_start_matches('v').to_string();
    semver::Version::parse(&version).map_err(|_| format!("its newest release, \"{tag}\", isn't named for a version"))?;
    let name = package_name(known.id, &version);
    let asset = release["assets"].as_array().into_iter().flatten().find(|a| a["name"] == name.as_str());
    let Some(asset) = asset else {
        return Err(format!("{} {version} has no download for this computer ({})", known.name, platform()));
    };
    let url = asset["browser_download_url"].as_str().unwrap_or_default().to_string();
    let bytes = asset["size"].as_u64().unwrap_or(0);
    let sums_url = super::updates::asset(&release, "SHA256SUMS").ok_or(format!("{} {version} has no SHA256SUMS, so its download can't be checked", known.name))?;
    let sums = small_text(sums_url).await?;
    let sha = sha_for(&sums, &name).ok_or(format!("{} {version}'s SHA256SUMS doesn't list {name}", known.name))?;
    let works_with = match super::updates::asset(&release, catbot_expansion::FILE) {
        Some(url) => {
            let manifest = Manifest::parse(&small_text(url).await?)?;
            (manifest.id == known.id).then(|| manifest.works_with.to_string())
        }
        None => None,
    };
    let notes = release["body"].as_str().map(|b| b.trim().chars().take(2000).collect::<String>()).filter(|b| !b.is_empty());
    Ok(Some(Latest { version, url, bytes, sha, works_with, notes }))
}

/// A small text file from a release (at most 64 KB).
async fn small_text(url: &str) -> Result<String, String> {
    let answer = super::updates::client()?.get(url).send().await.map_err(|e| format!("couldn't reach GitHub: {e}"))?;
    if !answer.status().is_success() {
        return Err(format!("GitHub answered {} for {url}", answer.status()));
    }
    let bytes = answer.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err(format!("{url} is too big to be what it says"));
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| format!("{url} isn't text"))
}

/// The checksum `SHA256SUMS` gives a file: lines of `<sha256>  <name>` (or `*<name>`).
fn sha_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sha, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit())).then(|| sha.to_lowercase())
    })
}

/// `POST /api/expansions/<id>/install`: downloads the newest version, checks it and puts it in
/// place, keeping the one before it. Answers at once; the work shows in the list.
async fn install(app: &Arc<App>, known: &'static Known) -> super::Answer {
    if busy(app, known.id) {
        return Err((StatusCode::CONFLICT, format!("{} is already being installed", known.name)));
    }
    let latest = look(app, known).await.map_err(|why| (StatusCode::BAD_GATEWAY, format!("Couldn't look for {}: {why}", known.name)))?;
    let Some(latest) = latest else {
        return Err((StatusCode::NOT_FOUND, format!("{} has no release yet", known.name)));
    };
    if let Some(works_with) = &latest.works_with
        && let Ok(range) = semver::VersionReq::parse(works_with)
        && !semver::Version::parse(super::version::VERSION).is_ok_and(|v| range.matches(&v))
    {
        return Err((StatusCode::CONFLICT, format!("{} {} works with Catbot {works_with}, and this is Catbot {}. Update Catbot first.", known.name, latest.version, super::version::VERSION)));
    }
    if installed(app).get(known.id).is_some_and(|i| i.version == latest.version) {
        return Err((StatusCode::CONFLICT, format!("{} {} is already installed", known.name, latest.version)));
    }
    set_work(app, known.id, Some(json!({ "doing": "downloading", "version": latest.version, "got": 0, "of": latest.bytes })));
    let working = app.clone();
    let version = latest.version.clone();
    tokio::spawn(async move {
        let done = fetch_and_put(&working, known, &latest).await;
        match done {
            Ok(()) => {
                set_work(&working, known.id, None);
                start(&working, known.id);
                audit(&working, &format!("installed {} {}", known.name, latest.version));
            }
            Err(why) => set_work(&working, known.id, Some(json!({ "problem": format!("{} {} wasn't installed: {why}", known.name, latest.version) }))),
        }
    });
    Ok((StatusCode::ACCEPTED, json!({ "installing": version })))
}

async fn fetch_and_put(app: &Arc<App>, known: &Known, latest: &Latest) -> Result<(), String> {
    let id = known.id;
    let home = dir(app).join(id);
    let download = home.join(".download").join(package_name(id, &latest.version));
    let limit = if latest.bytes > 0 { latest.bytes } else { 2 * 1024 * 1024 * 1024 };
    let progress = {
        let app = app.clone();
        let (version, of) = (latest.version.clone(), latest.bytes);
        move |got: u64| set_work(&app, id, Some(json!({ "doing": "downloading", "version": version, "got": got, "of": of })))
    };
    super::updates::fetch(&latest.url, &download, limit, &latest.sha, progress).await?;
    set_work(app, id, Some(json!({ "doing": "installing", "version": latest.version })));
    let (part, target) = (home.join(format!("{}.part", latest.version)), home.join(&latest.version));
    let zip = download.clone();
    let unpacking = part.clone();
    tokio::task::spawn_blocking(move || unpack(&zip, &unpacking)).await.map_err(|e| e.to_string())??;
    let _ = std::fs::remove_dir_all(home.join(".download"));
    let manifest = std::fs::read_to_string(part.join(catbot_expansion::FILE)).map_err(|_| format!("its download has no {}", catbot_expansion::FILE)).and_then(|t| Manifest::parse(&t));
    let checked = manifest.and_then(|m| {
        if m.id != id {
            return Err(format!("its download is \"{}\", not {}", m.id, known.name));
        }
        if m.version.to_string() != latest.version {
            return Err(format!("its download says it's version {}, not {}", m.version, latest.version));
        }
        if !m.fits(super::version::VERSION) {
            return Err(format!("it works with Catbot {}, and this is Catbot {}. Update Catbot first.", m.works_with, super::version::VERSION));
        }
        if let Some(engine) = &m.engine
            && !part.join(engine).is_file()
        {
            return Err(format!("its download has no engine at {engine}"));
        }
        Ok(())
    });
    if let Err(why) = checked {
        let _ = std::fs::remove_dir_all(&part);
        return Err(why);
    }
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&part, &target).map_err(|e| format!("couldn't put it in place: {e}"))?;
    // Recorded, keeping the version before it; any older one goes.
    let before = installed(app).get(id).map(|i| i.version.clone());
    let previous = before.filter(|b| *b != latest.version);
    save(app, id, Some(Installed { version: latest.version.clone(), previous: previous.clone() }))?;
    tidy(&home, &[latest.version.as_str(), previous.as_deref().unwrap_or("")]);
    Ok(())
}

/// Takes a download apart into `into`: every file inside it, nothing outside it.
fn unpack(zip: &Path, into: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(into);
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let file = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("its download isn't a zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(format!("its download holds a file outside itself ({}), so it wasn't used", entry.name()));
        };
        let path = into.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o755));
        }
    }
    Ok(())
}

/// Keeps only the named versions' folders (and the expansion's own `data/`).
fn tidy(home: &Path, keep: &[&str]) {
    let Ok(entries) = std::fs::read_dir(home) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != DATA && !keep.contains(&name.as_str()) && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A line in the audit log: what was done to an expansion.
fn audit(app: &App, what: &str) {
    super::audit::note_by(app, "", "", "expansion", what, Value::Null, Value::Null);
}

/// An expansion's own data (Studio's projects, say), kept when it's removed or updated.
pub const DATA: &str = "data";

fn save(app: &App, id: &str, installed_now: Option<Installed>) -> Result<(), String> {
    let mut all = installed(app);
    match installed_now {
        Some(i) => all.insert(id.to_string(), i),
        None => all.remove(id),
    };
    app.with_store(|store| store.set_setting(SETTING, &json!(all))).ok_or("couldn't save what's installed".to_string())?;
    app.hub.send(json!({ "kind": "expansions" }));
    Ok(())
}

/// `POST /api/expansions/<id>/back`: back to the version before, kept for this.
fn back(app: &Arc<App>, known: &Known) -> super::Answer {
    let now = installed(app).get(known.id).cloned().ok_or((StatusCode::NOT_FOUND, format!("{} isn't installed", known.name)))?;
    let previous = now.previous.clone().filter(|p| version_dir(app, known.id, p).is_dir()).ok_or((StatusCode::CONFLICT, format!("There's no earlier {} to go back to", known.name)))?;
    let manifest = manifest(app, known.id, &previous).map_err(|why| (StatusCode::CONFLICT, format!("The earlier {} can't be read: {why}", known.name)))?;
    if !manifest.fits(super::version::VERSION) {
        return Err((StatusCode::CONFLICT, format!("{} {previous} works with Catbot {}, and this is Catbot {}", known.name, manifest.works_with, super::version::VERSION)));
    }
    save(app, known.id, Some(Installed { version: previous.clone(), previous: Some(now.version.clone()) })).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    audit(app, &format!("went back to {} {previous}", known.name));
    start(app, known.id);
    Ok((StatusCode::OK, list(app)))
}

/// `DELETE /api/expansions/<id>`: removes it. Its own data (`data/`, Studio's projects) stays.
fn remove(app: &App, known: &Known) -> super::Answer {
    if busy(app, known.id) {
        return Err((StatusCode::CONFLICT, format!("{} is being installed; wait for it to finish", known.name)));
    }
    if !installed(app).contains_key(known.id) {
        return Err((StatusCode::NOT_FOUND, format!("{} isn't installed", known.name)));
    }
    stop(app, known.id);
    save(app, known.id, None).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    tidy(&dir(app).join(known.id), &[]);
    let _ = std::fs::remove_dir_all(dir(app).join(known.id).join(".download"));
    set_work(app, known.id, None);
    audit(app, &format!("removed {}", known.name));
    Ok((StatusCode::OK, list(app)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_s_checksum_is_found_in_sha256sums() {
        let sha = "a".repeat(64);
        let sums = format!("{sha}  studio-0.1.0-linux-x86_64.zip\n{}  *studio-0.1.0-windows-x86_64.zip\n", "B".repeat(64));
        assert_eq!(sha_for(&sums, "studio-0.1.0-linux-x86_64.zip"), Some(sha));
        assert_eq!(sha_for(&sums, "studio-0.1.0-windows-x86_64.zip"), Some("b".repeat(64)));
        assert_eq!(sha_for(&sums, "studio-0.2.0-linux-x86_64.zip"), None);
        assert_eq!(sha_for("nothash  studio-0.1.0-linux-x86_64.zip", "studio-0.1.0-linux-x86_64.zip"), None);
    }

    #[test]
    fn an_engine_gets_the_computer_s_settings_but_no_keys() {
        for kept in ["PATH", "HOME", "LANG", "LC_ALL", "XDG_RUNTIME_DIR", "CUDA_VISIBLE_DEVICES", "SystemRoot"] {
            assert!(passed_on(kept), "{kept}");
        }
        for dropped in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GH_TOKEN", "CATBOT_URL", "AWS_SECRET_ACCESS_KEY", "CLAUDE_CONFIG_DIR"] {
            assert!(!passed_on(dropped), "{dropped}");
        }
    }

    #[test]
    fn versions_compare_as_versions() {
        assert!(newer("0.10.0", "0.9.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn studio_is_the_first_known_expansion() {
        assert_eq!(KNOWN[0].id, "studio");
        assert!(KNOWN.iter().all(|k| catbot_expansion::id_ok(k.id)));
        assert_eq!(KNOWN[0].repo, "Themastermoo/catbot-studio");
    }
}
