//! Voice (stage 22): talking to bots, and bots speaking their replies.
//!
//! Moo's choices (2026-11-24): two switches, "Talk to bots" and "Turn on voice reply", each run on
//! this computer or by an online service. On this computer: Whisper listens, Kokoro or Piper
//! speaks, run by sherpa-onnx's two programs. Online: OpenAI for both, ElevenLabs as another reply
//! voice. A mic setting picks between checking the words first and sending them at once; replies
//! are read aloud; each bot can have its own voice.
//!
//! Catbot's server does the listening and the speaking, so the desktop app, the browser and the
//! phone all use the same settings, and no engine runs inside a page.
//!
//! - `GET  /api/voice`: the settings, which engines are ready, the voices, keys as last four.
//! - `PUT  /api/voice`: change the settings (any part of them).
//! - `PUT  /api/voice/keys/:service {key, url?}`, `DELETE …`: OpenAI's or ElevenLabs' key (at home).
//! - `POST /api/voice/get {part}`: download what this computer needs ("program", "listen",
//!   "kokoro", "piper", "rust-kokoro", "rust-piper"), in the background, with `voice` frames saying how far it's
//!   got.
//! - `POST /api/voice/listen` (a WAV, or another recording an online service takes): `{text}`.
//! - `POST /api/voice/speak {text, botId?}`: the words as audio (WAV or MP3).
//!
//! On this computer the programs come from sherpa-onnx's own packages on PyPI (pinned, checked
//! against their SHA-256) and the models from Hugging Face (and Piper's word list from
//! sherpa-onnx's GitHub releases). Nothing is downloaded until the person asks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;

use super::{Answer, App, bad, fail, json_body, respond};

const KEY: &str = "voice";
/// How long a recording may be, in bytes (about ten minutes of 16 kHz WAV).
const AUDIO_MAX: usize = 24 * 1024 * 1024;
/// How many characters of a reply are spoken.
const SPEAK_MAX: usize = 4000;

// ---- Settings ----------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub listen: Listen,
    pub reply: Reply,
    /// Each bot's own voice, per engine ("kokoro", "piper", "openai", "elevenlabs").
    pub bots: HashMap<String, HashMap<String, String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Listen {
    /// "Talk to bots": the microphone button.
    pub on: bool,
    /// "local" (this computer) or "online".
    #[serde(rename = "where")]
    pub place: String,
    /// The Whisper model on this computer: "base.en", "small.en" or "turbo".
    pub model: String,
    /// OpenAI's model for listening.
    pub online_model: String,
    /// Send the words as soon as they're written out, instead of putting them in the box.
    pub send_at_once: bool,
    /// Voice chat: how long a quiet ends what you're saying (Settings › Voice › Wait before
    /// answering), 0.8 s to 5 minutes (stage V3b).
    pub wait_ms: u32,
    /// Voice chat: what talking over a bot does (Settings › Voice › When I talk over a bot, stage
    /// V4a): "keep" stops it speaking and lets it work on, "stop" stops its work too, "off" rests
    /// the microphone while it speaks, as before.
    pub talk_over: String,
    /// Voice chat: after cutting in with no words (a cough, a door), the bot picks up again by
    /// itself (Settings › Voice › Pick up after a noise, stage V4c; on by default, Moo's choice).
    pub pick_up_after_noise: bool,
    /// Voice chat: what it does while a bot works with nothing to say (Settings › Voice › While a
    /// bot works, stage V5): "line" says "Working on it" in its voice (the default, Moo's
    /// choice), "sound" plays a soft sound, "none" stays quiet.
    pub busy_cue: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reply {
    /// "Turn on voice reply".
    pub on: bool,
    #[serde(rename = "where")]
    pub place: String,
    /// On this computer: "kokoro", "piper", or "rust-kokoro" or "rust-piper" (run by Catbot itself,
    /// voice stages R2b and R3b).
    pub local: String,
    /// Online: "openai" or "elevenlabs".
    pub online: String,
    /// The default voice for each engine.
    pub voices: HashMap<String, String>,
    pub openai_model: String,
    pub elevenlabs_model: String,
}

impl Default for Listen {
    fn default() -> Self {
        Listen { on: false, place: "local".into(), model: "base.en".into(), online_model: "gpt-4o-mini-transcribe".into(), send_at_once: false, wait_ms: super::hearing::WAIT_LEAST, talk_over: "keep".into(), pick_up_after_noise: true, busy_cue: "line".into() }
    }
}

impl Default for Reply {
    fn default() -> Self {
        Reply {
            on: false,
            place: "local".into(),
            local: "kokoro".into(),
            online: "openai".into(),
            voices: HashMap::new(),
            openai_model: "gpt-4o-mini-tts".into(),
            elevenlabs_model: "eleven_flash_v2_5".into(),
        }
    }
}

pub fn settings(app: &App) -> Settings {
    app.with_store(|store| store.setting(KEY)).flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn save(app: &App, settings: &Settings) -> Result<(), (StatusCode, String)> {
    app.try_store(|store| store.set_setting(KEY, &json!(settings))).map_err(fail)
}

/// Merges a change (any part of the settings) into them, checking the choices.
fn changed(mut now: Settings, change: &Value) -> Result<Settings, String> {
    let mut merged = json!(now);
    merge(&mut merged, change);
    now = serde_json::from_value(merged).map_err(|e| format!("that isn't a voice setting: {e}"))?;
    let ok = |v: &str, allowed: &[&str], what: &str| if allowed.contains(&v) { Ok(()) } else { Err(format!("{what} can't be \"{v}\"")) };
    ok(&now.listen.place, &["local", "online"], "where listening runs")?;
    ok(&now.reply.place, &["local", "online"], "where speaking runs")?;
    ok(&now.listen.model, &LISTEN_MODELS.iter().map(|m| m.id).collect::<Vec<_>>(), "the listening model")?;
    ok(&now.reply.local, &["kokoro", "piper", RUST_KOKORO, RUST_PIPER], "the voice on this computer")?;
    ok(&now.reply.online, &["openai", "elevenlabs"], "the online voice")?;
    ok(&now.listen.talk_over, &["keep", "stop", "off"], "talking over a bot")?;
    ok(&now.listen.busy_cue, &["line", "sound", "none"], "the cue while a bot works")?;
    if !(super::hearing::WAIT_LEAST..=super::hearing::WAIT_MOST).contains(&now.listen.wait_ms) {
        return Err("the wait before answering is 0.8 seconds to 5 minutes".into());
    }
    for model in [&now.listen.online_model, &now.reply.openai_model, &now.reply.elevenlabs_model] {
        if model.trim().is_empty() || model.len() > 100 || model.contains(char::is_whitespace) {
            return Err("a model name is one word".into());
        }
    }
    // Empty voices mean "the default"; they're dropped.
    now.reply.voices.retain(|_, v| !v.trim().is_empty());
    for voices in now.bots.values_mut() {
        voices.retain(|_, v| !v.trim().is_empty());
    }
    now.bots.retain(|_, v| !v.is_empty());
    Ok(now)
}

fn merge(into: &mut Value, change: &Value) {
    match (into, change) {
        (Value::Object(into), Value::Object(change)) => {
            for (key, value) in change {
                // The bots' and default voices are replaced per key, so one can be taken off.
                match into.get_mut(key) {
                    Some(slot) if value.is_object() && slot.is_object() => merge(slot, value),
                    _ => {
                        into.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (into, change) => *into = change.clone(),
    }
}

// ---- What this computer has ------------------------------------------------------------------

/// A file to fetch: where from, its name here, and (for the programs) its SHA-256.
struct Remote {
    url: &'static str,
    name: &'static str,
    sha256: Option<&'static str>,
}

/// A Whisper model this computer can listen with.
pub struct ListenModel {
    pub id: &'static str,
    pub label: &'static str,
    pub size: &'static str,
    files: [Remote; 3],
}

macro_rules! hf {
    ($repo:literal, $file:literal) => {
        concat!("https://huggingface.co/csukuangfj/", $repo, "/resolve/main/", $file)
    };
}

pub const LISTEN_MODELS: [ListenModel; 4] = [
    ListenModel {
        id: "base.en",
        label: "Quick (Whisper base)",
        size: "160 MB",
        files: [
            Remote { url: hf!("sherpa-onnx-whisper-base.en", "base.en-encoder.int8.onnx"), name: "encoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-base.en", "base.en-decoder.int8.onnx"), name: "decoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-base.en", "base.en-tokens.txt"), name: "tokens.txt", sha256: None },
        ],
    },
    ListenModel {
        id: "small.en",
        label: "Better (Whisper small)",
        size: "380 MB",
        files: [
            Remote { url: hf!("sherpa-onnx-whisper-small.en", "small.en-encoder.int8.onnx"), name: "encoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-small.en", "small.en-decoder.int8.onnx"), name: "decoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-small.en", "small.en-tokens.txt"), name: "tokens.txt", sha256: None },
        ],
    },
    ListenModel {
        id: "turbo",
        label: "Best (Whisper large turbo, slower without a graphics card)",
        size: "1 GB",
        files: [
            Remote { url: hf!("sherpa-onnx-whisper-turbo", "turbo-encoder.int8.onnx"), name: "encoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-turbo", "turbo-decoder.int8.onnx"), name: "decoder.onnx", sha256: None },
            Remote { url: hf!("sherpa-onnx-whisper-turbo", "turbo-tokens.txt"), name: "tokens.txt", sha256: None },
        ],
    },
    // Whisper in pure Rust (voice stage R1): OpenAI's own files, run by Candle inside Catbot and
    // kept loaded. No sherpa-onnx program needed. Being measured against the others first.
    ListenModel {
        id: RUST_BASE,
        label: "Quick, in Rust (Whisper base, testing)",
        size: "290 MB",
        files: [
            Remote { url: "https://huggingface.co/openai/whisper-base.en/resolve/main/config.json", name: "config.json", sha256: None },
            Remote { url: "https://huggingface.co/openai/whisper-base.en/resolve/main/tokenizer.json", name: "tokenizer.json", sha256: None },
            Remote {
                url: "https://huggingface.co/openai/whisper-base.en/resolve/main/model.safetensors",
                name: "model.safetensors",
                sha256: Some("d4dd5542fd6a1d35639e21384238f3bfe6c557c849d392b5905d33ee29e71db5"),
            },
        ],
    },
];

/// The Whisper that runs in Rust inside Catbot (voice stage R1).
pub const RUST_BASE: &str = "rust-base.en";

fn in_rust(model: &str) -> bool {
    model.starts_with("rust-")
}

const KOKORO: [Remote; 4] = [
    Remote { url: hf!("kokoro-multi-lang-v1_0", "model.onnx"), name: "model.onnx", sha256: None },
    Remote { url: hf!("kokoro-multi-lang-v1_0", "voices.bin"), name: "voices.bin", sha256: None },
    Remote { url: hf!("kokoro-multi-lang-v1_0", "tokens.txt"), name: "tokens.txt", sha256: None },
    Remote { url: hf!("kokoro-multi-lang-v1_0", "lexicon-us-en.txt"), name: "lexicon-us-en.txt", sha256: None },
];

/// Kokoro run by Catbot itself (voice stage R2b): hexgrad's original release, pinned to one
/// revision, each file checked against its SHA-256, and the English voices.
pub const RUST_KOKORO: &str = "rust-kokoro";

macro_rules! kokoro_file {
    ($path:literal, $sha:expr) => {
        Remote { url: concat!("https://huggingface.co/hexgrad/Kokoro-82M/resolve/f3ff3571791e39611d31c381e3a41a3af07b4987/", $path), name: $path, sha256: $sha }
    };
}

const KOKORO_ORIGINAL: [Remote; 30] = [
    kokoro_file!("config.json", Some("5abb01e2403b072bf03d04fde160443e209d7a0dad49a423be15196b9b43c17f")),
    kokoro_file!("kokoro-v1_0.pth", Some("496dba118d1a58f5f3db2efc88dbdc216e0483fc89fe6e47ee1f2c53f18ad1e4")),
    kokoro_file!("voices/af_alloy.pt", Some("6d877149dd8b348fbad12e5845b7e43d975390e9f3b68a811d1d86168bef5aa3")),
    kokoro_file!("voices/af_aoede.pt", Some("c03bd1a4c3716c2d8eaa3d50022f62d5c31cfbd6e15933a00b17fefe13841cc4")),
    kokoro_file!("voices/af_bella.pt", Some("8cb64e02fcc8de0327a8e13817e49c76c945ecf0052ceac97d3081480e8e48d6")),
    kokoro_file!("voices/af_heart.pt", Some("0ab5709b8ffab19bfd849cd11d98f75b60af7733253ad0d67b12382a102cb4ff")),
    kokoro_file!("voices/af_jessica.pt", Some("cdfdccb8cc975aa34ee6b89642963b0064237675de0e41a30ae64cc958dd4e87")),
    kokoro_file!("voices/af_kore.pt", Some("8bfbc512321c3db49dff984ac675fa5ac7eaed5a96cc31104d3a9080e179d69d")),
    kokoro_file!("voices/af_nicole.pt", Some("c5561808bcf5250fe8c5f5de32caf2d94f27e57e95befdb098c5c85991d4c5da")),
    kokoro_file!("voices/af_nova.pt", Some("e0233676ddc21908c37a1f102f6b88a59e4e5c1bd764983616eb9eda629dbcd2")),
    kokoro_file!("voices/af_river.pt", Some("e149459bd9c084416b74756b9bd3418256a8b839088abb07d463730c369dab8f")),
    kokoro_file!("voices/af_sarah.pt", Some("49bd364ea3be9eb3e9685e8f9a15448c4883112a7c0ff7ab139fa4088b08cef9")),
    kokoro_file!("voices/af_sky.pt", Some("c799548aed06e0cb0d655a85a01b48e7f10484d71663f9a3045a5b9362e8512c")),
    kokoro_file!("voices/am_adam.pt", Some("ced7e284aba12472891be1da3ab34db84cc05cc02b5889535796dbf2d8b0cb34")),
    kokoro_file!("voices/am_echo.pt", Some("8bcfdc852bc985fb45c396c561e571ffb9183930071f962f1b50df5c97b161e8")),
    kokoro_file!("voices/am_eric.pt", Some("ada66f0eefff34ec921b1d7474d7ac8bec00cd863c170f1c534916e9b8212aae")),
    kokoro_file!("voices/am_fenrir.pt", Some("98e507eca1db08230ae3b6232d59c10aec9630022d19accac4f5d12fcec3c37a")),
    kokoro_file!("voices/am_liam.pt", Some("c82550757ddb31308b97f30040dda8c2d609a9e2de6135848d0a948368138518")),
    kokoro_file!("voices/am_michael.pt", Some("9a443b79a4b22489a5b0ab7c651a0bcd1a30bef675c28333f06971abbd47bd37")),
    kokoro_file!("voices/am_onyx.pt", Some("e8452be16cd0f6da7b4579eaf7b1e4506e92524882053d86d72b96b9a7fed584")),
    kokoro_file!("voices/am_puck.pt", Some("dd1d8973f4ce4b7d8ae407c77a435f485dabc052081b80ea75c4f30b84f36223")),
    kokoro_file!("voices/am_santa.pt", Some("7f2f7582fa2b1f160e90aafe6d0b442a685e773608b6667e545d743b073e97a7")),
    kokoro_file!("voices/bf_alice.pt", Some("d292651b6af6c0d81705c2580dcb4463fccc0ff7b8d618a471dbb4e45655b3f3")),
    kokoro_file!("voices/bf_emma.pt", Some("d0a423deabf4a52b4f49318c51742c54e21bb89bbbe9a12141e7758ddb5da701")),
    kokoro_file!("voices/bf_isabella.pt", Some("cdd4c37003805104d1d08fb1e05855c8fb2c68de24ca6e71f264a30aaa59eefd")),
    kokoro_file!("voices/bf_lily.pt", Some("6e09c2e481e2d53004d7e5ae7d3a325369e130a6f45c35a6002de75084be9285")),
    kokoro_file!("voices/bm_daniel.pt", Some("fc3fce4e9c12ed4dbc8fa9680cfe51ee190a96444ce7c3ad647549a30823fc5d")),
    kokoro_file!("voices/bm_fable.pt", Some("d44935f3135257a9064df99f007fc1342ff1aa767552b4a4fa4c3b2e6e59079c")),
    kokoro_file!("voices/bm_george.pt", Some("f1bc812213dc59774769e5c80004b13eeb79bd78130b11b2d7f934542dab811b")),
    kokoro_file!("voices/bm_lewis.pt", Some("b5204750dcba01029d2ac9cec17aec3b20a6d64073c579d694a23cb40effbd0e")),
];

/// Piper run by Catbot itself (voice stage R3b), from the same files as sherpa-onnx's Piper.
pub const RUST_PIPER: &str = "rust-piper";

const PIPER: [Remote; 3] = [
    Remote { url: hf!("vits-piper-en_US-amy-low", "en_US-amy-low.onnx"), name: "model.onnx", sha256: None },
    Remote { url: hf!("vits-piper-en_US-amy-low", "tokens.txt"), name: "tokens.txt", sha256: None },
    Remote { url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/lexicon-en-us.txt", name: "lexicon-en-us.txt", sha256: None },
];

/// sherpa-onnx 2.0.3's programs (`sherpa-onnx-bin`) and its ONNX runtime (`sherpa-onnx-core`).
#[cfg(windows)]
const PROGRAM: [Remote; 2] = [
    Remote {
        url: "https://files.pythonhosted.org/packages/6f/2e/9ccd920ab006f9ae7fb6322eda5199033b934b3d6ae0582142af2625bd8d/sherpa_onnx_bin-2.0.3-py3-none-win_amd64.whl",
        name: "bin.whl",
        sha256: Some("c4b04f53c8a75a993ae9c4fd9edca846f9cdd81bcb932299e937d803e344dd38"),
    },
    Remote {
        url: "https://files.pythonhosted.org/packages/86/60/267823e104a5856b38601784ae6ca388cd00f219b49c8e78de380ceb63b0/sherpa_onnx_core-2.0.3-py3-none-win_amd64.whl",
        name: "core.whl",
        sha256: Some("798ba3803b6461bac9eca5a7f3927f04e7a54173155e3f0479e6abd89bb4bc59"),
    },
];
#[cfg(not(windows))]
const PROGRAM: [Remote; 2] = [
    Remote {
        url: "https://files.pythonhosted.org/packages/c1/5b/c9b1cb6bdeb9e57f85082d26f0347a8859d4aa7502e5fb1142b6f8e20059/sherpa_onnx_bin-2.0.3-py3-none-manylinux2014_x86_64.whl",
        name: "bin.whl",
        sha256: Some("bdcf5affe58057adf8bff7a77dccfaa82cc89272156602a8ca87f16957575eca"),
    },
    Remote {
        url: "https://files.pythonhosted.org/packages/44/a8/339ae6e5edd700c0e3a5a5dbfa64136d186bf1c1c795295fab0df2b57bf7/sherpa_onnx_core-2.0.3-py3-none-manylinux2014_x86_64.whl",
        name: "core.whl",
        sha256: Some("3c4e54ed9ac03ef8cc9b7340dc18a1203017bdd0e4ecc9923562560006d881e0"),
    },
];

/// The files taken out of the two packages: (the end of the path in the package, its name here).
#[cfg(windows)]
const UNPACKED: [(&str, &str); 3] = [
    ("/Scripts/sherpa-onnx-offline.exe", "sherpa-onnx-offline.exe"),
    ("/Scripts/sherpa-onnx-offline-tts.exe", "sherpa-onnx-offline-tts.exe"),
    ("sherpa_onnx/lib/onnxruntime.dll", "onnxruntime.dll"),
];
#[cfg(not(windows))]
const UNPACKED: [(&str, &str); 3] = [
    ("/bin/sherpa-onnx-offline", "sherpa-onnx-offline"),
    ("/bin/sherpa-onnx-offline-tts", "sherpa-onnx-offline-tts"),
    ("sherpa_onnx/lib/libonnxruntime.so", "libonnxruntime.so"),
];

/// Kokoro's English voices: its speaker number in the v1.0 voice table (sherpa-onnx's Kokoro),
/// the name shown, and the voice's own name (the Kokoro in Rust's file).
pub const KOKORO_VOICES: [(&str, &str, &str); 28] = [
    ("0", "Alloy (US, woman)", "af_alloy"),
    ("1", "Aoede (US, woman)", "af_aoede"),
    ("2", "Bella (US, woman)", "af_bella"),
    ("3", "Heart (US, woman)", "af_heart"),
    ("4", "Jessica (US, woman)", "af_jessica"),
    ("5", "Kore (US, woman)", "af_kore"),
    ("6", "Nicole (US, woman)", "af_nicole"),
    ("7", "Nova (US, woman)", "af_nova"),
    ("8", "River (US, woman)", "af_river"),
    ("9", "Sarah (US, woman)", "af_sarah"),
    ("10", "Sky (US, woman)", "af_sky"),
    ("11", "Adam (US, man)", "am_adam"),
    ("12", "Echo (US, man)", "am_echo"),
    ("13", "Eric (US, man)", "am_eric"),
    ("14", "Fenrir (US, man)", "am_fenrir"),
    ("15", "Liam (US, man)", "am_liam"),
    ("16", "Michael (US, man)", "am_michael"),
    ("17", "Onyx (US, man)", "am_onyx"),
    ("18", "Puck (US, man)", "am_puck"),
    ("19", "Santa (US, man)", "am_santa"),
    ("20", "Alice (UK, woman)", "bf_alice"),
    ("21", "Emma (UK, woman)", "bf_emma"),
    ("22", "Isabella (UK, woman)", "bf_isabella"),
    ("23", "Lily (UK, woman)", "bf_lily"),
    ("24", "Daniel (UK, man)", "bm_daniel"),
    ("25", "Fable (UK, man)", "bm_fable"),
    ("26", "George (UK, man)", "bm_george"),
    ("27", "Lewis (UK, man)", "bm_lewis"),
];
const KOKORO_DEFAULT: &str = "3";

pub const OPENAI_VOICES: [&str; 11] = ["alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse"];
const OPENAI_DEFAULT: &str = "coral";

fn dir(app: &App) -> PathBuf {
    app.with_store(|store| Ok(store.home().join("voice"))).unwrap_or_else(|| PathBuf::from("voice"))
}

fn program(app: &App, name: &str) -> PathBuf {
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    dir(app).join("sherpa").join(name)
}

fn part_dir(app: &App, part: &str) -> PathBuf {
    dir(app).join("models").join(part)
}

fn have(app: &App, part: &str) -> bool {
    match part {
        "program" => UNPACKED.iter().all(|(_, name)| dir(app).join("sherpa").join(name).is_file()),
        "kokoro" => KOKORO.iter().all(|f| part_dir(app, "kokoro").join(f.name).is_file()),
        "piper" => PIPER.iter().all(|f| part_dir(app, "piper").join(f.name).is_file()),
        RUST_KOKORO => KOKORO_ORIGINAL.iter().all(|f| part_dir(app, RUST_KOKORO).join(f.name).is_file()),
        RUST_PIPER => have(app, "piper"),
        model => LISTEN_MODELS
            .iter()
            .find(|m| m.id == model)
            .is_some_and(|m| m.files.iter().all(|f| part_dir(app, &format!("whisper-{}", m.id)).join(f.name).is_file())),
    }
}

// ---- Downloading -------------------------------------------------------------------------------

/// How far a download has got: bytes done, bytes in all, the problem if it stopped.
type Progress = (u64, u64, Option<String>);

/// What's being fetched, by part.
static GETTING: Mutex<Option<HashMap<String, Progress>>> = Mutex::new(None);

fn getting() -> HashMap<String, Progress> {
    GETTING.lock().expect("voice lock").clone().unwrap_or_default()
}

fn set_getting(part: &str, value: Option<Progress>) {
    let mut all = GETTING.lock().expect("voice lock");
    let map = all.get_or_insert_with(HashMap::new);
    match value {
        Some(v) => {
            map.insert(part.to_string(), v);
        }
        None => {
            map.remove(part);
        }
    }
}

/// Where a file really comes from: `CATBOT_VOICE_MIRROR` stands in for the internet (tests).
fn source(url: &str) -> String {
    match std::env::var("CATBOT_VOICE_MIRROR").ok().filter(|m| !m.trim().is_empty()) {
        Some(mirror) => format!("{}/{}", mirror.trim_end_matches('/'), url.trim_start_matches("https://")),
        None => url.to_string(),
    }
}

fn files_for(part: &str) -> Option<(Vec<&'static Remote>, String)> {
    match part {
        "program" => Some((PROGRAM.iter().collect(), "sherpa".into())),
        "kokoro" => Some((KOKORO.iter().collect(), "models/kokoro".into())),
        "piper" => Some((PIPER.iter().collect(), "models/piper".into())),
        RUST_KOKORO => Some((KOKORO_ORIGINAL.iter().collect(), format!("models/{RUST_KOKORO}"))),
        RUST_PIPER => Some((PIPER.iter().collect(), "models/piper".into())),
        model => LISTEN_MODELS.iter().find(|m| m.id == model).map(|m| (m.files.iter().collect(), format!("models/whisper-{}", m.id))),
    }
}

fn start_getting(app: &Arc<App>, part: &str) -> Answer {
    let (files, into) = files_for(part).ok_or_else(|| bad(format!("there's nothing called \"{part}\" to get")))?;
    if getting().get(part).is_some_and(|g| g.2.is_none()) {
        return Ok((StatusCode::ACCEPTED, json!({ "ok": true, "already": true })));
    }
    set_getting(part, Some((0, 0, None)));
    app.hub.send(json!({ "kind": "voice" }));
    let (app, part, into) = (app.clone(), part.to_string(), dir(app).join(into));
    tokio::spawn(async move {
        let result = fetch_all(&app, &part, &files, &into).await;
        match result {
            Ok(()) => set_getting(&part, None),
            Err(why) => {
                eprintln!("catbot: voice: getting {part}: {why}");
                set_getting(&part, Some((0, 0, Some(why))));
            }
        }
        app.hub.send(json!({ "kind": "voice" }));
    });
    Ok((StatusCode::ACCEPTED, json!({ "ok": true })))
}

async fn fetch_all(app: &Arc<App>, part: &str, files: &[&Remote], into: &Path) -> Result<(), String> {
    let client = crate::http::stream_client();
    let work = into.with_extension("part");
    let _ = tokio::fs::remove_dir_all(&work).await;
    tokio::fs::create_dir_all(&work).await.map_err(|e| format!("couldn't make {}: {e}", work.display()))?;
    // How big it all is, to say how far it's got.
    let mut total = 0u64;
    for file in files {
        // The header itself: a HEAD answer's body is always empty.
        if let Ok(head) = crate::http::client().head(source(file.url)).timeout(Duration::from_secs(30)).send().await
            && let Some(len) = head.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok())
        {
            total += len;
        }
    }
    let mut done = 0u64;
    let mut last_said = std::time::Instant::now();
    for file in files {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;
        let answer = client.get(source(file.url)).send().await.map_err(|e| format!("couldn't reach {}: {e}", host(file.url)))?;
        if !answer.status().is_success() {
            return Err(format!("{} answered {} for {}", host(file.url), answer.status(), file.name));
        }
        let path = work.join(file.name);
        if let Some(folder) = path.parent() {
            tokio::fs::create_dir_all(folder).await.map_err(|e| e.to_string())?;
        }
        let mut out = tokio::fs::File::create(&path).await.map_err(|e| e.to_string())?;
        let mut hash = sha2::Sha256::new();
        let mut body = answer.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| format!("the download of {} broke off: {e}", file.name))?;
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| format!("couldn't save {}: {e}", file.name))?;
            done += chunk.len() as u64;
            if last_said.elapsed() > Duration::from_millis(500) {
                last_said = std::time::Instant::now();
                set_getting(part, Some((done, total.max(done), None)));
                app.hub.send(json!({ "kind": "voice", "getting": part, "done": done, "total": total.max(done) }));
            }
        }
        out.flush().await.map_err(|e| e.to_string())?;
        if let Some(wanted) = file.sha256 {
            let got = hex(&hash.finalize());
            if got != wanted {
                return Err(format!("{} didn't match the copy Catbot expects, so it wasn't used", file.name));
            }
        }
    }
    if part == "program" {
        let unpack_dir = work.clone();
        tokio::task::spawn_blocking(move || unpack(&unpack_dir))
            .await
            .map_err(|e| e.to_string())??;
    }
    let _ = tokio::fs::remove_dir_all(into).await;
    tokio::fs::rename(&work, into).await.map_err(|e| format!("couldn't put the files in place: {e}"))?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn host(url: &str) -> &str {
    url.trim_start_matches("https://").split('/').next().unwrap_or(url)
}

/// Takes the two programs and the ONNX runtime out of the packages, beside each other.
fn unpack(work: &Path) -> Result<(), String> {
    for wheel in ["bin.whl", "core.whl"] {
        let file = std::fs::File::open(work.join(wheel)).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{wheel} isn't a package: {e}"))?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let Some((_, name)) = UNPACKED.iter().find(|(end, _)| entry.name().ends_with(end)) else { continue };
            let path = work.join(name);
            let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            }
        }
        let _ = std::fs::remove_file(work.join(wheel));
    }
    match UNPACKED.iter().find(|(_, name)| !work.join(name).is_file()) {
        Some((_, missing)) => Err(format!("the package had no {missing}")),
        None => Ok(()),
    }
}

// ---- Keys ---------------------------------------------------------------------------------------

/// OpenAI's address and key: the same as its chat engine's (Settings › AI), or its own.
fn openai(app: &App) -> Option<(String, String)> {
    let engine = crate::engines::find("openai")?;
    let saved = app.with_store(|store| store.engine_key("openai")).flatten();
    let access = crate::engines::access(engine, saved.as_ref())?;
    Some((access.url, access.key?))
}

fn elevenlabs(app: &App) -> Option<(String, String)> {
    let saved = app.with_store(|store| store.engine_key("elevenlabs")).flatten();
    let url = saved.as_ref().and_then(|s| s.url.clone()).filter(|u| !u.trim().is_empty()).unwrap_or_else(|| "https://api.elevenlabs.io/v1".into());
    let key = saved.map(|s| s.key).filter(|k| !k.is_empty()).or_else(|| std::env::var("ELEVENLABS_API_KEY").ok().filter(|k| !k.trim().is_empty()))?;
    Some((url.trim_end_matches('/').to_string(), key))
}

fn key_shown(app: &App, service: &str) -> Value {
    let found = match service {
        "openai" => openai(app).map(|(_, k)| k),
        _ => elevenlabs(app).map(|(_, k)| k),
    };
    json!({ "saved": found.is_some(), "hint": found.map(|k| crate::engines::key_hint(&k)) })
}

// ---- Listening ---------------------------------------------------------------------------------

/// The words in a recording.
pub async fn listen(app: &Arc<App>, audio: Bytes) -> Result<String, (StatusCode, String)> {
    if audio.is_empty() {
        return Err(bad("the recording is empty"));
    }
    if audio.len() > AUDIO_MAX {
        return Err(bad("the recording is too long; keep it under about ten minutes"));
    }
    let settings = settings(app);
    let text = if settings.listen.place == "online" {
        listen_online(app, &settings, audio).await?
    } else {
        listen_here(app, &settings, audio).await?
    };
    Ok(text.trim().to_string())
}

async fn listen_here(app: &Arc<App>, settings: &Settings, audio: Bytes) -> Result<String, (StatusCode, String)> {
    let model = &settings.listen.model;
    remember_heard(&audio);
    if in_rust(model) {
        return listen_in_rust(app, model, audio).await.map(|(text, _)| text);
    }
    listen_with_program(app, model, audio).await
}

async fn listen_with_program(app: &Arc<App>, model: &str, audio: Bytes) -> Result<String, (StatusCode, String)> {
    if !have(app, "program") || !have(app, model) {
        return Err((StatusCode::CONFLICT, "Listening on this computer isn't set up yet: get its files in Settings › Voice.".into()));
    }
    if !audio.starts_with(b"RIFF") {
        return Err(bad("listening on this computer takes a WAV recording"));
    }
    let models = part_dir(app, &format!("whisper-{model}"));
    let wav = scratch(app, "wav");
    let _cleanup = TempFileGuard(wav.clone());
    tokio::fs::write(&wav, &audio).await.map_err(fail)?;
    let threads = std::thread::available_parallelism().map(|n| (n.get() / 2).clamp(1, 8)).unwrap_or(2);
    let args = vec![
        format!("--whisper-encoder={}", models.join("encoder.onnx").display()),
        format!("--whisper-decoder={}", models.join("decoder.onnx").display()),
        format!("--tokens={}", models.join("tokens.txt").display()),
        format!("--num-threads={threads}"),
        wav.display().to_string(),
    ];
    let ran = run(&program(app, "sherpa-onnx-offline"), &args, Duration::from_secs(180)).await;
    let (stdout, stderr) = ran.map_err(|why| (StatusCode::BAD_GATEWAY, why))?;
    // sherpa-onnx prints each recording's result as one line of JSON on stdout.
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find_map(|v| v["text"].as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_GATEWAY, format!("Whisper gave no words back. {}", last_line(&stderr))))
}

/// The Whisper in Rust, once loaded: kept for the next recording (no reload each time, unlike
/// the program), and let go after ten minutes unused.
struct Loaded {
    model: String,
    whisper: catbot_voice::whisper::Whisper,
    used: std::time::Instant,
}

static LOADED: std::sync::Mutex<Option<Loaded>> = std::sync::Mutex::new(None);
const LET_GO_AFTER: Duration = Duration::from_secs(10 * 60);

/// The words, and how long loading took if it had to load (voice stage R1).
async fn listen_in_rust(app: &Arc<App>, model: &str, audio: Bytes) -> Result<(String, Option<Duration>), (StatusCode, String)> {
    if !have(app, model) {
        return Err((StatusCode::CONFLICT, "Listening on this computer isn't set up yet: get its files in Settings › Voice.".into()));
    }
    let folder = part_dir(app, &format!("whisper-{model}"));
    let model = model.to_string();
    let pcm = catbot_voice::whisper::wav_to_pcm(&audio).map_err(bad)?;
    let heard = tokio::task::spawn_blocking(move || {
        let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        let mut took = None;
        if loaded.as_ref().is_none_or(|l| l.model != model) {
            let started = std::time::Instant::now();
            let whisper = catbot_voice::whisper::Whisper::load(&folder)?;
            took = Some(started.elapsed());
            *loaded = Some(Loaded { model, whisper, used: std::time::Instant::now() });
            let_go_when_idle();
        }
        let Some(now) = loaded.as_mut() else { return Err("Whisper didn't load".to_string()) };
        now.used = std::time::Instant::now();
        now.whisper.transcribe(&pcm).map(|text| (text, took))
    })
    .await
    .map_err(fail)?;
    heard.map_err(|why| (StatusCode::BAD_GATEWAY, format!("Whisper in Rust: {why}")))
}

/// Lets the loaded Whisper go once it's been unused for ten minutes.
fn let_go_when_idle() {
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
            match loaded.as_ref() {
                Some(l) if l.used.elapsed() >= LET_GO_AFTER => {
                    *loaded = None;
                    return;
                }
                Some(_) => {}
                None => return,
            }
        }
    });
}

/// The last recording heard on this computer, kept in memory only, for Compare (voice stage R1).
static LAST_HEARD: std::sync::Mutex<Option<Bytes>> = std::sync::Mutex::new(None);

fn remember_heard(audio: &Bytes) {
    *LAST_HEARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(audio.clone());
}

/// Compare (voice stage R1): the last recording heard, written out by each Whisper this computer
/// has, with how long each took. The program's time includes loading its model, as it does every
/// time; the Rust one's loading is told apart, since it stays loaded.
async fn compare(app: &Arc<App>) -> Result<Value, (StatusCode, String)> {
    let audio = LAST_HEARD.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| (StatusCode::CONFLICT, "Talk to a bot first: Compare uses the last thing you said.".to_string()))?;
    let mut results = Vec::new();
    for m in LISTEN_MODELS.iter().filter(|m| have(app, m.id) && (in_rust(m.id) || have(app, "program"))) {
        let started = std::time::Instant::now();
        let heard = if in_rust(m.id) { listen_in_rust(app, m.id, audio.clone()).await } else { listen_with_program(app, m.id, audio.clone()).await.map(|t| (t, None)) };
        let ms = started.elapsed().as_millis() as u64;
        results.push(match heard {
            Ok((text, loading)) => json!({ "id": m.id, "label": m.label, "ms": ms, "loadingMs": loading.map(|d| d.as_millis() as u64), "text": text.trim() }),
            Err((_, why)) => json!({ "id": m.id, "label": m.label, "ms": ms, "problem": why }),
        });
    }
    if results.is_empty() {
        return Err((StatusCode::CONFLICT, "No Whisper is downloaded on this computer yet.".into()));
    }
    let seconds = catbot_voice::whisper::wav_to_pcm(&audio).map(|p| p.len() as f64 / 16_000.0).ok();
    Ok(json!({ "results": results, "seconds": seconds }))
}

async fn listen_online(app: &Arc<App>, settings: &Settings, audio: Bytes) -> Result<String, (StatusCode, String)> {
    let (url, key) = openai(app).ok_or((StatusCode::CONFLICT, "Listening online needs an OpenAI key: add one in Settings › Voice.".to_string()))?;
    let (name, mime) = kind_of(&audio);
    let boundary = format!("catbot{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(audio.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{}\r\n", settings.listen.online_model).as_bytes());
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(&audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let answer = client()
        .post(format!("{url}/audio/transcriptions"))
        .timeout(Duration::from_secs(180))
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("couldn't reach OpenAI: {e}")))?;
    let status = answer.status();
    let said: Value = answer.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err((StatusCode::BAD_GATEWAY, format!("OpenAI said no ({status}): {}", said["error"]["message"].as_str().unwrap_or("no reason given"))));
    }
    record(app, "openaiListenSeconds", seconds_of(&audio));
    Ok(said["text"].as_str().unwrap_or_default().to_string())
}

/// A recording's file name and type, from its first bytes.
fn kind_of(audio: &[u8]) -> (&'static str, &'static str) {
    if audio.starts_with(b"RIFF") {
        ("speech.wav", "audio/wav")
    } else if audio.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        ("speech.webm", "audio/webm")
    } else if audio.starts_with(b"OggS") {
        ("speech.ogg", "audio/ogg")
    } else if audio.get(4..8) == Some(b"ftyp") {
        ("speech.mp4", "audio/mp4")
    } else {
        ("speech.mp3", "audio/mpeg")
    }
}

// ---- Speaking ----------------------------------------------------------------------------------

/// A bot's reply as audio: its bytes and their type.
pub async fn speak(app: &Arc<App>, text: &str, bot: Option<&str>) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    let words = speakable(text);
    if words.trim().is_empty() {
        return Err(bad("there's nothing to say"));
    }
    let settings = settings(app);
    let engine = if settings.reply.place == "online" { settings.reply.online.clone() } else { settings.reply.local.clone() };
    let key = voice_key(&engine);
    let voice = bot
        .and_then(|b| settings.bots.get(b))
        .and_then(|v| v.get(key))
        .or_else(|| settings.reply.voices.get(key))
        .cloned()
        .unwrap_or_default();
    match engine.as_str() {
        "openai" => speak_openai(app, &settings, &words, &voice).await,
        "elevenlabs" => speak_elevenlabs(app, &settings, &words, &voice).await,
        RUST_KOKORO => speak_in_rust(app, &words, &voice).await,
        RUST_PIPER => speak_piper_in_rust(app, &words).await,
        local => speak_here(app, local, &words, &voice).await,
    }
}

/// Which engine's voice choices an engine uses: the Kokoro and Piper in Rust have the same
/// voices as sherpa-onnx's, so they share their choices (the default and each bot's), and a
/// switch between the two compares the same voice.
pub fn voice_key(engine: &str) -> &str {
    match engine {
        RUST_KOKORO => "kokoro",
        RUST_PIPER => "piper",
        other => other,
    }
}

/// A voice in Rust, once loaded: kept for the next reply, and let go after ten minutes unused,
/// as the Whisper in Rust is.
struct Kept<T> {
    it: T,
    used: std::time::Instant,
}

static KOKORO_LOADED: std::sync::Mutex<Option<Kept<catbot_voice::kokoro::KokoroModel>>> = std::sync::Mutex::new(None);
static PIPER_LOADED: std::sync::Mutex<Option<Kept<catbot_voice::piper::Piper>>> = std::sync::Mutex::new(None);

/// Speaks with the Kokoro in Rust (voice stage R2b): no program, the original Kokoro files.
async fn speak_in_rust(app: &Arc<App>, words: &str, voice: &str) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    if !have(app, RUST_KOKORO) {
        return Err((StatusCode::CONFLICT, "Speaking on this computer isn't set up yet: get its files in Settings › Voice.".into()));
    }
    let folder = part_dir(app, RUST_KOKORO);
    let name = KOKORO_VOICES.iter().find(|(id, ..)| *id == voice).or_else(|| KOKORO_VOICES.iter().find(|(id, ..)| *id == KOKORO_DEFAULT)).map(|v| v.2).unwrap_or("af_heart");
    let words = words.to_string();
    let made = tokio::task::spawn_blocking(move || {
        let mut loaded = KOKORO_LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.is_none() {
            let it = catbot_voice::kokoro::load(&folder).map_err(|e| e.to_string())?;
            *loaded = Some(Kept { it, used: std::time::Instant::now() });
            let_go_when_unused(&KOKORO_LOADED);
        }
        let Some(now) = loaded.as_mut() else { return Err("Kokoro didn't load".to_string()) };
        now.used = std::time::Instant::now();
        let samples = now.it.speak(&words, name, None, None).map_err(|e| e.to_string())?;
        Ok(catbot_voice::kokoro::wav(&samples, now.it.sample_rate()))
    })
    .await
    .map_err(fail)?;
    match made {
        Ok(audio) => Ok((audio, "audio/wav")),
        Err(why) => Err((StatusCode::BAD_GATEWAY, format!("Kokoro in Rust: {why}"))),
    }
}

/// Speaks with the Piper in Rust (voice stage R3b): no program, sherpa-onnx Piper's own files.
async fn speak_piper_in_rust(app: &Arc<App>, words: &str) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    if !have(app, RUST_PIPER) {
        return Err((StatusCode::CONFLICT, "Speaking on this computer isn't set up yet: get its files in Settings › Voice.".into()));
    }
    let folder = part_dir(app, "piper");
    let words = words.to_string();
    let made = tokio::task::spawn_blocking(move || {
        let mut loaded = PIPER_LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.is_none() {
            let it = catbot_voice::piper::Piper::load(&folder.join("model.onnx"), &folder.join("tokens.txt"), &folder.join("lexicon-en-us.txt"))?;
            *loaded = Some(Kept { it, used: std::time::Instant::now() });
            let_go_when_unused(&PIPER_LOADED);
        }
        let Some(now) = loaded.as_mut() else { return Err("Piper didn't load".to_string()) };
        now.used = std::time::Instant::now();
        let samples = now.it.speak(&words, None)?;
        Ok(catbot_voice::kokoro::wav(&samples, now.it.sample_rate()))
    })
    .await
    .map_err(fail)?;
    match made {
        Ok(audio) => Ok((audio, "audio/wav")),
        Err(why) => Err((StatusCode::BAD_GATEWAY, format!("Piper in Rust: {why}"))),
    }
}

/// Lets a loaded voice go once it's been unused for ten minutes.
fn let_go_when_unused<T: Send + 'static>(slot: &'static std::sync::Mutex<Option<Kept<T>>>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let mut loaded = slot.lock().unwrap_or_else(|e| e.into_inner());
            match loaded.as_ref() {
                Some(l) if l.used.elapsed() >= LET_GO_AFTER => {
                    *loaded = None;
                    return;
                }
                Some(_) => {}
                None => return,
            }
        }
    });
}

async fn speak_here(app: &Arc<App>, engine: &str, words: &str, voice: &str) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    if !have(app, "program") || !have(app, engine) {
        return Err((StatusCode::CONFLICT, "Speaking on this computer isn't set up yet: get its files in Settings › Voice.".into()));
    }
    let models = part_dir(app, engine);
    let out = scratch(app, "wav");
    let _cleanup = TempFileGuard(out.clone());
    let threads = std::thread::available_parallelism().map(|n| (n.get() / 2).clamp(1, 4)).unwrap_or(2);
    let mut args = match engine {
        "piper" => vec![
            format!("--vits-model={}", models.join("model.onnx").display()),
            format!("--vits-tokens={}", models.join("tokens.txt").display()),
            format!("--vits-lexicon={}", models.join("lexicon-en-us.txt").display()),
            "--sid=0".to_string(),
        ],
        _ => {
            let sid = KOKORO_VOICES.iter().find(|(id, ..)| *id == voice).map(|(id, ..)| *id).unwrap_or(KOKORO_DEFAULT);
            vec![
                format!("--kokoro-model={}", models.join("model.onnx").display()),
                format!("--kokoro-voices={}", models.join("voices.bin").display()),
                format!("--kokoro-tokens={}", models.join("tokens.txt").display()),
                format!("--kokoro-lexicon={}", models.join("lexicon-us-en.txt").display()),
                format!("--sid={sid}"),
            ]
        }
    };
    args.push(format!("--num-threads={threads}"));
    args.push(format!("--output-filename={}", out.display()));
    // Prevent sherpa-onnx from parsing leading `-` in spoken text as CLI options.
    args.push(if words.starts_with('-') { format!(" {words}") } else { words.to_string() });
    let ran = run(&program(app, "sherpa-onnx-offline-tts"), &args, Duration::from_secs(300)).await;
    let audio = tokio::fs::read(&out).await;
    let (_, stderr) = ran.map_err(|why| (StatusCode::BAD_GATEWAY, why))?;
    match audio {
        Ok(bytes) if bytes.starts_with(b"RIFF") => Ok((bytes, "audio/wav")),
        _ => Err((StatusCode::BAD_GATEWAY, format!("The voice made no sound. {}", last_line(&stderr)))),
    }
}

async fn speak_openai(app: &Arc<App>, settings: &Settings, words: &str, voice: &str) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    let (url, key) = openai(app).ok_or((StatusCode::CONFLICT, "Speaking online needs an OpenAI key: add one in Settings › Voice.".to_string()))?;
    let voice = if voice.is_empty() { OPENAI_DEFAULT } else { voice };
    let body = json!({ "model": settings.reply.openai_model, "voice": voice, "input": words, "response_format": "mp3" });
    let answer = client()
        .post(format!("{url}/audio/speech"))
        .timeout(Duration::from_secs(180))
        .bearer_auth(key)
        .json(&body)
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("couldn't reach OpenAI: {e}")))?;
    let audio = audio_from("OpenAI", answer).await?;
    record(app, "openaiSpeakLetters", words.chars().count() as f64);
    Ok(audio)
}

async fn speak_elevenlabs(app: &Arc<App>, settings: &Settings, words: &str, voice: &str) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    let (url, key) = elevenlabs(app).ok_or((StatusCode::CONFLICT, "ElevenLabs needs its key: add one in Settings › Voice.".to_string()))?;
    let voice = if voice.is_empty() {
        // None chosen yet: the first of the account's voices.
        elevenlabs_voices(app).await?.first().and_then(|v| v["id"].as_str().map(str::to_string)).ok_or((StatusCode::BAD_GATEWAY, "ElevenLabs lists no voices for this key".to_string()))?
    } else {
        voice.to_string()
    };
    if voice.is_empty() || voice.len() > 128 || !voice.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(bad("that isn't an ElevenLabs voice"));
    }
    let body = json!({ "text": words, "model_id": settings.reply.elevenlabs_model });
    let answer = client()
        .post(format!("{url}/text-to-speech/{voice}?output_format=mp3_44100_128"))
        .timeout(Duration::from_secs(180))
        .header("xi-api-key", key)
        .json(&body)
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("couldn't reach ElevenLabs: {e}")))?;
    let audio = audio_from("ElevenLabs", answer).await?;
    // Flash and Turbo models take half a credit a letter.
    let cheap = settings.reply.elevenlabs_model.contains("flash") || settings.reply.elevenlabs_model.contains("turbo");
    record(app, if cheap { "elevenFlashLetters" } else { "elevenLetters" }, words.chars().count() as f64);
    Ok(audio)
}

async fn audio_from(who: &str, answer: reqwest::Response) -> Result<(Vec<u8>, &'static str), (StatusCode, String)> {
    let status = answer.status();
    let bytes = answer.bytes().await.map_err(|e| (StatusCode::BAD_GATEWAY, format!("{who}'s answer broke off: {e}")))?;
    if !status.is_success() {
        let said: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let why = said["error"]["message"].as_str().or(said["detail"]["message"].as_str()).unwrap_or("no reason given");
        return Err((StatusCode::BAD_GATEWAY, format!("{who} said no ({status}): {why}")));
    }
    Ok((bytes.to_vec(), "audio/mpeg"))
}

async fn elevenlabs_voices(app: &Arc<App>) -> Result<Vec<Value>, (StatusCode, String)> {
    let (url, key) = elevenlabs(app).ok_or((StatusCode::CONFLICT, "no ElevenLabs key yet".to_string()))?;
    let answer = client()
        .get(format!("{url}/voices"))
        .timeout(Duration::from_secs(30))
        .header("xi-api-key", key)
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("couldn't reach ElevenLabs: {e}")))?;
    let said: Value = answer.json().await.unwrap_or(Value::Null);
    Ok(said["voices"]
        .as_array()
        .map(|list| list.iter().filter_map(|v| Some(json!({ "id": v["voice_id"].as_str()?, "name": v["name"].as_str().unwrap_or("Voice") }))).collect())
        .unwrap_or_default())
}

/// A reply as it's read aloud: no code, links or markdown marks; at most a few thousand letters.
pub fn speakable(text: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if !in_code {
                out.push_str("(There's some code here.)\n");
            }
            in_code = !in_code;
            continue;
        }
        if in_code || trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.chars().all(|c| "|-: ".contains(c)) {
            continue;
        }
        let line = trimmed.trim_start_matches(['#', '>', ' ']).trim_start_matches("- ").trim_start_matches("* ");
        let mut plain = String::new();
        let mut rest = line;
        // [words](address) → words; bare addresses → "a link".
        while let Some(open) = rest.find('[') {
            let (before, after) = rest.split_at(open);
            plain.push_str(before);
            match (after.find("]("), after.find(')')) {
                (Some(mid), Some(close)) if mid < close => {
                    plain.push_str(&after[1..mid]);
                    rest = &after[close + 1..];
                }
                _ => {
                    plain.push('[');
                    rest = &after[1..];
                }
            }
        }
        plain.push_str(rest);
        let words: Vec<String> = plain
            .split_whitespace()
            .map(|w| if w.starts_with("http://") || w.starts_with("https://") { "a link".to_string() } else { w.replace(['*', '`', '|'], "").replace("__", "") })
            .filter(|w| !w.is_empty())
            .collect();
        if !words.is_empty() {
            out.push_str(&words.join(" "));
            out.push('\n');
        }
    }
    let out = out.trim().to_string();
    if out.chars().count() <= SPEAK_MAX {
        return out;
    }
    let cut: String = out.chars().take(SPEAK_MAX).collect();
    let end = cut.rfind(['.', '!', '?']).map(|i| i + 1).unwrap_or(cut.len());
    format!("{} The rest is in the chat.", &cut[..end])
}

// ---- What online voice spends ------------------------------------------------------------------

const SPENT: &str = "voice_spend";
/// About what each costs, in dollars, as listed on 2026-11-24 (an estimate: plans differ).
const PRICES: [(&str, f64, &str); 4] = [
    ("openaiListenSeconds", 0.003 / 60.0, "OpenAI listening"),
    // gpt-4o-mini-tts: about 1.5¢ a minute of speech, about 900 letters.
    ("openaiSpeakLetters", 0.015 / 900.0, "OpenAI speaking"),
    ("elevenLetters", 0.10 / 1000.0, "ElevenLabs"),
    ("elevenFlashLetters", 0.05 / 1000.0, "ElevenLabs (Flash)"),
];

static SPENDING: Mutex<()> = Mutex::new(());

/// Adds to today's count of something online voice used (kept a year, by day).
fn record(app: &App, what: &str, amount: f64) {
    if amount <= 0.0 {
        return;
    }
    let _one = SPENDING.lock().expect("voice spend lock");
    let mut days = app.with_store(|store| store.setting(SPENT)).flatten().unwrap_or_else(|| json!({}));
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let was = days[&today][what].as_f64().unwrap_or(0.0);
    days[&today][what] = json!(was + amount);
    if let Some(all) = days.as_object_mut() {
        let year_ago = (chrono::Local::now() - chrono::Duration::days(400)).format("%Y-%m-%d").to_string();
        all.retain(|day, _| *day >= year_ago);
    }
    app.with_store(|store| store.set_setting(SPENT, &days));
}

/// What online voice used between two times (by local day), and about what it cost.
pub fn spent(app: &App, from: chrono::DateTime<chrono::Utc>, to: chrono::DateTime<chrono::Utc>) -> Value {
    let days = app.with_store(|store| store.setting(SPENT)).flatten().unwrap_or_else(|| json!({}));
    let (first, last) = (from.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string(), to.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
    let mut lines = Vec::new();
    let mut total = 0.0;
    for (key, price, label) in PRICES {
        let amount: f64 = days.as_object().into_iter().flatten().filter(|(day, _)| **day >= first && **day <= last).filter_map(|(_, v)| v[key].as_f64()).sum();
        if amount > 0.0 {
            let cost = amount * price;
            total += cost;
            let used = if key.ends_with("Seconds") { format!("{:.0} min", (amount / 60.0).ceil()) } else { format!("{} letters", amount.round()) };
            lines.push(json!({ "label": label, "used": used, "costUsd": (cost * 10000.0).round() / 10000.0 }));
        }
    }
    json!({ "lines": lines, "costUsd": (total * 10000.0).round() / 10000.0 })
}

/// How long a WAV recording is, in seconds (0 for anything else).
fn seconds_of(audio: &[u8]) -> f64 {
    if !audio.starts_with(b"RIFF") || audio.len() < 44 {
        return 0.0;
    }
    let bytes_a_second = u32::from_le_bytes([audio[28], audio[29], audio[30], audio[31]]);
    if bytes_a_second == 0 { 0.0 } else { (audio.len() - 44) as f64 / f64::from(bytes_a_second) }
}

// ---- Running the programs ----------------------------------------------------------------------

fn client() -> &'static reqwest::Client {
    crate::http::client()
}

/// Limits concurrent local sherpa-onnx subprocesses so simultaneous voice requests cannot OOM the host.
static LOCAL_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn scratch(app: &App, ext: &str) -> PathBuf {
    let dir = dir(app).join("tmp");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{}.{ext}", uuid::Uuid::new_v4().simple()))
}

fn last_line(text: &str) -> String {
    text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(300).collect()
}

/// Runs a program with no shell between (the words are one argument), and waits for it.
async fn run(program: &Path, args: &[String], limit: Duration) -> Result<(String, String), String> {
    let _slot = LOCAL_SLOTS.acquire().await.map_err(|_| "voice runner closed".to_string())?;
    let mut command = tokio::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    if let Some(folder) = program.parent() {
        command.current_dir(folder);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| format!("{} took too long", program.file_name().and_then(|n| n.to_str()).unwrap_or("the program")))?
        .map_err(|e| format!("couldn't start {}: {e}", program.display()))?;
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout).to_string(), String::from_utf8_lossy(&output.stderr).to_string());
    if !output.status.success() {
        return Err(format!("{} stopped with an error. {}", program.file_name().and_then(|n| n.to_str()).unwrap_or("The program"), last_line(&stderr)));
    }
    Ok((stdout, stderr))
}

// ---- Routes -------------------------------------------------------------------------------------

fn shown(app: &App) -> Value {
    let settings = settings(app);
    let now = getting();
    let part = |id: &str| {
        let g = now.get(id);
        json!({
            "ready": have(app, id),
            "getting": g.is_some_and(|g| g.2.is_none()),
            "done": g.map(|g| g.0),
            "total": g.map(|g| g.1),
            "problem": g.and_then(|g| g.2.clone()),
        })
    };
    json!({
        "settings": settings,
        "keys": { "openai": key_shown(app, "openai"), "elevenlabs": key_shown(app, "elevenlabs") },
        "local": {
            "program": part("program"),
            "listen": LISTEN_MODELS.iter().map(|m| json!({ "id": m.id, "label": m.label, "size": m.size, "state": part(m.id) })).collect::<Vec<_>>(),
            "kokoro": part("kokoro"),
            "piper": part("piper"),
            "rust-kokoro": part(RUST_KOKORO),
            "rust-piper": part(RUST_PIPER),
        },
        "voices": {
            "kokoro": KOKORO_VOICES.iter().map(|(id, name, _)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
            "piper": [{ "id": "0", "name": "Amy (US, woman)" }],
            "openai": OPENAI_VOICES.iter().map(|v| json!({ "id": v, "name": format!("{}{}", v[..1].to_uppercase(), &v[1..]) })).collect::<Vec<_>>(),
        },
        "defaults": { "kokoro": KOKORO_DEFAULT, "piper": "0", "openai": OPENAI_DEFAULT },
    })
}

/// Everything under `/api/voice`; `at_home` is false at the remote door (no keys, no downloads).
pub async fn route(app: &Arc<App>, method: Method, rest: &[&str], req: Request, at_home: bool) -> Response {
    match (&method, rest) {
        (&Method::POST, ["listen"]) => {
            let audio = match axum::body::to_bytes(req.into_body(), AUDIO_MAX + 1).await {
                Ok(bytes) => bytes,
                Err(_) => return respond(Err(bad("the recording is too long; keep it under about ten minutes"))),
            };
            respond(listen(app, audio).await.map(|text| (StatusCode::OK, json!({ "text": text }))))
        }
        (&Method::POST, ["speak"]) => {
            let body = match json_body(req).await {
                Ok(body) => body,
                Err(err) => return respond(Err(err)),
            };
            match speak(app, body["text"].as_str().unwrap_or_default(), body["botId"].as_str()).await {
                Ok((audio, kind)) => (StatusCode::OK, [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-store")], audio).into_response(),
                Err(err) => respond(Err(err)),
            }
        }
        _ => {
            let body = if matches!(method, Method::PUT | Method::POST) {
                match json_body(req).await {
                    Ok(body) => body,
                    Err(err) => return respond(Err(err)),
                }
            } else {
                Value::Null
            };
            respond(settle(app, &method, rest, body, at_home).await)
        }
    }
}

async fn settle(app: &Arc<App>, method: &Method, rest: &[&str], body: Value, at_home: bool) -> Answer {
    match (method, rest) {
        (&Method::GET, []) => Ok((StatusCode::OK, shown(app))),
        (&Method::GET, ["elevenlabs-voices"]) => Ok((StatusCode::OK, json!({ "voices": elevenlabs_voices(app).await? }))),
        (&Method::POST, ["compare"]) => Ok((StatusCode::OK, compare(app).await?)),
        (&Method::POST, ["hear"]) => super::hearing::hear(app, &body).await.map(|heard| (StatusCode::OK, heard)).map_err(bad),
        (&Method::POST, ["hear", "close"]) => {
            super::hearing::close(&body);
            Ok((StatusCode::OK, json!({ "ok": true })))
        }
        (&Method::PUT, []) => {
            let next = changed(settings(app), &body).map_err(bad)?;
            save(app, &next)?;
            app.hub.send(json!({ "kind": "voice" }));
            Ok((StatusCode::OK, shown(app)))
        }
        (&Method::PUT, ["keys", service @ ("openai" | "elevenlabs")]) if at_home => {
            let key = crate::engines::check_key(body["key"].as_str().unwrap_or_default()).map_err(bad)?;
            let url = body["url"].as_str().filter(|u| !u.trim().is_empty()).map(crate::engines::check_url).transpose().map_err(bad)?;
            // OpenAI's key is the one Settings › AI keeps for its chat engine too.
            let kept_url = if *service == "openai" { url.or_else(|| app.with_store(|s| s.engine_key("openai")).flatten().and_then(|k| k.url)) } else { url };
            app.try_store(|store| store.set_engine_key(service, &key, kept_url.as_deref())).map_err(fail)?;
            app.hub.send(json!({ "kind": "voice" }));
            app.hub.send(json!({ "kind": "engines" }));
            Ok((StatusCode::OK, shown(app)))
        }
        (&Method::DELETE, ["keys", service @ ("openai" | "elevenlabs")]) if at_home => {
            app.try_store(|store| store.remove_engine_key(service)).map_err(fail)?;
            app.hub.send(json!({ "kind": "voice" }));
            app.hub.send(json!({ "kind": "engines" }));
            Ok((StatusCode::OK, shown(app)))
        }
        (&Method::POST, ["get"]) if at_home => start_getting(app, body["part"].as_str().unwrap_or_default()),
        (_, ["keys", ..] | ["get"]) => Err((StatusCode::FORBIDDEN, "keys and downloads are managed at home".into())),
        _ => Err((StatusCode::NOT_FOUND, "voice doesn't do that".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_in_rust_is_a_listening_choice_with_its_own_files() {
        let rust = LISTEN_MODELS.iter().find(|m| m.id == RUST_BASE).expect("the Rust Whisper is offered");
        assert!(in_rust(rust.id) && !in_rust("base.en"));
        let names: Vec<&str> = rust.files.iter().map(|f| f.name).collect();
        assert_eq!(names, ["config.json", "tokenizer.json", "model.safetensors"]);
        assert!(rust.files[2].sha256.is_some(), "the model's checksum is pinned");
        assert!(rust.files.iter().all(|f| f.url.starts_with("https://huggingface.co/openai/whisper-base.en/")));
    }

    #[test]
    fn the_kokoro_in_rust_has_every_voice_and_shares_kokoros_choices() {
        for (id, _, file) in KOKORO_VOICES {
            let path = format!("voices/{file}.pt");
            assert!(KOKORO_ORIGINAL.iter().any(|f| f.name == path), "voice {id} ({file}) is downloaded");
        }
        assert!(KOKORO_ORIGINAL.iter().all(|f| f.sha256.is_some()), "every file is checked");
        assert_eq!((voice_key(RUST_KOKORO), voice_key("kokoro"), voice_key("piper"), voice_key(RUST_PIPER)), ("kokoro", "kokoro", "piper", "piper"));
        assert!(changed(Settings::default(), &json!({ "reply": { "local": RUST_PIPER } })).is_ok());
        assert!(changed(Settings::default(), &json!({ "reply": { "local": RUST_KOKORO } })).is_ok());
    }

    #[test]
    fn replies_are_read_without_code_links_or_marks() {
        let said = speakable("## Done\n\nI fixed **two** things, see [the notes](https://x.y/z) and https://a.b.\n\n```rust\nfn main() {}\n```\n| a | b |\n|---|---|\n- `cargo test` passes");
        assert_eq!(said, "Done\nI fixed two things, see the notes and a link\n(There's some code here.)\n| a | b |\ncargo test passes".replace("| a | b |", "a b"));
        let long = "Word. ".repeat(2000);
        let cut = speakable(&long);
        assert!(cut.ends_with("The rest is in the chat.") && cut.len() < SPEAK_MAX + 40);
    }

    #[test]
    fn settings_change_part_by_part_and_are_checked() {
        let now = changed(Settings::default(), &json!({ "listen": { "on": true, "where": "online" } })).unwrap();
        assert!(now.listen.on && now.listen.place == "online" && now.listen.model == "base.en");
        assert!(changed(now.clone(), &json!({ "reply": { "local": "festival" } })).is_err());
        assert!(changed(now.clone(), &json!({ "listen": { "model": "huge" } })).is_err());
        assert_eq!(now.listen.talk_over, "keep", "talking over a bot stops it speaking, by default");
        assert_eq!(changed(now.clone(), &json!({ "listen": { "talkOver": "off" } })).unwrap().listen.talk_over, "off");
        assert!(changed(now.clone(), &json!({ "listen": { "talkOver": "shout" } })).is_err());
        assert!(now.listen.pick_up_after_noise, "picks up after a noise, by default");
        assert_eq!(now.listen.busy_cue, "line", "says it's working, by default");
        assert_eq!(changed(now.clone(), &json!({ "listen": { "busyCue": "sound" } })).unwrap().listen.busy_cue, "sound");
        assert!(changed(now.clone(), &json!({ "listen": { "busyCue": "music" } })).is_err());
        assert!(!changed(now.clone(), &json!({ "listen": { "pickUpAfterNoise": false } })).unwrap().listen.pick_up_after_noise);
        let voiced = changed(now, &json!({ "bots": { "b1": { "kokoro": "11" } } })).unwrap();
        assert_eq!(voiced.bots["b1"]["kokoro"], "11");
        let cleared = changed(voiced, &json!({ "bots": { "b1": { "kokoro": "" } } })).unwrap();
        assert!(cleared.bots.is_empty(), "an empty voice goes back to the default");
    }

    #[test]
    fn a_recordings_length_is_read_from_its_header() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\0\0\0".to_vec();
        wav.extend(vec![0u8; 64_000]);
        assert_eq!(seconds_of(&wav), 2.0);
        assert_eq!(seconds_of(b"ID3"), 0.0);
    }

    #[test]
    fn recordings_are_told_apart() {
        assert_eq!(kind_of(b"RIFF....WAVE").0, "speech.wav");
        assert_eq!(kind_of(&[0x1a, 0x45, 0xdf, 0xa3, 0]).0, "speech.webm");
        assert_eq!(kind_of(b"\0\0\0\x20ftypM4A ").0, "speech.mp4");
    }
}
