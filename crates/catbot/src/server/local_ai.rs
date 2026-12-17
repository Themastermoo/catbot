//! AI on this computer (stage 24): finding Ollama and LM Studio, adding them in one click,
//! starting Ollama, and getting and removing its models.
//!
//! Moo's choices (2026-11-25): when one is found running, Catbot offers it ("Use it") and
//! changes nothing until he clicks; installed but stopped, Catbot starts it, and not installed it
//! links to the download with the command to paste (installing needs his password); Catbot gets
//! and removes Ollama's models, from a short list sized to his graphics card or any name; a
//! thinking model's thinking is a per-bot Off/On (`engines::effort_levels`).
//!
//! - `GET  /api/local-ai`: both, with what's found, the models, sizes, the suggestions and how
//!   far a download has got.
//! - `POST /api/local-ai/:id/use`: adds it to the AIs bots can choose.
//! - `POST /api/local-ai/:id/start`: starts it (Ollama's service or `ollama serve`; LM Studio's
//!   `lms server start`).
//! - `POST /api/local-ai/ollama/pull {model}`, `DELETE /api/local-ai/ollama/pull?model=`:
//!   gets a model (with `local-ai` frames for progress), or stops getting it.
//! - `POST /api/local-ai/ollama/remove {model}`: removes one.
//! - `POST /api/local-ai/ollama/room {size}`: how many tokens of chat each model holds; `null`
//!   is Auto.
//! - `POST /api/local-ai/ollama/cards {cards}`: which graphics cards Ollama runs on; `null` lets
//!   Ollama choose (stage 37.14, `ollama_cards.rs`).
//! - `POST /api/local-ai/patience {quiet, tries}`: how many minutes a model may send nothing, and
//!   how many times in a row a failed step is tried again; `null` is no limit (stage 37.12).
//!
//! The rest of the time an engine on this computer is like any other (`engines.rs`).
//!
//! **Running until it's done (stage 37.12).** Moo (2026-12-14): "I'm not happy with how often qwen
//! stops in catbot, let's tighten it up so that qwen can run indefinitely." A model on this
//! computer has no limit on rounds of tool calls, is nudged as often as it stops mid-task, waits
//! as long as Settings says when it sends nothing (a slider, no limit by default), and a step
//! that fails is tried again as often as Settings says (a number, until Stop by default).
//!
//! **Room for a longer chat (stage 37.1).** On a graphics card under 24 GB, Ollama gives a model
//! only 4096 tokens unless asked, and the OpenAI-style address Catbot talks to can't ask. A
//! bot's instructions and tools can fill most of that, and Ollama quietly drops the start of what
//! doesn't fit, so a model loses its task. So an Ollama bot's turn goes to Catbot's own copy of
//! its model (`catbot/<model>`, sharing the model's files), made with more room. Moo's choices
//! (2026-12-10): a copy, so other programs and Ollama's own settings are untouched and no
//! password is needed; and Auto, the most that fits on the graphics card beside the model, with
//! a choice of size in Settings.
//!
//! **AMD cards and the check (stage 37.2).** Auto sizes for the biggest card, NVIDIA or AMD. Ollama
//! picks the card and can't be asked which, so before each Auto turn Catbot asks `/api/ps` whether
//! the copy is loaded partly outside the card; if so, Auto steps below that size. Moo's choice
//! (2026-12-10): the biggest card, then check.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{Answer, App, bad, fail};
use crate::engines;

const ADDED: &str = "local_ai_added";

/// Models suggested for Ollama (as of November 2026): the name to get, what it's like, and about
/// how much memory it needs to run quickly, in GB.
pub const SUGGESTED: [(&str, &str, f64); 6] = [
    ("qwen3.5:4b", "Small and quick; thinks before answering", 4.0),
    ("llama3.1:8b", "A well-known all-rounder", 6.0),
    ("deepseek-r1:8b", "Reasons step by step", 6.0),
    ("qwen3.5:9b", "The strongest that fits an 8 GB graphics card; thinks", 7.0),
    ("gemma4:12b", "Bigger and better at writing; tight on 8 GB", 9.0),
    ("gpt-oss:20b", "OpenAI's open model; thinking levels", 14.0),
];

fn engine(id: &str) -> Result<&'static engines::Engine, (StatusCode, String)> {
    engines::find(id).filter(|e| e.kind == engines::Kind::Api && !e.needs_key).ok_or_else(|| (StatusCode::NOT_FOUND, format!("{id} isn't an AI on this computer")))
}

/// Where it answers, without `/v1` (Ollama's own routes are beside the OpenAI ones).
fn base(app: &App, id: &str) -> String {
    let saved = app.with_store(|store| store.engine_key(id)).flatten();
    let url = engines::find(id).and_then(|e| engines::access(e, saved.as_ref())).map(|a| a.url).unwrap_or_default();
    url.trim_end_matches('/').trim_end_matches("/v1").to_string()
}

/// Whether it's offered to bots: the person added it, or a bot already uses it.
pub fn is_added(app: &App, id: &str) -> bool {
    let added = app.with_store(|store| store.setting(ADDED)).flatten();
    added.as_ref().and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|v| v == id))
        || app.with_store(|store| store.uses_engine(id)).unwrap_or_default()
}

fn add(app: &App, id: &str) -> Result<(), (StatusCode, String)> {
    app.try_store(|store| {
        let mut added = store.setting(ADDED)?.and_then(|v| v.as_array().cloned()).unwrap_or_default();
        if !added.iter().any(|v| v == id) {
            added.push(json!(id));
            store.set_setting(ADDED, &json!(added))?;
        }
        Ok(())
    }).map_err(fail)
}

/// The program, if it's on this computer (`CATBOT_OLLAMA_PROGRAM` stands in for it in tests).
pub(super) fn program(id: &str) -> Option<std::path::PathBuf> {
    if id == "ollama"
        && let Some(given) = std::env::var_os("CATBOT_OLLAMA_PROGRAM")
    {
        return Some(given.into());
    }
    let (name, also): (&str, Vec<std::path::PathBuf>) = match id {
        "ollama" => (
            "ollama",
            std::env::var_os("LOCALAPPDATA").map(|l| vec![std::path::PathBuf::from(l).join("Programs/Ollama/ollama.exe")]).unwrap_or_default(),
        ),
        _ => ("lms", vec![crate::store::user_home().join(".lmstudio/bin").join(if cfg!(windows) { "lms.exe" } else { "lms" })]),
    };
    engines::find_program(name).or_else(|| also.into_iter().find(|p| p.is_file()))
}

/// Cached `(model_name, digest) -> (thinks, facts)` so discovery doesn't hammer `/api/show` on
/// every refresh.
static THINK_CACHE: OnceLock<Mutex<Looked>> = OnceLock::new();
/// What `/api/show` said of each `(model, digest)`.
type Looked = HashMap<(String, String), (bool, Facts)>;

fn think_cache() -> &'static Mutex<Looked> {
    THINK_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What one says about itself: running (and its version), and its models.
async fn look(app: &App, id: &str) -> Value {
    let base = base(app, id);
    let http = crate::http::client();
    let quick = Duration::from_secs(3);
    if id == "ollama" {
        let Ok(answer) = http.get(format!("{base}/api/version")).timeout(quick).send().await else {
            return json!({ "running": false });
        };
        let version: Value = answer.json().await.unwrap_or(Value::Null);
        let tags: Value = match http.get(format!("{base}/api/tags")).timeout(quick).send().await {
            Ok(answer) => answer.json().await.unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        // Catbot's own copies (stage 37.1) aren't shown: each is its model, with more room.
        let raw_models: Vec<Value> = tags["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| !m["name"].as_str().unwrap_or_default().starts_with(engines::ROOMY))
            .cloned()
            .collect();
        // Probe uncached models concurrently; reuse cached capability when `(name, digest)` matches.
        let lookups = raw_models.iter().map(|m| {
            let base = base.clone();
            let name = m["name"].as_str().unwrap_or_default().to_string();
            let digest = m["digest"].as_str().unwrap_or_default().to_string();
            async move {
                if !digest.is_empty()
                    && let Some(&(thinks, facts)) = think_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&(name.clone(), digest.clone()))
                {
                    return (name, thinks, facts);
                }
                let shown: Value = match http.post(format!("{base}/api/show")).timeout(quick).json(&json!({ "model": name })).send().await {
                    Ok(answer) => answer.json().await.unwrap_or(Value::Null),
                    Err(_) => Value::Null,
                };
                let thinks = shown["capabilities"].as_array().is_some_and(|c| c.iter().any(|x| x == "thinking"));
                let facts = facts(&shown);
                if !digest.is_empty() && !shown.is_null() {
                    let mut cache = think_cache().lock().unwrap_or_else(|e| e.into_inner());
                    if cache.len() > 256 {
                        cache.clear();
                    }
                    cache.insert((name.clone(), digest), (thinks, facts));
                }
                (name, thinks, facts)
            }
        });
        let found: Vec<(String, bool, Facts)> = futures_util::future::join_all(lookups).await;
        let models: Vec<Value> = raw_models
            .iter()
            .zip(found.iter())
            .map(|(m, (name, thinks, facts))| {
                json!({
                    "name": name,
                    "size": m["size"],
                    "parameters": m["details"]["parameter_size"],
                    "quantization": m["details"]["quantization_level"],
                    "family": m["details"]["family"],
                    "thinks": thinks,
                    "most": facts.most,
                    "perToken": facts.per_token,
                })
            })
            .collect();
        engines::note_thinkers(found.into_iter().map(|(name, thinks, _)| (name, thinks)).collect::<Vec<_>>());
        json!({ "running": true, "version": version["version"], "models": models })
    } else {
        let Ok(answer) = http.get(format!("{base}/v1/models")).timeout(quick).send().await else {
            return json!({ "running": false });
        };
        let listed: Value = answer.json().await.unwrap_or(Value::Null);
        let models: Vec<Value> = listed["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).map(|id| json!({ "name": id })).collect();
        json!({ "running": true, "models": models })
    }
}

/// Static hardware memory cached once per process so discovery doesn't spawn `nvidia-smi` repeatedly.
static HARDWARE_MEM: OnceLock<(Option<f64>, Option<f64>)> = OnceLock::new();

async fn cached_memory() -> (Option<f64>, Option<f64>) {
    if let Some(&mem) = HARDWARE_MEM.get() {
        return mem;
    }
    let mem = tokio::task::spawn_blocking(memory).await.unwrap_or((None, None));
    *HARDWARE_MEM.get_or_init(|| mem)
}

/// The biggest graphics card's memory and the computer's, in GB, where they can be told: NVIDIA
/// cards from `nvidia-smi`, AMD cards on Linux from the kernel (stage 37.2).
fn memory() -> (Option<f64>, Option<f64>) {
    let mut command = std::process::Command::new("nvidia-smi");
    command.args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"]).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let gpu = command
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.trim().parse::<f64>().ok()).reduce(f64::max))
        .map(|mib| (mib / 1024.0 * 10.0).round() / 10.0);
    let gpu = gpu.into_iter().chain(amd_cards(std::path::Path::new("/sys/class/drm"))).reduce(f64::max);
    let ram = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| info.lines().find(|l| l.starts_with("MemTotal:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|kb| kb.parse::<f64>().ok()))
        .map(|kb| (kb / 1_048_576.0).round());
    (gpu, ram)
}

/// The memory of each AMD card, in GB, from the Linux kernel's `<drm>/card*/device`: vendor
/// `0x1002` and `mem_info_vram_total` in bytes. None elsewhere.
fn amd_cards(drm: &std::path::Path) -> Vec<f64> {
    let Ok(entries) = std::fs::read_dir(drm) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .filter_map(|e| {
            let device = e.path().join("device");
            let vendor = std::fs::read_to_string(device.join("vendor")).ok()?;
            if vendor.trim() != "0x1002" {
                return None;
            }
            let bytes: f64 = std::fs::read_to_string(device.join("mem_info_vram_total")).ok()?.trim().parse().ok()?;
            Some((bytes / 1024f64.powi(3) * 10.0).round() / 10.0)
        })
        .collect()
}

/// How well a model that needs `need` GB runs here.
pub fn fit(need: f64, gpu: Option<f64>, ram: Option<f64>) -> &'static str {
    match (gpu, ram) {
        (Some(g), _) if need <= g => "fits",
        (Some(g), Some(r)) if need <= g + r / 2.0 => "partly",
        (None, Some(r)) if need <= r / 2.0 => "slow",
        (None, None) | (Some(_), None) => "unknown",
        _ => "too big",
    }
}

// ---- Getting models ----------------------------------------------------------------------------

/// Downloads under way: model → (bytes done, bytes in all, what Ollama says, the problem).
type Pull = (u64, u64, String, Option<String>);
static PULLS: Mutex<Option<HashMap<String, Pull>>> = Mutex::new(None);
/// A download's task: the token it was started with, and the task itself.
type PullTask = (u64, tokio::task::JoinHandle<()>);
static TASKS: Mutex<Option<HashMap<String, PullTask>>> = Mutex::new(None);
static PULL_SEQ: AtomicU64 = AtomicU64::new(1);

fn pulls() -> HashMap<String, Pull> {
    PULLS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

fn set_pull(model: &str, pull: Option<Pull>) {
    let mut all = PULLS.lock().unwrap_or_else(|e| e.into_inner());
    let map = all.get_or_insert_with(HashMap::new);
    match pull {
        Some(p) => {
            map.insert(model.to_string(), p);
        }
        None => {
            map.remove(model);
        }
    }
}

/// A model's name as Ollama takes it: letters, digits and `. _ - : /`.
fn check_model(name: &str) -> Result<String, (StatusCode, String)> {
    let name = name.trim();
    if name.is_empty() || name.len() > 120 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/".contains(c)) {
        return Err(bad("a model's name is like qwen3.5:9b"));
    }
    Ok(name.to_string())
}

fn pull(app: &Arc<App>, model: String) -> Answer {
    {
        let mut all = PULLS.lock().unwrap_or_else(|e| e.into_inner());
        let map = all.get_or_insert_with(HashMap::new);
        if map.get(&model).is_some_and(|p| p.3.is_none()) {
            return Ok((StatusCode::ACCEPTED, json!({ "already": true })));
        }
        map.insert(model.clone(), (0, 0, "starting".into(), None));
    }
    app.hub.send(json!({ "kind": "local-ai" }));
    let token = PULL_SEQ.fetch_add(1, Ordering::Relaxed);
    let (app2, name) = (app.clone(), model.clone());
    let task = tokio::spawn(async move {
        let app = app2;
        let result = pull_stream(&app, &name).await;
        match result {
            Ok(()) => {
                set_pull(&name, None);
                // What it can do (thinking) is read with the list.
                let _ = look(&app, "ollama").await;
            }
            Err(why) => set_pull(&name, Some((0, 0, String::new(), Some(why)))),
        }
        {
            let mut tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
            let map = tasks.get_or_insert_with(HashMap::new);
            if map.get(&name).is_some_and(|(t, _)| *t == token) {
                map.remove(&name);
            }
        }
        app.hub.send(json!({ "kind": "local-ai" }));
        app.hub.send(json!({ "kind": "engines" }));
    });
    if let Some((_, prev)) = TASKS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(model, (token, task)) {
        prev.abort();
    }
    Ok((StatusCode::ACCEPTED, json!({ "ok": true })))
}

async fn pull_stream(app: &App, model: &str) -> Result<(), String> {
    use futures_util::StreamExt;
    let answer = crate::http::stream_client()
        .post(format!("{}/api/pull", base(app, "ollama")))
        .json(&json!({ "model": model, "stream": true }))
        .send()
        .await
        .map_err(|_| "Ollama isn't answering; start it first".to_string())?;
    if !answer.status().is_success() {
        let said: Value = answer.json().await.unwrap_or(Value::Null);
        return Err(said["error"].as_str().unwrap_or("Ollama said no").to_string());
    }
    let mut body = answer.bytes_stream();
    let mut lines = crate::stream_lines::StreamLines::default();
    let mut last_said = std::time::Instant::now() - Duration::from_secs(1);
    let mut finished = false;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| format!("the download broke off: {e}"))?;
        for line in lines.push(&chunk) {
            let Ok(event) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(error) = event["error"].as_str() {
                return Err(if error.contains("file does not exist") { format!("Ollama has no model called {model}") } else { error.to_string() });
            }
            let status = event["status"].as_str().unwrap_or_default().to_string();
            finished |= status == "success";
            let (done, total) = (event["completed"].as_u64().unwrap_or(0), event["total"].as_u64().unwrap_or(0));
            set_pull(model, Some((done, total, status.clone(), None)));
            if last_said.elapsed() > Duration::from_millis(500) {
                last_said = std::time::Instant::now();
                app.hub.send(json!({ "kind": "local-ai", "pulling": model, "done": done, "total": total, "status": status }));
            }
        }
    }
    if finished { Ok(()) } else { Err("the download stopped before it finished".into()) }
}

fn stop_pull(model: &str) {
    if let Some((_, task)) = TASKS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).remove(model) {
        task.abort();
    }
    set_pull(model, None);
}

// ---- Starting --------------------------------------------------------------------------------

/// Starts it, without waiting: Ollama's own service where it has one (Linux asks for the
/// person's password in its own window), else `ollama serve`; LM Studio's `lms server start`.
fn start(id: &str) -> Result<String, String> {
    let program = program(id).ok_or_else(|| format!("{} isn't installed on this computer", if id == "ollama" { "Ollama" } else { "LM Studio's lms" }))?;
    let mut command = if id == "ollama" {
        if cfg!(target_os = "linux") && std::path::Path::new("/etc/systemd/system/ollama.service").is_file() && std::env::var_os("CATBOT_OLLAMA_PROGRAM").is_none() {
            let mut c = std::process::Command::new("systemctl");
            c.args(["start", "ollama"]);
            c
        } else if cfg!(windows) && program.with_file_name("ollama app.exe").is_file() {
            std::process::Command::new(program.with_file_name("ollama app.exe"))
        } else {
            let mut c = std::process::Command::new(&program);
            c.arg("serve");
            c
        }
    } else {
        let mut c = std::process::Command::new(&program);
        c.args(["server", "start"]);
        c
    };
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No window, and not ended with Catbot.
        command.creation_flags(0x0800_0000 | 0x0000_0008);
    }
    command.spawn().map_err(|e| format!("couldn't start it: {e}"))?;
    Ok(program.display().to_string())
}

// ---- Room for a longer chat (stage 37.1) -------------------------------------------------------

/// The setting: how many tokens of chat each Ollama model holds, or Auto when it isn't set.
const ROOM: &str = "ollama_context";
/// The sizes that can be chosen, in tokens; Auto picks from them too.
pub const SIZES: [u64; 5] = [8192, 16384, 32768, 65536, 131072];
/// What Ollama gives a model when not asked, on a graphics card under 24 GB.
const OLLAMA_GIVES: u64 = 4096;

/// What a model says of itself that sizes its chat: the most tokens it was made for, and the
/// bytes its memory of the chat takes per token (at Ollama's usual 16 bits).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    pub most: Option<u64>,
    pub per_token: Option<u64>,
}

/// Reads them from what `/api/show` says (`model_info`, keyed by the model's architecture).
pub fn facts(shown: &Value) -> Facts {
    let info = &shown["model_info"];
    let arch = info["general.architecture"].as_str().unwrap_or_default();
    let n = |key: &str| info[format!("{arch}.{key}")].as_u64().filter(|n| *n > 0);
    let heads = n("attention.head_count");
    // Where a model lists heads per layer, the count of query heads stands in (more, not less).
    let kv_heads = n("attention.head_count_kv").or(heads);
    let width = n("embedding_length").zip(heads).map(|(e, h)| e / h);
    let (keys, values) = (n("attention.key_length").or(width), n("attention.value_length").or(width));
    let per_token = match (n("block_count"), kv_heads, keys, values) {
        (Some(layers), Some(kv), Some(k), Some(v)) => Some(layers * kv * (k + v) * 2),
        _ => None,
    };
    Facts { most: n("context_length"), per_token }
}

/// Auto: the most of `SIZES` whose memory fits on a graphics card of `gpu` GB beside a model of
/// `bytes` (with a tenth of the card and three quarters of a GB kept free), never less than the
/// smallest, and never more than the model was made for. With no card or facts to go by, 16384.
pub fn auto_room(bytes: u64, facts: Facts, gpu: Option<f64>) -> u64 {
    let pick = match (gpu, facts.per_token) {
        (Some(gpu), Some(per_token)) => {
            let gib = 1024f64.powi(3);
            let free = gpu * gib * 0.9 - bytes as f64 - 0.75 * gib;
            SIZES.iter().rev().find(|&&n| (n * per_token) as f64 <= free).copied().unwrap_or(SIZES[0])
        }
        _ => 16384,
    };
    facts.most.map_or(pick, |most| pick.min(most))
}

/// The size chosen in Settings, or `None` for Auto.
/// Where the patience setting is kept: `{quiet: minutes|null, tries: n|null}`.
const PATIENCE: &str = "local_patience";
/// The slider's stops, in minutes; past the last is no limit.
pub const QUIET_STEPS: [u64; 7] = [1, 2, 5, 10, 15, 30, 60];

/// How patient Catbot is with a model on this computer, as set; no limits by default.
pub fn patience(app: &App) -> crate::api::Patience {
    let set = app.with_store(|store| store.setting(PATIENCE)).flatten().unwrap_or(Value::Null);
    crate::api::Patience {
        quiet: set["quiet"].as_u64().filter(|m| *m > 0).map(|m| Duration::from_secs(m * 60)),
        tries: set["tries"].as_u64().filter(|n| *n > 0).map(|n| n.min(u32::MAX as u64) as u32),
    }
}

fn chosen_size(app: &App) -> Option<u64> {
    app.with_store(|store| store.setting(ROOM)).flatten().and_then(|v| v.as_u64())
}

// A bot's own size (stage 37.15, Moo's ask on 2026-12-17): `chat-memory:<bot id>` in the
// settings, one of `SIZES`; unset, the bot gets what Settings says. It counts for the bot's
// turns on Ollama (LM Studio sizes its own models).

/// Where a bot's own size is kept.
pub fn own_key(bot_id: &str) -> String {
    format!("chat-memory:{bot_id}")
}

/// The size set for this bot, if one is.
pub fn own_size(app: &App, bot_id: &str) -> Option<u64> {
    app.with_store(|store| store.setting(&own_key(bot_id))).flatten().and_then(|v| v.as_u64()).filter(|n| SIZES.contains(n))
}

/// Keeps a bot's own size (from a PATCH's `chatMemory`): one of `SIZES`, or null for what
/// Settings says.
pub fn set_own_size(app: &App, bot_id: &str, size: &Value) -> Result<(), String> {
    let size = match size {
        Value::Null => Value::Null,
        n if n.as_u64().is_some_and(|n| SIZES.contains(&n)) => n.clone(),
        _ => return Err("chatMemory is null (as in Settings) or one of 8192, 16384, 32768, 65536, 131072 tokens".to_string()),
    };
    app.try_store(|store| store.set_setting(&own_key(bot_id), &size)).map_err(|e| e.to_string())
}

/// The name of the copy a bot with its own size gets: the model's copy, and the size.
pub fn own_copy_name(model: &str, size: u64) -> String {
    format!("{}-{}k", copy_name(model), size / 1024)
}

/// The size a model gets: the one chosen (no more than it was made for), else Auto's.
pub fn size_for(chosen: Option<u64>, auto: u64, facts: Facts) -> u64 {
    match chosen {
        Some(n) => facts.most.map_or(n, |most| n.min(most)),
        None => auto,
    }
}

/// The name of Catbot's copy of a model: `catbot/` and the model's name with `:` and `/` as `-`.
pub fn copy_name(model: &str) -> String {
    format!("{}{}", engines::ROOMY, model.replace([':', '/'], "-"))
}

/// Copies already made since Catbot started: (Ollama's address, the copy, the model's digest,
/// size).
static MADE: Mutex<Vec<(String, String, String, u64)>> = Mutex::new(Vec::new());

/// Auto's check (stage 37.2): for each (Ollama's address, model), its digest and the smallest size
/// whose copy Ollama had to put partly in the computer's memory. Kept until Catbot restarts or the
/// model changes.
static SPILLED: Mutex<Vec<(String, String, String, u64)>> = Mutex::new(Vec::new());

/// The next size down from `size` in `SIZES`, or `size` where there's none smaller.
pub fn smaller(size: u64) -> u64 {
    SIZES.iter().rev().find(|&&n| n < size).copied().unwrap_or(size)
}

/// Auto's size once it has seen a size spill: below the smallest that did.
pub fn below_spill(auto: u64, spilled: Option<u64>) -> u64 {
    match spilled {
        Some(spilled) if auto >= spilled => smaller(spilled),
        _ => auto,
    }
}

fn spilled(base: &str, model: &str) -> Option<u64> {
    SPILLED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(b, m, _, _)| b == base && m == model).map(|s| s.3)
}

/// Asks Ollama (`/api/ps`) whether Catbot's copy of `model` is loaded and partly outside the
/// graphics card. If so, notes the size it was made with, so Auto steps below it.
async fn check_spill(http: &reqwest::Client, base: &str, model: &str, copy: &str, digest: &str) {
    let Ok(answer) = http.get(format!("{base}/api/ps")).timeout(Duration::from_secs(5)).send().await else { return };
    let Ok(loaded) = answer.json::<Value>().await else { return };
    let Some(found) = loaded["models"].as_array().into_iter().flatten().find(|m| {
        let name = m["name"].as_str().or(m["model"].as_str()).unwrap_or_default();
        name == copy || name.strip_suffix(":latest") == Some(copy)
    }) else {
        return;
    };
    let (Some(size), Some(on_card)) = (found["size"].as_u64(), found["size_vram"].as_u64()) else { return };
    if on_card >= size {
        return;
    }
    // The size it holds: as Ollama says, else as Catbot last made it.
    let made = MADE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(b, c, _, _)| b == base && c == copy).map(|k| k.3);
    let Some(holds) = found["context_length"].as_u64().or(made) else { return };
    let mut all = SPILLED.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(b, m, d, _)| !(b == base && m == model && d != digest));
    match all.iter_mut().find(|(b, m, _, _)| b == base && m == model) {
        Some(known) => known.3 = known.3.min(holds),
        None => all.push((base.to_string(), model.to_string(), digest.to_string(), holds)),
    }
    eprintln!("catbot: Ollama put part of {copy} ({holds} tokens) in the computer's memory; Auto steps down");
}

/// Where an Ollama turn goes: Catbot's own Ollama when cards were chosen (stage 37.14), and the
/// copy of the model to send it to with how many tokens it holds, making (or remaking) the copy
/// when the size or the model has changed since. No copy, and the model is sent as it is, where
/// Ollama can't say what it is, it isn't bigger than Ollama's own, or the copy can't be made. An
/// error only when chosen cards need Catbot's Ollama and it won't start. `own` is the size set
/// for the bot whose turn it is, if one is: it wins over the size in Settings, and gets a copy
/// of its own, so two bots on one model can hold different amounts.
pub async fn room(app: Arc<App>, model: String, own: Option<u64>) -> Result<crate::api::Roomy, String> {
    let system = base(&app, "ollama");
    let cards = super::ollama_cards::chosen(&app);
    let chat = match &cards {
        Some(cards) => super::ollama_cards::ensure(cards, &system).await?,
        None => system.clone(),
    };
    let url = cards.is_some().then(|| format!("{chat}/v1"));
    let copy = copy_for(&app, &system, &chat, &model, cards.as_deref(), own).await;
    Ok(crate::api::Roomy { copy, url })
}

/// The copy of the model with more room, and its size. Listing and making copies go to the
/// system's Ollama (`system`), which can write the models; the check for a spill goes to the
/// Ollama that runs the turn (`chat`).
async fn copy_for(app: &App, system: &str, chat: &str, model: &str, cards: Option<&[String]>, own: Option<u64>) -> Option<(String, u64)> {
    let http = crate::http::client();
    let quick = Duration::from_secs(5);
    let tags: Value = http.get(format!("{system}/api/tags")).timeout(quick).send().await.ok()?.json().await.ok()?;
    let listed = tags["models"].as_array()?.iter().find(|m| {
        let name = m["name"].as_str().unwrap_or_default();
        name == model || name.strip_suffix(":latest") == Some(model)
    })?;
    let digest = listed["digest"].as_str().unwrap_or_default().to_string();
    let answer = http.post(format!("{system}/api/show")).timeout(quick).json(&json!({ "model": model })).send().await.ok()?;
    if !answer.status().is_success() {
        return None;
    }
    let shown: Value = answer.json().await.ok()?;
    let facts = facts(&shown);
    // With cards chosen, Auto sizes for those cards together.
    let gpu = match cards {
        Some(cards) => Some(super::ollama_cards::chosen_gb(cards, super::ollama_cards::cards())),
        None => cached_memory().await.0,
    };
    let chosen = own.or_else(|| chosen_size(app));
    if chosen.is_none() {
        check_spill(http, chat, model, &copy_name(model), &digest).await;
    }
    let auto = below_spill(auto_room(listed["size"].as_u64().unwrap_or(0), facts, gpu), spilled(chat, model));
    let size = size_for(chosen, auto, facts);
    if size <= OLLAMA_GIVES {
        return None;
    }
    // A bot's own size has a copy to itself (named for the size); the rest share the model's.
    // (named for the size asked for, which the model may hold less than)
    let copy = match own {
        Some(asked) => own_copy_name(model, asked),
        None => copy_name(model),
    };
    let key = (chat.to_string(), copy.clone(), digest, size);
    if MADE.lock().unwrap_or_else(|e| e.into_inner()).contains(&key) {
        return Some((copy, size));
    }
    let body = json!({ "model": copy, "from": model, "parameters": { "num_ctx": size }, "stream": false });
    let made = http.post(format!("{system}/api/create")).timeout(Duration::from_secs(120)).json(&body).send().await.ok()?;
    if !made.status().is_success() {
        eprintln!("catbot: Ollama couldn't make {copy} from {model}; sending {model} as it is");
        return None;
    }
    let mut all = MADE.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(b, m, _, _)| !(b == &key.0 && m == &key.1));
    all.push(key);
    Some((copy, size))
}

// ---- Routes ------------------------------------------------------------------------------------

async fn shown(app: &App) -> Value {
    let ((gpu, ram), (ollama, lmstudio)) = tokio::join!(cached_memory(), async { tokio::join!(look(app, "ollama"), look(app, "lmstudio")) });
    let now = pulls();
    let one = |id: &str, mut seen: Value| {
        seen["id"] = json!(id);
        seen["installed"] = json!(program(id).is_some() || seen["running"] == true);
        seen["added"] = json!(is_added(app, id));
        seen["url"] = json!(base(app, id));
        seen
    };
    let mut ollama = one("ollama", ollama);
    let setting = chosen_size(app);
    let address = base(app, "ollama");
    if let Some(models) = ollama["models"].as_array_mut() {
        for m in models {
            let facts = Facts { most: m["most"].as_u64(), per_token: m["perToken"].as_u64() };
            let fits = auto_room(m["size"].as_u64().unwrap_or(0), facts, gpu);
            let auto = below_spill(fits, spilled(&address, m["name"].as_str().unwrap_or_default()));
            m["room"] = json!(size_for(setting, auto, facts));
            // Auto stepped down because Ollama spilled it into the computer's memory.
            m["roomCut"] = json!(setting.is_none() && auto < fits);
        }
    }
    let have: Vec<String> = ollama["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str().map(str::to_string)).collect();
    json!({
        "ollama": ollama,
        "lmstudio": one("lmstudio", lmstudio),
        "memory": { "gpu": gpu, "ram": ram },
        "room": { "size": setting, "sizes": SIZES },
        "cards": {
            "found": super::ollama_cards::cards().iter().map(super::ollama_cards::Card::shown).collect::<Vec<_>>(),
            "chosen": super::ollama_cards::chosen(app),
            "running": super::ollama_cards::running().await,
            "problem": super::ollama_cards::problem(),
        },
        "patience": {
            "quiet": patience(app).quiet.map(|q| q.as_secs() / 60),
            "tries": patience(app).tries,
            "quietSteps": QUIET_STEPS,
        },
        "suggested": SUGGESTED.iter().map(|(name, about, need)| json!({
            "name": name, "about": about, "needs": need, "fit": fit(*need, gpu, ram),
            "have": have.iter().any(|h| h == name),
        })).collect::<Vec<_>>(),
        "pulling": now.iter().map(|(model, (done, total, status, problem))| json!({ "model": model, "done": done, "total": total, "status": status, "problem": problem })).collect::<Vec<_>>(),
        "install": {
            "ollama": if cfg!(windows) { "https://ollama.com/download/windows" } else { "curl -fsSL https://ollama.com/install.sh | sh" },
            "ollamaPage": "https://ollama.com/download",
            "lmstudioPage": "https://lmstudio.ai/download",
        },
    })
}

pub async fn route(app: &Arc<App>, method: &axum::http::Method, rest: &[&str], query: Option<String>, body: Value, at_home: bool) -> Answer {
    use axum::http::Method;
    match (method, rest) {
        (&Method::GET, []) => Ok((StatusCode::OK, shown(app).await)),
        (_, [_, "start" | "use"] | ["ollama", "pull" | "remove" | "room" | "cards"] | ["patience"]) if !at_home => Err((StatusCode::FORBIDDEN, "AI on this computer is managed at home".into())),
        (&Method::POST, [id, "use"]) => {
            engine(id)?;
            add(app, id)?;
            app.hub.send(json!({ "kind": "engines" }));
            app.hub.send(json!({ "kind": "local-ai" }));
            Ok((StatusCode::OK, shown(app).await))
        }
        (&Method::POST, [id, "start"]) => {
            engine(id)?;
            let started = start(id).map_err(|why| (StatusCode::CONFLICT, why))?;
            // A moment for it to answer, so the page can say it's running (cheap ping only).
            let probe = format!("{}{}", base(app, id), if *id == "ollama" { "/api/version" } else { "/v1/models" });
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if crate::http::client().get(&probe).timeout(Duration::from_secs(2)).send().await.is_ok() {
                    break;
                }
            }
            app.hub.send(json!({ "kind": "local-ai" }));
            let mut answer = shown(app).await;
            answer["started"] = json!(started);
            Ok((StatusCode::OK, answer))
        }
        (&Method::POST, ["ollama", "pull"]) => pull(app, check_model(body["model"].as_str().unwrap_or_default())?),
        (&Method::DELETE, ["ollama", "pull"]) => {
            stop_pull(&check_model(query.as_deref().unwrap_or_default())?);
            app.hub.send(json!({ "kind": "local-ai" }));
            Ok((StatusCode::OK, json!({ "ok": true })))
        }
        (&Method::POST, ["ollama", "remove"]) => {
            let model = check_model(body["model"].as_str().unwrap_or_default())?;
            let answer = crate::http::client()
                .delete(format!("{}/api/delete", base(app, "ollama")))
                .timeout(Duration::from_secs(30))
                .json(&json!({ "model": model }))
                .send()
                .await
                .map_err(|_| (StatusCode::BAD_GATEWAY, "Ollama isn't answering".to_string()))?;
            if !answer.status().is_success() {
                let said: Value = answer.json().await.unwrap_or(Value::Null);
                return Err((StatusCode::BAD_GATEWAY, said["error"].as_str().unwrap_or("Ollama couldn't remove it").to_string()));
            }
            // Catbot's copies of it go too (the shared one, and any made for a bot's own size);
            // they only share the model's files.
            for copy in std::iter::once(copy_name(&model)).chain(SIZES.iter().map(|size| own_copy_name(&model, *size))) {
                let _ = crate::http::client().delete(format!("{}/api/delete", base(app, "ollama"))).timeout(Duration::from_secs(30)).json(&json!({ "model": copy })).send().await;
            }
            app.hub.send(json!({ "kind": "local-ai" }));
            app.hub.send(json!({ "kind": "engines" }));
            Ok((StatusCode::OK, shown(app).await))
        }
        (&Method::POST, ["ollama", "room"]) => {
            let size = match &body["size"] {
                Value::Null => Value::Null,
                n => match n.as_u64().filter(|n| SIZES.contains(n)) {
                    Some(n) => json!(n),
                    None => return Err(bad("the room is Auto (null) or one of 8192, 16384, 32768, 65536, 131072 tokens")),
                },
            };
            app.try_store(|store| store.set_setting(ROOM, &size)).map_err(fail)?;
            app.hub.send(json!({ "kind": "local-ai" }));
            Ok((StatusCode::OK, shown(app).await))
        }
        (&Method::POST, ["ollama", "cards"]) => {
            let chosen = super::ollama_cards::check(&body["cards"], super::ollama_cards::cards()).map_err(bad)?;
            app.try_store(|store| store.set_setting(super::ollama_cards::SETTING, &json!(chosen))).map_err(fail)?;
            // Catbot's Ollama stops, and starts again with the new cards (or not at all).
            super::ollama_cards::stop().await;
            if let Some(chosen) = chosen {
                let (app, system) = (app.clone(), base(app, "ollama"));
                tokio::spawn(async move {
                    let _ = super::ollama_cards::ensure(&chosen, &system).await;
                    app.hub.send(json!({ "kind": "local-ai" }));
                });
            }
            app.hub.send(json!({ "kind": "local-ai" }));
            Ok((StatusCode::OK, shown(app).await))
        }
        (&Method::POST, ["patience"]) => {
            let minutes = match &body["quiet"] {
                Value::Null => None,
                n => Some(n.as_u64().filter(|m| QUIET_STEPS.contains(m)).ok_or_else(|| bad("quiet is null (no limit) or one of 1, 2, 5, 10, 15, 30, 60 minutes"))?),
            };
            let tries = match &body["tries"] {
                Value::Null => None,
                n => Some(n.as_u64().filter(|n| (1..=1000).contains(n)).ok_or_else(|| bad("tries is null (until Stop) or 1 to 1000"))?),
            };
            app.try_store(|store| store.set_setting(PATIENCE, &json!({ "quiet": minutes, "tries": tries }))).map_err(fail)?;
            app.hub.send(json!({ "kind": "local-ai" }));
            Ok((StatusCode::OK, shown(app).await))
        }
        _ => Err((StatusCode::NOT_FOUND, "local AI doesn't do that".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_fits_or_doesnt() {
        assert_eq!(fit(6.0, Some(8.0), Some(32.0)), "fits");
        assert_eq!(fit(14.0, Some(8.0), Some(32.0)), "partly");
        assert_eq!(fit(40.0, Some(8.0), Some(32.0)), "too big");
        assert_eq!(fit(6.0, None, Some(16.0)), "slow");
        assert_eq!(fit(6.0, None, None), "unknown");
    }

    #[test]
    fn a_model_gets_the_room_that_fits_beside_it() {
        // Like Qwen3 8B: 36 layers, 8 of 32 heads keep memory, 128 wide: 144 KiB a token.
        let shown = json!({ "model_info": {
            "general.architecture": "qwen3", "qwen3.context_length": 40960, "qwen3.block_count": 36,
            "qwen3.attention.head_count": 32, "qwen3.attention.head_count_kv": 8, "qwen3.embedding_length": 4096,
        } });
        let qwen = facts(&shown);
        assert_eq!(qwen, Facts { most: Some(40960), per_token: Some(36 * 8 * 256 * 2) });
        let gb = 1_000_000_000u64;
        // 4 GB of model on an 8 GB card leaves room for 16384 (2.25 GiB), not 32768 (4.5 GiB);
        // 5 GB, only for 8192.
        assert_eq!(auto_room(4 * gb, qwen, Some(8.0)), 16384);
        assert_eq!(auto_room(5 * gb, qwen, Some(8.0)), 8192);
        // A model that fills the card still gets the smallest; a big card, no more than it was made for.
        assert_eq!(auto_room(8 * gb, qwen, Some(8.0)), 8192);
        assert_eq!(auto_room(5 * gb, qwen, Some(48.0)), 40960);
        // Nothing to go by: 16384, or less where the model was made for less.
        assert_eq!(auto_room(5 * gb, Facts::default(), None), 16384);
        assert_eq!(auto_room(5 * gb, Facts { most: Some(8192), per_token: None }, Some(8.0)), 8192);
        // A size chosen in Settings, no more than the model was made for.
        assert_eq!(size_for(Some(65536), 16384, qwen), 40960);
        assert_eq!(size_for(Some(8192), 16384, qwen), 8192);
        assert_eq!(size_for(None, 16384, qwen), 16384);
        assert_eq!(copy_name("hf.co/someone/model:Q4_K_M"), "catbot/hf.co-someone-model-Q4_K_M");
    }

    #[test]
    fn amd_cards_are_read_from_the_kernel_and_auto_steps_below_a_spill() {
        let drm = tempfile::tempdir().unwrap();
        let card = |name: &str, vendor: &str, bytes: Option<u64>| {
            let device = drm.path().join(name).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("vendor"), format!("{vendor}\n")).unwrap();
            if let Some(bytes) = bytes {
                std::fs::write(device.join("mem_info_vram_total"), format!("{bytes}\n")).unwrap();
            }
        };
        card("card0", "0x10de", None); // NVIDIA: from nvidia-smi instead
        card("card1", "0x1002", Some(17_163_091_968)); // a 16 GB AMD card
        card("card1-DP-1", "0x1002", Some(1)); // a connector, not a card
        card("card2", "0x1002", None); // AMD with nothing to say
        assert_eq!(amd_cards(drm.path()), vec![16.0]);
        assert!(amd_cards(&drm.path().join("none")).is_empty());

        assert_eq!((smaller(40960), smaller(32768), smaller(8192)), (32768, 16384, 8192));
        assert_eq!(below_spill(40960, None), 40960);
        assert_eq!(below_spill(40960, Some(40960)), 32768);
        assert_eq!(below_spill(16384, Some(32768)), 16384);
        assert_eq!(below_spill(8192, Some(8192)), 8192);
    }

    #[test]
    fn model_names_are_checked() {
        assert_eq!(check_model(" qwen3.5:9b ").unwrap(), "qwen3.5:9b");
        assert!(check_model("hf.co/someone/model:Q4_K_M").is_ok());
        assert!(check_model("bad name; rm -rf").is_err());
    }
}
