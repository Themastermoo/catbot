//! Settings › Import & export › Import from MausBot (stage 36.11): Catbot looks at the MausBot
//! installation on this computer, shows what it would bring over, and brings the bots ticked
//! over with what surrounds them. Chats and keys stay behind, and MausBot isn't changed.

use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::api;
use crate::live::State;

const HEADING: &str = "text-[13px] font-semibold uppercase tracking-wide text-ink-tertiary";
const BUTTON: &str = "rounded-lg bg-control px-3 py-1.5 text-[13px] font-medium text-ink hover:bg-raised disabled:opacity-50";
const PRIMARY: &str = "rounded-lg bg-accent px-3 py-1.5 text-[13px] font-semibold text-white disabled:opacity-50";

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A size in words: "12 KB", "3.4 MB", "1.2 GB".
fn size(bytes: u64) -> String {
    match bytes {
        b if b < 1024 * 1024 => format!("{} KB", b.div_ceil(1024)),
        b if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / 1024.0 / 1024.0),
        b => format!("{:.1} GB", b as f64 / 1024.0 / 1024.0 / 1024.0),
    }
}

#[component]
pub fn MausBotImport() -> Element {
    let state = use_context::<Signal<State>>();
    let mut plan = use_signal(|| None::<Value>);
    let mut leave = use_signal(Vec::<String>::new);
    let mut chief = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut said = use_signal(|| None::<String>);
    let mut problem = use_signal(|| None::<String>);

    let look = move |_| {
        busy.set(true);
        problem.set(None);
        said.set(None);
        spawn(async move {
            match api::get("/api/mausbot").await {
                Ok(found) => {
                    // What already came over stays left out; a Chief is taken only when there's none here.
                    let done: Vec<String> = found["bots"].as_array().into_iter().flatten().filter(|b| b["imported"] == true).filter_map(|b| b["key"].as_str().map(str::to_string)).collect();
                    leave.set(done);
                    chief.set(!state.peek().bots.iter().any(|b| b.chief));
                    plan.set(Some(found));
                }
                Err(err) => problem.set(Some(err)),
            }
            busy.set(false);
        });
    };
    let bring = move |_| {
        busy.set(true);
        problem.set(None);
        let body = json!({ "leaveOut": *leave.peek(), "makeChief": *chief.peek() });
        spawn(async move {
            match api::post("/api/mausbot/import", &body).await {
                Ok(answer) => {
                    let bots: Vec<String> = answer["bots"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|b| {
                            let mut parts = Vec::new();
                            let files = b["files"].as_u64().unwrap_or(0);
                            if files > 0 {
                                parts.push(format!("{} copied", count(files, "file", "files")));
                            }
                            let skills = b["skills"].as_array().map(Vec::len).unwrap_or(0) as u64;
                            if skills > 0 {
                                parts.push(count(skills, "skill", "skills"));
                            }
                            let schedules = b["schedules"].as_u64().unwrap_or(0);
                            if schedules > 0 {
                                parts.push(format!("{} paused", count(schedules, "trigger", "triggers")));
                            }
                            let name = b["name"].as_str().unwrap_or("A bot");
                            if parts.is_empty() { name.to_string() } else { format!("{name} ({})", parts.join(", ")) }
                        })
                        .collect();
                    let mut line = if bots.is_empty() { "Nothing new to bring over.".to_string() } else { format!("Brought over: {}.", bots.join("; ")) };
                    let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    let channels = list(&answer["channels"]);
                    if !channels.is_empty() {
                        line.push_str(&format!(" Channels: {channels}."));
                    }
                    let departments = list(&answer["departments"]);
                    if !departments.is_empty() {
                        line.push_str(&format!(" Departments: {departments}."));
                    }
                    if let Some(name) = answer["chief"].as_str() {
                        line.push_str(&format!(" {name} is your Chief of Staff."));
                    }
                    if !bots.is_empty() {
                        line.push_str(" Each one asks before it acts; switch on the triggers you want in Triggers.");
                    }
                    said.set(Some(line));
                    plan.set(None);
                }
                Err(err) => problem.set(Some(err)),
            }
            busy.set(false);
        });
    };

    let offered = plan().map(|p| p["bots"].as_array().into_iter().flatten().filter(|b| b["imported"] != true).count()).unwrap_or(0);
    let ticked = plan().map(|p| p["bots"].as_array().into_iter().flatten().filter(|b| b["imported"] != true && !leave.read().iter().any(|k| b["key"].as_str() == Some(k))).count()).unwrap_or(0);

    rsx! {
        section { class: "flex flex-col gap-3", "data-mausbot-import": true,
            h2 { class: HEADING, "Import from MausBot" }
            p { class: "text-[13px] leading-relaxed text-ink-secondary",
                "Catbot looks at the MausBot on this computer and brings its bots over with what surrounds them: instructions, roles, pictures, AI, memory, skills, routines, work folders, channels and teams. You'll see what it would bring first. Chats and keys stay behind, and MausBot isn't changed."
            }
            match plan() {
                None => rsx! {
                    button { r#type: "button", class: "self-start {BUTTON}", "data-mausbot-start": true, disabled: busy(), onclick: look,
                        if busy() { "Looking…" } else { "Import from MausBot" }
                    }
                },
                Some(found) if found["found"] != true => rsx! {
                    p { class: "text-[13px] text-ink-secondary", "data-mausbot-none": true,
                        "No MausBot bots found in {found[\"folder\"].as_str().unwrap_or_default()}."
                    }
                    button { r#type: "button", class: "self-start {BUTTON}", onclick: move |_| plan.set(None), "Close" }
                },
                Some(found) => rsx! {
                    Review { plan: found.clone(), leave, chief }
                    div { class: "flex gap-2",
                        button { r#type: "button", class: PRIMARY, "data-mausbot-bring": true, disabled: busy() || ticked == 0, onclick: bring,
                            if busy() { "Bringing them over…" } else if offered == 0 { "All here already" } else { "Bring {count(ticked as u64, \"bot\", \"bots\")} over" }
                        }
                        button { r#type: "button", class: BUTTON, disabled: busy(), onclick: move |_| plan.set(None), "Close" }
                    }
                },
            }
            if let Some(line) = said() {
                p { class: "text-[13px] text-ink", "data-mausbot-made": true, "{line}" }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
        }
    }
}

/// What would come over: each bot (each can be left out), the channels and teams, and the Chief.
#[component]
fn Review(plan: Value, leave: Signal<Vec<String>>, chief: Signal<bool>) -> Element {
    let bots = plan["bots"].as_array().cloned().unwrap_or_default();
    let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let channels: Vec<String> = plan["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["imported"] != true)
        .map(|c| format!("{} ({})", c["name"].as_str().unwrap_or("a channel"), list(&c["members"])))
        .collect();
    let teams = list(&plan["teams"]);
    let head = plan["chief"]["name"].as_str().map(str::to_string);
    let head_key = plan["chief"]["key"].as_str().unwrap_or_default().to_string();
    let head_coming = head.is_some() && !leave.read().contains(&head_key);
    rsx! {
        div { class: "flex flex-col gap-3 rounded-xl border border-hairline/50 p-3", "data-mausbot-review": true,
            p { class: "text-[12px] text-ink-tertiary", "From {plan[\"folder\"].as_str().unwrap_or_default()}" }
            for bot in bots {
                {
                    let key = bot["key"].as_str().unwrap_or_default().to_string();
                    let here = bot["imported"] == true;
                    let kept = !here && !leave.read().contains(&key);
                    let name = bot["name"].as_str().unwrap_or_default().to_string();
                    let title = bot["title"].as_str().unwrap_or_default().to_string();
                    let about = bot["about"].as_str().unwrap_or_default().to_string();
                    let color = bot["color"].as_str().unwrap_or("blue").to_string();
                    let taken = bot["nameTaken"] == true;
                    let ai = bot["ai"].as_str().unwrap_or_default().to_string();
                    let team = bot["team"].as_str().map(|t| if bot["chief"] == true { format!("{t}, as its chief") } else { t.to_string() });
                    let files = bot["files"].as_u64().unwrap_or(0);
                    let folder = (files > 0).then(|| format!("{} ({})", count(files, "file", "files"), size(bot["bytes"].as_u64().unwrap_or(0))));
                    let keys = bot["keyFiles"].as_u64().unwrap_or(0);
                    let skills = list(&bot["skills"]);
                    let schedules: Vec<String> = bot["schedules"].as_array().into_iter().flatten().map(|s| format!("{} ({})", s["name"].as_str().unwrap_or("routine"), s["when"].as_str().unwrap_or("?"))).collect();
                    let others = bot["otherRoutines"].as_u64().unwrap_or(0);
                    rsx! {
                        div { key: "{key}", class: if here { "flex items-start gap-2 opacity-60" } else { "flex items-start gap-2" },
                            input { r#type: "checkbox", class: "mt-1", checked: kept, disabled: here, "data-mausbot-bot": "{name}",
                                onchange: move |_| {
                                    let mut list = leave.write();
                                    match list.iter().position(|k| *k == key) {
                                        Some(at) => { list.remove(at); }
                                        None => list.push(key.clone()),
                                    }
                                },
                            }
                            span { class: "mt-1.5 size-2.5 shrink-0 rounded-full", background: "var(--identity-{color})" }
                            div { class: "min-w-0 text-[12px] leading-snug text-ink-secondary",
                                div {
                                    span { class: "text-[14px] font-medium text-ink", "{name}" }
                                    if !title.is_empty() {
                                        span { class: "text-[13px]", " · {title}" }
                                    }
                                    if here {
                                        span { class: "text-ink-tertiary", " (already brought over)" }
                                    } else if taken {
                                        span { class: "text-ink-tertiary", " (you have a {name}; this one gets a number)" }
                                    }
                                }
                                if !here {
                                    if !about.is_empty() {
                                        p { "{about}" }
                                    }
                                    p { "AI: {ai}" }
                                    if let Some(team) = team {
                                        p { "Department: {team}" }
                                    }
                                    if bot["memory"] == true {
                                        p { "Its memory comes into its memory note." }
                                    }
                                    if let Some(folder) = folder {
                                        p { "Work folder: {folder}, copied" }
                                    }
                                    if keys > 0 {
                                        p { "{count(keys, \"file that can hold a key stays\", \"files that can hold keys stay\")} behind" }
                                    }
                                    if !skills.is_empty() {
                                        p { "Skills, switched on for it: {skills}" }
                                    }
                                    if !schedules.is_empty() {
                                        p { "Triggers, paused: {schedules.join(\", \")}" }
                                    }
                                    if others > 0 {
                                        p { "{count(others, \"routine\", \"routines\")} Catbot can't schedule, written into its memory note to set up again" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !channels.is_empty() {
                p { class: "text-[12px] text-ink-secondary", "Channels: {channels.join(\"; \")}" }
            }
            if !teams.is_empty() {
                p { class: "text-[12px] text-ink-secondary", "Departments: {teams}" }
            }
            if plan["aboutMe"] == true {
                p { class: "text-[12px] text-ink-secondary", "What MausBot knows about you goes into the note About me." }
            }
            if let (true, Some(head)) = (head_coming, head) {
                label { class: "flex items-center gap-2 text-[13px] text-ink",
                    input { r#type: "checkbox", checked: chief(), "data-mausbot-chief": true, onchange: move |e| chief.set(e.checked()) }
                    "Make {head} Catbot's Chief of Staff"
                }
            }
            p { class: "text-[12px] text-ink-tertiary", "{plan[\"safety\"].as_str().unwrap_or_default()}" }
        }
    }
}
