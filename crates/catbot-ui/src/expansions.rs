//! Settings › Expansions (expansion stage E1): what can be added to Catbot, like game DLC, and
//! what's added. The first is Catbot Studio. The server keeps the list (`/api/expansions`).

use dioxus::prelude::*;
use serde_json::Value;

use crate::api;

const CARD: &str = "overflow-hidden rounded-xl bg-composer ring-1 ring-inset ring-ink/[0.07]";

#[component]
pub fn ExpansionsSettings() -> Element {
    let mut found = use_signal(|| None::<Result<Value, String>>);
    use_hook(move || {
        spawn(async move { found.set(Some(api::get("/api/expansions").await)) });
    });
    let shown = found.read().clone();
    rsx! {
        div { class: "flex flex-col gap-3",
            p { class: "px-1 text-[13px] text-ink-secondary",
                "Expansions add bigger tools to Catbot, like downloadable content in a game. Each one is its own program, released on its own, and Catbot works the same without it."
            }
            match shown {
                None => rsx! { p { class: "px-1 text-[13px] text-ink-tertiary", "Looking…" } },
                Some(Err(err)) => rsx! { p { role: "alert", class: "px-1 text-[13px] text-danger", "{err}" } },
                Some(Ok(list)) => rsx! {
                    for expansion in list["expansions"].as_array().cloned().unwrap_or_default() {
                        ExpansionCard { key: "{expansion[\"id\"].as_str().unwrap_or_default()}", expansion: expansion.clone() }
                    }
                    p { class: "px-1 text-[12px] text-ink-tertiary", "This is Catbot {list[\"catbot\"].as_str().unwrap_or_default()}." }
                },
            }
        }
    }
}

/// One expansion: what it is, and whether it's installed and fits this Catbot.
#[component]
fn ExpansionCard(expansion: Value) -> Element {
    let id = expansion["id"].as_str().unwrap_or_default().to_string();
    let name = expansion["name"].as_str().unwrap_or_default().to_string();
    let summary = expansion["summary"].as_str().unwrap_or_default().to_string();
    let page = expansion["page"].as_str().unwrap_or_default().to_string();
    let installed = &expansion["installed"];
    let (status, status_class) = if installed.is_null() {
        ("Not installed".to_string(), "text-ink-tertiary")
    } else if installed["fits"] == true {
        (format!("Installed: version {}", installed["version"].as_str().unwrap_or("?")), "text-success")
    } else {
        (format!("Switched off: version {}", installed["version"].as_str().unwrap_or("?")), "text-danger")
    };
    let problem = installed["problem"].as_str().map(str::to_string);
    rsx! {
        div { class: CARD, "data-expansion": "{id}",
            div { class: "flex flex-col gap-1.5 px-4 py-3",
                div { class: "flex items-center gap-3",
                    span { class: "flex size-8 shrink-0 items-center justify-center rounded-lg bg-raised text-ink", crate::sidebar::Icon { name: "package", size: 16 } }
                    div { class: "min-w-0 flex-1",
                        p { class: "text-[14px] font-medium text-ink", "{name}" }
                        p { "data-expansion-status": true, class: "text-[12px] {status_class}", "{status}" }
                    }
                }
                p { class: "text-[13px] text-ink-secondary", "{summary}" }
                if let Some(problem) = problem {
                    p { role: "alert", class: "text-[12px] text-danger", "{problem}" }
                }
                if !page.is_empty() {
                    a { class: "self-start text-[12px] text-accent underline", href: "{page}", target: "_blank", rel: "noopener", "Its page on GitHub" }
                }
            }
        }
    }
}
