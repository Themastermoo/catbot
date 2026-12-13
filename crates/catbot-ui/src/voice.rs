//! Voice (stage 22): Settings › Voice, each bot's voice, the microphone, voice chat, and reading
//! replies aloud.
//!
//! Moo's choices (2026-11-24): two switches, "Talk to bots" and "Turn on voice reply", each run on
//! this computer or by an online service; Whisper and Kokoro or Piper here, OpenAI online (and
//! ElevenLabs for replies); a setting for checking the words first or sending them at once;
//! replies read aloud; a voice per bot. And (Moo, the same day) voice chat as the Claude and
//! ChatGPT phone apps have it: Catbot listens, sends what you said when you stop, reads the reply,
//! listens again, with a mute button so it doesn't pick up the room. Catbot's server does the work (`server/voice.rs`); this
//! side only records and plays.

use dioxus::prelude::*;
use serde_json::{Value, json};

use std::collections::{HashSet, VecDeque};

use crate::api;
use crate::live::State;
use crate::sidebar::Icon;

const CARD: &str = "overflow-hidden rounded-xl bg-composer ring-1 ring-inset ring-ink/[0.07]";
const ROW: &str = "flex w-full min-h-[52px] flex-wrap items-center gap-3 px-4 py-3 text-left [&+&]:border-t [&+&]:border-hairline/50";
const SECTION: &str = "px-1 pb-2 pt-6 text-[13px] font-semibold text-ink first:pt-1";
const SELECT: &str = "max-w-[260px] rounded-lg bg-raised px-2 py-1 text-[13px] text-ink ring-1 ring-ink/10 focus:outline-none";
const SMALL_BUTTON: &str = "rounded-lg bg-raised px-2.5 py-1 text-[13px] font-medium text-ink ring-1 ring-ink/10 hover:bg-raised-hover disabled:opacity-40";

/// What the server says about voice (`GET /api/voice`), shared by the settings, the bot panel and
/// the chat. Read at start and again on each `voice` frame.
#[derive(Clone, Copy)]
pub struct VoiceInfo(pub Signal<Value>);

impl VoiceInfo {
    pub fn new() -> Self {
        VoiceInfo(Signal::new(Value::Null))
    }

    pub fn refresh(self) {
        let mut info = self.0;
        spawn(async move {
            if let Ok(found) = api::get("/api/voice").await {
                info.set(found);
            }
        });
    }

    pub fn listen_on(&self) -> bool {
        self.0.read()["settings"]["listen"]["on"] == true
    }

    pub fn reply_on(&self) -> bool {
        self.0.read()["settings"]["reply"]["on"] == true
    }

    pub fn send_at_once(&self) -> bool {
        self.0.read()["settings"]["listen"]["sendAtOnce"] == true
    }

    /// What voice chat does while a bot works with nothing to say: "line", "sound" or "none" (V5).
    pub fn busy_cue(&self) -> String {
        self.0.read()["settings"]["listen"]["busyCue"].as_str().unwrap_or("line").to_string()
    }

    /// Whether voice chat picks up again by itself after a cut-in with no words (stage V4c).
    pub fn pick_up_after_noise(&self) -> bool {
        self.0.read()["settings"]["listen"]["pickUpAfterNoise"] != false
    }

    /// What talking over a bot in voice chat does: "keep", "stop" or "off" (stage V4a).
    pub fn talk_over(&self) -> String {
        self.0.read()["settings"]["listen"]["talkOver"].as_str().unwrap_or("keep").to_string()
    }

    /// The engine replies are spoken with now: "kokoro", "piper", "rust-kokoro", "openai" or
    /// "elevenlabs".
    pub fn reply_engine(&self) -> String {
        let reply = &self.0.read()["settings"]["reply"];
        let key = if reply["where"] == "online" { "online" } else { "local" };
        reply[key].as_str().unwrap_or("kokoro").to_string()
    }
}

/// Which engine's voice choices an engine uses: the Kokoro and Piper in Rust share sherpa-onnx's
/// (voice stages R2b and R3b), as the server does.
pub fn voice_key(engine: &str) -> String {
    match engine {
        "rust-kokoro" => "kokoro".into(),
        "rust-piper" => "piper".into(),
        other => other.to_string(),
    }
}

/// Changes part of the voice settings.
fn change(info: VoiceInfo, part: Value, mut problem: Signal<Option<String>>) {
    let mut shown = info.0;
    spawn(async move {
        match api::call("PUT", "/api/voice", Some(&part)).await {
            Ok(found) => {
                shown.set(found);
                problem.set(None);
            }
            Err(err) => problem.set(Some(err)),
        }
    });
}

/// Starts downloading a part this computer needs (the programs come along if they're missing).
fn get(info: VoiceInfo, part: &str, mut problem: Signal<Option<String>>) {
    let need_program = info.0.read()["local"]["program"]["ready"] != true;
    let part = part.to_string();
    spawn(async move {
        // The Whisper in Rust needs no program (voice stage R1).
        if need_program && part != "program" && !part.starts_with("rust-") && let Err(err) = api::post("/api/voice/get", &json!({ "part": "program" })).await {
            problem.set(Some(err));
            return;
        }
        if let Err(err) = api::post("/api/voice/get", &json!({ "part": part })).await {
            problem.set(Some(err));
        }
    });
}

/// The waits the slider offers, in milliseconds: 0.8 seconds to 5 minutes (stage V3b).
const WAITS: &[u64] = &[800, 1_000, 1_500, 2_000, 3_000, 5_000, 8_000, 10_000, 15_000, 20_000, 30_000, 45_000, 60_000, 90_000, 120_000, 180_000, 240_000, 300_000];

/// "0.8 seconds", "1 minute 30 seconds".
pub fn wait_words(ms: u64) -> String {
    let plural = |n: u64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    if ms < 60_000 {
        let secs = ms as f64 / 1000.0;
        return if ms.is_multiple_of(1000) { plural(ms / 1000, "second") } else { format!("{secs} seconds") };
    }
    let (minutes, seconds) = (ms / 60_000, ms % 60_000 / 1000);
    if seconds == 0 { plural(minutes, "minute") } else { format!("{} {}", plural(minutes, "minute"), plural(seconds, "second")) }
}

/// Settings › Voice › Wait before answering: how long a quiet ends what you're saying in voice
/// chat, so a slow thinker isn't cut off.
#[component]
fn WaitSlider(wait_ms: u64, on_pick: EventHandler<u64>) -> Element {
    let at = WAITS.iter().position(|w| *w >= wait_ms).unwrap_or(WAITS.len() - 1);
    let mut showing = use_signal(|| None::<usize>);
    let shown = WAITS[showing().unwrap_or(at)];
    rsx! {
        div { class: "{ROW} flex-col !items-stretch",
            div { class: "flex items-center gap-3",
                span { class: "min-w-0 flex-1 text-[14px] text-ink", "Wait before answering" }
                span { "data-voice-wait": "{shown}", class: "text-[13px] font-medium text-ink", "{wait_words(shown)}" }
            }
            input {
                r#type: "range",
                "aria-label": "Wait before answering",
                min: "0",
                max: "{WAITS.len() - 1}",
                step: "1",
                value: "{showing().unwrap_or(at)}",
                class: "w-full accent-accent",
                oninput: move |e| showing.set(e.value().parse().ok()),
                onchange: move |e| {
                    if let Some(i) = e.value().parse::<usize>().ok().filter(|i| *i < WAITS.len()) {
                        on_pick.call(WAITS[i]);
                    }
                    showing.set(None);
                },
            }
            span { class: "text-[12px] text-ink-secondary", "In voice chat, how long you can pause before Catbot takes it that you've finished. Tap the circle to send what you've said sooner." }
        }
    }
}

/// Compare (voice stage R1): the last thing you said, written out by each Whisper this computer
/// has, with how long each took, to measure the Whisper in Rust against the others.
#[component]
fn CompareWhispers() -> Element {
    let mut comparing = use_signal(|| false);
    let mut found = use_signal(|| None::<Result<Value, String>>);
    let press = move |_| {
        comparing.set(true);
        spawn(async move {
            found.set(Some(api::post("/api/voice/compare", &json!({})).await));
            comparing.set(false);
        });
    };
    let seconds = |ms: u64| format!("{:.1} s", ms as f64 / 1000.0);
    rsx! {
        div { class: ROW,
            span { class: "flex min-w-0 flex-1 flex-col",
                span { class: "text-[14px] text-ink", "Compare the Whispers" }
                span { class: "text-[12px] text-ink-secondary", "Writes out the last thing you said with each Whisper downloaded here, and times each." }
            }
            button { r#type: "button", "data-voice-compare": true, disabled: comparing(),
                class: "h-8 shrink-0 rounded-full bg-composer px-3.5 text-[13px] font-medium text-ink ring-1 ring-inset ring-ink/[0.1] hover:bg-ink/[0.06] disabled:opacity-40",
                onclick: press,
                if comparing() { "Comparing…" } else { "Compare" }
            }
        }
        match found() {
            Some(Ok(answer)) => rsx! {
                div { class: "flex flex-col gap-2 px-4 pb-3", "data-voice-compared": true,
                    if let Some(s) = answer["seconds"].as_f64() {
                        span { class: "text-[12px] text-ink-secondary", "Your recording: {s:.1} seconds." }
                    }
                    for r in answer["results"].as_array().cloned().unwrap_or_default() {
                        div { class: "flex flex-col rounded-lg bg-inset px-3 py-2 text-[13px]",
                            span { class: "font-medium text-ink",
                                "{r[\"label\"].as_str().unwrap_or_default()}: {seconds(r[\"ms\"].as_u64().unwrap_or(0))}"
                                if let Some(load) = r["loadingMs"].as_u64() {
                                    span { class: "font-normal text-ink-secondary", " (of which loading, once: {seconds(load)})" }
                                }
                            }
                            if let Some(p) = r["problem"].as_str() {
                                span { class: "text-danger", "{p}" }
                            } else {
                                span { class: "text-ink-secondary", "“{r[\"text\"].as_str().unwrap_or_default()}”" }
                            }
                        }
                    }
                }
            },
            Some(Err(err)) => rsx! { p { class: "px-4 pb-3 text-[12px] text-danger", "{err}" } },
            None => rsx! {},
        }
    }
}

/// "Ready", a Get button, how far a download has got, or why it stopped.
#[component]
fn PartState(state: Value, size: String, label: String, on_get: EventHandler<()>) -> Element {
    if state["ready"] == true {
        return rsx! { span { class: "text-[13px] text-ink-secondary", "data-voice-ready": true, "Ready" } };
    }
    if state["getting"] == true {
        let (done, total) = (state["done"].as_f64().unwrap_or(0.0), state["total"].as_f64().unwrap_or(0.0));
        let pct = if total > 0.0 { (done / total * 100.0).round() } else { 0.0 };
        let mb = (done / 1_048_576.0).round();
        return rsx! {
            span { class: "flex items-center gap-2 text-[13px] text-ink-secondary", "data-voice-getting": true,
                span { class: "h-1.5 w-24 overflow-hidden rounded-full bg-control",
                    span { class: "block h-full bg-accent", style: "width: {pct}%" }
                }
                if total > 0.0 { "{pct}%" } else { "{mb} MB" }
            }
        };
    }
    rsx! {
        span { class: "flex items-center gap-2",
            if let Some(why) = state["problem"].as_str() {
                span { class: "max-w-[260px] text-[12px] text-danger", "{why}" }
            }
            button { r#type: "button", "data-voice-get": "{label}", class: SMALL_BUTTON, onclick: move |_| on_get.call(()),
                if state["problem"].is_string() { "Try again" } else { "Get ({size})" }
            }
        }
    }
}

/// Two choices side by side ("This computer" / "Online").
#[component]
fn Choice(value: String, options: Vec<(String, String)>, label: String, on_pick: EventHandler<String>) -> Element {
    rsx! {
        div { role: "radiogroup", "aria-label": "{label}", class: "flex rounded-lg bg-raised p-0.5 ring-1 ring-ink/10",
            for (id, name) in options {
                {
                    let on = id == value;
                    let class = if on { "rounded-md bg-panel px-2.5 py-1 text-[13px] font-medium text-ink shadow-sm" } else { "rounded-md px-2.5 py-1 text-[13px] text-ink-secondary hover:text-ink" };
                    let pick = id.clone();
                    rsx! {
                        button { key: "{id}", r#type: "button", role: "radio", "aria-checked": "{on}", "data-voice-choice": "{id}", class, onclick: move |_| on_pick.call(pick.clone()), "{name}" }
                    }
                }
            }
        }
    }
}

/// Settings › Voice.
#[component]
pub fn VoiceSettings() -> Element {
    let info = use_context::<VoiceInfo>();
    let problem = use_signal(|| None::<String>);
    let mut eleven_voices = use_signal(Vec::<Value>::new);
    let at_home = !crate::link::pairs() && !crate::link::has_own();
    let v = info.0.read().clone();
    if v.is_null() {
        return rsx! { p { class: "text-[13px] text-ink-secondary", "Looking…" } };
    }
    let s = &v["settings"];
    let listen_on = s["listen"]["on"] == true;
    let listen_place = s["listen"]["where"].as_str().unwrap_or("local").to_string();
    let reply_on = s["reply"]["on"] == true;
    let reply_place = s["reply"]["where"].as_str().unwrap_or("local").to_string();
    let local_engine = s["reply"]["local"].as_str().unwrap_or("kokoro").to_string();
    let online_engine = s["reply"]["online"].as_str().unwrap_or("openai").to_string();
    let engine = if reply_place == "online" { online_engine.clone() } else { local_engine.clone() };
    let model = s["listen"]["model"].as_str().unwrap_or("base.en").to_string();
    let send_at_once = s["listen"]["sendAtOnce"] == true;
    let models: Vec<Value> = v["local"]["listen"].as_array().cloned().unwrap_or_default();
    let model_state = models.iter().find(|m| m["id"] == model.as_str()).map(|m| m["state"].clone()).unwrap_or(Value::Null);
    let model_size = models.iter().find(|m| m["id"] == model.as_str()).and_then(|m| m["size"].as_str()).unwrap_or("").to_string();
    let voices: Vec<(String, String)> = if engine == "elevenlabs" {
        eleven_voices.read().iter().filter_map(|x| Some((x["id"].as_str()?.to_string(), x["name"].as_str().unwrap_or("Voice").to_string()))).collect()
    } else {
        v["voices"][voice_key(&engine)].as_array().into_iter().flatten().filter_map(|x| Some((x["id"].as_str()?.to_string(), x["name"].as_str().unwrap_or("").to_string()))).collect()
    };
    let chosen = s["reply"]["voices"][voice_key(&engine)].as_str().map(str::to_string).or_else(|| v["defaults"][voice_key(&engine)].as_str().map(str::to_string)).unwrap_or_default();
    let openai_key = v["keys"]["openai"]["hint"].as_str().map(str::to_string);
    let eleven_key = v["keys"]["elevenlabs"]["hint"].as_str().map(str::to_string);
    // ElevenLabs' voices are the account's own: asked for once a key is there.
    let wants_eleven = engine == "elevenlabs" && eleven_key.is_some();
    use_effect(use_reactive!(|wants_eleven| {
        if wants_eleven {
            spawn(async move {
                if let Ok(found) = api::get("/api/voice/elevenlabs-voices").await {
                    eleven_voices.set(found["voices"].as_array().cloned().unwrap_or_default());
                }
            });
        }
    }));
    let engine_for_voice = voice_key(&engine);
    let mut trying = use_signal(|| false);
    let mut made_in = use_signal(|| None::<f64>);
    rsx! {
        div { class: "flex flex-col", "data-voice-settings": true,
            if let Some(err) = problem() {
                p { role: "alert", class: "mb-2 rounded-lg bg-danger/10 px-3 py-2 text-[13px] text-danger", "{err}" }
            }
            h3 { class: SECTION, "Talk to bots" }
            div { class: CARD,
                div { class: ROW,
                    span { class: "flex min-w-0 flex-1 flex-col",
                        span { class: "text-[14px] text-ink", "Talk to bots" }
                        span { class: "text-[12px] text-ink-secondary", "A microphone beside Send, and voice chat with a mute button." }
                    }
                    crate::settings::Switch { checked: listen_on, disabled: false, label: "Talk to bots", on_toggle: move |_| change(info, json!({ "listen": { "on": !listen_on } }), problem) }
                }
                if listen_on {
                    div { class: ROW,
                        span { class: "min-w-0 flex-1 text-[14px] text-ink", "Listening runs on" }
                        Choice { value: listen_place.clone(), label: "Listening runs on", options: vec![("local".into(), "This computer".into()), ("online".into(), "Online (OpenAI)".into())], on_pick: move |p: String| change(info, json!({ "listen": { "where": p } }), problem) }
                    }
                    if listen_place == "local" {
                        div { class: ROW,
                            span { class: "flex min-w-0 flex-1 flex-col",
                                span { class: "text-[14px] text-ink", "Whisper model" }
                                span { class: "text-[12px] text-ink-secondary", "Private and free: your voice stays on this computer." }
                            }
                            select { class: SELECT, "aria-label": "Whisper model", "data-voice-model": true,
                                onchange: move |e| change(info, json!({ "listen": { "model": e.value() } }), problem),
                                for m in models.iter() {
                                    option { value: "{m[\"id\"].as_str().unwrap_or_default()}", selected: m["id"] == model.as_str(), "{m[\"label\"].as_str().unwrap_or_default()} · {m[\"size\"].as_str().unwrap_or_default()}" }
                                }
                            }
                            PartState { state: model_state.clone(), size: model_size.clone(), label: "listen", on_get: { let model = model.clone(); move |_| get(info, &model, problem) } }
                        }
                        CompareWhispers {}
                    } else {
                        div { class: ROW,
                            span { class: "min-w-0 flex-1 text-[12px] text-ink-secondary", "Your recording goes to OpenAI to be written out (about 0.3¢ a minute). It needs the OpenAI key below." }
                        }
                    }
                    div { class: ROW,
                        span { class: "min-w-0 flex-1 text-[14px] text-ink", "After you speak" }
                        Choice { value: if send_at_once { "send".to_string() } else { "check".to_string() }, label: "After you speak", options: vec![("check".into(), "Put the words in the box".into()), ("send".into(), "Send right away".into())], on_pick: move |p: String| change(info, json!({ "listen": { "sendAtOnce": p == "send" } }), problem) }
                    }
                    WaitSlider { wait_ms: s["listen"]["waitMs"].as_u64().unwrap_or(800), on_pick: move |ms: u64| change(info, json!({ "listen": { "waitMs": ms } }), problem) }
                    div { class: ROW, "data-voice-talk-over": true,
                        span { class: "flex min-w-0 flex-1 flex-col",
                            span { class: "text-[14px] text-ink", "When I talk over a bot" }
                            span { class: "text-[12px] text-ink-tertiary",
                                "In voice chat. If the bot hears itself through your speakers and stops, use headphones or choose Off."
                            }
                        }
                        Choice {
                            value: s["listen"]["talkOver"].as_str().unwrap_or("keep").to_string(),
                            label: "When I talk over a bot",
                            options: vec![("keep".into(), "It goes quiet, keeps working".into()), ("stop".into(), "It stops".into()), ("off".into(), "Off".into())],
                            on_pick: move |p: String| change(info, json!({ "listen": { "talkOver": p } }), problem),
                        }
                    }
                    div { class: ROW, "data-voice-busy-cue": true,
                        span { class: "flex min-w-0 flex-1 flex-col",
                            span { class: "text-[14px] text-ink", "While a bot works" }
                            span { class: "text-[12px] text-ink-tertiary", "In voice chat, when it's busy with tools and has nothing to say yet." }
                        }
                        Choice {
                            value: s["listen"]["busyCue"].as_str().unwrap_or("line").to_string(),
                            label: "While a bot works",
                            options: vec![("line".into(), "Says \u{201c}Working on it\u{201d}".into()), ("sound".into(), "A soft sound".into()), ("none".into(), "Nothing".into())],
                            on_pick: move |p: String| change(info, json!({ "listen": { "busyCue": p } }), problem),
                        }
                    }
                    {
                        let after_noise = s["listen"]["pickUpAfterNoise"] != false;
                        rsx! {
                            div { class: ROW, "data-voice-pick-up": true,
                                span { class: "flex min-w-0 flex-1 flex-col",
                                    span { class: "text-[14px] text-ink", "Pick up after a noise" }
                                    span { class: "text-[12px] text-ink-tertiary",
                                        "If a cough or a door cuts a bot off and no words are heard, it goes on by itself. Say \u{201c}keep going\u{201d} or press Pick up any time."
                                    }
                                }
                                crate::settings::Switch { checked: after_noise, disabled: false, label: "Pick up after a noise", on_toggle: move |_| change(info, json!({ "listen": { "pickUpAfterNoise": !after_noise } }), problem) }
                            }
                        }
                    }
                }
            }
            h3 { class: SECTION, "Voice reply" }
            div { class: CARD,
                div { class: ROW,
                    span { class: "flex min-w-0 flex-1 flex-col",
                        span { class: "text-[14px] text-ink", "Turn on voice reply" }
                        span { class: "text-[12px] text-ink-secondary", "Bots read each new reply aloud; a speaker button on each reply plays it again." }
                    }
                    crate::settings::Switch { checked: reply_on, disabled: false, label: "Turn on voice reply", on_toggle: move |_| change(info, json!({ "reply": { "on": !reply_on } }), problem) }
                }
                div { class: ROW,
                    span { class: "flex min-w-0 flex-1 flex-col",
                        span { class: "text-[14px] text-ink", "Speaking runs on" }
                        span { class: "text-[12px] text-ink-secondary", "Voice chat uses this too, whether or not replies are read aloud." }
                    }
                    Choice { value: reply_place.clone(), label: "Speaking runs on", options: vec![("local".into(), "This computer".into()), ("online".into(), "Online".into())], on_pick: move |p: String| change(info, json!({ "reply": { "where": p } }), problem) }
                }
                if reply_place == "local" {
                    div { class: ROW,
                        span { class: "flex min-w-0 flex-1 flex-col",
                            span { class: "text-[14px] text-ink", "Voice" }
                            span { class: "text-[12px] text-ink-secondary",
                                match local_engine.as_str() {
                                    "rust-kokoro" => "Kokoro run by Catbot itself, from the original Kokoro files: being compared with Kokoro by ear. It shares Kokoro's voices.",
                                    "rust-piper" => "Piper run by Catbot itself, from the same files as Piper: being compared with Piper by ear.",
                                    _ => "Kokoro sounds more natural; Piper is quicker on a slow computer.",
                                }
                            }
                        }
                        Choice { value: local_engine.clone(), label: "Voice on this computer", options: vec![("kokoro".into(), "Kokoro".into()), ("piper".into(), "Piper".into()), ("rust-kokoro".into(), "Kokoro, in Rust (testing)".into()), ("rust-piper".into(), "Piper, in Rust (testing)".into())], on_pick: move |p: String| change(info, json!({ "reply": { "local": p } }), problem) }
                        PartState { state: v["local"][&local_engine].clone(), size: match local_engine.as_str() { "kokoro" => "360 MB", "rust-kokoro" => "340 MB", _ => "75 MB" }.to_string(), label: "{local_engine}", on_get: { let e = local_engine.clone(); move |_| get(info, &e, problem) } }
                    }
                } else {
                    div { class: ROW,
                        span { class: "flex min-w-0 flex-1 flex-col",
                            span { class: "text-[14px] text-ink", "Service" }
                            span { class: "text-[12px] text-ink-secondary", "OpenAI: about 1.5¢ a minute of speech. ElevenLabs: the most human, about 5–10¢ per 1,000 letters." }
                        }
                        Choice { value: online_engine.clone(), label: "Online voice", options: vec![("openai".into(), "OpenAI".into()), ("elevenlabs".into(), "ElevenLabs".into())], on_pick: move |p: String| change(info, json!({ "reply": { "online": p } }), problem) }
                    }
                }
                div { class: ROW,
                    span { class: "min-w-0 flex-1 text-[14px] text-ink", "Default voice" }
                    if voices.is_empty() {
                        span { class: "text-[13px] text-ink-secondary", if engine == "elevenlabs" { "Add an ElevenLabs key below" } else { "—" } }
                    } else {
                        select { class: SELECT, "aria-label": "Default voice", "data-voice-default": true,
                            onchange: move |e| change(info, json!({ "reply": { "voices": { engine_for_voice.clone(): e.value() } } }), problem),
                            for (id, name) in voices.iter() {
                                option { value: "{id}", selected: *id == chosen, "{name}" }
                            }
                        }
                    }
                    button { r#type: "button", "data-voice-try": true, class: SMALL_BUTTON, disabled: trying(),
                        onclick: move |_| {
                            trying.set(true);
                            spawn(async move {
                                // How long the voice took to make it, to compare engines (voice stage R2b).
                                let started = crate::chat::js_now();
                                match api::post_for_bytes("/api/voice/speak", &json!({ "text": "Hello! This is how replies will sound." })).await {
                                    Ok((audio, kind)) => {
                                        made_in.set(Some((crate::chat::js_now() - started) / 1000.0));
                                        play(&audio, &kind).await;
                                    }
                                    Err(err) => {
                                        let mut problem = problem;
                                        problem.set(Some(err));
                                    }
                                }
                                trying.set(false);
                            });
                        },
                        if trying() { "Playing…" } else { "Try it" }
                    }
                    if let Some(secs) = made_in() {
                        span { class: "text-[12px] text-ink-secondary", "data-voice-made-in": true, "Made in {secs:.1} s" }
                    }
                }
            }
            if at_home {
                h3 { class: SECTION, "Online keys" }
                div { class: CARD,
                    KeyRow { service: "openai", name: "OpenAI", hint: openai_key, line: "Listening and speaking online. The same key the OpenAI AI uses in Settings › AI.", page: "https://platform.openai.com/api-keys" }
                    KeyRow { service: "elevenlabs", name: "ElevenLabs", hint: eleven_key, line: "The most human-sounding reply voices.", page: "https://elevenlabs.io/app/settings/api-keys" }
                }
                p { class: "px-1 pt-2 text-[12px] text-ink-secondary", "Keys stay on this computer. Catbot shows only their last four characters and never gives them to bots. Online voice sends your recording, or the reply's words, to that company." }
            }
        }
    }
}

/// One service's key: its last four and Remove, or a box to paste one.
#[component]
fn KeyRow(service: &'static str, name: &'static str, hint: Option<String>, line: &'static str, page: &'static str) -> Element {
    let info = use_context::<VoiceInfo>();
    let mut typed = use_signal(String::new);
    let mut problem = use_signal(|| None::<String>);
    let mut shown = info.0;
    let save = move |_| {
        let key = typed.peek().trim().to_string();
        if key.is_empty() {
            return;
        }
        spawn(async move {
            match api::call("PUT", &format!("/api/voice/keys/{service}"), Some(&json!({ "key": key }))).await {
                Ok(found) => {
                    shown.set(found);
                    typed.set(String::new());
                    problem.set(None);
                }
                Err(err) => problem.set(Some(err)),
            }
        });
    };
    rsx! {
        div { class: ROW, "data-voice-key": "{service}",
            span { class: "flex min-w-0 flex-1 flex-col",
                span { class: "text-[14px] text-ink", "{name}" }
                span { class: "text-[12px] text-ink-secondary", "{line} " a { href: "{page}", target: "_blank", rel: "noreferrer", class: "underline", "Get a key" } }
                if let Some(err) = problem() {
                    span { role: "alert", class: "text-[12px] text-danger", "{err}" }
                }
            }
            match hint {
                Some(hint) => rsx! {
                    span { class: "font-mono text-[13px] text-ink-secondary", "{hint}" }
                    button { r#type: "button", class: SMALL_BUTTON, "data-voice-key-remove": "{service}",
                        onclick: move |_| {
                            spawn(async move {
                                match api::call("DELETE", &format!("/api/voice/keys/{service}"), None).await {
                                    Ok(found) => shown.set(found),
                                    Err(err) => problem.set(Some(err)),
                                }
                            });
                        },
                        "Remove"
                    }
                },
                None => rsx! {
                    input { r#type: "password", autocomplete: "off", placeholder: "Paste the key", "aria-label": "{name} key", "data-voice-key-input": "{service}",
                        class: "w-48 rounded-lg bg-raised px-2 py-1 text-[13px] text-ink ring-1 ring-ink/10 focus:outline-none",
                        value: "{typed}", oninput: move |e| typed.set(e.value()),
                    }
                    button { r#type: "button", class: SMALL_BUTTON, "data-voice-key-save": "{service}", disabled: typed().trim().is_empty(), onclick: save, "Save" }
                },
            }
        }
    }
}

/// The bot panel's Voice row: this bot's own voice for the engine replies use now.
#[component]
pub fn BotVoice(bot_id: String) -> Element {
    let info = use_context::<VoiceInfo>();
    let problem = use_signal(|| None::<String>);
    let mut eleven_voices = use_signal(Vec::<Value>::new);
    let v = info.0.read().clone();
    if v.is_null() || !(info.reply_on() || info.listen_on()) {
        return rsx! {};
    }
    let engine = info.reply_engine();
    let wants_eleven = engine == "elevenlabs";
    use_effect(use_reactive!(|wants_eleven| {
        if wants_eleven {
            spawn(async move {
                if let Ok(found) = api::get("/api/voice/elevenlabs-voices").await {
                    eleven_voices.set(found["voices"].as_array().cloned().unwrap_or_default());
                }
            });
        }
    }));
    // The Kokoro in Rust keeps its voices under "kokoro" (voice stage R2b).
    let engine = voice_key(&engine);
    let list: Vec<Value> = if wants_eleven { eleven_voices.read().clone() } else { v["voices"][&engine].as_array().cloned().unwrap_or_default() };
    let mine = v["settings"]["bots"][&bot_id][&engine].as_str().unwrap_or("").to_string();
    rsx! {
        section { "data-panel-card": "voice",
            div { class: "flex items-center gap-2 px-2 py-1.5 text-[13px]",
                span { class: "text-ink-secondary", Icon { name: "volume", size: 14 } }
                span { class: "min-w-0 flex-1 text-ink", "Voice" }
                select { class: SELECT, "aria-label": "This bot's voice", "data-bot-voice": true,
                    onchange: move |e| change(info, json!({ "bots": { bot_id.clone(): { engine.clone(): e.value() } } }), problem),
                    option { value: "", selected: mine.is_empty(), "Default" }
                    for x in list.iter() {
                        option { value: "{x[\"id\"].as_str().unwrap_or_default()}", selected: x["id"] == mine.as_str(), "{x[\"name\"].as_str().unwrap_or_default()}" }
                    }
                }
            }
            if let Some(err) = problem() {
                p { class: "px-2 text-[12px] text-danger", "{err}" }
            }
        }
    }
}

// ---- Playing and recording ------------------------------------------------------------------

/// The page's side of voice: recording (as 16 kHz WAV, with a simple ear for when someone starts
/// and stops talking), muting, and playing audio. Put in place once.
const VOICE_JS: &str = r#"
if (!window.catbotVoice) {
  const V = window.catbotVoice = { stream: null, ctx: null, node: null, src: null, chunks: [], pre: [], muted: false, paused: false,
    ear: false, fresh: true, emit: () => {}, audio: null };
  V.open = async (ear) => {
    V.close();
    V.stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 } });
    V.ctx = new (window.AudioContext || window.webkitAudioContext)();
    V.src = V.ctx.createMediaStreamSource(V.stream);
    V.node = V.ctx.createScriptProcessor(4096, 1, 1);
    Object.assign(V, { ear, chunks: [], muted: false, paused: false, fresh: true });
    V.node.onaudioprocess = (e) => {
      const d = e.inputBuffer.getChannelData(0);
      if (!V.ctx || V.muted || V.paused) { V.fresh = true; return; }
      const copy = new Float32Array(d);
      if (!V.ear) { V.chunks.push(copy); return; }
      // Voice chat (stage V3b): each piece goes to Catbot as 16 kHz 16-bit samples, and its
      // voice detector decides when you start and stop.
      const step = V.ctx.sampleRate / 16000, n = Math.floor(d.length / step), out = new DataView(new ArrayBuffer(n * 2));
      for (let i = 0; i < n; i++) {
        const from = Math.floor(i * step), to = Math.max(from + 1, Math.floor((i + 1) * step));
        let s = 0; for (let j = from; j < to; j++) s += d[j];
        const x = Math.max(-1, Math.min(1, s / (to - from)));
        out.setInt16(i * 2, x < 0 ? x * 0x8000 : x * 0x7fff, true);
      }
      const bytes = new Uint8Array(out.buffer); let bin = "";
      for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
      V.emit({ kind: "pcm", pcm: btoa(bin), fresh: V.fresh }); V.fresh = false;
    };
    V.src.connect(V.node); V.node.connect(V.ctx.destination);
  };
  V.wav = () => {
    const rate = V.ctx ? V.ctx.sampleRate : 48000, n = V.chunks.reduce((a, c) => a + c.length, 0), all = new Float32Array(n);
    let at = 0; for (const c of V.chunks) { all.set(c, at); at += c.length; }
    V.chunks = [];
    const step = rate / 16000, len = Math.floor(n / step), pcm = new DataView(new ArrayBuffer(44 + len * 2));
    const put = (o, s) => { for (let i = 0; i < s.length; i++) pcm.setUint8(o + i, s.charCodeAt(i)); };
    put(0, "RIFF"); pcm.setUint32(4, 36 + len * 2, true); put(8, "WAVEfmt "); pcm.setUint32(16, 16, true); pcm.setUint16(20, 1, true);
    pcm.setUint16(22, 1, true); pcm.setUint32(24, 16000, true); pcm.setUint32(28, 32000, true); pcm.setUint16(32, 2, true); pcm.setUint16(34, 16, true);
    put(36, "data"); pcm.setUint32(40, len * 2, true);
    for (let i = 0; i < len; i++) { const x = Math.max(-1, Math.min(1, all[Math.floor(i * step)] || 0)); pcm.setInt16(44 + i * 2, x < 0 ? x * 0x8000 : x * 0x7fff, true); }
    const bytes = new Uint8Array(pcm.buffer); let bin = "";
    for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return btoa(bin);
  };
  V.close = () => {
    try { V.node && V.node.disconnect(); V.src && V.src.disconnect(); } catch (e) {}
    if (V.stream) V.stream.getTracks().forEach((t) => t.stop());
    if (V.ctx) V.ctx.close().catch(() => {});
    Object.assign(V, { stream: null, ctx: null, node: null, src: null });
  };
  V.mute = (on) => { V.muted = on; if (V.stream) V.stream.getAudioTracks().forEach((t) => (t.enabled = !on)); if (on) { V.fresh = true; } };
  V.pause = (on) => { V.paused = on; if (on) { V.fresh = true; } };
  V.play = (b64, type) => new Promise((done) => {
    V.stopPlaying();
    const bin = atob(b64), bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    const url = URL.createObjectURL(new Blob([bytes], { type }));
    const audio = V.audio = new Audio(url);
    const end = () => { URL.revokeObjectURL(url); if (V.audio === audio) V.audio = null; done(true); };
    audio.onended = end; audio.onerror = end; audio._end = end;
    audio.play().catch(end);
  });
  V.stopPlaying = () => { const a = V.audio; if (a) { a.pause(); a._end && a._end(); } };
}
"#;

/// The Linux desktop app's web view (WebKitGTK) has the microphone switched off and turns down
/// every request for it. This switches it on and lets Catbot's own page have the microphone
/// (only the microphone: a request that wants the camera too is turned down).
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub fn let_the_window_listen() {
    use dioxus::desktop::wry::WebViewExtUnix;
    use webkit2gtk::glib::object::Cast;
    use webkit2gtk::{PermissionRequestExt, SettingsExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebViewExt};
    let view = dioxus::desktop::window().webview.webview();
    if let Some(settings) = WebViewExt::settings(&view) {
        settings.set_enable_media_stream(true);
    }
    view.connect_permission_request(|_, request| match request.downcast_ref::<UserMediaPermissionRequest>() {
        Some(media) if media.is_for_audio_device() && !media.is_for_video_device() => {
            request.allow();
            true
        }
        Some(_) => {
            request.deny();
            true
        }
        None => false,
    });
}

/// Makes sure the page's voice helper is there.
pub fn ready_js() {
    document::eval(VOICE_JS);
}

/// Plays audio bytes and waits for them to end (or be stopped).
pub async fn play(audio: &[u8], kind: &str) {
    ready_js();
    let kind = if kind.is_empty() { "audio/mpeg" } else { kind };
    let mut ev = document::eval(&format!("await window.catbotVoice.play(\"{}\", {}); dioxus.send(true);", b64_encode(audio), serde_json::to_string(kind).unwrap_or_default()));
    let _ = ev.recv::<bool>().await;
}

pub fn stop_playing() {
    document::eval("window.catbotVoice && window.catbotVoice.stopPlaying();");
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buf, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let Some(v) = B64.iter().position(|&b| b == c) else { continue };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    out
}

// ---- In the chat ---------------------------------------------------------------------------------

/// One piece of a reply to speak (a sentence or so), and its audio once Catbot has made it.
#[derive(Clone)]
struct Piece {
    /// The reply it's from (or "live" while the reply is still being written).
    id: String,
    text: String,
    audio: Signal<Fetch>,
}

#[derive(Clone)]
enum Fetch {
    Idle,
    Asking,
    Made(Result<(Vec<u8>, String), String>),
}

/// What's being read aloud in this chat, and whether voice chat is open. One per chat.
///
/// Speaking sentence by sentence (voice stage V1, Moo's decision 2026-12-08): a reply is spoken a
/// piece at a time, the next piece made while one plays; a reply still being written is spoken
/// as each sentence completes (`hear_live`), and when it's done only what wasn't spoken yet is
/// read (`read`).
#[derive(Clone, Copy)]
pub struct Speaker {
    /// Voice chat is open (instead of the message box).
    pub chat_open: Signal<bool>,
    /// The reply being read now.
    pub playing: Signal<Option<String>>,
    queue: Signal<VecDeque<Piece>>,
    pub problem: Signal<Option<String>>,
    bot: Signal<String>,
    /// The reply being written now: which turn, and its text spoken (or queued) so far.
    live: Signal<Option<(String, String)>>,
    /// The piece being played now: the reply it's from (or "live"), and its text.
    now: Signal<Option<(String, String)>>,
    /// The chat whose replies are read, for marking where one was cut off (voice stage V4b).
    pub thread: Signal<String>,
    /// The finished reply being read: its id and its whole text.
    reading: Signal<Option<(String, String)>>,
    /// The reply the set-aside pieces are from: its id and whole text (stage V4c).
    aside_of: Signal<Option<(String, String)>>,
    /// Picked up again and being spoken: the reply, marked heard once it ends (stage V4c).
    resuming: Signal<Option<String>>,
    /// What wasn't spoken when the person cut in or pressed Stop speaking (stage V4a): the piece
    /// cut off first, then the rest, kept to be picked up again.
    pub set_aside: Signal<Vec<String>>,
    /// The turn the person cut in on: what more it writes is set aside, not spoken.
    hushed: Signal<Option<String>>,
}

impl Speaker {
    pub fn new(bot: String) -> Self {
        Speaker {
            chat_open: Signal::new(false),
            playing: Signal::new(None),
            queue: Signal::new(VecDeque::new()),
            problem: Signal::new(None),
            bot: Signal::new(bot),
            live: Signal::new(None),
            now: Signal::new(None),
            thread: Signal::new(String::new()),
            reading: Signal::new(None),
            aside_of: Signal::new(None),
            resuming: Signal::new(None),
            set_aside: Signal::new(Vec::new()),
            hushed: Signal::new(None),
        }
    }

    /// Reads a reply after any before it: only the part not already spoken while it was written.
    pub fn read(mut self, id: String, text: String) {
        let live = self.live.write().take();
        let hushed = live.as_ref().is_some_and(|(turn, _)| self.hushed.peek().as_deref() == Some(turn.as_str()));
        let spoken = live.map(|(_, spoken)| spoken).unwrap_or_default();
        let rest = past_spoken(&text, &spoken).map_or(text.as_str(), |at| &text[at..]);
        if hushed {
            // Cut in on: the rest is set aside, not spoken, and the reply marked where it was.
            self.hushed.set(None);
            self.set_aside.write().extend(all_pieces(rest));
            let aside = self.set_aside.peek().clone();
            self.mark(&id, &text, &aside);
            return;
        }
        self.reading.set(Some((id.clone(), text.clone())));
        self.add(&id, rest);
    }

    /// The reply being written: each sentence it completes is spoken at once (voice stage V1).
    /// `turn` tells one turn's reply from the next.
    pub fn hear_live(mut self, turn: &str, text: &str) {
        let mut live = self.live.write();
        if live.as_ref().is_none_or(|(t, _)| t != turn) {
            *live = Some((turn.to_string(), String::new()));
            // A new reply: what was set aside from an earlier one isn't picked up any more.
            if self.hushed.peek().as_deref() != Some(turn) {
                self.hushed.set(None);
                self.set_aside.write().clear();
                self.aside_of.set(None);
            }
        }
        let Some((_, spoken)) = live.as_mut() else { return };
        // The text can only grow; if it didn't (a fresh start), begin again.
        if !text.starts_with(spoken.as_str()) {
            spoken.clear();
        }
        let (pieces, upto) = ready_pieces(text, spoken.len());
        if pieces.is_empty() {
            return;
        }
        *spoken = text[..upto].to_string();
        drop(live);
        if self.hushed.peek().as_deref() == Some(turn) {
            self.set_aside.write().extend(pieces);
            return;
        }
        for piece in pieces {
            self.add("live", &piece);
        }
    }

    /// The person cut in, or pressed Stop speaking (stage V4a): speaking stops at once, and the
    /// piece cut off and the ones after it are set aside. More of the reply being written now is
    /// set aside too, not spoken.
    pub fn cut_in(mut self) {
        let cut = self.now.peek().clone().filter(|(id, _)| id != CUE);
        let mut aside: Vec<String> = cut.iter().map(|(_, text)| text.clone()).collect();
        aside.extend(self.queue.write().drain(..).filter(|p| p.id != CUE).map(|p| p.text));
        // A finished reply: marked where it was cut off now. One being written: once it's done.
        self.resuming.set(None);
        self.aside_of.set(None);
        if let Some((id, _)) = cut.filter(|(id, _)| id != "live")
            && let Some((reading, body)) = self.reading.peek().clone()
            && reading == id
        {
            self.mark(&id, &body, &aside);
        }
        self.set_aside.set(aside);
        let turn = self.live.peek().as_ref().map(|(turn, _)| turn.clone());
        self.hushed.set(turn);
        stop_playing();
        self.now.set(None);
        self.playing.set(None);
    }

    /// Reads this reply now, stopping whatever was being read.
    pub fn read_now(mut self, id: String, text: String) {
        self.stop();
        self.reading.set(Some((id.clone(), text.clone())));
        self.add(&id, &text);
    }

    /// Says a short line in the bot's voice, not part of any reply: "Working on it", "I need your
    /// OK…" (stage V5). Talking over it sets nothing aside.
    pub fn say(self, line: &str) {
        self.add(CUE, line);
    }

    /// Nothing playing and nothing waiting to be played.
    pub fn idle(&self) -> bool {
        self.playing.peek().is_none() && self.queue.peek().is_empty()
    }

    /// Whether there's a reply cut off to pick up again (stage V4c).
    pub fn can_pick_up(&self) -> bool {
        self.aside_of.read().is_some() && !self.set_aside.read().is_empty()
    }

    /// Goes on speaking the reply cut off, from the start of the piece cut off (stage V4c). Once
    /// it's all been heard, its mark goes. False if there's nothing to pick up.
    pub fn pick_up(mut self) -> bool {
        let Some((id, body)) = self.aside_of.peek().clone() else { return false };
        let pieces = std::mem::take(&mut *self.set_aside.write());
        if pieces.is_empty() {
            return false;
        }
        self.aside_of.set(None);
        stop_playing();
        self.queue.write().clear();
        self.playing.set(None);
        self.reading.set(Some((id.clone(), body)));
        self.resuming.set(Some(id.clone()));
        for piece in pieces {
            self.queue.write().push_back(Piece { id: id.clone(), text: piece, audio: Signal::new(Fetch::Idle) });
        }
        self.prepare();
        self.next();
        true
    }

    /// Tells Catbot how far into a reply the person heard, from what wasn't spoken (V4b), and
    /// keeps which reply it is, to pick up again (V4c).
    fn mark(mut self, id: &str, body: &str, unheard: &[String]) {
        let thread = self.thread.peek().clone();
        let Some(to) = cut_at(body, unheard) else { return };
        self.aside_of.set(Some((id.to_string(), body.to_string())));
        if thread.is_empty() || id.starts_with("optimistic-") {
            return;
        }
        let path = format!("/api/threads/{thread}/messages/{id}/spoken");
        spawn(async move {
            let _ = api::post(&path, &json!({ "to": to })).await;
        });
    }

    pub fn stop(mut self) {
        self.queue.write().clear();
        stop_playing();
        self.now.set(None);
        self.playing.set(None);
    }

    /// Queues the text's pieces, and starts speaking if nothing is.
    fn add(mut self, id: &str, text: &str) {
        for piece in all_pieces(text) {
            self.queue.write().push_back(Piece { id: id.to_string(), text: piece, audio: Signal::new(Fetch::Idle) });
        }
        self.prepare();
        if self.playing.peek().is_none() {
            self.next();
        }
    }

    /// Makes the audio for the next two pieces ahead of their turn.
    fn prepare(self) {
        let ahead: Vec<Piece> = self.queue.peek().iter().take(2).cloned().collect();
        let bot = self.bot.peek().clone();
        for piece in ahead {
            let mut audio = piece.audio;
            if !matches!(*audio.peek(), Fetch::Idle) {
                continue;
            }
            audio.set(Fetch::Asking);
            let (text, bot) = (piece.text.clone(), bot.clone());
            spawn(async move {
                let made = api::post_for_bytes("/api/voice/speak", &json!({ "text": text, "botId": bot })).await;
                audio.set(Fetch::Made(made));
            });
        }
    }

    fn next(mut self) {
        let Some(piece) = self.queue.write().pop_front() else {
            self.now.set(None);
            self.playing.set(None);
            // Picked up again and spoken to the end: heard, so its mark goes.
            if let Some(id) = self.resuming.write().take() {
                let thread = self.thread.peek().clone();
                if !thread.is_empty() {
                    spawn(async move {
                        let _ = api::post(&format!("/api/threads/{thread}/messages/{id}/spoken"), &json!({ "to": null })).await;
                    });
                }
            }
            return;
        };
        self.prepare();
        self.now.set(Some((piece.id.clone(), piece.text.clone())));
        self.playing.set(Some(piece.id.clone()));
        spawn(async move {
            let taken = |s: &Self| s.playing.peek().as_deref() != Some(piece.id.as_str());
            let made = loop {
                if let Fetch::Made(made) = &*piece.audio.peek() {
                    break made.clone();
                }
                if taken(&self) {
                    return; // Stopped, or something else took over.
                }
                crate::events::pause(30).await;
            };
            match made {
                Ok((audio, kind)) => play(&audio, &kind).await,
                Err(err) => {
                    let mut problem = self.problem;
                    problem.set(Some(err));
                    self.queue.write().clear();
                }
            }
            if !taken(&self) {
                self.next();
            }
        });
    }
}

/// The complete pieces to speak in `text` past `from`, and where the next one starts (voice stage
/// V1). A sentence ends at . ! ? or … before a space or line break, a paragraph at a blank line,
/// and a code block at the line after its closing fence. A sentence under 24 characters waits to
/// be spoken with the next, so Catbot isn't asked for two words at a time.
pub fn ready_pieces(text: &str, from: usize) -> (Vec<String>, usize) {
    let mut pieces = Vec::new();
    let mut start = from.min(text.len());
    let mut fenced = text[..start].matches("```").count() % 2 == 1;
    let push = |pieces: &mut Vec<String>, piece: &str| {
        if piece.chars().any(char::is_alphanumeric) {
            pieces.push(piece.trim().to_string());
        }
    };
    let mut i = start;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with("```") {
            fenced = !fenced;
            if fenced {
                // A code block begins: what came before it is a piece of its own.
                if text[start..i].chars().any(char::is_alphanumeric) {
                    push(&mut pieces, &text[start..i]);
                    start = i;
                }
                i += 3;
                continue;
            }
            // It ends at the end of the fence's line, once that has arrived.
            let Some(end) = rest.find('\n') else { break };
            push(&mut pieces, &text[start..i + end + 1]);
            start = i + end + 1;
            i = start;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        let after = i + c.len_utf8();
        if !fenced {
            if rest.starts_with("\n\n") {
                push(&mut pieces, &text[start..i]);
                start = i + 2;
                i = start;
                continue;
            }
            if matches!(c, '.' | '!' | '?' | '…') && text[after..].chars().next().is_some_and(char::is_whitespace) && text[start..after].trim().chars().count() >= 24 {
                push(&mut pieces, &text[start..after]);
                start = after;
            }
        }
        i = after;
    }
    (pieces, start)
}

/// Where in `body` the `unheard` pieces (its last ones) begin, by their letters: what was heard
/// ends there. None when nothing went unheard.
fn cut_at(body: &str, unheard: &[String]) -> Option<usize> {
    let mut left: usize = unheard.iter().map(|p| p.chars().filter(|c| !c.is_whitespace()).count()).sum();
    if left == 0 {
        return None;
    }
    for (at, c) in body.char_indices().rev() {
        if c.is_whitespace() {
            continue;
        }
        left -= 1;
        if left == 0 {
            return Some(at);
        }
    }
    Some(0)
}

/// All of a finished text's pieces, the last unfinished one included.
fn all_pieces(text: &str) -> Vec<String> {
    let (mut pieces, upto) = ready_pieces(text, 0);
    let tail = text[upto..].trim();
    if tail.chars().any(char::is_alphanumeric) {
        pieces.push(tail.to_string());
    }
    pieces
}

/// Where `full` goes on past the `spoken` text it begins with, by its letters (the finished reply
/// may space things differently from the words that streamed in); None if it doesn't begin so.
fn past_spoken(full: &str, spoken: &str) -> Option<usize> {
    let mut want = spoken.chars().filter(|c| !c.is_whitespace()).peekable();
    want.peek()?;
    for (at, c) in full.char_indices() {
        if c.is_whitespace() {
            continue;
        }
        if want.next() != Some(c) {
            return None;
        }
        if want.peek().is_none() {
            return Some(at + c.len_utf8());
        }
    }
    None
}

/// Reads new replies aloud as they arrive (with voice reply on, or in voice chat). Replies already
/// there when the chat opened are left alone.
#[component]
pub fn Reader(replies: Vec<(String, String)>, loaded: bool, thread: String) -> Element {
    let info = use_context::<VoiceInfo>();
    let speaker = use_context::<Speaker>();
    let mut reading_in = speaker.thread;
    use_effect(use_reactive!(|thread| reading_in.set(thread)));
    let mut seen = use_signal(|| None::<HashSet<String>>);
    use_drop(move || speaker.stop());
    use_effect(use_reactive!(|replies, loaded| {
        if !loaded {
            return;
        }
        let first = seen.peek().is_none();
        if first {
            seen.set(Some(replies.iter().map(|(id, _)| id.clone()).collect()));
            return;
        }
        let new: Vec<(String, String)> = replies.iter().filter(|(id, _)| !seen.peek().as_ref().is_some_and(|s| s.contains(id))).cloned().collect();
        if new.is_empty() {
            return;
        }
        if let Some(s) = seen.write().as_mut() {
            s.extend(new.iter().map(|(id, _)| id.clone()));
        }
        if info.reply_on() || *speaker.chat_open.peek() {
            for (id, text) in new {
                speaker.read(id, text);
            }
        }
    }));
    rsx! {}
}

/// Speaks a reply while it's being written, a sentence at a time (voice stage V1), when replies
/// are read aloud or voice chat is open.
#[component]
pub fn LiveReader(live: Signal<Option<crate::live::Live>>) -> Element {
    let info = use_context::<VoiceInfo>();
    let speaker = use_context::<Speaker>();
    use_effect(move || {
        let now = live.read();
        let Some(turn) = now.as_ref() else { return };
        if turn.text.is_empty() || !(info.reply_on() || *speaker.chat_open.peek()) {
            return;
        }
        speaker.hear_live(&turn.started.to_bits().to_string(), &turn.text);
    });
    rsx! {}
}

/// The speaker button beside a reply: reads it (again), or stops it.
#[component]
pub fn SpeakButton(id: String, text: String) -> Element {
    let info = use_context::<VoiceInfo>();
    let Some(speaker) = try_use_context::<Speaker>() else { return rsx! {} };
    if !(info.reply_on() || info.listen_on()) || id == "live" {
        return rsx! {};
    }
    let on = speaker.playing.read().as_deref() == Some(id.as_str());
    let label = if on { "Stop reading" } else { "Read aloud" };
    let class = if on {
        "flex size-6 shrink-0 items-center justify-center self-end rounded-md text-accent"
    } else {
        "flex size-6 shrink-0 items-center justify-center self-end rounded-md text-ink-tertiary opacity-0 transition-opacity hover:bg-raised hover:text-ink group-hover:opacity-100 focus:opacity-100"
    };
    rsx! {
        button { r#type: "button", "aria-label": "{label}", title: "{label}", "data-speak": "{id}", class,
            onclick: move |_| if on { speaker.stop() } else { speaker.read_now(id.clone(), text.clone()) },
            Icon { name: "volume", size: 14 }
        }
    }
}

/// Opens the microphone (no ear: it records until stopped).
async fn open_mic() -> Result<(), String> {
    ready_js();
    let mut ev = document::eval(
        r#"try { await window.catbotVoice.open(false); dioxus.send(""); }
           catch (e) { dioxus.send((e && e.name === "NotAllowedError") ? "denied" : String((e && e.message) || e)); }"#,
    );
    match ev.recv::<String>().await {
        Ok(said) if said.is_empty() => Ok(()),
        Ok(said) => Err(mic_problem(&said)),
        Err(_) => Err("The microphone didn't start.".into()),
    }
}

/// What the microphone refusal says, and how it's known again (stage 36.26).
const MIC_DENIED: &str = "Catbot isn't allowed to use the microphone.";

/// A microphone refusal, which on the phone gets "Open settings".
pub fn mic_denied(said: &str) -> bool {
    said.starts_with(MIC_DENIED)
}

/// On the phone: a way to Catbot's page in Android's settings, beside a microphone refusal.
#[component]
pub fn MicSettings(said: String) -> Element {
    if !cfg!(target_os = "android") || !mic_denied(&said) {
        return rsx! {};
    }
    rsx! {
        button { r#type: "button", "data-mic-settings": true,
            class: "shrink-0 rounded-lg px-2 py-0.5 text-[13px] font-semibold text-danger ring-1 ring-inset ring-danger/40 hover:bg-danger/10",
            onclick: move |_| {
                #[cfg(target_os = "android")]
                let _ = crate::android::open_app_settings();
            },
            "Open settings"
        }
    }
}

fn mic_problem(said: &str) -> String {
    if said == "denied" {
        if cfg!(target_os = "android") {
            format!("{MIC_DENIED} Tap Open settings, then Permissions › Microphone › Allow, and come back.")
        } else {
            format!("{MIC_DENIED} Allow it for this app or page, then try again.")
        }
    } else if said.contains("mediaDevices") || said.contains("undefined") {
        "This window can't reach a microphone. In a browser, Catbot needs to be opened on this computer (localhost) or over https.".into()
    } else {
        format!("The microphone didn't start: {said}")
    }
}

/// What was recorded, written out by Catbot (here or online, as set).
async fn words_in(wav_b64: &str) -> Result<String, String> {
    let bytes = b64_decode(wav_b64);
    let answer = api::upload("/api/voice/listen", "speech.wav", "audio/wav", bytes).await?;
    Ok(answer["text"].as_str().unwrap_or_default().trim().to_string())
}

/// The microphone beside Send: tap to talk, tap again to stop; the words then go to `on_words`.
#[component]
pub fn MicButton(disabled: bool, on_words: EventHandler<String>, on_problem: EventHandler<String>) -> Element {
    let mut recording = use_signal(|| false);
    let mut writing = use_signal(|| false);
    use_drop(move || {
        if *recording.peek() {
            document::eval("window.catbotVoice && window.catbotVoice.close();");
        }
    });
    let toggle = move |_| {
        if writing() {
            return;
        }
        if !recording() {
            spawn(async move {
                match open_mic().await {
                    Ok(()) => recording.set(true),
                    Err(err) => on_problem.call(err),
                }
            });
            return;
        }
        recording.set(false);
        writing.set(true);
        spawn(async move {
            let mut ev = document::eval("const V = window.catbotVoice; const w = V.wav(); V.close(); dioxus.send(w);");
            let wav = ev.recv::<String>().await.unwrap_or_default();
            match words_in(&wav).await {
                Ok(words) if words.is_empty() => on_problem.call("Catbot didn't catch any words.".into()),
                Ok(words) => on_words.call(words),
                Err(err) => on_problem.call(err),
            }
            writing.set(false);
        });
    };
    let (label, class) = if recording() {
        ("Stop and write out", "flex size-7 shrink-0 animate-pulse items-center justify-center rounded-full bg-danger text-white")
    } else if writing() {
        ("Writing out what you said", "flex size-7 shrink-0 items-center justify-center rounded-full bg-ink/[0.06] text-ink-tertiary")
    } else {
        ("Talk", "flex size-7 shrink-0 items-center justify-center rounded-full bg-ink/[0.06] text-ink-tertiary ring-[0.5px] ring-inset ring-ink/[0.08] hover:bg-ink/[0.09] hover:text-ink disabled:opacity-40")
    };
    rsx! {
        button { r#type: "button", "aria-label": "{label}", title: "{label}", "data-mic": if recording() { "recording" } else if writing() { "writing" } else { "idle" }, disabled: disabled || writing(), class, onclick: toggle,
            if writing() {
                span { class: "inline-block size-3.5 animate-spin rounded-full border-2 border-ink-tertiary border-t-transparent" }
            } else {
                Icon { name: "mic", size: 15 }
            }
        }
    }
}

/// The id of a spoken line that's no reply's (stage V5).
const CUE: &str = "cue";

/// What voice chat says while a bot works with nothing to say (stage V5): the first time, and
/// again after a long while.
fn busy_line(times: u32) -> &'static str {
    if times == 0 { "Working on it." } else { "Still working on it." }
}

/// How long a bot works in silence before the cue, and between cues after that, in half-seconds.
const FIRST_CUE: u32 = 8;
const NEXT_CUE: u32 = 90;

/// What voice chat says when a bot is waiting on the person (stage V5): its approval card, or its
/// questions.
pub fn waiting_line(tool: Option<&str>, questions: bool) -> String {
    if questions {
        "I have a question for you. It's on the screen.".to_string()
    } else {
        format!("I need your OK to {}. It's on the screen.", crate::chat::tool_phrase(tool))
    }
}

/// A soft two-note sound, made in the page (no file), for "A soft sound" while a bot works.
const SOFT_SOUND: &str = r#"(function(){try{var C=window.AudioContext||window.webkitAudioContext;var c=window.__catbotCue||(window.__catbotCue=new C());var t=c.currentTime;[[659.25,0],[880,0.16]].forEach(function(n){var o=c.createOscillator(),g=c.createGain();o.type="sine";o.frequency.value=n[0];g.gain.setValueAtTime(0,t+n[1]);g.gain.linearRampToValueAtTime(0.06,t+n[1]+0.03);g.gain.exponentialRampToValueAtTime(0.0001,t+n[1]+0.45);o.connect(g);g.connect(c.destination);o.start(t+n[1]);o.stop(t+n[1]+0.5);});}catch(e){}})();"#;

/// Whether what was said asks the bot to go on where it was cut off (stage V4c): a short line
/// such as "keep going", "go on", "where were you" or "pick up where I interrupted you".
fn asks_to_pick_up(said: &str) -> bool {
    let words: Vec<String> = said
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if words.is_empty() || words.len() > 9 {
        return false;
    }
    let line = words.join(" ");
    let line = ["sorry ", "okay ", "ok ", "oh ", "please ", "yeah ", "yes "].iter().fold(line, |l, start| l.strip_prefix(start).map(str::to_string).unwrap_or(l));
    let line = line.strip_suffix(" please").unwrap_or(&line).to_string();
    const WHOLE: [&str; 9] = ["keep going", "go on", "continue", "carry on", "where were you", "you were saying", "resume", "pick up", "pick it up"];
    const PART: [&str; 5] = ["pick up where", "pick up from where", "where you left off", "where i interrupted", "where you were"];
    WHOLE.contains(&line.as_str()) || PART.iter().any(|p| line.contains(p))
}

/// Whether talking over a bot cuts in, by the setting (stage V4a).
fn cuts_in(talk_over: &str) -> bool {
    talk_over != "off"
}

/// Whether voice chat's microphone rests: while the bot thinks, and while it speaks if talking
/// over it is Off (stage V4a). Otherwise it listens.
fn mic_rests(playing: bool, waiting: bool, talk_over: &str) -> bool {
    if playing { !cuts_in(talk_over) } else { waiting }
}

/// Voice chat's microphone on its way to Catbot: what the page has handed over since the last
/// send, and whether the microphone rested before it.
#[derive(Default)]
struct Ear {
    audio: Vec<u8>,
    fresh: bool,
    closed: bool,
}

/// Where voice chat is.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Starting,
    Listening,
    Hearing,
    Waiting,
    Problem(String),
}

/// Voice chat, in place of the message box: Catbot listens, sends what was said when the person
/// stops, reads the reply, and listens again. Mute stops it hearing the room; End closes it.
#[component]
pub fn VoiceChat(bot_id: String, thread: String, name: String, working: bool, #[props(default)] waiting_on: Option<(String, String)>) -> Element {
    let mut state = use_context::<Signal<State>>();
    let speaker = use_context::<Speaker>();
    let info = use_context::<VoiceInfo>();
    // While the bot works with nothing to say, a cue (stage V5); and when it waits on the person,
    // it says so, once per card.
    let busy_cue = info.busy_cue();
    let mut now_working = use_signal(|| false);
    let mut cue_kind = use_signal(String::new);
    let mut asking_on = use_signal(|| None::<String>);
    let mut said_for = use_signal(|| None::<String>);
    use_effect(use_reactive!(|working, busy_cue, waiting_on| {
        now_working.set(working);
        cue_kind.set(busy_cue.clone());
        asking_on.set(waiting_on.as_ref().map(|(id, _)| id.clone()));
        if let Some((id, line)) = waiting_on
            && said_for.peek().as_deref() != Some(id.as_str())
        {
            said_for.set(Some(id.clone()));
            speaker.say(&line);
        }
    }));
    let talk_over = info.talk_over();
    let over = use_signal(String::new);
    let after_noise = info.pick_up_after_noise();
    let mut noise_picks_up = use_signal(|| true);
    use_effect(use_reactive!(|after_noise| noise_picks_up.set(after_noise)));
    let mut phase = use_signal(|| Phase::Starting);
    let mut muted = use_signal(|| false);
    let mut heard_words = use_signal(String::new);
    let target = use_signal(|| (bot_id.clone(), thread.clone()));
    // The cue while it works with nothing to say (stage V5): after four seconds of quiet, then
    // after every 45 more. Not while it waits on the person: that it says itself.
    use_hook(move || {
        spawn(async move {
            let (mut quiet, mut times) = (0u32, 0u32);
            loop {
                crate::events::pause(500).await;
                let busy = *now_working.peek() && *phase.peek() == Phase::Waiting && asking_on.peek().is_none();
                if !busy {
                    (quiet, times) = (0, 0);
                    continue;
                }
                if !speaker.idle() {
                    quiet = 0;
                    continue;
                }
                quiet += 1;
                if quiet >= if times == 0 { FIRST_CUE } else { NEXT_CUE } {
                    quiet = 0;
                    match cue_kind.peek().as_str() {
                        "line" => speaker.say(busy_line(times)),
                        "sound" => {
                            document::eval(SOFT_SOUND);
                        }
                        _ => {}
                    }
                    times += 1;
                }
            }
        });
    });
    // The microphone, streamed to Catbot's voice detector (stage V3b): the page hands over each
    // piece, they're sent in order, as many at once as built up while the last was on its way,
    // and Catbot says when you've started and when you've finished (and what you said).
    let ear: std::rc::Rc<std::cell::RefCell<Ear>> = use_hook(Default::default);
    let ear_id = use_hook(crate::live::send_id);
    let mut go_now = use_signal(|| false);
    {
        let ear = ear.clone();
        let ear_id = ear_id.clone();
        use_hook(move || {
            ready_js();
            let gathering = ear.clone();
            spawn(async move {
                let mut ev = document::eval(
                    r#"const V = window.catbotVoice; V.emit = (m) => dioxus.send(m);
                       try { await V.open(true); dioxus.send({ kind: "open" }); }
                       catch (e) { dioxus.send({ kind: "problem", text: (e && e.name === "NotAllowedError") ? "denied" : String((e && e.message) || e) }); }
                       await new Promise(() => {});"#,
                );
                while let Ok(m) = ev.recv::<Value>().await {
                    match m["kind"].as_str().unwrap_or_default() {
                        "open" => phase.set(Phase::Listening),
                        "problem" => phase.set(Phase::Problem(mic_problem(m["text"].as_str().unwrap_or_default()))),
                        "pcm" => {
                            let mut ear = gathering.borrow_mut();
                            if m["fresh"] == true {
                                ear.audio.clear();
                                ear.fresh = true;
                            }
                            ear.audio.extend(b64_decode(m["pcm"].as_str().unwrap_or_default()));
                        }
                        _ => {}
                    }
                }
            });
            spawn(async move {
                let mut heard_over = 0u8;
                // Cut in on the bot, and nothing said since: a wordless "said" is a false alarm.
                let mut cut_lately = false;
                loop {
                    crate::events::pause(120).await;
                    let (pcm, fresh, now) = {
                        let mut taken = ear.borrow_mut();
                        if taken.closed {
                            break;
                        }
                        let now = *go_now.peek();
                        if taken.audio.is_empty() && !now {
                            continue;
                        }
                        // Over a minute of audio waiting: the line is too slow; start afresh.
                        if taken.audio.len() > 16_000 * 2 * 60 {
                            taken.audio.clear();
                            taken.fresh = true;
                            continue;
                        }
                        let fresh = std::mem::take(&mut taken.fresh);
                        (b64_encode(&std::mem::take(&mut taken.audio)), fresh, now)
                    };
                    if now {
                        go_now.set(false);
                    }
                    let body = json!({ "id": ear_id, "pcm": pcm, "fresh": fresh, "now": now });
                    let heard = match api::post("/api/voice/hear", &body).await {
                        Ok(heard) => heard,
                        Err(err) => {
                            phase.set(Phase::Problem(err));
                            continue;
                        }
                    };
                    let current = phase.peek().clone();
                    let talking = heard["state"] == "talking";
                    // Talking over the bot (stage V4a): heard twice running, to be sure it's you.
                    heard_over = if talking && speaker.playing.peek().is_some() { heard_over + 1 } else { 0 };
                    if heard_over >= 2 && cuts_in(&over.peek()) {
                        heard_over = 0;
                        cut_lately = true;
                        speaker.cut_in();
                        heard_words.set(String::new());
                        phase.set(Phase::Hearing);
                        if *over.peek() == "stop" {
                            let (bot, thread) = target.peek().clone();
                            let _ = api::post(&format!("/api/bots/{bot}/interrupt"), &json!({ "threadId": thread })).await;
                        }
                        continue;
                    }
                    match heard["state"].as_str().unwrap_or_default() {
                        "talking" if current == Phase::Listening => phase.set(Phase::Hearing),
                        "quiet" if current == Phase::Hearing => phase.set(Phase::Listening),
                        "said" if matches!(current, Phase::Listening | Phase::Hearing) => {
                            let words = heard["text"].as_str().unwrap_or_default().trim().to_string();
                            // Cut in with no words (a cough, a door): it goes on by itself after a
                            // moment, if that's on (stage V4c).
                            if words.is_empty() {
                                if cut_lately && *noise_picks_up.peek() && speaker.can_pick_up() {
                                    crate::events::pause(600).await;
                                    if speaker.pick_up() {
                                        cut_lately = false;
                                        phase.set(Phase::Waiting);
                                        continue;
                                    }
                                }
                                phase.set(Phase::Listening);
                                continue;
                            }
                            cut_lately = false;
                            // "Keep going", "pick up where I interrupted you": picked up by Catbot
                            // itself, no call to the bot (stage V4c).
                            if asks_to_pick_up(&words) && speaker.can_pick_up() && speaker.pick_up() {
                                heard_words.set(words);
                                phase.set(Phase::Waiting);
                                continue;
                            }
                            document::eval("window.catbotVoice.pause(true);");
                            heard_words.set(words.clone());
                            phase.set(Phase::Waiting);
                            let (bot, thread) = target.peek().clone();
                            let send = crate::live::send_id();
                            state.write().sending(&thread, crate::live::optimistic(&words, &send, crate::chat::js_now(), Vec::new()));
                            let body = json!({ "text": words, "threadId": thread, "sendId": send, "attachments": [] });
                            if let Err(err) = api::post(&format!("/api/bots/{bot}/messages"), &body).await {
                                state.write().unsend(&thread, &send);
                                phase.set(Phase::Problem(err));
                            }
                        }
                        _ => {}
                    }
                }
            });
        });
    }
    let mut open = speaker.chat_open;
    let closing = (ear.clone(), ear_id.clone());
    use_drop(move || {
        document::eval("window.catbotVoice && window.catbotVoice.close();");
        closing.0.borrow_mut().closed = true;
        let id = closing.1.clone();
        spawn(async move {
            let _ = api::post("/api/voice/hear/close", &json!({ "id": id })).await;
        });
        speaker.stop();
        open.set(false);
    });
    // The bot done and nothing left to read: listen again. While the bot thinks, the microphone
    // rests; while it speaks, it listens for you talking over it, unless that's Off (stage V4a).
    let playing = speaker.playing.read().is_some();
    let now = phase();
    let mut over_now = over;
    use_effect(use_reactive!(|working, playing, now, talk_over| {
        over_now.set(talk_over.clone());
        if now == Phase::Waiting && !working && !playing {
            phase.set(Phase::Listening);
        }
        let rest = mic_rests(playing, now == Phase::Waiting, &talk_over);
        document::eval(&format!("window.catbotVoice && window.catbotVoice.pause({rest});"));
    }));
    let toggle_mute = move |_| {
        let on = !muted();
        muted.set(on);
        document::eval(&format!("window.catbotVoice && window.catbotVoice.mute({on});"));
        if !on && *phase.peek() == Phase::Hearing {
            phase.set(Phase::Listening);
        }
    };
    let (status, orb) = match (&now, muted(), playing) {
        (Phase::Problem(_), _, _) => ("Voice chat stopped".to_string(), "bg-danger/20"),
        (_, _, true) => (format!("{name} is speaking"), "animate-pulse bg-accent scale-110"),
        (_, true, _) => ("Muted: Catbot isn't listening".to_string(), "bg-control"),
        (Phase::Starting, _, _) => ("Opening the microphone…".to_string(), "bg-control animate-pulse"),
        (Phase::Listening, _, _) => ("Listening".to_string(), "bg-accent/40 animate-pulse"),
        (Phase::Hearing, _, _) => ("Hearing you… (tap the circle when you're done)".to_string(), "bg-accent scale-110"),
        (Phase::Waiting, _, _) => (format!("{name} is thinking…"), "bg-accent/60 animate-pulse"),
    };
    let problem = match &now {
        Phase::Problem(p) => Some(p.clone()),
        _ => speaker.problem.read().clone(),
    };
    let mute_label = if muted() { "Unmute" } else { "Mute" };
    let (orb_icon, mute_icon): (&'static str, &'static str) = if muted() { ("mic-off", "mic-off") } else { ("audio-lines", "mic") };
    let mute_class = if muted() {
        "flex h-11 items-center gap-2 rounded-full bg-danger px-4 text-[14px] font-medium text-white"
    } else {
        "flex h-11 items-center gap-2 rounded-full bg-raised px-4 text-[14px] font-medium text-ink ring-1 ring-ink/10 hover:bg-raised-hover"
    };
    rsx! {
        div { class: "pointer-events-none relative shrink-0 px-5 pb-3",
            div { class: "chat-column pointer-events-auto relative w-full",
                div { "data-voice-chat": true, "data-voice-phase": "{status}", class: "flex flex-col items-center gap-3 rounded-[22px] bg-composer px-4 py-4 ring-1 ring-ink/[0.08] shadow-sm",
                    // Tapped while you're talking: go ahead now, without waiting out the pause.
                    button {
                        r#type: "button",
                        "data-voice-orb": true,
                        "aria-label": if now == Phase::Hearing { "Send what I've said now" } else { "Voice chat" },
                        disabled: now != Phase::Hearing,
                        class: "flex size-16 items-center justify-center rounded-full transition-transform duration-300 disabled:cursor-default {orb}",
                        onclick: move |_| go_now.set(true),
                        span { class: "text-ink", Icon { name: orb_icon, size: 26 } }
                    }
                    p { role: "status", class: "text-[14px] font-medium text-ink", "{status}" }
                    if !heard_words().is_empty() {
                        p { class: "max-w-full truncate text-[12px] text-ink-tertiary", "You said: {heard_words}" }
                    }
                    if let Some(p) = problem {
                        p { role: "alert", class: "text-center text-[12px] text-danger", "{p}" }
                        MicSettings { said: p.clone() }
                    }
                    div { class: "flex items-center gap-2",
                        button { r#type: "button", "data-voice-mute": if muted() { "on" } else { "off" }, "aria-pressed": "{muted()}", class: mute_class, onclick: toggle_mute,
                            Icon { name: mute_icon, size: 16 }
                            "{mute_label}"
                        }
                        if playing {
                            button { r#type: "button", "data-voice-skip": true, class: "flex h-11 items-center gap-2 rounded-full bg-raised px-4 text-[14px] text-ink ring-1 ring-ink/10 hover:bg-raised-hover", onclick: move |_| speaker.cut_in(), "Stop speaking" }
                        } else if speaker.can_pick_up() {
                            button { r#type: "button", "data-voice-pick-up-now": true, class: "flex h-11 items-center gap-2 rounded-full bg-raised px-4 text-[14px] text-ink ring-1 ring-ink/10 hover:bg-raised-hover",
                                onclick: move |_| {
                                    if speaker.pick_up() {
                                        phase.set(Phase::Waiting);
                                    }
                                },
                                "Pick up"
                            }
                        }
                        button { r#type: "button", "data-voice-end": true, class: "flex h-11 items-center gap-2 rounded-full bg-raised px-4 text-[14px] text-ink ring-1 ring-ink/10 hover:bg-raised-hover", onclick: move |_| open.set(false),
                            Icon { name: "x", size: 16 }
                            "End"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_spoken_a_sentence_at_a_time() {
        let text = "Sure, I can help with that today. Here is the plan for the ogre heads.\n\nFirst";
        let (pieces, upto) = ready_pieces(text, 0);
        assert_eq!(pieces, ["Sure, I can help with that today.", "Here is the plan for the ogre heads."]);
        assert_eq!(&text[upto..], "First", "the unfinished sentence waits");
        // Short sentences wait for company; decimals and a sentence still being written don't cut.
        assert_eq!(ready_pieces("Ok. Yes. Version 3.5 is out", 0).0, Vec::<String>::new());
        // Code is one piece, once its fence has closed; nothing is cut inside it.
        let code = "Run this one first, then the next:\n```\nlet x = 1. Then\n```\nThat should be all of it.\n";
        let (pieces, _) = ready_pieces(code, 0);
        assert_eq!(pieces, ["Run this one first, then the next:", "```\nlet x = 1. Then\n```", "That should be all of it."]);
        assert!(ready_pieces("Look:\n```\nlet x = 1. And more", 0).0.iter().all(|p| !p.contains("let x")), "an open block waits");
        // Going on from where it got to.
        let (more, _) = ready_pieces(text, upto);
        assert!(more.is_empty());
        assert_eq!(all_pieces(text).last().map(String::as_str), Some("First"));
    }

    #[test]
    fn a_finished_reply_goes_on_from_what_was_spoken() {
        let full = "Hello there, this is the first sentence.\n\nAnd this is the rest of it.";
        // Streamed without the blank line between two parts of the reply.
        assert_eq!(past_spoken(full, "Hello there, this is the first sentence.").map(|at| full[at..].trim()), Some("And this is the rest of it."));
        assert_eq!(past_spoken(full, ""), None);
        assert_eq!(past_spoken(full, "Something else entirely"), None);
    }

    #[test]
    fn the_wait_before_answering_reads_plainly() {
        assert_eq!(wait_words(800), "0.8 seconds");
        assert_eq!(wait_words(1_000), "1 second");
        assert_eq!(wait_words(30_000), "30 seconds");
        assert_eq!(wait_words(60_000), "1 minute");
        assert_eq!(wait_words(90_000), "1 minute 30 seconds");
        assert_eq!(wait_words(300_000), "5 minutes");
        assert_eq!((WAITS.first(), WAITS.last()), (Some(&800), Some(&300_000)), "the server's bounds");
        assert!(WAITS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn a_working_bot_says_so_and_a_waiting_one_says_what_for() {
        assert_eq!((busy_line(0), busy_line(1), busy_line(4)), ("Working on it.", "Still working on it.", "Still working on it."));
        assert_eq!(waiting_line(Some("Bash"), false), "I need your OK to run a command. It's on the screen.");
        assert_eq!(waiting_line(None, true), "I have a question for you. It's on the screen.");
        const { assert!(FIRST_CUE * 500 == 4000 && NEXT_CUE * 500 == 45000) };
    }

    #[test]
    fn picking_up_again_is_asked_for_in_a_few_words() {
        for said in ["Keep going.", "go on", "Sorry, go on", "Pick up where I interrupted you.", "pick up from where I interrupted you", "Where were you?", "Okay, continue please", "carry on where you left off"] {
            assert!(asks_to_pick_up(said), "{said}");
        }
        for said in ["", "Go on and tell me about the build instead of the tests", "keep going with the plan but use the second option", "What's next?", "Stop"] {
            assert!(!asks_to_pick_up(said), "{said}");
        }
    }

    #[test]
    fn where_a_reply_was_cut_off_is_found_from_what_went_unheard() {
        let body = "The build passed.  The tests are next,\nand then the notes.";
        let unheard = vec!["The tests are next,\nand then the notes.".to_string()];
        assert_eq!(cut_at(body, &unheard), body.find("The tests"));
        let all = all_pieces(body);
        assert_eq!(cut_at(body, &all), Some(0));
        assert_eq!(cut_at(body, &[]), None);
        assert_eq!(cut_at("Héllo wörld.", &["wörld.".to_string()]), Some("Héllo ".len()));
    }

    #[test]
    fn talking_over_a_bot_keeps_the_microphone_open_unless_off() {
        // Speaking: the microphone listens for you cutting in, unless that's Off.
        assert!(!mic_rests(true, true, "keep") && !mic_rests(true, false, "stop"));
        assert!(mic_rests(true, true, "off"));
        // Thinking: it rests, whatever the setting; listening for you: it's open.
        assert!(mic_rests(false, true, "keep") && mic_rests(false, true, "off"));
        assert!(!mic_rests(false, false, "off"));
        assert!(cuts_in("keep") && cuts_in("stop") && !cuts_in("off"));
    }

    #[test]
    fn a_microphone_refusal_is_known() {
        assert!(mic_denied(&mic_problem("denied")));
        assert!(!mic_denied(&mic_problem("NotFoundError")));
    }

    #[test]
    fn base64_goes_both_ways() {
        for text in ["", "a", "ab", "abc", "RIFF\u{0}\u{1}\u{ff}voice"] {
            let bytes = text.as_bytes();
            assert_eq!(b64_decode(&b64_encode(bytes)), bytes);
        }
        assert_eq!(b64_encode(b"Catbot"), "Q2F0Ym90");
        assert_eq!(b64_encode(b"Cat"), "Q2F0");
        assert_eq!(b64_encode(b"Ca"), "Q2E=");
    }
}
