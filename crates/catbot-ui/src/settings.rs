//! A bot's settings, in the panel on the right, and making a new bot.
//!
//! The panel follows OpenMausBot's `RemoteAgentSettingsPanel.tsx` (Apache-2.0, see NOTICE),
//! the settings their app shows on a phone or another computer: cards on the panel colour,
//! each change saved as soon as it's made. Catbot's cards hold what Catbot bots have: picture
//! and colour, name, instructions, model, approval level, Codex access, and deleting.

use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::api;
use crate::bots::Bot;
use crate::live::State;
use crate::mascots::{BotMark, COLORS, DOGBOT_ICON, MARKS, is_dog};

/// The Windows app's two places, and a word about a switch it had to make (`link.rs`).
#[derive(Clone, Copy, PartialEq)]
pub struct Places {
    pub place: Signal<crate::link::Place>,
    pub notice: Signal<Option<String>>,
    /// Pairing with home again is open (stage 36.22): from the menu, a right-click on Home PC,
    /// or the "can't reach" screen.
    pub pair_again: Signal<bool>,
}

/// Which bot is open, and whether its settings panel is: shared by the sidebar, chat and panel.
#[derive(Clone, Copy)]
pub struct Ui {
    pub selected: Signal<Option<String>>,
    pub settings_open: Signal<bool>,
    /// On a phone (narrow screens), whether the open chat fills the screen rather than the list.
    pub showing_chat: Signal<bool>,
    /// The Settings window, open on this page (a page's key), from anywhere in the app.
    pub prefs: Signal<Option<String>>,
    /// Find in conversation: the words looked for in the open chat, while the find bar is open.
    pub find: Signal<Option<String>>,
    /// The Team map shows in place of the chat.
    pub map: Signal<bool>,
    /// The task board shows in place of the chat (stage 30.3).
    pub board: Signal<bool>,
    /// The bot whose computer screen shows in the side panel (stage 36.15: in the panel, not
    /// over the chat).
    pub computer: Signal<Option<String>>,
    /// The expansion tab showing in place of Catbot (the Catbot | Studio switch, stage E5).
    pub expansion: Signal<Option<String>>,
}

/// Their approval levels, in their words.
const LEVELS: [(&str, &str, &str); 4] = [
    ("ask", "Ask for approval", "Requests approval for commands and file changes"),
    ("edits", "Auto-accept edits", "Approves file edits automatically; other actions can still require approval"),
    ("auto", "Approve for me", "Uses the provider's automatic review to approve routine actions and ask about others."),
    ("full", "Full access", "Full computer access (elevated risk)"),
];

const CARD: &str = "rounded-xl bg-card p-4";
const LABEL: &str = "block text-[12px] font-medium text-ink-secondary";
const FIELD: &str = "mt-1 w-full rounded-lg bg-inset px-3 py-2 text-[14px] text-ink focus:outline-none focus:ring-1 focus:ring-accent";
const ICON_BUTTON: &str = "flex size-10 items-center justify-center rounded-md text-ink-secondary hover:bg-control hover:text-ink";

/// Saves a change and takes the bot the server sends back.
pub(crate) async fn save(mut state: Signal<State>, bot_id: &str, change: Value) -> Result<(), String> {
    // The simple choices (picture, colour, permission level, Codex) show at once, before Catbot
    // answers; a slow answer (a busy computer) used to read as a click that hadn't registered.
    // Only the newest save's answer is taken, so quick clicks don't jump back and forth.
    static LATEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mine = LATEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let before = state.peek().bots.iter().find(|b| b.id == bot_id).cloned();
    if let Some(bot) = state.write().bots.iter_mut().find(|b| b.id == bot_id) {
        show_now(bot, &change);
    }
    let latest = || LATEST.load(std::sync::atomic::Ordering::Relaxed) == mine;
    match api::call("PATCH", &format!("/api/bots/{bot_id}"), Some(&change)).await {
        Ok(answer) => {
            if latest() {
                state.write().apply(&json!({ "kind": "bot", "bot": answer["bot"] }));
            }
            Ok(())
        }
        Err(err) => {
            // Back as it was.
            if latest()
                && let Some(before) = before
                && let Some(bot) = state.write().bots.iter_mut().find(|b| b.id == bot_id)
            {
                *bot = before;
            }
            Err(err)
        }
    }
}

/// A change Catbot is sure to take, shown on the bot before it answers.
fn show_now(bot: &mut Bot, change: &Value) {
    if let Some(level) = change["approvalMode"].as_str() {
        bot.approval_mode = level.to_string();
    }
    if let Some(mark) = change["mark"].as_str() {
        bot.mark = mark.to_string();
    }
    if let Some(color) = change["color"].as_str() {
        bot.color = color.to_string();
    }
    if let Some(codex) = change["codex"].as_bool() {
        bot.codex = codex;
    }
}

/// A channel's settings, in the panel on the right (a bot's are in its panel, `panel.rs`).
#[component]
pub fn SettingsPanel(bot: Bot) -> Element {
    let mut ui = use_context::<Ui>();
    let close = move |_| ui.settings_open.set(false);
    let channel = bot.channel.is_some();
    rsx! {
        aside {
            "aria-label": "Bot settings",
            class: "animate-panel-in absolute inset-0 z-40 flex h-full min-w-0 flex-col border-l border-hairline/40 bg-panel md:relative md:z-20 md:w-[400px] md:shrink-0",
            div { class: "flex items-center justify-between px-4 py-3",
                button { r#type: "button", "aria-label": "Collapse bot settings", class: ICON_BUTTON, onclick: close,
                    Glyph { d: "m15 18-6-6 6-6", size: 18 }
                }
                span { class: "text-[15px] font-semibold text-ink", if bot.is_team_chat() { "Team chat settings" } else if channel { "Channel settings" } else { "Bot settings" } }
                button { r#type: "button", "aria-label": "Close bot settings", class: ICON_BUTTON, onclick: close,
                    Glyph { d: "M18 6 6 18M6 6l12 12", size: 18 }
                }
            }
            div { class: "flex-1 overflow-y-auto px-5 pb-5",
                BotSettings { bot }
            }
        }
    }
}

/// A bot's (or channel's) settings as cards: picture and colour, name, instructions, its AI,
/// approval level, Codex access and deleting. Each change saved as it's made.
#[component]
pub fn BotSettings(bot: Bot) -> Element {
    let state = use_context::<Signal<State>>();
    let mut ui = use_context::<Ui>();
    let mut saving = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut confirm_delete = use_signal(|| false);

    let id = bot.id.clone();
    let change = use_callback(move |change: Value| {
        let id = id.clone();
        spawn(async move {
            saving.set(true);
            problem.set(None);
            if let Err(err) = save(state, &id, change).await {
                problem.set(Some(err));
            }
            saving.set(false);
        });
    });

    let delete_id = bot.id.clone();
    let delete = move |_| {
        let id = delete_id.clone();
        let mut state = state;
        saving.set(true);
        // A task of the app's, not of this panel: the panel closes when its bot goes, often
        // before the answer arrives (the event stream says so first).
        dioxus::core::spawn_forever(async move {
            match api::call("DELETE", &format!("/api/bots/{id}"), None).await {
                // The app then opens another bot (see `App`).
                Ok(_) => {
                    ui.settings_open.set(false);
                    state.write().apply(&json!({ "kind": "bot.deleted", "botId": id }));
                }
                Err(err) => {
                    let _ = problem.try_write().map(|mut p| *p = Some(err));
                    let _ = saving.try_write().map(|mut s| *s = false);
                }
            }
        });
    };

    let mut confirm_archive = use_signal(|| false);
    let archive_id = bot.id.clone();
    let archive = move |_| {
        let id = archive_id.clone();
        let mut state = state;
        saving.set(true);
        // As deleting: the panel closes when its bot leaves the list, often before the answer.
        dioxus::core::spawn_forever(async move {
            match api::post(&format!("/api/bots/{id}/archive"), &json!({})).await {
                Ok(_) => {
                    ui.settings_open.set(false);
                    state.write().apply(&json!({ "kind": "bot.deleted", "botId": id }));
                }
                Err(err) => {
                    let _ = problem.try_write().map(|mut p| *p = Some(err));
                    let _ = saving.try_write().map(|mut s| *s = false);
                    let _ = confirm_archive.try_write().map(|mut c| *c = false);
                }
            }
        });
    };
    let channel = bot.channel.is_some();
    let team_chat = bot.is_team_chat();
    rsx! {
                div { class: "flex flex-col gap-4 pt-4",
                    // Moo's order (2026-11-27): AI, instructions, name and role, then the rest. A
                    // channel, which has no AI of its own, starts with its name.
                    // Which AI, its model, backups and skills (the approval level is in its panel's
                    // Approvals tab, Moo, 2026-11-27).
                    div { class: CARD, hidden: channel,
                        crate::engines::EnginePicker { bot: bot.clone(), saving: saving(), change }
                        crate::engines::Backups { bot: bot.clone(), saving: saving(), change }
                        crate::skills::BotSkills { bot: bot.clone(), saving: saving(), change }
                    }
                    if channel {
                        // Its colour and name.
                        div { class: CARD,
                            div { class: "mb-4 flex items-center gap-3",
                                BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 64, mark: bot.mark.clone(), state: bot.activity.mood() }
                                div { class: "min-w-0",
                                    div { class: "text-[15px] font-semibold text-ink truncate", "{bot.name}" }
                                    div { class: "text-[12px] text-ink-secondary", if channel { "Pick a colour" } else { "Its picture is in the Look tab" } }
                                }
                            }
                            // A bot's picture and colour are in its panel's Look tab (Moo, 2026-11-27); a
                            // channel, which has no tabs, keeps its colour here.
                            if channel {
                                Colours { bot: bot.clone(), change }
                            }
                            label { class: "mt-4 {LABEL}", "Name"
                                input {
                                    key: "{bot.id}-name",
                                    class: FIELD,
                                    maxlength: 60,
                                    value: "{bot.name}",
                                    onchange: {
                                        let current = bot.name.clone();
                                        move |e: FormEvent| {
                                            let name = e.value().trim().to_string();
                                            if !name.is_empty() && name != current {
                                                change(json!({ "name": name }));
                                            }
                                        }
                                    },
                                }
                            }
                            if !channel {
                                crate::profile::RoleFields { bot: bot.clone(), change, field: FIELD, label_class: LABEL }
                            }
                        }
                    }
                    // Instructions.
                    div { class: CARD,
                        label { class: LABEL, if team_chat { "Pinned notes" } else { "Instructions" }
                            textarea {
                                key: "{bot.id}-soul",
                                rows: 6,
                                class: "{FIELD} resize-y text-[13px] leading-relaxed",
                                placeholder: if team_chat { "Who does what, the goals, a checklist… every bot reads these" } else if channel { "What this channel is for; every bot in it reads this" } else { "What this bot is for, and how it should work" },
                                value: "{bot.soul}",
                                onchange: {
                                    let current = bot.soul.clone();
                                    move |e: FormEvent| {
                                        if e.value().trim() != current.trim() {
                                            change(json!({ "soul": e.value() }));
                                        }
                                    }
                                },
                            }
                        }
                        p { class: "mt-1.5 text-[12px] text-ink-tertiary",
                            if team_chat { "The department's shared instructions. Saved when you click away; a bot can propose changes, which you approve." } else { "Saved when you click away. Used from its next message." }
                        }
                    }
                    if !channel {
                        // Its name and role.
                        div { class: CARD,
                            div { class: "mb-4 flex items-center gap-3",
                                BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 64, mark: bot.mark.clone(), state: bot.activity.mood() }
                                div { class: "min-w-0",
                                    div { class: "text-[15px] font-semibold text-ink truncate", "{bot.name}" }
                                    div { class: "text-[12px] text-ink-secondary", if channel { "Pick a colour" } else { "Its picture is in the Look tab" } }
                                }
                            }
                            // A bot's picture and colour are in its panel's Look tab (Moo, 2026-11-27); a
                            // channel, which has no tabs, keeps its colour here.
                            if channel {
                                Colours { bot: bot.clone(), change }
                            }
                            label { class: "mt-4 {LABEL}", "Name"
                                input {
                                    key: "{bot.id}-name",
                                    class: FIELD,
                                    maxlength: 60,
                                    value: "{bot.name}",
                                    onchange: {
                                        let current = bot.name.clone();
                                        move |e: FormEvent| {
                                            let name = e.value().trim().to_string();
                                            if !name.is_empty() && name != current {
                                                change(json!({ "name": name }));
                                            }
                                        }
                                    },
                                }
                            }
                            if !channel {
                                crate::profile::RoleFields { bot: bot.clone(), change, field: FIELD, label_class: LABEL }
                            }
                        }
                    }
                    if channel {
                        crate::channels::ChannelSettings { key: "{bot.id}-members", bot: bot.clone(), saving: saving(), change }
                    }
                    // Codex.
                    div { class: "flex items-center justify-between gap-4 {CARD}", hidden: channel || !bot.codex_here,
                        div { class: "min-w-0",
                            div { class: "text-[15px] font-medium text-ink", "Codex vault" }
                            div { class: "mt-0.5 text-[12px] leading-relaxed text-ink-secondary",
                                if bot.codex { "{bot.name} can read and write your Codex notes." } else { "{bot.name} works only in its own folder." }
                            }
                        }
                        Switch { checked: bot.codex, disabled: false, label: "Codex vault access", on_toggle: move |_| change(json!({ "codex": !bot.codex })) }
                    }
                    // What changed, and Undo (stage 23.4).
                    if !channel {
                        crate::profile::HistoryCard { bot: bot.clone() }
                    }
                    // Putting it away (stage 23.5).
                    if !channel {
                        div { class: CARD, "data-archive-card": true,
                            if confirm_archive() {
                                p { class: "text-[13px] leading-relaxed text-ink", "Put {bot.name} away? It leaves the list and stops answering; its routines wait and it isn't a desktop pet. Its chats, folder and settings are kept. Bring it back from Archived bots under the list." }
                                div { class: "mt-3 flex justify-end gap-2",
                                    button { r#type: "button", class: "rounded-lg px-3 py-2 text-[13px] text-ink-secondary hover:bg-control", onclick: move |_| confirm_archive.set(false), "Keep it out" }
                                    button { r#type: "button", disabled: saving(), "data-archive-confirm": true, class: "rounded-lg bg-ink px-3 py-2 text-[13px] font-medium text-app hover:opacity-90 disabled:opacity-50", onclick: archive, "Put {bot.name} away" }
                                }
                            } else {
                                button { r#type: "button", "data-archive-bot": true, class: "flex items-center gap-2 text-[13px] text-ink-secondary hover:text-ink hover:underline", onclick: move |_| confirm_archive.set(true),
                                    Glyph { d: "M3 3h18v5H3zM5 8v11a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8M10 12h4", size: 14 }
                                    "Put this bot away in the archive…"
                                }
                            }
                        }
                    }
                    // Deleting (not a team chat: it stays while its department does).
                    div { class: CARD, hidden: team_chat,
                        if confirm_delete() {
                            p { class: "text-[13px] leading-relaxed text-ink",
                                if channel { "Delete {bot.name}? Its conversation is deleted for good. The bots in it, and its folder of files, stay." } else { "Delete {bot.name}? Its conversation is deleted for good. Its folder of files stays where it is." }
                            }
                            div { class: "mt-3 flex justify-end gap-2",
                                button { r#type: "button", class: "rounded-lg px-3 py-2 text-[13px] text-ink-secondary hover:bg-control", onclick: move |_| confirm_delete.set(false), "Keep it" }
                                button { r#type: "button", disabled: saving(), class: "rounded-lg bg-danger px-3 py-2 text-[13px] font-medium text-white hover:brightness-110 disabled:opacity-50", onclick: delete, "Delete {bot.name}" }
                            }
                        } else {
                            button { r#type: "button", class: "flex items-center gap-2 text-[13px] text-danger hover:underline", onclick: move |_| confirm_delete.set(true),
                                Glyph { d: "M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6", size: 14 }
                                if channel { "Delete this channel…" } else { "Delete this bot…" }
                            }
                        }
                    }
                    if let Some(err) = problem() {
                        div { role: "alert", class: "text-[12px] text-danger", "{err}" }
                    }
                }
    }
}

/// Their settings switch (`SettingsPrimitives.tsx`).
#[component]
pub fn Switch(checked: bool, disabled: bool, label: String, on_toggle: EventHandler<()>) -> Element {
    rsx! {
        button {
            r#type: "button",
            role: "switch",
            "aria-checked": "{checked}",
            "aria-label": "{label}",
            disabled,
            class: if checked { "relative h-6 w-11 shrink-0 cursor-pointer rounded-full bg-accent transition-colors enabled:hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-40" } else { "relative h-6 w-11 shrink-0 cursor-pointer rounded-full bg-control transition-colors enabled:hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-40" },
            onclick: move |_| on_toggle.call(()),
            span { class: if checked { "absolute top-[3px] left-[21px] h-[18px] w-[18px] rounded-full bg-white transition-[left]" } else { "absolute top-[3px] left-[3px] h-[18px] w-[18px] rounded-full bg-white transition-[left]" } }
        }
    }
}

/// A new bot: name, instructions and picture. It starts out asking before it acts, with the
/// Codex open to it; both can be changed in its settings.
#[component]
pub fn NewBotDialog(on_close: EventHandler<()>) -> Element {
    let mut state = use_context::<Signal<State>>();
    let mut ui = use_context::<Ui>();
    let mut name = use_signal(String::new);
    let mut soul = use_signal(String::new);
    let mut mark = use_signal(|| "cat-head".to_string());
    let mut color = use_signal(|| "green".to_string());
    let mut making = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let local = use_signal(|| None::<(String, String)>);

    let create = move |_| {
        if making() {
            return;
        }
        making.set(true);
        problem.set(None);
        spawn(async move {
            let wanted = name.peek().trim().to_string();
            let mut body = json!({
                "name": if wanted.is_empty() { "New bot".to_string() } else { wanted },
                "soul": soul.peek().trim(),
                "mark": *mark.peek(),
                "color": *color.peek(),
                "approvalMode": "ask",
            });
            if let Some((engine, model)) = local.peek().clone() {
                body["modelSelection"] = json!({ "instanceId": engine, "model": model });
            }
            match api::post("/api/bots", &body).await {
                Ok(answer) => {
                    state.write().apply(&json!({ "kind": "bot", "bot": answer["bot"] }));
                    ui.selected.set(answer["bot"]["id"].as_str().map(str::to_string));
                    on_close.call(());
                }
                Err(err) => problem.set(Some(format!("Couldn't make a new bot: {err}"))),
            }
            making.set(false);
        });
    };

    let shown_name = if name.read().trim().is_empty() { "New bot".to_string() } else { name.read().trim().to_string() };
    let initial = shown_name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".to_string());
    rsx! {
        div { class: "fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4", onclick: move |_| on_close.call(()),
            div {
                role: "dialog",
                "aria-label": "New bot",
                class: "w-full max-w-[440px] rounded-2xl bg-panel p-5 shadow-2xl",
                onclick: move |e| e.stop_propagation(),
                div { class: "mb-4 flex items-center justify-between",
                    span { class: "text-[17px] font-semibold text-ink", "New Bot" }
                    button { r#type: "button", "aria-label": "Close", class: ICON_BUTTON, onclick: move |_| on_close.call(()),
                        Glyph { d: "M18 6 6 18M6 6l12 12", size: 18 }
                    }
                }
                div { class: "mb-4 flex items-center gap-3",
                    BotMark { color: color(), initial, size: 64, mark: mark() }
                    div { class: "flex flex-1 flex-col gap-2",
                        div { class: "flex flex-wrap gap-1",
                            for (m, label) in MARKS {
                                button {
                                    key: "{m}",
                                    r#type: "button",
                                    title: "{label}",
                                    "aria-label": "{label}",
                                    "aria-pressed": "{mark() == m}",
                                    class: if mark() == m { "rounded-lg bg-raised p-1 ring-2 ring-accent" } else { "rounded-lg p-1 hover:bg-raised" },
                                    onclick: move |_| mark.set(m.to_string()),
                                    BotMark { color: color(), initial: "?", size: 28, mark: m.to_string() }
                                }
                            }
                        }
                        div { class: "flex flex-wrap gap-1.5",
                            for c in COLORS {
                                button {
                                    key: "{c}",
                                    r#type: "button",
                                    title: "{c}",
                                    "aria-label": "{c}",
                                    "aria-pressed": "{color() == c}",
                                    class: if color() == c { "size-5 rounded-full ring-2 ring-accent ring-offset-1 ring-offset-panel" } else { "size-5 rounded-full" },
                                    background: "var(--identity-{c})",
                                    onclick: move |_| color.set(c.to_string()),
                                }
                            }
                        }
                    }
                }
                label { class: LABEL, "Name"
                    input { class: FIELD, maxlength: 60, placeholder: "New bot", autofocus: true, oninput: move |e| name.set(e.value()) }
                }
                label { class: "mt-3 {LABEL}", "Instructions"
                    textarea { class: "{FIELD} resize-y text-[13px] leading-relaxed", rows: 4, placeholder: "What this bot is for, and how it should work", oninput: move |e| soul.set(e.value()) }
                }
                if crate::link::on_own_phone() {
                    CopyFromHome { on_close }
                } else {
                    crate::local_ai::NewBotLocal { chosen: local }
                }
                p { class: "mt-3 text-[12px] leading-relaxed text-ink-secondary",
                    "{shown_name} will ask before acting, and can use your Codex notes. Both can be changed in its settings."
                }
                if let Some(err) = problem() {
                    p { role: "alert", class: "mt-2 text-[12px] text-danger", "{err}" }
                }
                div { class: "mt-4 flex justify-end gap-2",
                    button { r#type: "button", class: "rounded-lg px-3 py-2 text-[13px] text-ink-secondary hover:bg-control", onclick: move |_| on_close.call(()), "Cancel" }
                    button { r#type: "button", disabled: making(), class: "ui-button-primary rounded-lg bg-accent px-3 py-2 text-[13px] font-medium text-accent-ink hover:brightness-110 disabled:opacity-50", onclick: create, "Create bot" }
                }
            }
        }
    }
}

/// The phone's own Catbot (stage 26): copy one of the PC's bots over, with its instructions,
/// role, picture and colour. The copy is the phone's own from then on; its AI is the phone's.
#[component]
fn CopyFromHome(on_close: EventHandler<()>) -> Element {
    let mut state = use_context::<Signal<State>>();
    let mut ui = use_context::<Ui>();
    let mut open = use_signal(|| false);
    let mut found = use_signal(|| None::<Result<Vec<Value>, String>>);
    let mut copying = use_signal(|| None::<String>);
    let paired = crate::link::current().is_some();
    let show = move |_| {
        open.set(true);
        spawn(async move {
            let list = api::from_home("/api/bots")
                .await
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()))
                .map(|v| v["bots"].as_array().cloned().unwrap_or_default());
            found.set(Some(list));
        });
    };
    let mut copy = move |bot: Value| {
        let name = bot["name"].as_str().unwrap_or("Bot").to_string();
        copying.set(Some(name.clone()));
        dioxus::core::spawn_forever(async move {
            let body = json!({
                "name": name,
                "soul": bot["soul"],
                "mark": bot["mark"],
                "color": bot["color"],
                "title": bot["title"],
                "description": bot["description"],
                "avatarZoom": bot["avatarZoom"],
                "avatarFocusX": bot["avatarFocusX"],
                "avatarFocusY": bot["avatarFocusY"],
                "approvalMode": "ask",
            });
            match api::post("/api/bots", &body).await {
                Ok(answer) => {
                    let id = answer["bot"]["id"].as_str().unwrap_or_default().to_string();
                    if bot["avatarUrl"].is_string() {
                        let from = bot["id"].as_str().unwrap_or_default();
                        if let Ok(bytes) = api::from_home(&format!("/api/bots/{from}/picture")).await {
                            let _ = api::upload(&format!("/api/bots/{id}/picture"), "picture.png", "image/png", bytes).await;
                        }
                    }
                    if let Ok(again) = api::get(&format!("/api/bots/{id}")).await {
                        state.write().apply(&json!({ "kind": "bot", "bot": again["bot"] }));
                    } else {
                        state.write().apply(&json!({ "kind": "bot", "bot": answer["bot"] }));
                    }
                    ui.selected.set(Some(id));
                    on_close.call(());
                }
                Err(err) => found.set(Some(Err(format!("Couldn't copy {name}: {err}")))),
            }
            copying.set(None);
        });
    };
    if !paired {
        return rsx! {
            p { class: "mt-3 rounded-xl bg-inset px-3 py-2.5 text-[12px] leading-snug text-ink-secondary",
                "Pair with your PC (Home PC in the menu) to copy its bots here."
            }
        };
    }
    rsx! {
        div { class: "mt-3 rounded-xl bg-inset px-3 py-2.5", "data-copy-from-home": true,
            if !open() {
                div { class: "flex items-center gap-2",
                    span { class: "flex-1 text-[12px] leading-snug text-ink-secondary", "Or copy one of your PC's bots, with its instructions and picture." }
                    button { r#type: "button", "data-copy-open": true, class: "shrink-0 rounded-full bg-control px-3 py-1 text-[13px] font-medium text-ink hover:bg-raised", onclick: show, "Copy from PC" }
                }
            } else {
                match found() {
                    None => rsx! { p { class: "text-[12px] text-ink-tertiary", "Asking your PC…" } },
                    Some(Err(err)) => rsx! { p { role: "alert", class: "text-[12px] text-danger", "{err}" } },
                    Some(Ok(bots)) => rsx! {
                        p { class: "mb-1 text-[12px] text-ink-secondary", "Your PC's bots. The copy runs on this phone's AIs." }
                        div { class: "max-h-[220px] overflow-y-auto",
                            for bot in bots {
                                {
                                    let name = bot["name"].as_str().unwrap_or("Bot").to_string();
                                    let color = bot["color"].as_str().unwrap_or("green").to_string();
                                    let mark = bot["mark"].as_str().unwrap_or("cat-head").to_string();
                                    let title = bot["title"].as_str().unwrap_or_default().to_string();
                                    let busy = copying().as_deref() == Some(name.as_str());
                                    let which = bot.clone();
                                    let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                                    rsx! {
                                        button { key: "{name}", r#type: "button", "data-copy-bot": "{name}", disabled: copying().is_some(),
                                            class: "flex w-full items-center gap-2 rounded-lg px-1.5 py-1.5 text-left hover:bg-raised disabled:opacity-60",
                                            onclick: move |_| copy(which.clone()),
                                            BotMark { color, initial, size: 28, mark }
                                            span { class: "flex min-w-0 flex-1 flex-col",
                                                span { class: "truncate text-[13px] text-ink", "{name}" }
                                                if !title.is_empty() { span { class: "truncate text-[11px] text-ink-tertiary", "{title}" } }
                                            }
                                            if busy { span { class: "text-[12px] text-ink-tertiary", "Copying…" } }
                                        }
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

/// A Lucide shape (ISC, see NOTICE).
#[component]
fn Glyph(d: &'static str, size: u32) -> Element {
    rsx! {
        svg { "aria-hidden": "true", width: "{size}", height: "{size}", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
            path { d }
        }
    }
}

/// A bot's settings changed from somewhere other than its settings page (its panel's tabs): the
/// same save, with whether one is going and what went wrong.
pub fn use_change(id: String) -> (Callback<Value>, Signal<bool>, Signal<Option<String>>) {
    let state = use_context::<Signal<State>>();
    let mut saving = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let change = use_callback(move |change: Value| {
        let id = id.clone();
        spawn(async move {
            saving.set(true);
            problem.set(None);
            if let Err(err) = save(state, &id, change).await {
                problem.set(Some(err));
            }
            saving.set(false);
        });
    });
    (change, saving, problem)
}

/// The colour swatches.
#[component]
fn Colours(bot: Bot, change: Callback<Value>) -> Element {
    rsx! {
        div { role: "radiogroup", "aria-label": "Colour", class: "mt-3 flex flex-wrap gap-2",
            for color in COLORS {
                button {
                    key: "{color}",
                    r#type: "button",
                    role: "radio",
                    "aria-checked": "{bot.color == color}",
                    "aria-label": "{color}",
                    title: "{color}",
                    class: if bot.color == color { "size-7 rounded-full ring-2 ring-accent ring-offset-2 ring-offset-card" } else { "size-7 rounded-full hover:scale-110 transition-transform" },
                    background: "var(--identity-{color})",
                    onclick: move |_| change(json!({ "color": color })),
                }
            }
        }
    }
}

/// A bot's picture and colour (its panel's Look tab, Moo's ask on 2026-11-27): the cat
/// pictures, the dog pictures (a bot that wears one is a dog), its own picture, and the colours.
#[component]
pub fn LookSettings(bot: Bot) -> Element {
    let (change, _, problem) = use_change(bot.id.clone());
    rsx! {
        div { "data-panel-tabpanel": "look", class: "flex flex-col gap-3 px-2 pt-2",
            p { class: "text-[13px] text-ink-secondary", "How {bot.name} looks in the list, its chats and on your desktop." }
            // One choice among them all; the dogs stand under their own heading (Dogbot).
            div { role: "radiogroup", "aria-label": "Picture", class: "flex flex-col gap-2",
                for dogs in [false, true] {
                    if dogs {
                        div { class: "flex items-center gap-1.5 text-[12px] font-medium text-ink-secondary", "data-look-dogs": true,
                            img { src: "{DOGBOT_ICON}", alt: "", width: "18", height: "18" }
                            "Dogs"
                        }
                    }
                    div { class: "grid grid-cols-4 gap-2",
                        for (mark, label) in MARKS.into_iter().filter(|(m, _)| is_dog(m) == dogs) {
                            button {
                                key: "{mark}",
                                r#type: "button",
                                role: "radio",
                                "aria-checked": "{bot.mark == mark}",
                                "aria-label": "{label}",
                                title: "{label}",
                                class: if bot.mark == mark { "flex items-center justify-center rounded-xl bg-raised p-2 ring-2 ring-accent" } else { "flex items-center justify-center rounded-xl p-2 hover:bg-raised" },
                                "data-cat-follow": true,
                                onclick: move |_| change(json!({ "mark": mark })),
                                BotMark { color: bot.color.clone(), initial: bot.initial(), size: 44, mark: mark.to_string() }
                            }
                        }
                    }
                }
            }
            Colours { bot: bot.clone(), change }
            crate::profile::PictureEditor { key: "{bot.id}-picture", bot: bot.clone(), change }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
        }
    }
}

/// How much a bot does without asking, and what it was always allowed (its panel's Approvals
/// tab, Moo's ask on 2026-11-27).
#[component]
pub fn ApprovalSettings(bot: Bot) -> Element {
    let (change, _, problem) = use_change(bot.id.clone());
    let full = bot.approval_mode == "full";
    rsx! {
        div { "data-panel-tabpanel": "approvals", class: "flex flex-col px-2 pt-2",
            div { class: LABEL, "Approval level" }
            div { role: "radiogroup", "aria-label": "Approval level", class: "mt-1 flex flex-col gap-1",
                for (level, label, desc) in LEVELS {
                    button {
                        key: "{level}",
                        r#type: "button",
                        role: "radio",
                        "aria-checked": "{bot.approval_mode == level}",
                        class: if bot.approval_mode == level { "flex w-full items-start gap-2.5 rounded-lg bg-raised px-3 py-2 text-start" } else { "flex w-full items-start gap-2.5 rounded-lg px-3 py-2 text-start hover:bg-raised/50" },
                        onclick: move |_| change(json!({ "approvalMode": level })),
                        span { class: if bot.approval_mode == level { "mt-1 size-3.5 shrink-0 rounded-full border-4 border-accent" } else { "mt-1 size-3.5 shrink-0 rounded-full border border-hairline" } }
                        span { class: "min-w-0",
                            span { class: "block text-[14px] text-ink", "{label}" }
                            span { class: if level == "full" { "block text-[12px] leading-snug text-warning" } else { "block text-[12px] leading-snug text-ink-secondary" }, "{desc}" }
                        }
                    }
                }
            }
            if full {
                p { class: "mt-2 text-[12px] text-warning", "{bot.name} acts without asking, anywhere it can reach." }
            }
            // The review check (stage 32.14).
            div { class: "mt-4 flex items-start gap-3", "data-review-check": true,
                div { class: "min-w-0 flex-1",
                    div { class: "text-[14px] text-ink", "Review check" }
                    p { class: "mt-0.5 text-[12px] leading-snug text-ink-secondary",
                        "Another look at {bot.name}'s answers before they're done: a bot that asked it checks the answer, and when you asked, a card in your Inbox asks you."
                    }
                }
                Switch { checked: bot.review_check, disabled: false, label: "Review check".to_string(), on_toggle: {
                    let on = !bot.review_check;
                    move |_| change(json!({ "reviewCheck": on }))
                } }
            }
            // What "Always allow" on its approval cards let it do (allowed.rs).
            if !bot.allowed.is_empty() {
                div { class: "mt-4 {LABEL}", "Always allowed" }
                p { class: "mt-0.5 text-[12px] leading-snug text-ink-secondary", "{bot.name} does these without asking, in its own chat, channels and other bots' chats." }
                ul { "data-always-allowed": true, class: "mt-1 flex flex-col gap-1",
                    for (rule, label) in bot.allowed.clone() {
                        li { key: "{rule}", class: "flex items-center justify-between gap-2 rounded-lg bg-raised px-3 py-1.5",
                            span { class: "min-w-0 truncate text-[13px] text-ink", "{label}" }
                            button {
                                r#type: "button",
                                "aria-label": "Stop always allowing: {label}",
                                class: "h-7 shrink-0 rounded-full px-3 text-[12px] font-medium text-ink-secondary hover:bg-ink/[0.07] hover:text-ink",
                                onclick: move |_| change(json!({ "forgetAllowed": rule })),
                                "Remove"
                            }
                        }
                    }
                }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "mt-2 text-[12px] text-danger", "{err}" }
            }
        }
    }
}
