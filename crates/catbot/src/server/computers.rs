//! A computer for each bot (stage 17.1): a small Linux desktop with a browser, in a container on
//! this computer (Podman or Docker), that the bot uses as its own.
//!
//! Moo's choices (2026-11-17): both kinds, a container here by default and a Boat cloud computer
//! when he chooses (stage 17.2); and "anything inside its box" is free: running commands,
//! clicking, typing and browsing on its own computer never asks. Sending, posting and using his
//! apps still ask, as before. Nothing of his is put inside: no folder of his is mounted.
//!
//! The image is built from `computer/Dockerfile` the first time a computer starts (a few
//! minutes). Each bot's container keeps its files between starts; Reset throws it away. A
//! computer nobody has used or watched for a while is stopped (`CATBOT_COMPUTER_IDLE_MINUTES`,
//! 30 unless set; 0 never).
//!
//! A bot's computer is either kind; stage 17.2 adds Boat (`boat.rs`). Each step below works for
//! both: starting, stopping, the tools and the live view.
//!
//! The person watches (or takes over) through noVNC. Its files come from the image, copied out
//! once when it's built, and Catbot serves them itself at `/computer/view/`: nothing a bot does
//! inside its box can change the page that runs at Catbot's address. Only the screen's
//! websocket (`/computer/<bot>/websockify`) is carried to the box.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::bot_tools::Grant;
use super::{Answer, App, bad};

const SETTING: &str = "computers";
/// The image's name; the number goes up when the Dockerfile changes.
/// Version 2 (stage 36.4) adds the gate (`computer/gate.py`).
pub const IMAGE: &str = "catbot-computer:2";
const DOCKERFILE: &str = include_str!("../../computer/Dockerfile");
const START: &str = include_str!("../../computer/start.sh");
const GATE: &str = include_str!("../../computer/gate.py");
/// The live view's files, copied out of the image (the number follows the image's).
const VIEW_DIR: &str = "novnc-1";
/// The screen's size.
pub const WIDTH: i64 = 1280;
pub const HEIGHT: i64 = 800;
/// How much of a command's output a bot reads back, from the end.
const MOST_OUTPUT: usize = 30_000;
const TOOLS: [&str; 5] = ["computer_run", "computer_screen", "computer_open", "secret_to_file", "computer_ask_help"];

/// How long a bot waits for the person to hand its computer back before carrying on without it.
const MOST_HELD: Duration = Duration::from_secs(2 * 60 * 60);

/// A bot's computer, kept in the settings as `computers`: bot id → this.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Entry {
    /// "container" or "boat".
    pub kind: String,
    pub since: String,
    /// Its sandbox at Boat, once it has one.
    pub sandbox: String,
    /// Its way to the internet (stage 36.4): "open" (or empty, as before), "listed" (only
    /// `sites`) or "offline". A container's only; a computer at Boat is always open.
    pub network: String,
    /// The sites a "listed" computer may reach: "github.com" lets through its subdomains too.
    pub sites: Vec<String>,
    /// What its container was made with (`way()`); a change remakes it, its home kept.
    pub made_as: String,
}

impl Entry {
    fn boat(&self) -> bool {
        self.kind == "boat"
    }

    /// "open", "listed" or "offline".
    pub fn mode(&self) -> &str {
        match self.network.as_str() {
            "listed" if !self.boat() => "listed",
            "offline" if !self.boat() => "offline",
            _ => "open",
        }
    }

    /// The mode and its sites, as the container is made with them.
    fn way(&self) -> String {
        match self.mode() {
            "listed" => format!("listed:{}", self.sites.join(",")),
            mode => mode.to_string(),
        }
    }

    /// Whether it sits behind the gate.
    fn gated(&self) -> bool {
        self.mode() != "open"
    }

    /// Its screen's size.
    pub fn size(&self) -> (i64, i64) {
        if self.boat() { (super::boat::WIDTH, super::boat::HEIGHT) } else { (WIDTH, HEIGHT) }
    }
}

pub fn entries(app: &App) -> BTreeMap<String, Entry> {
    app.with_store(|store| Ok(store.setting(SETTING)?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())).unwrap_or_default()
}

fn keep(app: &App, all: &BTreeMap<String, Entry>) {
    app.with_store(|store| store.set_setting(SETTING, &json!(all)));
    changed(app);
}

fn changed(app: &App) {
    app.hub.send(json!({ "kind": "computers" }));
}

pub fn has(app: &App, bot_id: &str) -> bool {
    entries(app).contains_key(bot_id)
}

fn entry(app: &App, bot_id: &str) -> Option<Entry> {
    entries(app).remove(bot_id)
}

fn set_sandbox(app: &App, bot_id: &str, id: &str) {
    let mut all = entries(app);
    if let Some(e) = all.get_mut(bot_id).filter(|e| e.sandbox != id) {
        e.sandbox = id.to_string();
        keep(app, &all);
    }
}

/// Whether a bot's computer is on.
async fn is_on(app: &App, bot_id: &str) -> bool {
    match entry(app, bot_id) {
        Some(e) if e.boat() => !e.sandbox.is_empty() && super::boat::state(app, &e.sandbox).await.ok().flatten().is_some_and(|s| super::boat::is_running(&s)),
        Some(_) => running(&container(bot_id)).await == Some(true),
        None => false,
    }
}

/// What Catbot knows of the computers while it runs.
#[derive(Default)]
pub struct Computers {
    inner: Mutex<Inner>,
    /// Woken when the person hands a computer back (stage 36.3).
    handed_back: tokio::sync::Notify,
}

#[derive(Default)]
struct Inner {
    /// The image is being built, or its view copied out.
    building: bool,
    /// Why the last build failed.
    image_problem: Option<String>,
    boxes: std::collections::HashMap<String, Live>,
}

#[derive(Clone, Default)]
struct Live {
    /// "setting up", "starting" or "stopping", while that's happening.
    busy: Option<&'static str>,
    port: Option<u16>,
    problem: Option<String>,
    last_used: Option<Instant>,
    viewers: usize,
    /// The person has the computer (stage 36.3): the bot is paused until it's handed back.
    held: bool,
    /// Why the bot asked for help, when it did.
    help: Option<String>,
}

impl Computers {
    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().expect("computers lock"))
    }

    fn with_box<T>(&self, bot_id: &str, f: impl FnOnce(&mut Live) -> T) -> T {
        self.with(|inner| f(inner.boxes.entry(bot_id.to_string()).or_default()))
    }
}

// ---- the container program ----------------------------------------------------------------

/// The program that runs containers: `CATBOT_CONTAINER` if set, else Podman, else Docker.
pub fn engine() -> Option<Vec<String>> {
    if let Ok(set) = std::env::var("CATBOT_CONTAINER") {
        let words: Vec<String> = set.split_whitespace().map(String::from).collect();
        if !words.is_empty() {
            return Some(words);
        }
    }
    ["podman", "docker"].into_iter().find(|name| on_path(name)).map(|name| vec![name.to_string()])
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
}

fn engine_name(words: &[String]) -> String {
    let program = words.iter().rev().find(|w| !w.starts_with('-')).cloned().unwrap_or_default();
    let base = Path::new(&program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(program);
    if base.contains("podman") {
        "Podman".into()
    } else if base.contains("docker") {
        "Docker".into()
    } else {
        base
    }
}

/// What a run of the container program gave back.
struct Ran {
    code: Option<i32>,
    out: Vec<u8>,
    err: String,
}

impl Ran {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).trim().to_string()
    }

    fn why(&self) -> String {
        let err = self.err.trim();
        if err.is_empty() { format!("it stopped with code {}", self.code.map_or("?".into(), |c| c.to_string())) } else { last_lines(err, 6) }
    }
}

async fn run(args: &[&str], wait: Duration) -> Result<Ran, String> {
    run_with(args, wait, &[], None).await
}

/// Reads a child pipe in chunks, keeping at most the last `cap` bytes so runaway container output
/// cannot exhaust host memory while still preserving tail output and full screenshots.
async fn read_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R, cap: usize) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut tail = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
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
    tail
}

/// Runs the container program with extra environment (for `exec -e NAME`, so a secret's value
/// never shows in a command line) and, if given, something to write to its input.
async fn run_with(args: &[&str], wait: Duration, env: &[(String, String)], input: Option<&[u8]>) -> Result<Ran, String> {
    use tokio::io::AsyncWriteExt;
    const MAX_STDOUT: usize = 8 * 1024 * 1024;
    const MAX_STDERR: usize = 256 * 1024;
    let words = engine().ok_or("there's no Podman or Docker on this computer")?;
    let (program, leading) = words.split_first().ok_or("no container program")?;
    let mut command = tokio::process::Command::new(program);
    command.args(leading).args(args).envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str()))).kill_on_drop(true);
    command.stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
    command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("couldn't run {program}: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let work = async {
        let write_in = async move {
            if let (Some(bytes), Some(mut pipe)) = (input, stdin) {
                let _ = pipe.write_all(bytes).await;
                let _ = pipe.shutdown().await;
            }
        };
        let ((), out, err, status) = tokio::join!(write_in, read_tail(stdout, MAX_STDOUT), read_tail(stderr, MAX_STDERR), child.wait());
        let status = status.map_err(|e| format!("couldn't run {program}: {e}"))?;
        Ok::<_, String>(Ran { code: status.code(), out, err: String::from_utf8_lossy(&err).into_owned() })
    };
    tokio::time::timeout(wait, work).await.map_err(|_| format!("{} took too long", engine_name(&words)))?
}

/// Runs it, and says what went wrong when it didn't work.
async fn must(args: &[&str], wait: Duration) -> Result<String, String> {
    let ran = run(args, wait).await?;
    if ran.ok() { Ok(ran.text()) } else { Err(ran.why()) }
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// A bot's container's name: `catbot-computer-<its id>`.
pub fn container(bot_id: &str) -> String {
    let id: String = bot_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    format!("catbot-computer-{}", id.to_lowercase())
}

/// A site as it's listed: its host alone, lowercase ("https://GitHub.com/x" is "github.com").
pub fn site(text: &str) -> Result<String, String> {
    let text = text.trim().to_lowercase();
    let text = text.split("://").last().unwrap_or_default();
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().trim_start_matches("*.").trim_matches('.');
    let fine = !host.is_empty() && host.len() <= 253 && host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    if fine { Ok(host.to_string()) } else { Err(format!("{text:?} isn't a site's address")) }
}

/// A gated computer's own network (stage 36.4), and its gate.
fn network(bot_id: &str) -> String {
    format!("{}-net", container(bot_id))
}

fn gate(bot_id: &str) -> String {
    format!("{}-gate", container(bot_id))
}

/// Starts a gated computer's gate afresh (it keeps nothing, and its list may have changed):
/// on the ordinary network, its screen port published, and joined to the computer's own one.
async fn start_gate(bot_id: &str, e: &Entry) -> Result<(), String> {
    let net = network(bot_id);
    if !run(&["network", "inspect", &net], Duration::from_secs(20)).await.is_ok_and(|r| r.ok()) {
        must(&["network", "create", "--internal", &net], Duration::from_secs(30)).await.map_err(|e| format!("its network couldn't be made: {e}"))?;
    }
    let name = gate(bot_id);
    let _ = run(&["rm", "-f", &name], Duration::from_secs(30)).await;
    let sites = format!("CATBOT_SITES={}", if e.mode() == "listed" { e.sites.join(",") } else { String::new() });
    let label = format!("catbot.bot={bot_id}");
    let args = [
        "run", "-d", "--name", &name, "--label", &label, "-p", "127.0.0.1::6080",
        "-e", &sites, "-e", "CATBOT_SCREEN=computer:6080",
        "--memory", "256m", "--pids-limit", "128", IMAGE, "python3", "/usr/local/bin/catbot-gate",
    ];
    must(&args, Duration::from_secs(60)).await.map_err(|e| format!("its gate didn't start: {e}"))?;
    must(&["network", "connect", "--alias", "gate", &net, &name], Duration::from_secs(30)).await.map_err(|e| format!("its gate couldn't join its network: {e}"))?;
    Ok(())
}

/// Takes a gate and its network away, if there are any.
async fn drop_gate(bot_id: &str) {
    if running(&gate(bot_id)).await.is_some() {
        let _ = run(&["rm", "-f", &gate(bot_id)], Duration::from_secs(30)).await;
    }
    if run(&["network", "inspect", &network(bot_id)], Duration::from_secs(20)).await.is_ok_and(|r| r.ok()) {
        let _ = run(&["network", "rm", &network(bot_id)], Duration::from_secs(30)).await;
    }
}

/// Copies a computer's home folder out and removes the container, so it can be made again for
/// another way to the internet. The folder's place is returned.
async fn save_home(app: &App, bot_id: &str) -> Result<PathBuf, String> {
    let name = container(bot_id);
    let dir = home(app).ok_or("no place for the computer's files")?.join("moving").join(&name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    let _ = run(&["stop", "-t", "5", &name], Duration::from_secs(60)).await;
    let into = dir.join("home").to_string_lossy().into_owned();
    must(&["cp", &format!("{name}:/home/bot"), &into], Duration::from_secs(30 * 60)).await.map_err(|e| format!("its files couldn't be kept: {e}"))?;
    must(&["rm", "-f", &name], Duration::from_secs(60)).await.map_err(|e| format!("it couldn't be remade: {e}"))?;
    Ok(dir)
}

/// Puts a kept home folder into the remade computer, as the bot's own.
async fn restore_home(name: &str, dir: &Path) -> Result<(), String> {
    let from = format!("{}/.", dir.join("home").to_string_lossy());
    must(&["cp", &from, &format!("{name}:/home/bot")], Duration::from_secs(30 * 60)).await.map_err(|e| format!("its files couldn't be put back: {e}"))?;
    let _ = run(&["exec", "-u", "root", name, "chown", "-R", "bot:bot", "/home/bot"], Duration::from_secs(10 * 60)).await;
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

/// Whether a container runs: None when there's no such container.
async fn running(name: &str) -> Option<bool> {
    let ran = run(&["inspect", "--format", "{{.State.Running}}", name], Duration::from_secs(20)).await.ok()?;
    ran.ok().then(|| ran.text() == "true")
}

/// The port on this computer that carries the box's screen: from `port <name> 6080/tcp`.
pub fn parse_port(text: &str) -> Option<u16> {
    text.lines().find_map(|line| line.trim().rsplit(':').next()?.trim().parse().ok())
}

// ---- the image -----------------------------------------------------------------------------

fn home(app: &App) -> Option<PathBuf> {
    app.with_store(|store| Ok(store.home().join("computer")))
}

fn view_dir(app: &App) -> Option<PathBuf> {
    home(app).map(|dir| dir.join(VIEW_DIR))
}

async fn image_ready(app: &App) -> bool {
    let view = view_dir(app).is_some_and(|dir| dir.join("vnc.html").is_file());
    view && run(&["image", "inspect", "--format", "{{.Id}}", IMAGE], Duration::from_secs(20)).await.is_ok_and(|r| r.ok())
}

/// Builds the image if it isn't there (one build at a time), and copies its live view out.
async fn ensure_image(app: &Arc<App>) -> Result<(), String> {
    loop {
        if image_ready(app).await {
            return Ok(());
        }
        let mine = app.computers.with(|inner| !std::mem::replace(&mut inner.building, true));
        if mine {
            break;
        }
        // Someone else is building it: wait for them.
        while app.computers.with(|inner| inner.building) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if let Some(problem) = app.computers.with(|inner| inner.image_problem.clone()) {
            return Err(problem);
        }
    }
    changed(app);
    let made = build(app).await;
    app.computers.with(|inner| {
        inner.building = false;
        inner.image_problem = made.as_ref().err().cloned();
    });
    changed(app);
    made
}

async fn build(app: &App) -> Result<(), String> {
    let dir = home(app).ok_or("no place for the computer's files")?;
    let has_image = run(&["image", "inspect", "--format", "{{.Id}}", IMAGE], Duration::from_secs(20)).await.is_ok_and(|r| r.ok());
    if !has_image {
        let context = dir.join("build");
        std::fs::create_dir_all(&context).map_err(|e| format!("couldn't make {}: {e}", context.display()))?;
        std::fs::write(context.join("Dockerfile"), DOCKERFILE).map_err(|e| e.to_string())?;
        std::fs::write(context.join("start.sh"), START).map_err(|e| e.to_string())?;
        std::fs::write(context.join("gate.py"), GATE).map_err(|e| e.to_string())?;
        let context = context.to_string_lossy().into_owned();
        must(&["build", "-t", IMAGE, &context], Duration::from_secs(45 * 60)).await.map_err(|e| format!("the computer's image didn't build: {e}"))?;
    }
    // The live view's files, out of the image (not a running box, which a bot could change).
    let copy = "catbot-computer-view";
    let _ = run(&["rm", "-f", copy], Duration::from_secs(30)).await;
    must(&["create", "--name", copy, IMAGE], Duration::from_secs(60)).await.map_err(|e| format!("couldn't open the image: {e}"))?;
    let fresh = dir.join(format!("{VIEW_DIR}.new"));
    let _ = std::fs::remove_dir_all(&fresh);
    let into = fresh.to_string_lossy().into_owned();
    let copied = must(&["cp", &format!("{copy}:/usr/share/novnc"), &into], Duration::from_secs(60)).await;
    let _ = run(&["rm", "-f", copy], Duration::from_secs(30)).await;
    copied.map_err(|e| format!("couldn't copy the live view out of the image: {e}"))?;
    let view = dir.join(VIEW_DIR);
    let _ = std::fs::remove_dir_all(&view);
    std::fs::rename(&fresh, &view).map_err(|e| e.to_string())?;
    Ok(())
}

// ---- starting and stopping -----------------------------------------------------------------

/// Starts a bot's computer, making it first if need be; waits until its screen answers.
pub async fn start(app: &Arc<App>, bot_id: &str) -> Result<(), String> {
    // One start at a time per bot: claim the busy slot atomically under the lock so concurrent
    // callers never race into duplicate `bring_up` calls.
    loop {
        let claimed = app.computers.with_box(bot_id, |live| {
            if live.busy.is_none() {
                live.busy = Some("starting");
                live.problem = None;
                Ok(())
            } else {
                Err(live.busy)
            }
        });
        match claimed {
            Ok(()) => break,
            Err(Some("stopping")) => tokio::time::sleep(Duration::from_millis(300)).await,
            Err(_) => {
                while app.computers.with_box(bot_id, |live| live.busy.is_some()) {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                return match app.computers.with_box(bot_id, |live| live.problem.clone()) {
                    None => Ok(()),
                    Some(problem) => Err(problem),
                };
            }
        }
    }
    let boat = entry(app, bot_id).is_some_and(|e| e.boat());
    if !boat && !image_ready(app).await {
        app.computers.with_box(bot_id, |live| live.busy = Some("setting up"));
    }
    changed(app);
    let started = bring_up(app, bot_id).await;
    app.computers.with_box(bot_id, |live| {
        live.busy = None;
        match &started {
            Ok(port) => {
                live.port = *port;
                live.last_used = Some(Instant::now());
            }
            Err(problem) => {
                live.port = None;
                live.problem = Some(problem.clone());
            }
        }
    });
    changed(app);
    started.map(|_| ())
}

/// Brings a computer up: a container's screen port, or None for Boat's.
async fn bring_up(app: &Arc<App>, bot_id: &str) -> Result<Option<u16>, String> {
    let e = entry(app, bot_id).ok_or("this bot has no computer")?;
    if e.boat() {
        let name = app.with_store(|store| store.bot_by_id(bot_id)).flatten().map(|b| b.name).unwrap_or_else(|| "a bot".into());
        let id = super::boat::bring_up(app, &e.sandbox, &name).await?;
        set_sandbox(app, bot_id, &id);
        return Ok(None);
    }
    bring_up_container(app, bot_id).await.map(Some)
}

async fn bring_up_container(app: &Arc<App>, bot_id: &str) -> Result<u16, String> {
    ensure_image(app).await?;
    let name = container(bot_id);
    let e = entry(app, bot_id).ok_or("this bot has no computer")?;
    // Made for another way to the internet: made again, its home folder kept (stage 36.4). One
    // from before network modes counts as open.
    let made_as = if e.made_as.is_empty() { "open".to_string() } else { e.made_as.clone() };
    let saved = if running(&name).await.is_some() && made_as != e.way() { Some(save_home(app, bot_id).await?) } else { None };
    if e.gated() {
        start_gate(bot_id, &e).await?;
    } else {
        drop_gate(bot_id).await;
    }
    match running(&name).await {
        Some(true) => {}
        Some(false) => {
            must(&["start", &name], Duration::from_secs(60)).await.map_err(|e| format!("it didn't start: {e}"))?;
        }
        None => {
            let label = format!("catbot.bot={bot_id}");
            let net = network(bot_id);
            let mut args: Vec<&str> = vec!["run", "-d", "--name", &name, "--hostname", "computer", "--label", &label];
            if e.gated() {
                // On its own network with no way out: the gate carries its screen and is its
                // only road to the sites it may reach.
                args.extend(["--network", &net, "--network-alias", "computer"]);
                args.extend(["-e", "HTTP_PROXY=http://gate:3128", "-e", "HTTPS_PROXY=http://gate:3128", "-e", "http_proxy=http://gate:3128", "-e", "https_proxy=http://gate:3128", "-e", "NO_PROXY=localhost,127.0.0.1", "-e", "no_proxy=localhost,127.0.0.1"]);
            } else {
                args.extend(["-p", "127.0.0.1::6080"]);
            }
            args.extend(["--shm-size", "512m", "--memory", "4g", "--cpus", "2", "--pids-limit", "512", IMAGE]);
            must(&args, Duration::from_secs(120)).await.map_err(|e| format!("it didn't start: {e}"))?;
            let mut all = entries(app);
            if let Some(kept) = all.get_mut(bot_id) {
                kept.made_as = e.way();
                keep(app, &all);
            }
            if let Some(dir) = &saved {
                restore_home(&name, dir).await?;
            }
        }
    }
    let shown_by = if e.gated() { gate(bot_id) } else { name.clone() };
    let port = parse_port(&must(&["port", &shown_by, "6080/tcp"], Duration::from_secs(20)).await?).ok_or("its screen has no port")?;
    // Its screen answers once the desktop is up.
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(port);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err("it started, but its screen didn't answer".into())
}

pub async fn stop(app: &Arc<App>, bot_id: &str) -> Result<(), String> {
    app.computers.with_box(bot_id, |live| live.busy = Some("stopping"));
    changed(app);
    let stopped = match entry(app, bot_id) {
        Some(e) if e.boat() => super::boat::stop(app, &e.sandbox).await,
        _ => {
            let name = container(bot_id);
            if running(&gate(bot_id)).await == Some(true) {
                let _ = run(&["stop", "-t", "2", &gate(bot_id)], Duration::from_secs(30)).await;
            }
            match running(&name).await {
                Some(true) => must(&["stop", "-t", "5", &name], Duration::from_secs(60)).await.map(|_| ()),
                _ => Ok(()),
            }
        }
    };
    app.computers.with_box(bot_id, |live| {
        live.busy = None;
        live.port = None;
        live.problem = stopped.as_ref().err().cloned();
    });
    changed(app);
    stopped
}

/// Throws a bot's computer away, files and all; the next start makes a fresh one.
async fn reset(app: &Arc<App>, bot_id: &str) -> Result<(), String> {
    app.computers.with_box(bot_id, |live| live.busy = Some("stopping"));
    changed(app);
    let removed = throw_away(app, bot_id).await;
    app.computers.with(|inner| {
        inner.boxes.remove(bot_id);
    });
    changed(app);
    removed
}

/// A deleted bot's computer: thrown away, and no longer listed.
pub async fn forget(app: &Arc<App>, bot_id: &str) {
    if let Err(err) = throw_away(app, bot_id).await {
        eprintln!("catbot: a deleted bot's computer couldn't be thrown away: {err}");
    }
    let mut all = entries(app);
    all.remove(bot_id);
    app.computers.with(|inner| inner.boxes.remove(bot_id));
    keep(app, &all);
}

/// Deletes a bot's computer wherever it is: its container, or its sandbox at Boat.
async fn throw_away(app: &App, bot_id: &str) -> Result<(), String> {
    match entry(app, bot_id) {
        Some(e) if e.boat() => {
            super::boat::delete(app, &e.sandbox).await?;
            set_sandbox(app, bot_id, "");
            Ok(())
        }
        _ if engine().is_some() => {
            drop_gate(bot_id).await;
            must(&["rm", "-f", &container(bot_id)], Duration::from_secs(60)).await.map(|_| ())
        }
        _ => Ok(()),
    }
}

/// The minutes a computer may sit unused before it's stopped; 0 never.
fn idle_minutes() -> u64 {
    std::env::var("CATBOT_COMPUTER_IDLE_MINUTES").ok().and_then(|m| m.trim().parse().ok()).unwrap_or(30)
}

/// Stops computers nobody has used or watched for a while: checked once a minute.
pub async fn keep_tidy(app: Arc<App>) {
    let minutes = idle_minutes();
    if minutes == 0 {
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    loop {
        tick.tick().await;
        for (bot_id, e) in entries(&app) {
            if !e.boat() && engine().is_none() {
                continue;
            }
            let (busy, viewers, last_used, held) = app.computers.with_box(&bot_id, |live| (live.busy, live.viewers, live.last_used, live.held));
            if busy.is_some() || viewers > 0 || held {
                continue;
            }
            if !is_on(&app, &bot_id).await {
                continue;
            }
            match last_used {
                // Running from before Catbot started: its time starts now.
                None => app.computers.with_box(&bot_id, |live| live.last_used = Some(Instant::now())),
                Some(at) if at.elapsed() > Duration::from_secs(minutes * 60) => {
                    let _ = stop(&app, &bot_id).await;
                }
                Some(_) => {}
            }
        }
    }
}

// ---- the bot's tools -----------------------------------------------------------------------

/// How a bot's computer is described to it.
fn about(e: &Entry) -> String {
    let (w, h) = e.size();
    let what = if e.boat() {
        format!("an Ubuntu Linux desktop in the cloud ({w}×{h} screen, Chrome, user `user` with sudo)")
    } else {
        format!("a Debian Linux desktop ({w}×{h} screen, Chromium, user `bot` with sudo)")
    };
    let reach = match e.mode() {
        "listed" if e.sites.is_empty() => " It can't reach the internet.".to_string(),
        "listed" => format!(" It can reach only these sites (and their subdomains), through its proxy: {}. Others are refused.", e.sites.join(", ")),
        "offline" => " It can't reach the internet.".to_string(),
        _ => String::new(),
    };
    format!("your own computer: {what}. It's yours alone: none of the person's files are on it, and nothing you do on it needs asking. The person can watch it live.{reach}")
}

// ---- handing over (stage 36.3) ------------------------------------------------------------

/// `{held, helpReason}` for the bot list's `computerControl`.
pub fn control(app: &App, bot_id: &str) -> Value {
    app.computers.with(|inner| match inner.boxes.get(bot_id) {
        Some(live) => json!({ "held": live.held, "helpReason": live.help }),
        None => json!({ "held": false, "helpReason": null }),
    })
}

/// Whether the person has this bot's computer.
pub fn is_held(app: &App, bot_id: &str) -> bool {
    app.computers.with(|inner| inner.boxes.get(bot_id).is_some_and(|live| live.held))
}

/// The person takes the computer (with the bot's reason, when it asked) or hands it back.
pub fn set_held(app: &App, bot_id: &str, held: bool, help: Option<String>) {
    let what = match (held, &help) {
        (true, Some(reason)) => format!("Asked the person to take over its computer: {reason}"),
        (true, None) => "The person took over its computer".to_string(),
        (false, _) => "Its computer was handed back".to_string(),
    };
    let by = if help.is_some() { Value::Null } else { json!({ "kind": "you" }) };
    super::audit::note_by(app, bot_id, "", "handover", &what, Value::Null, by);
    app.computers.with_box(bot_id, |live| {
        live.held = held;
        live.help = if held { help } else { None };
        if held {
            live.last_used = Some(Instant::now());
        }
    });
    if !held {
        app.computers.handed_back.notify_waiters();
    }
    app.hub.send(json!({ "kind": "computers" }));
    app.announce_bot(bot_id);
}

/// Waits while the person has the computer (Moo's choice: the bot is paused entirely). False
/// when it wasn't handed back in `MOST_HELD`.
pub async fn wait_while_held(app: &App, bot_id: &str) -> bool {
    let until = Instant::now() + MOST_HELD;
    loop {
        // Listening before looking: a hand-back between the look and the wait isn't missed.
        let back = app.computers.handed_back.notified();
        tokio::pin!(back);
        back.as_mut().enable();
        if !is_held(app, bot_id) {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || tokio::time::timeout(left, back).await.is_err() {
            return !is_held(app, bot_id);
        }
    }
}

/// `computer_ask_help`: the bot is stuck (a login, a two-step code, a CAPTCHA) and asks the
/// person to take over; it waits until the computer is handed back.
async fn ask_help(app: &Arc<App>, grant: &Grant, args: &Value) -> Value {
    let reason = args["reason"].as_str().map(str::trim).filter(|r| !r.is_empty()).unwrap_or("it's stuck").to_string();
    let name = app.with_store(|store| store.bot_by_id(&grant.bot_id)).flatten().map(|b| b.name).unwrap_or_else(|| "The bot".into());
    set_held(app, &grant.bot_id, true, Some(reason.clone()));
    super::turns::save_and_send(
        app,
        &grant.thread,
        crate::store::Role::Note,
        &format!("{name} asks you to take over its computer: {reason}. Open its computer, do what's needed, then press Hand back. {name} waits until then."),
        Some(&json!({ "computerHelp": true, "botId": grant.bot_id })),
    );
    if wait_while_held(app, &grant.bot_id).await {
        json!({ "text": "The person handed the computer back. Take a screenshot to see where things stand before going on." })
    } else {
        set_held(app, &grant.bot_id, false, None);
        json!({ "text": "Nobody took over in 2 hours. Carry on without it if you can, or tell the person what's needed and stop.", "isError": true })
    }
}

pub fn tools_for(app: &App, bot_id: &str) -> Vec<Value> {
    let Some(e) = entry(app, bot_id) else { return Vec::new() };
    let about = about(&e);
    let (w, h) = e.size();
    let (home, most) = if e.boat() { ("/home/user", super::boat::MOST_SECONDS) } else { ("/home/bot", 1800) };
    let mut run_args = json!({
        "command": { "type": "string", "description": "The command, run with bash -lc" },
        "timeout_seconds": { "type": "integer", "description": format!("Stop it after this many seconds (default 120, at most {most})") },
    });
    if super::secrets::allowed(app, bot_id) {
        run_args["secrets"] = json!({
            "type": "object",
            "additionalProperties": { "type": "string" },
            "description": "Secrets for this command, as environment variables: {\"GH_TOKEN\": \"op://Bots/GitHub/token\"}. References come from secrets_list. You don't see the values: they're blanked out of what comes back.",
        });
    }
    vec![
        json!({
            "name": "computer_run",
            "description": format!("Run a shell command (bash) on {about} It starts in {home}; what you make there stays between runs. Output is cut to its last {MOST_OUTPUT} characters."),
            "inputSchema": {
                "type": "object",
                "properties": run_args,
                "required": ["command"],
            },
        }),
        json!({
            "name": "computer_screen",
            "description": format!("See and use the screen of {about} Take a screenshot first, then click, type, press keys or scroll; screenshot again to see what happened. x runs 0–{} left to right, y 0–{} top to bottom.", w - 1, h - 1),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["screenshot", "click", "double_click", "right_click", "move", "drag", "type", "key", "scroll"] },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "to_x": { "type": "integer", "description": "Where a drag ends" },
                    "to_y": { "type": "integer", "description": "Where a drag ends" },
                    "text": { "type": "string", "description": "What to type" },
                    "keys": { "type": "string", "description": "Keys to press, xdotool's names, one press per word: \"ctrl+l\", \"Return\", \"ctrl+shift+t Tab\"" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "integer", "description": "How many notches to scroll (default 3)" },
                },
                "required": ["action"],
            },
        }),
        json!({
            "name": "computer_ask_help",
            "description": format!("Ask the person to take over {about} when you're stuck at something only they should do: a sign-in, a two-step code, a CAPTCHA, a payment or a choice that's theirs. Never try to get past a CAPTCHA yourself. You wait, paused, until they hand it back; then take a screenshot."),
            "inputSchema": {
                "type": "object",
                "properties": { "reason": { "type": "string", "description": "What they need to do, in a few words: \"sign in to GitHub\", \"enter the code sent to their phone\"" } },
                "required": ["reason"],
            },
        }),
        json!({
            "name": "computer_open",
            "description": format!("Open a web address in the browser on {about}"),
            "inputSchema": {
                "type": "object",
                "properties": { "url": { "type": "string", "description": "An http or https address" } },
                "required": ["url"],
            },
        }),
    ]
}

pub fn knows(name: &str) -> bool {
    TOOLS.contains(&name)
}

/// A tool call: `{ text, image?, isError? }` for `/api/bot-tools/call`.
pub async fn call(app: &Arc<App>, grant: &Grant, name: &str, args: &Value) -> Value {
    if name == "computer_ask_help" {
        return ask_help(app, grant, args).await;
    }
    match use_computer(app, grant, name, args).await {
        Ok((text, Some(jpeg))) => {
            use base64::Engine;
            json!({ "text": text, "image": { "data": base64::engine::general_purpose::STANDARD.encode(jpeg), "mimeType": "image/jpeg" } })
        }
        Ok((text, None)) => json!({ "text": text }),
        Err(text) => json!({ "text": text, "isError": true }),
    }
}

async fn use_computer(app: &Arc<App>, grant: &Grant, name: &str, args: &Value) -> Result<(String, Option<Vec<u8>>), String> {
    let bot_id = &grant.bot_id;
    let e = entry(app, bot_id).ok_or("You have no computer.")?;
    // Checked before anything starts: a wrong call doesn't wake the computer.
    let most = if e.boat() { super::boat::MOST_SECONDS } else { 1800 };
    let work = plan(name, args, e.size(), most)?;
    if e.boat() {
        if super::boat::key(app).is_none() {
            return Err("Your computer is at Boat, and Boat isn't connected any more. The person can add its key in Settings › Computers.".into());
        }
    } else {
        if engine().is_none() {
            return Err("There's no Podman or Docker on the person's computer, so your computer can't run. They can install Podman (sudo apt install podman) and try again.".into());
        }
        if !image_ready(app).await {
            let app = app.clone();
            let bot_id = bot_id.clone();
            tokio::spawn(async move {
                let _ = start(&app, &bot_id).await;
            });
            return Err("Your computer is being set up for the first time; that takes a few minutes. Try again shortly.".into());
        }
    }
    let ready = app.computers.with_box(bot_id, |live| live.busy.is_none() && (e.boat() || live.port.is_some()));
    if !(ready && is_on(app, bot_id).await) {
        start(app, bot_id).await.map_err(|e| format!("Your computer didn't start: {e}"))?;
    }
    app.computers.with_box(bot_id, |live| live.last_used = Some(Instant::now()));
    let e = entry(app, bot_id).ok_or("You have no computer.")?;
    // Secrets are read only now, just before they're handed over, and blanked out of what comes back.
    let secrets = match &work {
        Work::Shell { secrets, .. } if !secrets.is_empty() => super::secrets::read(app, bot_id, secrets, "command").await?,
        Work::SecretFile { reference, .. } => super::secrets::read(app, bot_id, &[("SECRET".to_string(), reference.clone())], "file").await?,
        _ => Vec::new(),
    };
    let done = if e.boat() { on_boat(app, &e.sandbox, work, &secrets).await } else { in_container(bot_id, work, &secrets).await };
    match done {
        Ok((text, picture)) => Ok((super::secrets::scrub(&text, &secrets), picture)),
        Err(text) => Err(super::secrets::scrub(&text, &secrets)),
    }
}

async fn in_container(bot_id: &str, work: Work, secrets: &[(String, String)]) -> Result<(String, Option<Vec<u8>>), String> {
    let name = container(bot_id);
    match work {
        Work::Shell { command, seconds, .. } => {
            let secs = seconds.to_string();
            let mut args = vec!["exec", "-u", "bot", "-w", "/home/bot", "-e", "DISPLAY=:1"];
            // `-e NAME` takes the value from the container program's own environment.
            for (key, _) in secrets {
                args.extend(["-e", key.as_str()]);
            }
            args.extend([name.as_str(), "timeout", "-k", "5", &secs, "bash", "-lc", &command]);
            let ran = run_with(&args, Duration::from_secs(seconds + 30), secrets, None).await?;
            Ok((shell_report(&ran, seconds), None))
        }
        Work::SecretFile { path, .. } => {
            let value = secrets.first().map(|(_, v)| v.as_bytes()).unwrap_or_default();
            let script = r#"umask 077; case "$1" in "~/"*) set -- "$HOME/${1#\~/}";; esac; mkdir -p "$(dirname "$1")" && cat > "$1" && chmod 600 "$1""#;
            let args = ["exec", "-i", "-u", "bot", "-w", "/home/bot", &name, "sh", "-c", script, "secret", &path];
            let ran = run_with(&args, Duration::from_secs(60), &[], Some(value)).await?;
            if !ran.ok() {
                return Err(format!("The file wasn't written: {}", ran.why()));
            }
            Ok((format!("Put the secret into {path}; only you can read it there. Its value isn't shown here."), None))
        }
        Work::Screen { args: xdotool, said } => {
            let mut args = vec!["exec", "-u", "bot", "-e", "DISPLAY=:1", &name, "xdotool"];
            args.extend(xdotool.iter().map(String::as_str));
            let ran = run(&args, Duration::from_secs(60)).await?;
            if !ran.ok() {
                return Err(format!("That didn't work: {}", ran.why()));
            }
            Ok((said, None))
        }
        Work::Screenshot => {
            let ran = run(&["exec", "-u", "bot", "-e", "DISPLAY=:1", &name, "import", "-window", "root", "-quality", "70", "jpg:-"], Duration::from_secs(30)).await?;
            if !ran.ok() || ran.out.is_empty() {
                return Err(format!("The screenshot didn't work: {}", ran.why()));
            }
            Ok((format!("The screen ({WIDTH}×{HEIGHT})."), Some(ran.out)))
        }
        Work::Open(url) => {
            let args = ["exec", "-d", "-u", "bot", "-e", "DISPLAY=:1", &name, "chromium", "--no-sandbox", "--test-type", "--no-first-run", "--no-default-browser-check", "--hide-crash-restore-bubble", &url];
            must(&args, Duration::from_secs(30)).await.map_err(|e| format!("The browser didn't open it: {e}"))?;
            Ok((format!("Opened {url} in the browser. Take a screenshot to see it."), None))
        }
    }
}

async fn on_boat(app: &App, id: &str, work: Work, secrets: &[(String, String)]) -> Result<(String, Option<Vec<u8>>), String> {
    use super::boat::{self, quote};
    match work {
        Work::Shell { command, seconds, .. } => {
            // Boat keeps commands in its history, so the values go in a file the command reads
            // and deletes, and only the file's name is in the command.
            let secret_file = if secrets.is_empty() {
                None
            } else {
                let file = format!("/tmp/.catbot-{}", uuid::Uuid::new_v4().simple());
                let lines: Vec<String> = secrets.iter().map(|(k, v)| format!("export {k}={}", quote(v))).collect();
                boat::write_file(app, id, &file, &(lines.join("\n") + "\n")).await?;
                Some(file)
            };
            let command = match &secret_file {
                Some(file) => format!(". {file}; rm -f {file}; {command}"),
                None => command,
            };
            let ran_res = boat::run(app, id, &command, seconds).await;
            if let Some(file) = secret_file
                && (ran_res.is_err() || ran_res.as_ref().is_ok_and(|d| d.timed_out))
            {
                let _ = boat::run(app, id, &format!("rm -f {file}"), 15).await;
            }
            let done = ran_res?;
            let code = if done.timed_out { Some(124) } else { done.code };
            let ran = Ran { code, out: done.out.into_bytes(), err: done.err };
            Ok((shell_report(&ran, seconds), None))
        }
        Work::Screen { args, said } => {
            let words: Vec<String> = args.iter().map(|a| quote(a)).collect();
            let done = boat::run(app, id, &format!("DISPLAY=:0 xdotool {}", words.join(" ")), 60).await?;
            if done.code != Some(0) {
                return Err(format!("That didn't work: {}", last_lines(&done.err, 6)));
            }
            Ok((said, None))
        }
        Work::Screenshot => {
            let jpeg = boat::screenshot(app, id).await.map_err(|e| format!("The screenshot didn't work: {e}"))?;
            Ok((format!("The screen ({}×{}).", boat::WIDTH, boat::HEIGHT), Some(jpeg)))
        }
        Work::SecretFile { path, .. } => {
            let value = secrets.first().map(|(_, v)| v.as_str()).unwrap_or_default();
            let path = path.strip_prefix("~/").map(|rest| format!("/home/user/{rest}")).unwrap_or(path);
            boat::write_file(app, id, &path, value).await.map_err(|e| format!("The file wasn't written: {e}"))?;
            let _ = boat::run(app, id, &format!("chmod 600 {}", quote(&path)), 30).await;
            Ok((format!("Put the secret into {path}; only you can read it there. Its value isn't shown here."), None))
        }
        Work::Open(url) => {
            let command = format!("DISPLAY=:0 google-chrome-stable --no-first-run --no-default-browser-check {} >/dev/null 2>&1", quote(&url));
            boat::start_command(app, id, &command).await.map_err(|e| format!("The browser didn't open it: {e}"))?;
            Ok((format!("Opened {url} in the browser. Take a screenshot to see it."), None))
        }
    }
}

/// What a tool call does, checked.
#[derive(Debug, PartialEq)]
pub enum Work {
    /// A command, and the secrets it gets as environment variables (name, reference).
    Shell { command: String, seconds: u64, secrets: Vec<(String, String)> },
    /// A secret put into a file.
    SecretFile { reference: String, path: String },
    /// xdotool's arguments, and what to tell the bot.
    Screen { args: Vec<String>, said: String },
    Screenshot,
    Open(String),
}

/// `size` is the screen's, `most` the longest a command may run.
pub fn plan(name: &str, args: &Value, size: (i64, i64), most: u64) -> Result<Work, String> {
    match name {
        "computer_run" => {
            let command = args["command"].as_str().unwrap_or_default().trim().to_string();
            if command.is_empty() {
                return Err("Say what command to run.".into());
            }
            let seconds = args["timeout_seconds"].as_u64().unwrap_or(120).clamp(1, most);
            let mut secrets = Vec::new();
            if let Some(asked) = args["secrets"].as_object() {
                if asked.len() > super::secrets::MOST_AT_ONCE {
                    return Err(format!("At most {} secrets for one command.", super::secrets::MOST_AT_ONCE));
                }
                for (name, reference) in asked {
                    let reference = reference.as_str().unwrap_or_default().trim();
                    if !super::secrets::good_name(name) {
                        return Err(format!("{name} can't be an environment variable's name."));
                    }
                    if !super::secrets::good_reference(reference) {
                        return Err(format!("{name}: a secret is named like op://Vault/Item/field (see secrets_list)."));
                    }
                    secrets.push((name.clone(), reference.to_string()));
                }
            }
            Ok(Work::Shell { command, seconds, secrets })
        }
        "secret_to_file" => {
            let reference = args["reference"].as_str().unwrap_or_default().trim().to_string();
            let path = args["path"].as_str().unwrap_or_default().trim().to_string();
            if !super::secrets::good_reference(&reference) {
                return Err("A secret is named like op://Vault/Item/field (see secrets_list).".into());
            }
            if path.is_empty() || path.ends_with('/') || path.chars().any(char::is_control) {
                return Err("Say which file to put it in.".into());
            }
            Ok(Work::SecretFile { reference, path })
        }
        "computer_open" => {
            let url = args["url"].as_str().unwrap_or_default().trim().to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.chars().any(char::is_whitespace) {
                return Err("Give an http:// or https:// address.".into());
            }
            Ok(Work::Open(url))
        }
        "computer_screen" => screen(args, size),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn point(args: &Value, x: &str, y: &str, (w, h): (i64, i64)) -> Result<(i64, i64), String> {
    match (args[x].as_i64(), args[y].as_i64()) {
        (Some(px), Some(py)) if (0..w).contains(&px) && (0..h).contains(&py) => Ok((px, py)),
        (Some(_), Some(_)) => Err(format!("({x}, {y}) is off the screen: it's {w}×{h}.")),
        _ => Err(format!("Say where: {x} and {y}.")),
    }
}

fn screen(args: &Value, size: (i64, i64)) -> Result<Work, String> {
    let action = args["action"].as_str().unwrap_or_default();
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let at = |x: i64, y: i64| vec!["mousemove".to_string(), "--sync".into(), x.to_string(), y.to_string()];
    Ok(match action {
        "screenshot" => Work::Screenshot,
        "click" | "double_click" | "right_click" | "move" => {
            let (x, y) = point(args, "x", "y", size)?;
            let mut a = at(x, y);
            let said = match action {
                "click" => {
                    a.extend(s(&["click", "1"]));
                    format!("Clicked at ({x}, {y}).")
                }
                "double_click" => {
                    a.extend(s(&["click", "--repeat", "2", "--delay", "80", "1"]));
                    format!("Double-clicked at ({x}, {y}).")
                }
                "right_click" => {
                    a.extend(s(&["click", "3"]));
                    format!("Right-clicked at ({x}, {y}).")
                }
                _ => format!("Moved the pointer to ({x}, {y})."),
            };
            Work::Screen { args: a, said }
        }
        "drag" => {
            let (x, y) = point(args, "x", "y", size)?;
            let (tx, ty) = point(args, "to_x", "to_y", size)?;
            let mut a = at(x, y);
            a.extend(s(&["mousedown", "1"]));
            a.extend(at(tx, ty));
            a.extend(s(&["mouseup", "1"]));
            Work::Screen { args: a, said: format!("Dragged from ({x}, {y}) to ({tx}, {ty}).") }
        }
        "type" => {
            let text = args["text"].as_str().unwrap_or_default();
            if text.is_empty() {
                return Err("Say what to type.".into());
            }
            Work::Screen { args: vec!["type".into(), "--delay".into(), "12".into(), "--".into(), text.to_string()], said: format!("Typed {} characters.", text.chars().count()) }
        }
        "key" => {
            let keys: Vec<String> = args["keys"].as_str().unwrap_or_default().split_whitespace().map(String::from).collect();
            if keys.is_empty() {
                return Err("Say which keys, such as \"ctrl+l\" or \"Return\".".into());
            }
            if keys.iter().any(|k| !k.chars().all(|c| c.is_ascii_alphanumeric() || "+_-".contains(c))) {
                return Err("Keys are xdotool's names joined by +, such as ctrl+shift+t or Return.".into());
            }
            let said = format!("Pressed {}.", keys.join(" "));
            let mut a = vec!["key".to_string(), "--delay".into(), "60".into(), "--".into()];
            a.extend(keys);
            Work::Screen { args: a, said }
        }
        "scroll" => {
            let (x, y) = point(args, "x", "y", size)?;
            let direction = args["direction"].as_str().unwrap_or("down");
            let button = match direction {
                "up" => "4",
                "down" => "5",
                "left" => "6",
                "right" => "7",
                _ => return Err("Scroll up, down, left or right.".into()),
            };
            let amount = args["amount"].as_u64().unwrap_or(3).clamp(1, 30);
            let mut a = at(x, y);
            a.extend(s(&["click", "--repeat", &amount.to_string(), "--delay", "40", button]));
            Work::Screen { args: a, said: format!("Scrolled {direction} {amount} at ({x}, {y}).") }
        }
        "" => return Err("Say what to do: screenshot, click, type, key, scroll…".into()),
        other => return Err(format!("There's no screen action called {other}.")),
    })
}

/// A command's result, for the bot: its exit, then its output and errors, each cut from the end.
fn shell_report(ran: &Ran, seconds: u64) -> String {
    let out = tail(&String::from_utf8_lossy(&ran.out), MOST_OUTPUT);
    let err = tail(&ran.err, MOST_OUTPUT / 3);
    let exit = match ran.code {
        Some(124) | Some(137) => format!("stopped after {seconds} seconds"),
        Some(code) => format!("exit {code}"),
        None => "stopped".into(),
    };
    let mut report = exit;
    if !out.trim().is_empty() {
        report.push_str("\n--- output ---\n");
        report.push_str(out.trim_end());
    }
    if !err.trim().is_empty() {
        report.push_str("\n--- errors ---\n");
        report.push_str(err.trim_end());
    }
    report
}

/// The last `most` bytes of a text (on a character edge), saying so when it was cut.
pub fn tail(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let mut start = text.len() - most;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("… ({} characters before this were cut)\n{}", start, &text[start..])
}

// ---- the routes ----------------------------------------------------------------------------

async fn shown(app: &App, bot_id: &str, entry: &Entry) -> Value {
    let live = app.computers.with_box(bot_id, |live| live.clone());
    let state = match live.busy {
        Some(busy) => busy,
        None if is_on(app, bot_id).await => "on",
        None => "off",
    };
    json!({ "botId": bot_id, "kind": entry.kind, "since": entry.since, "state": state, "problem": live.problem, "watching": live.viewers, "held": live.held, "helpReason": live.help, "network": entry.mode(), "sites": entry.sites })
}

/// Where a bot's screen is watched: Catbot's own view for a container, Boat's for Boat.
async fn view(app: &Arc<App>, bot_id: &str, use_it: bool) -> Result<String, String> {
    let e = entry(app, bot_id).ok_or("this bot has no computer")?;
    if !is_on(app, bot_id).await {
        return Err("the computer is off".into());
    }
    app.computers.with_box(bot_id, |live| live.last_used = Some(Instant::now()));
    if e.boat() {
        return super::boat::desktop_url(app, &e.sandbox, use_it).await;
    }
    let only = if use_it { 0 } else { 1 };
    Ok(format!("/computer/view/vnc.html?autoconnect=1&reconnect=1&resize=scale&show_dot=1&view_only={only}&path=computer/{bot_id}/websockify"))
}

/// `/api/computers`: `GET` all; `PUT /boat {key}` connects Boat (`null` disconnects);
/// `PUT /secrets {token?, bots?}` connects 1Password and says which bots may use it;
/// `PUT /:bot {on, kind?}` gives a bot a computer (here or at Boat), moves it, or takes it away;
/// `POST /:bot/start|stop|reset|watching`; `GET /:bot/view/watch|use` the live view's address.
pub async fn route(app: &Arc<App>, method: &Method, rest: &[&str], body: Option<Value>) -> Answer {
    let body = body.unwrap_or_default();
    match (method, rest) {
        (&Method::GET, []) => {
            let words = engine();
            let ready = words.is_some() && image_ready(app).await;
            let (building, problem) = app.computers.with(|inner| (inner.building, inner.image_problem.clone()));
            let image = if ready {
                "ready"
            } else if building {
                "building"
            } else if problem.is_some() {
                "failed"
            } else {
                "missing"
            };
            let mut bots = Vec::new();
            for (bot_id, entry) in entries(app) {
                bots.push(shown(app, &bot_id, &entry).await);
            }
            let boat = super::boat::shown(app);
            let secrets = super::secrets::shown(app);
            let uses = super::secrets::uses(app);
            Ok((StatusCode::OK, json!({ "engine": words.as_deref().map(engine_name), "image": image, "imageProblem": problem, "idleMinutes": idle_minutes(), "boat": boat, "secrets": secrets, "secretUses": uses, "bots": bots })))
        }
        (&Method::PUT, ["boat"]) => {
            super::boat::connect(app, body["key"].as_str()).await.map_err(bad)?;
            changed(app);
            Ok((StatusCode::OK, json!({ "boat": super::boat::shown(app) })))
        }
        (&Method::PUT, ["secrets"]) => {
            let secrets = super::secrets::change(app, &body).await.map_err(bad)?;
            Ok((StatusCode::OK, json!({ "secrets": secrets })))
        }
        (&Method::PUT, [bot_id]) => {
            if app.with_store(|store| store.bot_by_id(bot_id)).flatten().is_none() {
                return Err((StatusCode::NOT_FOUND, "no such bot".into()));
            }
            let had = entry(app, bot_id);
            // Its way to the internet (stage 36.4): kept now, used when it next starts.
            if body.get("network").is_some() || body.get("sites").is_some() {
                let Some(mut e) = had.clone() else { return Err(bad("this bot has no computer")) };
                if let Some(mode) = body["network"].as_str() {
                    if !matches!(mode, "open" | "listed" | "offline") {
                        return Err(bad("a computer's internet is open, listed sites only, or offline"));
                    }
                    if mode != "open" && e.boat() {
                        return Err(bad("a computer at Boat is always open"));
                    }
                    e.network = mode.to_string();
                }
                if let Some(list) = body["sites"].as_array() {
                    let mut sites: Vec<String> = Vec::new();
                    for one in list.iter().filter_map(Value::as_str) {
                        let one = site(one).map_err(bad)?;
                        if !sites.contains(&one) {
                            sites.push(one);
                        }
                    }
                    e.sites = sites;
                }
                let mut all = entries(app);
                all.insert(bot_id.to_string(), e.clone());
                keep(app, &all);
                let reach = match e.mode() {
                    "listed" => format!("listed sites only ({})", if e.sites.is_empty() { "none yet".to_string() } else { e.sites.join(", ") }),
                    "offline" => "offline".to_string(),
                    _ => "open".to_string(),
                };
                super::audit::note_by(app, bot_id, "", "network", &format!("Its computer's internet set to {reach}"), json!({ "network": e.mode(), "sites": e.sites }), json!({ "kind": "you" }));
                // On now and made another way: made again at once, its files kept.
                let made_as = if e.made_as.is_empty() { "open" } else { e.made_as.as_str() };
                if !e.boat() && made_as != e.way() && running(&container(bot_id)).await == Some(true) {
                    let (app2, bot) = (app.clone(), bot_id.to_string());
                    tokio::spawn(async move {
                        let _ = stop(&app2, &bot).await;
                        let _ = start(&app2, &bot).await;
                    });
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                return Ok((StatusCode::OK, json!({ "computer": shown(app, bot_id, &e).await })));
            }
            if body["on"] == true {
                let kind = match body["kind"].as_str() {
                    Some(kind @ ("container" | "boat")) => kind.to_string(),
                    Some(_) => return Err(bad("a computer is a container here or at Boat")),
                    None => had.as_ref().map(|e| e.kind.clone()).unwrap_or_else(|| if engine().is_none() && super::boat::key(app).is_some() { "boat".into() } else { "container".into() }),
                };
                if kind == "boat" && super::boat::key(app).is_none() {
                    return Err(bad("connect Boat first"));
                }
                if kind == "container" && engine().is_none() {
                    return Err(bad("there's no Podman or Docker on this computer"));
                }
                // Moved: the old computer goes, and the new one starts fresh.
                if had.as_ref().is_some_and(|e| e.kind != kind) {
                    throw_away(app, bot_id).await.map_err(bad)?;
                    app.computers.with(|inner| inner.boxes.remove(*bot_id));
                }
                let mut all = entries(app);
                let e = all.entry(bot_id.to_string()).or_insert_with(|| Entry { since: chrono::Utc::now().to_rfc3339(), ..Entry::default() });
                if e.kind != kind {
                    e.kind = kind;
                    e.sandbox.clear();
                }
                keep(app, &all);
            } else if had.is_some() {
                // Taken away: the computer and everything on it go.
                throw_away(app, bot_id).await.map_err(bad)?;
                let mut all = entries(app);
                all.remove(*bot_id);
                app.computers.with(|inner| inner.boxes.remove(*bot_id));
                keep(app, &all);
            }
            let shown = match entry(app, bot_id) {
                Some(e) => shown(app, bot_id, &e).await,
                None => Value::Null,
            };
            Ok((StatusCode::OK, json!({ "computer": shown })))
        }
        (&Method::GET, [bot_id, "view", how]) => {
            let url = view(app, bot_id, *how == "use").await.map_err(bad)?;
            Ok((StatusCode::OK, json!({ "url": url })))
        }
        // The person takes the computer, or hands it back (stage 36.3).
        (&Method::POST, [bot_id, action @ ("take" | "hand-back")]) => {
            let e = entry(app, bot_id).ok_or_else(|| bad("this bot has no computer"))?;
            set_held(app, bot_id, *action == "take", None);
            Ok((StatusCode::OK, json!({ "computer": shown(app, bot_id, &e).await })))
        }
        (&Method::POST, [bot_id, action]) => {
            let e = entry(app, bot_id).ok_or_else(|| bad("this bot has no computer"))?;
            if !e.boat() && engine().is_none() {
                return Err(bad("there's no Podman or Docker on this computer"));
            }
            match *action {
                // Starting can take minutes the first time: it goes on, and the list follows it.
                "start" => {
                    let (app2, bot) = (app.clone(), bot_id.to_string());
                    tokio::spawn(async move {
                        let _ = start(&app2, &bot).await;
                    });
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                "stop" => stop(app, bot_id).await.map_err(bad)?,
                "reset" => reset(app, bot_id).await.map_err(bad)?,
                // The person is watching (Boat's view can't be counted): not idle.
                "watching" => app.computers.with_box(bot_id, |live| live.last_used = Some(Instant::now())),
                _ => return Err((StatusCode::NOT_FOUND, "no such computer route".into())),
            }
            let e = entry(app, bot_id).unwrap_or(e);
            Ok((StatusCode::OK, json!({ "computer": shown(app, bot_id, &e).await })))
        }
        _ => Err((StatusCode::NOT_FOUND, "no such computer route".into())),
    }
}

/// `GET /computer/view/<file>`: the live view's own files, as copied out of the image.
pub async fn serve_view(app: &App, rest: &[&str]) -> Response {
    let not_found = || Response::builder().status(StatusCode::NOT_FOUND).body(Body::from("not here")).expect("response");
    let Some(dir) = view_dir(app).and_then(|d| d.canonicalize().ok()) else { return not_found() };
    let rel = if rest.is_empty() || rest == [""] { "vnc.html".to_string() } else { rest.join("/") };
    let rel_path = Path::new(&rel);
    if rel_path.components().any(|c| !matches!(c, Component::Normal(_))) || rel.split('/').any(|p| p.is_empty() || p.starts_with('.')) {
        return not_found();
    }
    let Ok(path) = dir.join(rel_path).canonicalize() else { return not_found() };
    if !path.starts_with(&dir) || !path.is_file() {
        return not_found();
    }
    let Ok(bytes) = tokio::fs::read(&path).await else { return not_found() };
    let kind = super::pages::content_type(&path).unwrap_or("application/octet-stream");
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    response
}

/// Whether a request comes from Catbot's own page (or from no page at all): a website open
/// elsewhere in the person's browser mustn't reach a bot's screen.
pub fn same_origin(req: &Request) -> bool {
    let Some(origin) = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()) else { return true };
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
    origin.split_once("://").is_some_and(|(_, rest)| !host.is_empty() && rest.trim_end_matches('/') == host)
}

/// `/computer/<bot>/websockify`: the screen's websocket, carried to the bot's box.
pub async fn view_socket(app: &Arc<App>, bot_id: &str, mut req: Request) -> Response {
    use http_body_util::Empty;
    use hyper_util::rt::TokioIo;

    let answer = |status: StatusCode, text: &str| Response::builder().status(status).body(Body::from(text.to_string())).expect("response");
    if !same_origin(&req) {
        return answer(StatusCode::FORBIDDEN, "not from Catbot's page");
    }
    if !has(app, bot_id) {
        return answer(StatusCode::NOT_FOUND, "this bot has no computer");
    }
    let port = match app.computers.with_box(bot_id, |live| live.port) {
        Some(port) => port,
        None => match running(&container(bot_id)).await {
            // On from before Catbot started: find its port.
            Some(true) => match must(&["port", &container(bot_id), "6080/tcp"], Duration::from_secs(20)).await.ok().as_deref().and_then(parse_port) {
                Some(port) => {
                    app.computers.with_box(bot_id, |live| live.port = Some(port));
                    port
                }
                None => return answer(StatusCode::SERVICE_UNAVAILABLE, "its screen has no port"),
            },
            _ => return answer(StatusCode::SERVICE_UNAVAILABLE, "the computer is off"),
        },
    };
    let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else { return answer(StatusCode::BAD_GATEWAY, "its screen didn't answer") };
    let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake::<_, Empty<bytes::Bytes>>(TokioIo::new(stream)).await else {
        return answer(StatusCode::BAD_GATEWAY, "its screen didn't answer");
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    let mut upstream = hyper::Request::builder().method(hyper::Method::GET).uri("/websockify").header(header::HOST, format!("127.0.0.1:{port}"));
    for name in [header::UPGRADE, header::CONNECTION, header::SEC_WEBSOCKET_KEY, header::SEC_WEBSOCKET_VERSION, header::SEC_WEBSOCKET_PROTOCOL] {
        if let Some(value) = req.headers().get(&name) {
            upstream = upstream.header(name, value);
        }
    }
    let Ok(upstream) = upstream.body(Empty::new()) else { return answer(StatusCode::BAD_REQUEST, "bad request") };
    let Ok(mut reply) = sender.send_request(upstream).await else { return answer(StatusCode::BAD_GATEWAY, "its screen didn't answer") };
    if reply.status() != StatusCode::SWITCHING_PROTOCOLS {
        return answer(StatusCode::BAD_GATEWAY, "its screen turned the view away");
    }
    let mut response = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
    for name in [header::UPGRADE, header::CONNECTION, header::SEC_WEBSOCKET_ACCEPT, header::SEC_WEBSOCKET_PROTOCOL] {
        if let Some(value) = reply.headers().get(&name) {
            response = response.header(name, value);
        }
    }
    let theirs = hyper::upgrade::on(&mut reply);
    let ours = hyper::upgrade::on(&mut req);
    let (app, bot_id) = (app.clone(), bot_id.to_string());
    tokio::spawn(async move {
        let (Ok(ours), Ok(theirs)) = tokio::join!(ours, theirs) else { return };
        app.computers.with_box(&bot_id, |live| live.viewers += 1);
        changed(&app);
        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(ours), &mut TokioIo::new(theirs)).await;
        app.computers.with_box(&bot_id, |live| {
            live.viewers = live.viewers.saturating_sub(1);
            live.last_used = Some(Instant::now());
        });
        changed(&app);
    });
    response.body(Body::empty()).unwrap_or_else(|_| answer(StatusCode::BAD_GATEWAY, "bad reply"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_c(name: &str, args: &Value) -> Result<Work, String> {
        plan(name, args, (WIDTH, HEIGHT), 1800)
    }

    #[test]
    fn names_and_ports() {
        assert_eq!(container("0b1A-x/../y"), "catbot-computer-0b1a-xy");
        assert_eq!(parse_port("127.0.0.1:32768\n"), Some(32768));
        assert_eq!(parse_port("0.0.0.0:41000\n[::]:41000"), Some(41000));
        assert_eq!(parse_port(""), None);
        assert_eq!(engine_name(&["/usr/bin/podman".into()]), "Podman");
        assert_eq!(engine_name(&["sudo".into(), "docker".into()]), "Docker");
    }

    #[test]
    fn screen_actions() {
        let click = plan_c("computer_screen", &json!({ "action": "click", "x": 10, "y": 20 })).unwrap();
        assert_eq!(click, Work::Screen { args: ["mousemove", "--sync", "10", "20", "click", "1"].map(String::from).to_vec(), said: "Clicked at (10, 20).".into() });
        assert!(plan_c("computer_screen", &json!({ "action": "click", "x": 1280, "y": 20 })).unwrap_err().contains("off the screen"));
        assert!(plan_c("computer_screen", &json!({ "action": "click" })).unwrap_err().contains("Say where"));
        let Work::Screen { args, .. } = plan_c("computer_screen", &json!({ "action": "type", "text": "-rf --hi" })).unwrap() else { panic!() };
        assert_eq!(args, ["type", "--delay", "12", "--", "-rf --hi"]);
        let Work::Screen { args, .. } = plan_c("computer_screen", &json!({ "action": "key", "keys": "ctrl+l Return" })).unwrap() else { panic!() };
        assert_eq!(args, ["key", "--delay", "60", "--", "ctrl+l", "Return"]);
        assert!(plan_c("computer_screen", &json!({ "action": "key", "keys": "ctrl+l;rm" })).is_err());
        let Work::Screen { args, .. } = plan_c("computer_screen", &json!({ "action": "scroll", "x": 5, "y": 5, "direction": "up", "amount": 99 })).unwrap() else { panic!() };
        assert_eq!(args[4..], ["click", "--repeat", "30", "--delay", "40", "4"].map(String::from));
        assert_eq!(plan_c("computer_screen", &json!({ "action": "screenshot" })).unwrap(), Work::Screenshot);
        assert!(plan_c("computer_screen", &json!({ "action": "dance" })).is_err());
    }

    #[test]
    fn commands_and_addresses() {
        assert_eq!(plan_c("computer_run", &json!({ "command": " ls ", "timeout_seconds": 99999 })).unwrap(), Work::Shell { command: "ls".into(), seconds: 1800, secrets: Vec::new() });
        assert!(plan_c("computer_run", &json!({})).is_err());
        assert_eq!(plan_c("computer_open", &json!({ "url": "https://example.com" })).unwrap(), Work::Open("https://example.com".into()));
        assert!(plan_c("computer_open", &json!({ "url": "file:///etc/passwd" })).is_err());
        assert!(plan_c("computer_open", &json!({ "url": "https://a b" })).is_err());
    }

    #[test]
    fn cut_from_the_end() {
        assert_eq!(tail("short", 10), "short");
        let cut = tail("ééééé", 4);
        assert!(cut.ends_with("éé"), "{cut}");
        let ran = Ran { code: Some(124), out: b"partial".to_vec(), err: String::new() };
        assert_eq!(shell_report(&ran, 5), "stopped after 5 seconds\n--- output ---\npartial");
        let ran = Ran { code: Some(2), out: Vec::new(), err: "ls: nope\n".into() };
        assert_eq!(shell_report(&ran, 5), "exit 2\n--- errors ---\nls: nope");
    }

    #[test]
    fn only_catbots_own_page() {
        let req = |origin: Option<&str>| {
            let mut r = Request::builder().uri("/computer/x/websockify").header(header::HOST, "127.0.0.1:8788");
            if let Some(o) = origin {
                r = r.header(header::ORIGIN, o);
            }
            r.body(Body::empty()).unwrap()
        };
        assert!(same_origin(&req(None)));
        assert!(same_origin(&req(Some("http://127.0.0.1:8788"))));
        assert!(!same_origin(&req(Some("https://evil.example"))));
        assert!(!same_origin(&req(Some("http://127.0.0.1:8788.evil.example"))));
    }
}
