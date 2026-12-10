//! Settings › Expansions (expansion stages E1 to E3), and the Catbot | Studio switch with the
//! expansion's page in Catbot's window (E5): what can be added to Catbot, like game
//! DLC, and what's added. The first is Catbot Studio. The server keeps the list
//! (`/api/expansions`), downloads and checks each expansion from its GitHub release, and keeps
//! the version before an update to go back to. Moo's choices (2026-12-09): Catbot says when a new
//! version is out and he presses Update; any paired device may install and remove expansions.

use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::api;

const CARD: &str = "overflow-hidden rounded-xl bg-composer ring-1 ring-inset ring-ink/[0.07]";
const BUTTON: &str = "rounded-lg bg-raised px-3 py-1.5 text-[13px] font-medium text-ink ring-1 ring-ink/10 hover:bg-raised-hover disabled:opacity-40";
const MAIN_BUTTON: &str = "rounded-lg bg-accent px-3 py-1.5 text-[13px] font-medium text-white hover:opacity-90 disabled:opacity-40";

#[component]
pub fn ExpansionsSettings() -> Element {
    let mut found = use_signal(|| None::<Result<Value, String>>);
    // The list at once, then again once Catbot has looked for new versions.
    use_hook(move || {
        spawn(async move {
            found.set(Some(api::get("/api/expansions").await));
            if let Ok(checked) = api::post("/api/expansions/check", &json!({})).await {
                found.set(Some(Ok(checked)));
            }
        });
    });
    // While something installs, follow it.
    let working = matches!(&*found.read(), Some(Ok(list)) if list["expansions"].as_array().is_some_and(|all| all.iter().any(|e| e["work"]["doing"].is_string())));
    use_effect(use_reactive!(|working| {
        if working {
            spawn(async move {
                loop {
                    crate::events::pause(700).await;
                    let Ok(list) = api::get("/api/expansions").await else { break };
                    let still = list["expansions"].as_array().is_some_and(|all| all.iter().any(|e| e["work"]["doing"].is_string()));
                    found.set(Some(Ok(list)));
                    if !still {
                        break;
                    }
                }
            });
        }
    }));
    let shown = found.read().clone();
    rsx! {
        div { class: "flex flex-col gap-3",
            p { class: "px-1 text-[13px] text-ink-secondary",
                "Expansions add bigger tools to Catbot, like downloadable content in a game. Each one is its own program, released on its own, and Catbot works the same without it."
            }
            p { class: "px-1 text-[12px] text-ink-tertiary",
                "An expansion is trusted like any program you install: it runs as you on this computer. Its tools for your bots still ask you first in the chat, and what it does through Catbot is in the audit log. Install only expansions you trust."
            }
            match shown {
                None => rsx! { p { class: "px-1 text-[13px] text-ink-tertiary", "Looking…" } },
                Some(Err(err)) => rsx! { p { role: "alert", class: "px-1 text-[13px] text-danger", "{err}" } },
                Some(Ok(list)) => rsx! {
                    for expansion in list["expansions"].as_array().cloned().unwrap_or_default() {
                        ExpansionCard { key: "{expansion[\"id\"].as_str().unwrap_or_default()}", expansion: expansion.clone(), catbot: list["catbot"].as_str().unwrap_or_default().to_string(), on_list: move |l| found.set(Some(Ok(l))) }
                    }
                    p { class: "px-1 text-[12px] text-ink-tertiary", "This is Catbot {list[\"catbot\"].as_str().unwrap_or_default()}." }
                },
            }
        }
    }
}

/// "12.5 MB".
fn size(bytes: f64) -> String {
    if bytes >= 1_000_000.0 { format!("{:.1} MB", bytes / 1_000_000.0) } else { format!("{:.0} KB", (bytes / 1000.0).max(1.0)) }
}

/// One expansion: what it is, whether it's installed and fits this Catbot, and its buttons.
#[component]
fn ExpansionCard(expansion: Value, catbot: String, on_list: EventHandler<Value>) -> Element {
    let id = expansion["id"].as_str().unwrap_or_default().to_string();
    let name = expansion["name"].as_str().unwrap_or_default().to_string();
    let summary = expansion["summary"].as_str().unwrap_or_default().to_string();
    let page = expansion["page"].as_str().unwrap_or_default().to_string();
    let installed = expansion["installed"].clone();
    let latest = expansion["latest"].clone();
    let work = expansion["work"].clone();
    let mut problem = use_signal(|| None::<String>);
    let mut asking_remove = use_signal(|| false);
    let busy = work["doing"].is_string();
    let (status, status_class) = if installed.is_null() {
        ("Not installed".to_string(), "text-ink-tertiary")
    } else if installed["fits"] == true {
        (format!("Installed: version {}", installed["version"].as_str().unwrap_or("?")), "text-success")
    } else {
        (format!("Switched off: version {}", installed["version"].as_str().unwrap_or("?")), "text-danger")
    };
    // What the newest release offers.
    let latest_version = latest["version"].as_str().map(str::to_string);
    let offer_fits = latest["fits"] != false;
    let can_install = latest_version.is_some() && latest["newer"] == true && offer_fits && !busy;
    let latest_line = match (&latest_version, installed.is_null()) {
        _ if latest["none"] == true => Some("No release yet.".to_string()),
        _ if latest["problem"].is_string() => Some(format!("Couldn't look for new versions: {}", latest["problem"].as_str().unwrap_or_default())),
        (Some(v), _) if !offer_fits => Some(format!("Version {v} is out, made for Catbot {}. Update Catbot first (this is Catbot {catbot}).", latest["worksWith"].as_str().unwrap_or("?"))),
        (Some(v), false) if latest["newer"] == true => Some(format!("Version {v} is out.")),
        (Some(v), true) => Some(format!("Version {v}, {}.", size(latest["bytes"].as_f64().unwrap_or(0.0)))),
        _ => None,
    };
    let doing_line = match work["doing"].as_str() {
        Some("downloading") => {
            let (got, of) = (work["got"].as_f64().unwrap_or(0.0), work["of"].as_f64().unwrap_or(0.0));
            Some(if of > 0.0 { format!("Downloading version {}… {} of {}", work["version"].as_str().unwrap_or("?"), size(got), size(of)) } else { "Downloading…".to_string() })
        }
        Some(_) => Some(format!("Checking and installing version {}…", work["version"].as_str().unwrap_or("?"))),
        None => None,
    };
    let shown_problem = problem().or_else(|| work["problem"].as_str().map(str::to_string)).or_else(|| installed["problem"].as_str().map(str::to_string));
    let previous = installed["previous"].as_str().map(str::to_string);
    // Its engine, beside Catbot's server (stage E3).
    let engine = expansion["engine"].clone();
    let engine_line = match engine["state"].as_str() {
        Some("running") => Some(("Its engine is running.", "text-ink-secondary")),
        Some("starting") => Some(("Its engine is starting…", "text-ink-secondary")),
        Some("restarting") => Some(("Its engine stopped; starting it again…", "text-ink")),
        Some("crashed") => Some(("Its engine is stopped.", "text-danger")),
        _ => None,
    };
    let engine_problem = engine["problem"].as_str().filter(|_| engine["state"] != "running").map(str::to_string);
    let last_words: Vec<String> = engine["lastWords"].as_array().map(|w| w.iter().filter_map(|l| l.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let mut showing_words = use_signal(|| false);
    let act = move |method: &'static str, path: String| {
        spawn(async move {
            problem.set(None);
            match api::call(method, &path, Some(&json!({}))).await {
                Ok(answer) if answer["expansions"].is_array() => on_list.call(answer),
                Ok(_) => {
                    if let Ok(list) = api::get("/api/expansions").await {
                        on_list.call(list);
                    }
                }
                Err(err) => problem.set(Some(err)),
            }
        });
    };
    let install_label = if installed.is_null() { "Install" } else { "Update" };
    rsx! {
        div { class: CARD, "data-expansion": "{id}",
            div { class: "flex flex-col gap-2 px-4 py-3",
                div { class: "flex items-center gap-3",
                    span { class: "flex size-8 shrink-0 items-center justify-center rounded-lg bg-raised text-ink", crate::sidebar::Icon { name: "package", size: 16 } }
                    div { class: "min-w-0 flex-1",
                        p { class: "text-[14px] font-medium text-ink", "{name}" }
                        p { "data-expansion-status": true, class: "text-[12px] {status_class}", "{status}" }
                    }
                }
                p { class: "text-[13px] text-ink-secondary", "{summary}" }
                if let Some(line) = latest_line {
                    p { "data-expansion-latest": true, class: "text-[12px] text-ink-secondary", "{line}" }
                }
                if let Some((line, class)) = engine_line {
                    p { "data-expansion-engine": "{engine[\"state\"].as_str().unwrap_or_default()}", class: "text-[12px] {class}", "{line}" }
                }
                if let Some(why) = engine_problem {
                    p { class: "text-[12px] text-ink-secondary", "{why}" }
                }
                if !last_words.is_empty() && engine["state"] != "running" {
                    button { r#type: "button", class: "self-start text-[12px] text-accent underline", onclick: move |_| showing_words.toggle(), if showing_words() { "Hide its last words" } else { "Show its last words" } }
                    if showing_words() {
                        pre { class: "max-h-48 overflow-auto rounded-lg bg-raised p-2 text-[11px] leading-4 text-ink-secondary whitespace-pre-wrap", "{last_words.join(\"\n\")}" }
                    }
                }
                if let Some(line) = doing_line {
                    p { role: "status", class: "text-[12px] text-ink", "{line}" }
                }
                if let Some(p) = shown_problem {
                    p { role: "alert", class: "text-[12px] text-danger", "{p}" }
                }
                div { class: "flex flex-wrap items-center gap-2 pt-1",
                    if can_install {
                        button { r#type: "button", "data-expansion-install": true, class: MAIN_BUTTON, onclick: { let id = id.clone(); move |_| act("POST", format!("/api/expansions/{id}/install")) }, "{install_label}" }
                    }
                    if let Some(previous) = previous.clone() && !busy {
                        button { r#type: "button", "data-expansion-back": true, class: BUTTON, onclick: { let id = id.clone(); move |_| act("POST", format!("/api/expansions/{id}/back")) }, "Go back to {previous}" }
                    }
                    if !installed.is_null() && !busy {
                        if asking_remove() {
                            span { class: "text-[12px] text-ink", "Remove {name}? Its own files, such as projects, are kept." }
                            button { r#type: "button", "data-expansion-remove-yes": true, class: "rounded-lg bg-danger px-3 py-1.5 text-[13px] font-medium text-white", onclick: { let id = id.clone(); move |_| { asking_remove.set(false); act("DELETE", format!("/api/expansions/{id}")) } }, "Remove" }
                            button { r#type: "button", class: BUTTON, onclick: move |_| asking_remove.set(false), "Cancel" }
                        } else {
                            button { r#type: "button", "data-expansion-remove": true, class: BUTTON, onclick: move |_| asking_remove.set(true), "Remove…" }
                        }
                    }
                    if !page.is_empty() {
                        a { class: "ml-auto text-[12px] text-accent underline", href: "{page}", target: "_blank", rel: "noopener", "Its page on GitHub" }
                    }
                }
            }
        }
    }
}

/// The installed expansions that fit this Catbot: (id, short name), for the switch.
fn tabs(list: &Value) -> Vec<(String, String)> {
    list["expansions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["installed"]["fits"] == true)
        .map(|e| {
            let name = e["name"].as_str().unwrap_or_default();
            (e["id"].as_str().unwrap_or_default().to_string(), name.strip_prefix("Catbot ").unwrap_or(name).to_string())
        })
        .collect()
}

/// Catbot | Studio, at the top of the sidebar: drawn only once an expansion is installed.
/// Ctrl+1 (⌘1) is Catbot, Ctrl+2 (⌘2) the first expansion.
#[component]
pub fn ExpansionSwitch() -> Element {
    let ui = use_context::<crate::settings::Ui>();
    let rev = use_context::<crate::live::Revisions>();
    let mut showing = ui.expansion;
    let mut list = use_signal(|| Value::Null);
    let changed = (rev.expansions)();
    use_effect(use_reactive!(|changed| {
        let _ = changed;
        spawn(async move {
            if let Ok(found) = api::get("/api/expansions").await {
                // An expansion removed while its tab was showing: back to Catbot.
                let gone = showing.peek().clone().is_some_and(|id| !tabs(&found).iter().any(|(t, _)| *t == id));
                list.set(found);
                if gone {
                    showing.set(None);
                }
            }
        });
    }));
    let tabs = tabs(&list.read());
    let first = tabs.first().map(|(id, _)| id.clone());
    use_effect(use_reactive!(|first| {
        let Some(first) = first else { return };
        spawn(async move {
            let mut keys = document::eval(
                r#"if (window.__catbotTabKey) document.removeEventListener("keydown", window.__catbotTabKey);
                window.__catbotTabKey = (event) => {
                    if ((event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && (event.key === "1" || event.key === "2")) { event.preventDefault(); dioxus.send(event.key); }
                };
                document.addEventListener("keydown", window.__catbotTabKey);"#,
            );
            while let Ok(key) = keys.recv::<String>().await {
                showing.set(if key == "2" { Some(first.clone()) } else { None });
            }
        });
    }));
    if tabs.is_empty() {
        return rsx! {};
    }
    let on = |active: bool| if active { "flex-1 rounded-md bg-raised px-3 py-1.5 text-[13px] font-semibold text-ink shadow-sm" } else { "flex-1 rounded-md px-3 py-1.5 text-[13px] font-medium text-ink-secondary hover:text-ink" };
    let current = showing();
    rsx! {
        div { "data-expansion-switch": true, role: "tablist", class: "relative mx-3 mt-3 flex shrink-0 gap-1 rounded-lg bg-control p-1",
            button { r#type: "button", role: "tab", "aria-selected": "{current.is_none()}", title: "Catbot (Ctrl+1)", class: on(current.is_none()), onclick: move |_| showing.set(None), "Catbot" }
            for (id, name) in tabs {
                button {
                    key: "{id}",
                    r#type: "button",
                    role: "tab",
                    "data-expansion-tab": "{id}",
                    "aria-selected": "{current.as_deref() == Some(id.as_str())}",
                    title: "{name} (Ctrl+2)",
                    class: on(current.as_deref() == Some(id.as_str())),
                    onclick: { let id = id.clone(); move |_| showing.set(Some(id.clone())) },
                    "{name}"
                }
            }
        }
    }
}

/// Where an expansion's page is: at home or in the browser, `/x/<id>/` on Catbot; on a paired
/// device, the same through the remote door, with a page ticket (a page can't carry the key).
async fn page_address(id: &str) -> Result<String, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(link) = crate::link::active() {
            let ticket = api::post(&format!("/api/expansions/{id}/page"), &json!({})).await?;
            return Ok(format!("{}{}", link.url.trim_end_matches('/'), ticket["path"].as_str().unwrap_or_default()));
        }
        return Ok(format!("{}/x/{id}/", api::server()));
    }
    #[allow(unreachable_code)]
    Ok(format!("/x/{id}/"))
}

/// An expansion's own page, in place of the chat (the Studio tab).
#[component]
pub fn ExpansionPage(id: String) -> Element {
    let rev = use_context::<crate::live::Revisions>();
    let mut address = use_signal(|| None::<Result<String, String>>);
    let mut problem = use_signal(|| None::<String>);
    let changed = (rev.expansions)();
    let watched = id.clone();
    use_effect(use_reactive!(|changed, watched| {
        let _ = changed;
        let id = watched.clone();
        spawn(async move {
            // Its engine must be running for the page to answer; otherwise say why.
            if let Ok(list) = api::get("/api/expansions").await {
                let this = list["expansions"].as_array().and_then(|all| all.iter().find(|e| e["id"] == id.as_str()).cloned()).unwrap_or(Value::Null);
                let state = this["engine"]["state"].as_str().unwrap_or_default().to_string();
                if state != "running" {
                    let name = this["name"].as_str().unwrap_or("The expansion");
                    let why = this["engine"]["problem"].as_str().map(str::to_string).or_else(|| this["installed"]["problem"].as_str().map(str::to_string));
                    problem.set(Some(match (state.as_str(), why) {
                        ("starting" | "restarting", _) => format!("{name} is starting…"),
                        (_, Some(why)) => format!("{name} isn't running: {why}"),
                        _ => format!("{name} isn't running. Settings › Expansions says why."),
                    }));
                    return;
                }
            }
            problem.set(None);
            if address.peek().as_ref().is_none_or(|a| a.is_err()) {
                address.set(Some(page_address(&id).await));
            }
        });
    }));
    rsx! {
        div { "data-expansion-page": "{id}", class: "flex h-full min-w-0 flex-1 flex-col bg-app",
            if let Some(why) = problem() {
                div { class: "flex flex-1 items-center justify-center p-8",
                    p { role: "status", class: "max-w-md text-center text-[14px] text-ink-secondary", "{why}" }
                }
            } else {
                match address() {
                    None => rsx! { div { class: "flex flex-1 items-center justify-center text-[13px] text-ink-tertiary", "Opening…" } },
                    Some(Err(err)) => rsx! { div { class: "flex flex-1 items-center justify-center p-8", p { role: "alert", class: "text-[13px] text-danger", "{err}" } } },
                    Some(Ok(src)) => rsx! { iframe { src: "{src}", title: "{id}", class: "h-full w-full flex-1 border-0" } },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_installed_expansions_that_fit_get_a_tab() {
        let list = serde_json::json!({ "expansions": [
            { "id": "studio", "name": "Catbot Studio", "installed": { "fits": true } },
            { "id": "kit", "name": "Android Kit", "installed": { "fits": false } },
            { "id": "later", "name": "Catbot Later", "installed": null },
        ] });
        assert_eq!(tabs(&list), vec![("studio".to_string(), "Studio".to_string())]);
        assert!(tabs(&Value::Null).is_empty());
    }

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(size(12_500_000.0), "12.5 MB");
        assert_eq!(size(300.0), "1 KB");
        assert_eq!(size(48_000.0), "48 KB");
    }
}
