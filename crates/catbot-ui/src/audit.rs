//! Settings › Audit log (stage 36.5): what the bots did and what was decided about it, newest
//! first, kept for good. Filters by bot and by kind; older lines a page at a time.

use dioxus::prelude::*;
use serde_json::Value;

use crate::api;

const HEADING: &str = "text-[17px] font-semibold text-ink";

/// The kinds of line, as the filter names them.
const KINDS: [(&str, &str); 9] = [
    ("", "Everything"),
    ("tool", "Tools used"),
    ("tool.failed", "Tools that failed"),
    ("catbot_tool", "Catbot's own tools"),
    ("asked", "Asked you"),
    ("answered", "Your answers"),
    ("allowed", "Allowed by a rule"),
    ("handover", "Computer handed over"),
    // Stage 36.17: an old conversation the AI turned down at once, gone on afresh.
    ("session.fresh", "Fresh conversation"),
];

fn kind_dot(kind: &str) -> &'static str {
    match kind {
        "tool.failed" => "bg-danger",
        "asked" | "handover" | "session.fresh" => "bg-warning",
        "answered" | "network" => "bg-accent",
        _ => "bg-ink/30",
    }
}

#[component]
pub fn AuditLog() -> Element {
    let mut bot = use_signal(String::new);
    let mut kind = use_signal(String::new);
    let mut lines = use_signal(Vec::<Value>::new);
    let mut more = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut fresh = use_signal(|| 0u32);
    let bots = use_resource(|| async {
        api::get("/api/bots").await.map(|b| {
            b["bots"].as_array().into_iter().flatten().filter(|b| b["channel"].is_null()).filter_map(|b| Some((b["id"].as_str()?.to_string(), b["name"].as_str()?.to_string()))).collect::<Vec<_>>()
        })
    });
    let load = move |before: Option<i64>| {
        let mut query = format!("/api/audit?limit=100&botId={}&kind={}", bot.peek(), kind.peek());
        if let Some(id) = before {
            query.push_str(&format!("&before={id}"));
        }
        spawn(async move {
            match api::get(&query).await {
                Ok(found) => {
                    let got = found["lines"].as_array().cloned().unwrap_or_default();
                    if before.is_some() {
                        lines.write().extend(got);
                    } else {
                        lines.set(got);
                    }
                    more.set(found["more"] == true);
                    problem.set(None);
                }
                Err(err) => problem.set(Some(err)),
            }
        });
    };
    use_effect(move || {
        let _ = (bot(), kind(), fresh());
        load(None);
    });
    let shown = lines();
    rsx! {
        section { class: "flex flex-col gap-3", "data-audit": true,
            h2 { class: HEADING, "Audit log" }
            p { class: "text-[13px] leading-relaxed text-ink-secondary",
                "What your bots did and what was decided about it, kept for good: each tool they used, each approval they asked for and how it was answered (and from where), Catbot's own tools before they ran, computers handed over, and changes to a computer's internet. AI programs that run their own tools report them as they go, so those lines come from what the program says."
            }
            div { class: "flex flex-wrap items-center gap-2",
                select {
                    "data-audit-bot": true,
                    "aria-label": "Which bot",
                    class: "rounded-lg border border-hairline/60 bg-raised px-2 py-1 text-[13px] text-ink",
                    onchange: move |e| bot.set(e.value()),
                    option { value: "", "All bots" }
                    if let Some(Ok(list)) = bots.read().as_ref() {
                        for (id, name) in list.clone() {
                            option { key: "{id}", value: "{id}", selected: bot() == id, "{name}" }
                        }
                    }
                }
                select {
                    "data-audit-kind": true,
                    "aria-label": "Which kind",
                    class: "rounded-lg border border-hairline/60 bg-raised px-2 py-1 text-[13px] text-ink",
                    onchange: move |e| kind.set(e.value()),
                    for (value, label) in KINDS {
                        option { key: "{value}", value: "{value}", selected: kind() == value, "{label}" }
                    }
                    option { value: "network", selected: kind() == "network", "Internet changed" }
                }
                button { r#type: "button", "data-audit-refresh": true, class: "rounded-lg px-2 py-1 text-[13px] text-ink-secondary hover:bg-raised hover:text-ink", onclick: move |_| fresh += 1, "Refresh" }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[13px] text-danger", "{err}" }
            }
            if shown.is_empty() {
                p { class: "py-6 text-center text-[13px] text-ink-secondary", "Nothing here yet." }
            }
            div { class: "flex flex-col",
                for line in shown.clone() {
                    {
                        let id = line["id"].as_i64().unwrap_or_default();
                        let at = line["at"].as_str().unwrap_or_default();
                        let when = crate::chat::ago(crate::chat::parse_time(at));
                        let who = line["bot"].as_str().unwrap_or("A bot gone now").to_string();
                        let what = line["what"].as_str().unwrap_or_default().to_string();
                        let by = crate::panel::started_words(&line["startedBy"]);
                        let kind_now = line["kind"].as_str().unwrap_or_default().to_string();
                        rsx! {
                            div { key: "{id}", "data-audit-line": "{id}", class: "flex items-start gap-2.5 border-b border-hairline/30 px-1 py-2",
                                span { class: "mt-1.5 size-2 shrink-0 rounded-full {kind_dot(&kind_now)}", title: "{kind_now}" }
                                div { class: "min-w-0 flex-1",
                                    p { class: "break-words text-[13px] text-ink", "{what}" }
                                    p { class: "text-[12px] text-ink-tertiary",
                                        "{who} · {when}"
                                        if !by.is_empty() { " · started by {by}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if more() {
                button {
                    r#type: "button",
                    "data-audit-more": true,
                    class: "self-center rounded-full px-3 py-1 text-[13px] font-medium text-ink-secondary hover:bg-raised hover:text-ink",
                    onclick: move |_| {
                        let last = lines.peek().last().and_then(|l| l["id"].as_i64());
                        load(last);
                    },
                    "Show older"
                }
            }
        }
    }
}
