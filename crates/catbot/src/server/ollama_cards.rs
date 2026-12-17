//! Which graphics cards Ollama runs on (stage 37.14).
//!
//! Moo (2026-12-16): "Can we build a setting into catbot that allows us to change which card
//! Ollama runs on?" His choices: Catbot runs its own Ollama (no password: the system's Ollama
//! service is left alone), and the setting picks one card or several to combine.
//!
//! Ollama picks its cards when it starts, from its environment, and the choice holds for every
//! model it runs. So when cards are chosen (Settings › AI › On this computer › Graphics cards),
//! Catbot starts `ollama serve` itself on `127.0.0.1:11435` with:
//!
//! - `CUDA_VISIBLE_DEVICES`: the chosen NVIDIA cards by UUID (`nvidia-smi`), or `-1` for none.
//! - `ROCR_VISIBLE_DEVICES`: the chosen AMD cards by their place in PCI order, or `-1`.
//! - With no AMD card chosen, Vulkan is off too (`OLLAMA_VULKAN=0`, `GGML_VK_VISIBLE_DEVICES=-1`),
//!   so an AMD card can't come back in that way.
//! - `OLLAMA_MODELS`: the system service's models (`/usr/share/ollama/.ollama/models`) when they
//!   can be read, so nothing is downloaded twice; else the person's own. `OLLAMA_NOPRUNE=1`, so it
//!   never tidies away files that belong to the system's Ollama.
//!
//! Bots' turns on Ollama then go to Catbot's Ollama; getting, removing and listing models stay
//! with the system's (it can write the models folder). When Catbot's Ollama starts, it asks the
//! system's to let go of the models it has loaded, so the cards are free. Catbot's Ollama ends
//! with Catbot, and starts again when the choice changes. With no choice ("Let Ollama choose"),
//! Catbot doesn't run one.
//!
//! Ollama's documents (docs.ollama.com/gpu) give a variable for each brand but don't say
//! whether one model can be spread over an NVIDIA and an AMD card together; the setting allows
//! it and Ollama decides.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use super::App;

/// Where the choice is kept: `null` (Ollama chooses, no own Ollama) or a list of card ids.
pub const SETTING: &str = "ollama_cards";

/// A graphics card Ollama could use.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// `nvidia:<uuid>` or `amd:<n>` (its place among AMD cards, in PCI order).
    pub id: String,
    pub vendor: &'static str,
    pub name: String,
    /// Its memory, in GB.
    pub gb: f64,
}

impl Card {
    pub fn shown(&self) -> Value {
        json!({ "id": self.id, "vendor": self.vendor, "name": self.name, "gb": self.gb })
    }
}

static CARDS: OnceLock<Vec<Card>> = OnceLock::new();

/// The graphics cards on this computer, found once.
pub fn cards() -> &'static [Card] {
    CARDS.get_or_init(|| {
        let mut all = nvidia_cards();
        all.extend(amd_cards(Path::new("/sys/class/drm")));
        all
    })
}

/// NVIDIA cards from `nvidia-smi`: UUID, name and memory.
fn nvidia_cards() -> Vec<Card> {
    let mut command = std::process::Command::new("nvidia-smi");
    command.args(["--query-gpu=uuid,name,memory.total", "--format=csv,noheader,nounits"]).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let Some(out) = command.output().ok().filter(|o| o.status.success()) else { return Vec::new() };
    parse_nvidia(&String::from_utf8_lossy(&out.stdout))
}

/// `nvidia-smi`'s CSV lines: `GPU-…, NVIDIA GeForce RTX 2070 SUPER, 8192`.
pub fn parse_nvidia(text: &str) -> Vec<Card> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split(',').map(str::trim);
            let (uuid, name, mib) = (parts.next()?, parts.next()?, parts.next()?.parse::<f64>().ok()?);
            (!uuid.is_empty()).then(|| Card { id: format!("nvidia:{uuid}"), vendor: "NVIDIA", name: name.to_string(), gb: (mib / 1024.0 * 10.0).round() / 10.0 })
        })
        .collect()
}

/// AMD cards from the Linux kernel (`<drm>/card*/device`: vendor `0x1002` and
/// `mem_info_vram_total`), numbered in PCI order as ROCm counts them.
pub fn amd_cards(drm: &Path) -> Vec<Card> {
    let Ok(entries) = std::fs::read_dir(drm) else { return Vec::new() };
    let mut found: Vec<(String, String, f64)> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .filter_map(|e| {
            let device = e.path().join("device");
            if std::fs::read_to_string(device.join("vendor")).ok()?.trim() != "0x1002" {
                return None;
            }
            let bytes: f64 = std::fs::read_to_string(device.join("mem_info_vram_total")).ok()?.trim().parse().ok()?;
            let address = std::fs::canonicalize(&device).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            let name = std::fs::read_to_string(device.join("product_name")).ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
            Some((address, name.unwrap_or_else(|| "AMD graphics card".into()), (bytes / 1024f64.powi(3) * 10.0).round() / 10.0))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().enumerate().map(|(n, (_, name, gb))| Card { id: format!("amd:{n}"), vendor: "AMD", name, gb }).collect()
}

/// The chosen cards, or `None` when Ollama chooses.
pub fn chosen(app: &App) -> Option<Vec<String>> {
    let set = app.with_store(|store| store.setting(SETTING)).flatten()?;
    set.as_array().map(|ids| ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
}

/// How much graphics memory the chosen cards have together, in GB, for Auto's size.
pub fn chosen_gb(chosen: &[String], cards: &[Card]) -> f64 {
    cards.iter().filter(|c| chosen.contains(&c.id)).map(|c| c.gb).sum()
}

/// The environment that makes Ollama use just the chosen cards.
pub fn env_for(chosen: &[String]) -> Vec<(&'static str, String)> {
    let nvidia: Vec<&str> = chosen.iter().filter_map(|id| id.strip_prefix("nvidia:")).collect();
    let amd: Vec<&str> = chosen.iter().filter_map(|id| id.strip_prefix("amd:")).collect();
    let list = |ids: &[&str]| if ids.is_empty() { "-1".to_string() } else { ids.join(",") };
    let mut env = vec![("CUDA_VISIBLE_DEVICES", list(&nvidia)), ("ROCR_VISIBLE_DEVICES", list(&amd))];
    if amd.is_empty() {
        env.push(("OLLAMA_VULKAN", "0".into()));
        env.push(("GGML_VK_VISIBLE_DEVICES", "-1".into()));
    }
    env
}

/// Where Catbot's Ollama keeps its models: as Catbot was told (`OLLAMA_MODELS`), else the
/// system service's when they can be read, else the person's own.
pub fn models_dir() -> PathBuf {
    if let Some(given) = std::env::var_os("OLLAMA_MODELS") {
        return given.into();
    }
    let system = Path::new("/usr/share/ollama/.ollama/models");
    if std::fs::read_dir(system.join("manifests")).is_ok() {
        return system.to_path_buf();
    }
    crate::store::user_home().join(".ollama/models")
}

/// The port Catbot's Ollama listens on (`CATBOT_OWN_OLLAMA_PORT` moves it, for tests).
fn port() -> u16 {
    std::env::var("CATBOT_OWN_OLLAMA_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(11435)
}

/// Catbot's own Ollama: its process and what it was started with.
struct Own {
    child: tokio::process::Child,
    started_with: String,
    port: u16,
}

static OWN: OnceLock<tokio::sync::Mutex<Option<Own>>> = OnceLock::new();
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

fn own() -> &'static tokio::sync::Mutex<Option<Own>> {
    OWN.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// What went wrong the last time Catbot's Ollama was started, if anything.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_problem(why: Option<String>) {
    *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = why;
}

/// Whether Catbot's Ollama is running now, and on which port.
pub async fn running() -> Option<u16> {
    let mut guard = own().lock().await;
    let own = guard.as_mut()?;
    matches!(own.child.try_wait(), Ok(None)).then_some(own.port)
}

/// Stops Catbot's Ollama, if it runs.
pub async fn stop() {
    if let Some(mut old) = own().lock().await.take() {
        let _ = old.child.kill().await;
    }
}

/// Catbot's Ollama for these cards, started (or started again for a new choice) if it isn't
/// running: its address, without `/v1`.
pub async fn ensure(chosen: &[String], system: &str) -> Result<String, String> {
    let program = super::local_ai::program("ollama").ok_or_else(|| "Ollama isn't installed on this computer".to_string())?;
    ensure_with(&program, port(), chosen, system).await
}

async fn ensure_with(program: &Path, port: u16, chosen: &[String], system: &str) -> Result<String, String> {
    let models = models_dir();
    let env = env_for(chosen);
    let started_with = json!({ "env": env, "models": models }).to_string();
    let address = format!("http://127.0.0.1:{port}");
    let mut guard = own().lock().await;
    if let Some(own) = guard.as_mut()
        && own.started_with == started_with
        && matches!(own.child.try_wait(), Ok(None))
    {
        return Ok(address);
    }
    if let Some(mut old) = guard.take() {
        let _ = old.child.kill().await;
    }
    let mut command = tokio::process::Command::new(program);
    command
        .arg("serve")
        .env("OLLAMA_HOST", format!("127.0.0.1:{port}"))
        .env("OLLAMA_MODELS", &models)
        // Never tidy the shared models away: they're the system Ollama's.
        .env("OLLAMA_NOPRUNE", "1")
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
    // SAFETY: prctl only asks Linux to stop Catbot's Ollama when Catbot ends, even if it crashes.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|e| {
        let why = format!("Catbot couldn't start its own Ollama: {e}");
        set_problem(Some(why.clone()));
        why
    })?;
    // What it says goes to Catbot's log, a line at a time.
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut lines = tokio::io::BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line: String = line.chars().take(300).collect();
                eprintln!("catbot: own Ollama: {line}");
            }
        });
    }
    let http = crate::http::client();
    let mut up = false;
    for _ in 0..100 {
        if let Ok(Some(status)) = child.try_wait() {
            let why = format!("Catbot's own Ollama stopped as it started ({status}). Is another program using port {port}?");
            set_problem(Some(why.clone()));
            return Err(why);
        }
        if http.get(format!("{address}/api/version")).timeout(Duration::from_secs(2)).send().await.is_ok_and(|r| r.status().is_success()) {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if !up {
        let _ = child.kill().await;
        let why = "Catbot's own Ollama didn't answer within 30 seconds.".to_string();
        set_problem(Some(why.clone()));
        return Err(why);
    }
    set_problem(None);
    *guard = Some(Own { child, started_with, port });
    drop(guard);
    free_system(system).await;
    Ok(address)
}

/// Asks the system's Ollama to let go of the models it has loaded, so the cards are free for
/// Catbot's.
async fn free_system(system: &str) {
    let http = crate::http::client();
    let quick = Duration::from_secs(5);
    let Ok(answer) = http.get(format!("{system}/api/ps")).timeout(quick).send().await else { return };
    let Ok(loaded) = answer.json::<Value>().await else { return };
    for model in loaded["models"].as_array().into_iter().flatten() {
        if let Some(name) = model["name"].as_str().or(model["model"].as_str()) {
            let _ = http.post(format!("{system}/api/generate")).timeout(quick).json(&json!({ "model": name, "keep_alive": 0 })).send().await;
        }
    }
}

/// Checks a choice against the cards found: `null` or a list of their ids.
pub fn check(choice: &Value, cards: &[Card]) -> Result<Option<Vec<String>>, String> {
    match choice {
        Value::Null => Ok(None),
        Value::Array(ids) => {
            let mut picked = Vec::new();
            for id in ids {
                let id = id.as_str().ok_or("cards are given by their ids")?;
                if !cards.iter().any(|c| c.id == id) {
                    return Err(format!("there's no card {id} on this computer"));
                }
                if !picked.iter().any(|p| p == id) {
                    picked.push(id.to_string());
                }
            }
            Ok(Some(picked))
        }
        _ => Err("cards is null (Ollama chooses) or a list of card ids".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_cards_come_from_nvidia_smi() {
        let found = parse_nvidia("GPU-1a2b, NVIDIA GeForce RTX 2070 SUPER, 8192\n\nbad line\n");
        assert_eq!(found, [Card { id: "nvidia:GPU-1a2b".into(), vendor: "NVIDIA", name: "NVIDIA GeForce RTX 2070 SUPER".into(), gb: 8.0 }]);
    }

    #[test]
    fn amd_cards_are_numbered_in_pci_order() {
        let dir = tempfile::tempdir().unwrap();
        let card = |name: &str, address: &str, vendor: &str, bytes: u64, product: Option<&str>| {
            let real = dir.path().join("devices").join(address);
            std::fs::create_dir_all(&real).unwrap();
            std::fs::write(real.join("vendor"), format!("{vendor}\n")).unwrap();
            std::fs::write(real.join("mem_info_vram_total"), format!("{bytes}\n")).unwrap();
            if let Some(product) = product {
                std::fs::write(real.join("product_name"), product).unwrap();
            }
            std::fs::create_dir_all(dir.path().join("drm").join(name)).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&real, dir.path().join("drm").join(name).join("device")).unwrap();
        };
        card("card1", "0000:0b:00.0", "0x1002", 17_163_091_968, Some("AMD Radeon RX 9060 XT"));
        card("card0", "0000:03:00.0", "0x1002", 8_589_934_592, None);
        card("card2", "0000:01:00.0", "0x10de", 8_589_934_592, None);
        let found = amd_cards(&dir.path().join("drm"));
        let shown: Vec<(&str, &str, f64)> = found.iter().map(|c| (c.id.as_str(), c.name.as_str(), c.gb)).collect();
        assert_eq!(shown, [("amd:0", "AMD graphics card", 8.0), ("amd:1", "AMD Radeon RX 9060 XT", 16.0)]);
    }

    #[test]
    fn the_environment_shows_ollama_only_the_chosen_cards() {
        let nvidia_only = env_for(&["nvidia:GPU-1a2b".into()]);
        assert_eq!(nvidia_only, [
            ("CUDA_VISIBLE_DEVICES", "GPU-1a2b".to_string()),
            ("ROCR_VISIBLE_DEVICES", "-1".to_string()),
            ("OLLAMA_VULKAN", "0".to_string()),
            ("GGML_VK_VISIBLE_DEVICES", "-1".to_string()),
        ]);
        let both = env_for(&["amd:1".into(), "nvidia:GPU-1a2b".into(), "amd:0".into()]);
        assert_eq!(both, [("CUDA_VISIBLE_DEVICES", "GPU-1a2b".to_string()), ("ROCR_VISIBLE_DEVICES", "1,0".to_string())]);
        let none = env_for(&[]);
        assert_eq!(none[0], ("CUDA_VISIBLE_DEVICES", "-1".to_string()));
        assert_eq!(none[1], ("ROCR_VISIBLE_DEVICES", "-1".to_string()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn catbot_starts_its_own_ollama_with_just_the_chosen_cards() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("seen.json");
        // A stand-in Ollama: notes how it was started, and answers /api/version.
        let program = dir.path().join("ollama");
        std::fs::write(&program, format!(r#"#!/usr/bin/env python3
import http.server, json, os, sys
keys = ["CUDA_VISIBLE_DEVICES", "ROCR_VISIBLE_DEVICES", "OLLAMA_VULKAN", "OLLAMA_MODELS", "OLLAMA_HOST", "OLLAMA_NOPRUNE"]
with open({seen:?}, "a") as f:
    f.write(json.dumps({{"args": sys.argv[1:], **{{k: os.environ.get(k) for k in keys}}}}) + "\n")
host, port = os.environ["OLLAMA_HOST"].split(":")
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers(); self.wfile.write(b'{{"version":"stand-in"}}')
    def log_message(self, *a): pass
http.server.HTTPServer((host, int(port)), H).serve_forever()
"#, seen = seen.display().to_string())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let nobody = "http://127.0.0.1:9";
        let address = ensure_with(&program, port, &["nvidia:GPU-1a2b".into()], nobody).await.unwrap();
        assert_eq!(address, format!("http://127.0.0.1:{port}"));
        assert_eq!(running().await, Some(port), "it runs");
        // The same choice again: the same Ollama, not a second one.
        ensure_with(&program, port, &["nvidia:GPU-1a2b".into()], nobody).await.unwrap();
        let lines: Vec<Value> = std::fs::read_to_string(&seen).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["args"], json!(["serve"]));
        assert_eq!(lines[0]["CUDA_VISIBLE_DEVICES"], "GPU-1a2b");
        assert_eq!(lines[0]["ROCR_VISIBLE_DEVICES"], "-1");
        assert_eq!(lines[0]["OLLAMA_VULKAN"], "0");
        assert_eq!(lines[0]["OLLAMA_NOPRUNE"], "1");
        assert_eq!(lines[0]["OLLAMA_HOST"], format!("127.0.0.1:{port}"));
        assert!(lines[0]["OLLAMA_MODELS"].as_str().unwrap().ends_with("models"));
        // A new choice: it starts again with the new cards.
        ensure_with(&program, port, &["amd:0".into()], nobody).await.unwrap();
        let lines: Vec<Value> = std::fs::read_to_string(&seen).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[1]["CUDA_VISIBLE_DEVICES"].as_str(), lines[1]["ROCR_VISIBLE_DEVICES"].as_str(), lines[1]["OLLAMA_VULKAN"].as_str()), (Some("-1"), Some("0"), None));
        stop().await;
        assert_eq!(running().await, None);
    }

    #[test]
    fn a_choice_names_cards_that_are_here() {
        let cards = [
            Card { id: "nvidia:GPU-1".into(), vendor: "NVIDIA", name: "2070".into(), gb: 8.0 },
            Card { id: "amd:0".into(), vendor: "AMD", name: "9060".into(), gb: 16.0 },
        ];
        assert_eq!(check(&Value::Null, &cards), Ok(None));
        assert_eq!(check(&json!(["amd:0", "amd:0", "nvidia:GPU-1"]), &cards), Ok(Some(vec!["amd:0".into(), "nvidia:GPU-1".into()])));
        assert_eq!(check(&json!([]), &cards), Ok(Some(vec![])));
        assert!(check(&json!(["amd:3"]), &cards).unwrap_err().contains("no card amd:3"));
        assert_eq!(chosen_gb(&["amd:0".into(), "nvidia:GPU-1".into()], &cards), 24.0);
    }
}
