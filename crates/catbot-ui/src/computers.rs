//! Settings › Computers (stage 17.1): which bots have a computer of their own, whether each is
//! on, and a live view of its screen that can be watched or taken over. Stage 17.2: a computer
//! can be at Boat instead (boat.dev), with Boat's key kept here. Stage 17.3: secrets from a
//! 1Password service account, for the bots ticked here, handed into their computers unseen.

use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::api;
use crate::live::State;

const HEADING: &str = "text-[13px] font-semibold uppercase tracking-wide text-ink-tertiary";
const BUTTON: &str = "rounded-lg bg-control px-2.5 py-1 text-[12px] font-medium text-ink hover:bg-raised disabled:opacity-50";

/// Where a live view Catbot gave is opened from here: Catbot's own view is on this server (the
/// desktop app adds its address); away from home it isn't reachable, so None.
pub fn view_url(url: &str) -> Option<String> {
    if !url.starts_with('/') {
        return Some(url.to_string());
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(url.to_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if crate::link::active().is_some() {
            return None;
        }
        Some(format!("{}{url}", api::server()))
    }
}

fn state_words(state: &str) -> (&'static str, &'static str) {
    match state {
        "on" => ("On", "text-success"),
        "setting up" => ("Setting up (the first time takes a few minutes)…", "text-ink-secondary"),
        "starting" => ("Starting…", "text-ink-secondary"),
        "stopping" => ("Stopping…", "text-ink-secondary"),
        _ => ("Off", "text-ink-tertiary"),
    }
}

#[component]
pub fn ComputersSettings() -> Element {
    let state = use_context::<Signal<State>>();
    let rev = use_context::<crate::live::Revisions>();
    let mut found = use_signal(|| Value::Null);
    let mut problem = use_signal(|| None::<String>);
    let mut confirm = use_signal(|| None::<(String, &'static str)>);
    let mut watching = use_signal(|| None::<(String, String, bool)>);
    let mut boat_key = use_signal(String::new);
    let mut connecting = use_signal(|| false);
    // Bumped when a move is called off, so the Where menu shows where it still is.
    let mut kept = use_signal(|| 0u32);
    use_effect(move || {
        let _ = (rev.computers)();
        spawn(async move {
            match api::get("/api/computers").await {
                Ok(list) => found.set(list),
                Err(err) => problem.set(Some(err)),
            }
        });
    });
    let act = use_callback(move |(method, path, body): (&'static str, String, Option<Value>)| {
        problem.set(None);
        confirm.set(None);
        spawn(async move {
            if let Err(err) = api::call(method, &path, body.as_ref()).await {
                problem.set(Some(err));
            }
            if let Ok(list) = api::get("/api/computers").await {
                found.set(list);
            }
        });
    });
    let list = found();
    let engine = list["engine"].as_str().map(str::to_string);
    let image = list["image"].as_str().unwrap_or("missing").to_string();
    let image_problem = list["imageProblem"].as_str().map(str::to_string);
    let idle = list["idleMinutes"].as_u64().unwrap_or(30);
    let entries: Vec<Value> = list["bots"].as_array().cloned().unwrap_or_default();
    let boat_on = list["boat"]["connected"] == true;
    let boat_ends = list["boat"]["ends"].as_str().unwrap_or_default().to_string();
    let here = list["engine"].is_string();
    let connect = use_callback(move |key: Option<String>| {
        connecting.set(true);
        problem.set(None);
        spawn(async move {
            match api::call("PUT", "/api/computers/boat", Some(&json!({ "key": key }))).await {
                Ok(_) => boat_key.set(String::new()),
                Err(err) => problem.set(Some(err)),
            }
            if let Ok(list) = api::get("/api/computers").await {
                found.set(list);
            }
            connecting.set(false);
        });
    });
    let bots: Vec<(String, String)> = state.read().bots.iter().map(|b| (b.id.clone(), b.name.clone())).collect();
    rsx! {
        section { class: "flex flex-col gap-3", "data-computers": true,
            h2 { class: HEADING, "Computers" }
            p { class: "text-[13px] leading-relaxed text-ink-secondary",
                "A bot with a computer has a small Linux desktop with a browser of its own: in a container on this computer, or at Boat. Nothing of yours is in it, and what it does inside it doesn't ask; sending, posting and using your apps still do. You can watch it work, or take over."
            }
            match engine {
                None => rsx! {
                    p { class: "text-[13px] text-warning", "data-computers-engine": "none",
                        "Computers need Podman or Docker. On Kubuntu: sudo apt install podman, then open this again."
                    }
                },
                Some(engine) => rsx! {
                    p { class: "text-[12px] text-ink-tertiary", "data-computers-engine": "{engine}",
                        if idle == 0 { "Runs on {engine}." } else { "Runs on {engine}. A computer nobody uses or watches for {idle} minutes is stopped; its files stay." }
                    }
                },
            }
            if image == "building" {
                p { class: "text-[12px] text-ink-secondary", "Making the computers' image: the first time takes a few minutes." }
            }
            if let Some(err) = image_problem {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
            for (bot_id, name) in bots {
                {
                    let entry = entries.iter().find(|e| e["botId"] == bot_id.as_str()).cloned();
                    let has = entry.is_some();
                    let entry = entry.unwrap_or_default();
                    let now = entry["state"].as_str().unwrap_or("off").to_string();
                    let (words, tone) = state_words(&now);
                    let watchers = entry["watching"].as_u64().unwrap_or(0);
                    let fault = entry["problem"].as_str().map(str::to_string);
                    let kind = entry["kind"].as_str().unwrap_or("container").to_string();
                    let at_boat = kind == "boat";
                    let can_run = has && (at_boat || here);
                    let b6 = bot_id.clone();
                    let asking = confirm().filter(|(id, _)| *id == bot_id).map(|(_, what)| what);
                    let (b1, b2, b3, b4, b5) = (bot_id.clone(), bot_id.clone(), bot_id.clone(), bot_id.clone(), bot_id.clone());
                    let (n1, n2) = (name.clone(), name.clone());
                    let network = entry["network"].as_str().unwrap_or("open").to_string();
                    let sites: Vec<String> = entry["sites"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect();
                    let b7 = bot_id.clone();
                    rsx! {
                        div { key: "{bot_id}", class: "flex flex-col gap-1.5 rounded-lg border border-hairline/40 px-3 py-2", "data-computer": "{bot_id}",
                            div { class: "flex items-center gap-2",
                                span { class: "min-w-0 flex-1 truncate text-[14px] font-medium text-ink", "{name}" }
                                if has {
                                    span { class: "text-[12px] {tone}", "data-computer-state": "{now}", "{words}" }
                                    if watchers > 0 {
                                        span { class: "text-[12px] text-ink-tertiary", "· watched" }
                                    }
                                }
                                crate::settings::Switch {
                                    checked: has,
                                    disabled: !has && !here && !boat_on,
                                    label: format!("{n1} has a computer"),
                                    on_toggle: move |_| {
                                        if has {
                                            confirm.set(Some((b1.clone(), "remove")));
                                        } else {
                                            let kind = if here { "container" } else { "boat" };
                                            act.call(("PUT", format!("/api/computers/{b1}"), Some(json!({ "on": true, "kind": kind }))));
                                        }
                                    },
                                }
                            }
                            if has {
                                div { class: "flex flex-wrap items-center gap-2",
                                    select {
                                        key: "{bot_id}-{kept}",
                                        "data-computer-kind": true,
                                        "aria-label": "Where {name}'s computer runs",
                                        class: "rounded-lg border border-hairline/60 bg-raised px-2 py-1 text-[12px] text-ink",
                                        disabled: !(now == "on" || now == "off"),
                                        onchange: move |e| {
                                            let to = if e.value() == "boat" { "move-boat" } else { "move-container" };
                                            confirm.set(Some((b6.clone(), to)));
                                        },
                                        option { value: "container", selected: !at_boat, disabled: !here, "On this computer" }
                                        option { value: "boat", selected: at_boat, disabled: !boat_on, "At Boat (cloud)" }
                                    }
                                    if now == "on" {
                                        button { r#type: "button", class: BUTTON, "data-computer-watch": true, onclick: move |_| watching.set(Some((b2.clone(), n2.clone(), at_boat))), "Watch" }
                                        button { r#type: "button", class: BUTTON, "data-computer-stop": true, onclick: move |_| act.call(("POST", format!("/api/computers/{b3}/stop"), None)), "Stop" }
                                    } else if now == "off" {
                                        button { r#type: "button", class: BUTTON, "data-computer-start": true, disabled: !can_run, onclick: move |_| act.call(("POST", format!("/api/computers/{b3}/start"), None)), "Start" }
                                    }
                                    if now == "on" || now == "off" {
                                        button { r#type: "button", class: "rounded-lg px-2 py-1 text-[12px] text-ink-secondary hover:bg-raised hover:text-danger", onclick: move |_| confirm.set(Some((b4.clone(), "reset"))), "Reset…" }
                                    }
                                }
                            }
                            if has && !at_boat {
                                Internet { key: "{b7}-{network}-{sites.join(\",\")}", bot_id: b7.clone(), name: name.clone(), network: network.clone(), sites: sites.clone(), on_change: move |body: Value| act.call(("PUT", format!("/api/computers/{b7}"), Some(body))) }
                            }
                            if let Some(what) = asking {
                                div { class: "flex flex-wrap items-center gap-2 rounded-lg bg-inset px-2 py-1.5", "data-computer-confirm": "{what}",
                                    span { class: "min-w-0 flex-1 text-[12px] text-ink",
                                        match what {
                                            "reset" => "Throw this computer away and start fresh? Everything on it goes.",
                                            "move-boat" => "Move this bot's computer to Boat? Its computer here and everything on it goes; Boat bills while it's on.",
                                            "move-container" => "Move this bot's computer here? Its computer at Boat and everything on it goes.",
                                            _ => "Take this bot's computer away? Everything on it goes.",
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "rounded-lg bg-danger px-2.5 py-1 text-[12px] font-medium text-white",
                                        "data-computer-confirm-yes": true,
                                        onclick: move |_| {
                                            match what {
                                                "reset" => act.call(("POST", format!("/api/computers/{b5}/reset"), None)),
                                                "move-boat" => act.call(("PUT", format!("/api/computers/{b5}"), Some(json!({ "on": true, "kind": "boat" })))),
                                                "move-container" => act.call(("PUT", format!("/api/computers/{b5}"), Some(json!({ "on": true, "kind": "container" })))),
                                                _ => act.call(("PUT", format!("/api/computers/{b5}"), Some(json!({ "on": false })))),
                                            }
                                        },
                                        match what {
                                            "reset" => "Reset",
                                            "move-boat" | "move-container" => "Move it",
                                            _ => "Take it away",
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "rounded-lg px-2 py-1 text-[12px] text-ink-secondary hover:bg-raised",
                                        onclick: move |_| {
                                            confirm.set(None);
                                            kept += 1;
                                        },
                                        "Keep"
                                    }
                                }
                            }
                            if let Some(err) = fault.filter(|_| has) {
                                p { role: "alert", class: "text-[12px] text-danger", "data-computer-problem": true, "{err}" }
                            }
                        }
                    }
                }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
            div { class: "flex flex-col gap-2 rounded-lg border border-hairline/40 px-3 py-2", "data-boat": true,
                div { class: "flex items-center gap-2",
                    span { class: "flex-1 text-[14px] font-medium text-ink", "Boat (cloud computers)" }
                    if boat_on {
                        span { class: "text-[12px] text-ink-tertiary", "Connected · key …{boat_ends}" }
                        button { r#type: "button", class: BUTTON, disabled: connecting(), onclick: move |_| connect.call(None), "Disconnect" }
                    }
                }
                p { class: "text-[12px] leading-relaxed text-ink-secondary",
                    "A bot's computer can be at boat.dev instead: on while this computer is off, and nothing runs here. Boat bills per second while one is on ($20 a month plan) and nothing while it's stopped. Each gets none of your Boat account's secrets."
                }
                if !boat_on {
                    div { class: "flex gap-2",
                        input {
                            class: "w-full rounded-lg bg-inset px-3 py-2 text-[13px] text-ink focus:outline-none focus:ring-1 focus:ring-accent",
                            r#type: "password",
                            placeholder: "Boat API key (boat_…)",
                            "data-boat-key": true,
                            value: "{boat_key}",
                            oninput: move |e| boat_key.set(e.value()),
                        }
                        button {
                            r#type: "button",
                            class: "rounded-lg bg-accent px-3 py-1.5 text-[13px] font-semibold text-white disabled:opacity-50",
                            "data-boat-connect": true,
                            disabled: connecting() || boat_key().trim().is_empty(),
                            onclick: move |_| connect.call(Some(boat_key())),
                            "Connect"
                        }
                    }
                }
            }
        }
        Secrets { list: list.clone(), on_change: move |_| {
            spawn(async move {
                if let Ok(list) = api::get("/api/computers").await {
                    found.set(list);
                }
            });
        } }
        if let Some((bot_id, name, at_boat)) = watching() {
            ComputerView { bot_id, name, at_boat, on_close: move |_| watching.set(None) }
        }
    }
}

/// A computer's way to the internet (stage 36.4): open, listed sites only, or offline. A change
/// to a computer that's on remakes it at once, its files kept.
#[component]
fn Internet(bot_id: String, name: String, network: String, sites: Vec<String>, on_change: EventHandler<Value>) -> Element {
    let mut typed = use_signal(|| sites.join("\n"));
    let listed = network == "listed";
    rsx! {
        div { class: "flex flex-col gap-1.5", "data-computer-internet": "{bot_id}",
            div { class: "flex flex-wrap items-center gap-2",
                span { class: "text-[12px] text-ink-secondary", "Internet" }
                select {
                    "data-computer-network": true,
                    "aria-label": "What {name}'s computer can reach",
                    class: "rounded-lg border border-hairline/60 bg-raised px-2 py-1 text-[12px] text-ink",
                    onchange: move |e| on_change.call(json!({ "network": e.value() })),
                    option { value: "open", selected: network == "open", "Open" }
                    option { value: "listed", selected: listed, "Listed sites only" }
                    option { value: "offline", selected: network == "offline", "Offline" }
                }
            }
            if listed {
                textarea {
                    "data-computer-sites": true,
                    "aria-label": "Sites {name}'s computer may reach",
                    rows: 3,
                    placeholder: "github.com\ndocs.rs",
                    class: "w-full rounded-lg border border-hairline/60 bg-inset px-2 py-1.5 font-mono text-[12px] text-ink",
                    value: "{typed}",
                    oninput: move |e| typed.set(e.value()),
                    onblur: move |_| {
                        let list: Vec<String> = typed.peek().split([',', '\n', ' ']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
                        on_change.call(json!({ "sites": list }));
                    },
                }
                p { class: "text-[12px] text-ink-tertiary", "One site a line. A site lets through its subdomains too (github.com covers api.github.com). Everything else is refused." }
            } else if network == "offline" {
                p { class: "text-[12px] text-ink-tertiary", "{name}'s computer can't reach the internet. You can still watch and use it." }
            }
        }
    }
}

/// A bot's screen, live: watched by default, or used ("Let me use it"). Catbot gives the
/// address: its own view for a computer here, Boat's for one there. Using it takes the computer
/// from the bot, which is paused until it's handed back (stage 36.3); a bot that asked for help
/// opens straight into using it.
#[component]
pub fn ComputerView(bot_id: String, name: String, at_boat: bool, on_close: EventHandler<()>, #[props(default)] docked: bool) -> Element {
    let mut use_it = use_signal(|| false);
    let mut url = use_signal(|| None::<Result<Option<String>, String>>);
    // Whether the person has it, and why the bot asked.
    let mut control = use_signal(|| (false, None::<String>));
    // Whether it's on, off, or on its way (stage 36.14: it may have been put to sleep while
    // idle), and a count that asks for the view again once it's on.
    let mut power = use_signal(|| None::<String>);
    let mut tries = use_signal(|| 0u32);
    let id = bot_id.clone();
    use_future(move || {
        let id = id.clone();
        async move {
            loop {
                if let Ok(list) = api::get("/api/computers").await
                    && let Some(me) = list["bots"].as_array().into_iter().flatten().find(|b| b["botId"] == id.as_str())
                {
                    let held = me["held"] == true;
                    let reason = me["helpReason"].as_str().map(str::to_string);
                    if held && !*use_it.peek() {
                        use_it.set(true);
                    }
                    if *control.peek() != (held, reason.clone()) {
                        control.set((held, reason));
                    }
                    let now = me["state"].as_str().map(str::to_string);
                    if *power.peek() != now {
                        // Just come on, with no view yet: ask for it again.
                        if now.as_deref() == Some("on") && matches!(*url.peek(), Some(Err(_))) {
                            *tries.write() += 1;
                        }
                        power.set(now);
                    }
                }
                crate::events::pause(2_000).await;
            }
        }
    });
    let hand = {
        let id = bot_id.clone();
        move |take: bool| {
            let id = id.clone();
            use_it.set(take);
            control.with_mut(|c| {
                c.0 = take;
                if !take {
                    c.1 = None;
                }
            });
            spawn(async move {
                let _ = api::call("POST", &format!("/api/computers/{id}/{}", if take { "take" } else { "hand-back" }), None).await;
            });
        }
    };
    let mut hand_switch = hand.clone();
    let mut hand_button = hand;
    let id = bot_id.clone();
    use_effect(move || {
        let how = if use_it() { "use" } else { "watch" };
        let _ = tries();
        let id = id.clone();
        url.set(None);
        spawn(async move {
            let found = api::get(&format!("/api/computers/{id}/view/{how}")).await;
            url.set(Some(found.map(|f| f["url"].as_str().and_then(view_url))));
        });
    });
    // While it's open the computer isn't idle (Boat's view can't be counted from here).
    let id = bot_id.clone();
    use_future(move || {
        let id = id.clone();
        async move {
            loop {
                crate::events::pause(60_000).await;
                let _ = api::call("POST", &format!("/api/computers/{id}/watching"), None).await;
            }
        }
    });
    // The screen: as wide as there's room for, and never taller than the window leaves.
    let screen = "aspect-[16/10] w-full rounded-lg border border-hairline/40 bg-black";
    let fit = if docked { "" } else { "max-height:calc(100vh - 13rem)" };
    let blank = "flex w-full items-center justify-center rounded-lg border border-hairline/40 bg-black text-[13px] text-white/70";
    let body = rsx! {
        if control().0 {
            div { role: "status", "data-computer-held": true, class: if docked { "flex flex-col gap-2 rounded-lg bg-warning/15 px-3 py-2 text-[13px] text-ink" } else { "flex items-center gap-3 rounded-lg bg-warning/15 px-3 py-2 text-[13px] text-ink" },
                span { class: "min-w-0 flex-1",
                    if let Some(reason) = control().1 {
                        span { class: "font-medium", "{name} asks you to: {reason}. " }
                    }
                    "You have the computer; {name} is paused until you hand it back."
                }
                button { r#type: "button", "data-computer-hand-back": true, class: "shrink-0 self-start rounded-full bg-accent px-3 py-1 text-[13px] font-semibold text-white hover:opacity-90",
                    onclick: move |_| hand_button(false), "Hand back to {name}" }
            }
        }
        match url() {
            None => rsx! {
                div { class: "{blank} aspect-[16/10]", style: fit, "Connecting…" }
            },
            Some(Ok(Some(link))) => rsx! {
                iframe {
                    key: "{link}",
                    title: "{name}'s screen",
                    src: "{link}",
                    class: screen,
                    style: fit,
                }
            },
            Some(Ok(None)) => rsx! {
                p { class: "text-[13px] text-ink-secondary", "The live view is at home only: open Catbot on the computer it runs on." }
            },
            // Off (asleep after being idle, or never started): say so, and start it here.
            Some(Err(_)) if power().as_deref() == Some("off") => rsx! {
                div { class: "{blank} aspect-[16/10] flex-col gap-3", style: fit, "data-computer-off": true,
                    span { "{name}'s computer is off." }
                    button { r#type: "button", "data-computer-start": true, class: "rounded-full bg-accent px-4 py-1.5 text-[13px] font-semibold text-white hover:opacity-90",
                        onclick: {
                            let id = bot_id.clone();
                            move |_| {
                                let id = id.clone();
                                power.set(Some("starting".into()));
                                spawn(async move {
                                    let _ = api::call("POST", &format!("/api/computers/{id}/start"), None).await;
                                });
                            }
                        },
                        "Start it"
                    }
                }
            },
            Some(Err(_)) if matches!(power().as_deref(), Some("starting" | "setting up")) => rsx! {
                div { class: "{blank} aspect-[16/10] px-4 text-center", style: fit, "data-computer-starting": true,
                    "Starting {name}'s computer… (the first time can take a few minutes)"
                }
            },
            Some(Err(err)) => rsx! {
                p { role: "alert", class: "text-[13px] text-danger", "{err}" }
            },
        }
        p { class: "text-[12px] text-ink-tertiary",
            if use_it() { "Your clicks and typing go to the bot's computer, and the bot waits. It can see what you did once you hand it back." } else { "Watching only: your clicks don't reach it." }
        }
    };
    let switch = rsx! {
        label { class: "flex items-center gap-2 text-[13px] text-ink-secondary",
            crate::settings::Switch { checked: use_it(), disabled: false, label: "Let me use it".to_string(), on_toggle: move |_| hand_switch(!use_it()) }
            "Let me use it"
        }
    };
    if docked {
        // In the side panel (stage 36.15): no cover over the chat.
        return rsx! {
            div { "data-computer-view": "{bot_id}", "data-computer-docked": true, class: "flex flex-col gap-3",
                div { class: "flex items-center gap-2",
                    span { class: "min-w-0 flex-1 truncate text-[14px] font-medium text-ink", "Its screen" }
                    if let Some(Ok(Some(link))) = url() {
                        a { class: "text-[12px] text-accent underline", href: "{link}", target: "_blank", rel: "noopener", "Open in a new tab" }
                    }
                    button { r#type: "button", "aria-label": "Close the screen", title: "Close the screen",
                        class: "flex size-7 items-center justify-center rounded-md text-ink-secondary hover:bg-control hover:text-ink",
                        onclick: move |_| on_close.call(()), "×" }
                }
                {switch}
                {body}
            }
        };
    }
    rsx! {
        div {
            class: "fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4",
            onclick: move |_| on_close.call(()),
            div {
                role: "dialog",
                "aria-label": "{name}'s computer",
                "data-computer-view": "{bot_id}",
                class: "flex max-h-full w-full max-w-[1100px] flex-col gap-3 overflow-y-auto rounded-2xl bg-panel p-4 shadow-2xl",
                onclick: move |e| e.stop_propagation(),
                div { class: "flex items-center gap-3",
                    span { class: "min-w-0 flex-1 truncate text-[15px] font-semibold text-ink", "{name}'s computer" }
                    if let Some(Ok(Some(link))) = url() {
                        if at_boat {
                            a { class: "text-[12px] text-accent underline", href: "{link}", target: "_blank", rel: "noopener", "Open in a new tab" }
                        }
                    }
                    {switch}
                    button {
                        r#type: "button",
                        "aria-label": "Close",
                        class: "flex size-8 items-center justify-center rounded-md text-ink-secondary hover:bg-control hover:text-ink",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                }
                {body}
            }
        }
    }
}

/// Secrets from 1Password: the service account's token, the bots that may use secrets, and the
/// last uses. Values never come here.
#[component]
fn Secrets(list: Value, on_change: EventHandler<()>) -> Element {
    let state = use_context::<Signal<State>>();
    let mut token = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let save = use_callback(move |body: Value| {
        busy.set(true);
        problem.set(None);
        spawn(async move {
            match api::call("PUT", "/api/computers/secrets", Some(&body)).await {
                Ok(_) => token.set(String::new()),
                Err(err) => problem.set(Some(err)),
            }
            busy.set(false);
            on_change.call(());
        });
    });
    let secrets = list["secrets"].clone();
    let cli = secrets["cli"] == true;
    let connected = secrets["connected"] == true;
    let ends = secrets["ends"].as_str().unwrap_or_default().to_string();
    let vaults = secrets["vaults"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let allowed: Vec<String> = secrets["bots"].as_array().map(|b| b.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let with_computer: Vec<String> = list["bots"].as_array().map(|b| b.iter().filter_map(|x| x["botId"].as_str().map(str::to_string)).collect()).unwrap_or_default();
    let uses: Vec<Value> = list["secretUses"].as_array().cloned().unwrap_or_default();
    let bots: Vec<(String, String)> = state.read().bots.iter().map(|b| (b.id.clone(), b.name.clone())).collect();
    rsx! {
        div { class: "flex flex-col gap-2 rounded-lg border border-hairline/40 px-3 py-2", "data-secrets": true,
            div { class: "flex items-center gap-2",
                span { class: "flex-1 text-[14px] font-medium text-ink", "Secrets (1Password)" }
                if connected {
                    span { class: "text-[12px] text-ink-tertiary", "Connected · token …{ends}" }
                    button { r#type: "button", class: BUTTON, disabled: busy(), onclick: move |_| save.call(json!({ "token": null })), "Disconnect" }
                }
            }
            p { class: "text-[12px] leading-relaxed text-ink-secondary",
                "A bot you tick can name a secret from 1Password; Catbot puts it into a command or a file on the bot's computer. The value isn't shown in the chat or given to the AI: Catbot blanks it out of what comes back. Give the service account a vault made for bots only."
            }
            if !cli {
                p { class: "text-[12px] text-warning", "data-secrets-cli": "missing",
                    "Needs the 1Password CLI (op) on this computer: 1password.com/downloads/command-line. Then open this again."
                }
            }
            if connected {
                if !vaults.is_empty() {
                    p { class: "text-[12px] text-ink-tertiary", "Reads: {vaults}" }
                }
                span { class: "text-[12px] font-medium text-ink-secondary", "Bots that may use secrets" }
                for (bot_id, name) in bots {
                    {
                        let on = allowed.contains(&bot_id);
                        let has_computer = with_computer.contains(&bot_id);
                        let next: Vec<String> = if on { allowed.iter().filter(|b| **b != bot_id).cloned().collect() } else { allowed.iter().cloned().chain([bot_id.clone()]).collect() };
                        rsx! {
                            div { key: "{bot_id}", class: "flex items-center gap-2", "data-secrets-bot": "{bot_id}",
                                span { class: "min-w-0 flex-1 truncate text-[13px] text-ink", "{name}" }
                                if on && !has_computer {
                                    span { class: "text-[11px] text-ink-tertiary", "can list them; needs a computer to use one" }
                                }
                                crate::settings::Switch {
                                    checked: on,
                                    disabled: busy(),
                                    label: format!("{name} may use secrets"),
                                    on_toggle: move |_| save.call(json!({ "bots": next.clone() })),
                                }
                            }
                        }
                    }
                }
                if !uses.is_empty() {
                    span { class: "text-[12px] font-medium text-ink-secondary", "Last used" }
                    for (i, u) in uses.iter().take(8).enumerate() {
                        {
                            let who = u["botName"].as_str().unwrap_or("A bot").to_string();
                            let what = u["reference"].as_str().unwrap_or_default().to_string();
                            let place = if u["how"] == "file" { "into a file" } else { "into a command" };
                            let when = u["at"].as_str().map(crate::chat::parse_time).filter(|at| !at.is_nan()).map(crate::chat::short_when).unwrap_or_default();
                            rsx! {
                                p { key: "{i}", class: "truncate text-[11px] text-ink-tertiary", "data-secret-use": true, "{who} put {what} {place} · {when}" }
                            }
                        }
                    }
                }
            } else {
                div { class: "flex gap-2",
                    input {
                        class: "w-full rounded-lg bg-inset px-3 py-2 text-[13px] text-ink focus:outline-none focus:ring-1 focus:ring-accent",
                        r#type: "password",
                        placeholder: "Service account token (ops_…)",
                        "data-secrets-token": true,
                        value: "{token}",
                        oninput: move |e| token.set(e.value()),
                    }
                    button {
                        r#type: "button",
                        class: "rounded-lg bg-accent px-3 py-1.5 text-[13px] font-semibold text-white disabled:opacity-50",
                        "data-secrets-connect": true,
                        disabled: busy() || !cli || token().trim().is_empty(),
                        onclick: move |_| save.call(json!({ "token": token() })),
                        "Connect"
                    }
                }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
        }
    }
}
