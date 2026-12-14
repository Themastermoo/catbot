//! A bot's conversation, read only: its header and transcript, with earlier messages loaded
//! as the person scrolls up.
//!
//! Rows follow the full layout of OpenMausBot's `src/components/ChatView.tsx`, `ActivityRun.tsx`,
//! `ToolActivity.tsx` and `DaySeparator.tsx` (Apache-2.0, see NOTICE), for the message kinds
//! Catbot sends. A run of tool steps folds into one line, as theirs does; their extra folding of
//! a finished turn under "Worked for" is not copied yet.

use dioxus::prelude::*;
use dioxus::html::HasFileData;
use serde_json::Value;

use crate::api;
use crate::attach::Attached;
use crate::bots::{Activity, Bot};
use crate::live::{self, Live, State};
use crate::markdown;
use crate::mascots::BotMark;

/// Messages fetched at a time.
const PAGE: usize = 50;
/// How close to the top (px) the person scrolls before earlier messages load.
const LOAD_EARLIER_AT: f64 = 160.0;
/// Their elevated card look (`ELEVATED_CARD`, `ELEVATED_FLOAT`).
const ELEVATED_FLOAT: &str = "bg-composer ring-[0.5px] ring-ink/10 shadow-(--shadow-float)";
/// Their composer: the floating surface on its own softer lift.
const ELEVATED_COMPOSER: &str = "bg-composer ring-[0.5px] ring-ink/10 shadow-(--shadow-composer) [transition:border-radius_300ms,box-shadow_150ms]";
/// Their simple bubble's width: at most 560px, 80% of the column, and 82px short of it.
const SIMPLE_BUBBLE_MAX: &str = "max-w-[min(var(--chat-bubble-max),var(--chat-bubble-pct),calc(100%-82px))]";
/// Their small round controls in the message box (`SIMPLE_CONTROL`).
const SIMPLE_CONTROL: &str = "flex size-7 shrink-0 items-center justify-center rounded-full bg-ink/[0.06] text-ink-tertiary ring-[0.5px] ring-inset ring-ink/[0.08] hover:bg-ink/[0.09] hover:text-ink disabled:opacity-40";

/// A reply cut off where it was read aloud to (voice stage V4b): what was heard, and the rest.
/// None where it was heard to the end, or the mark isn't a place in it.
fn cut_off(text: &str, spoken_to: Option<usize>) -> Option<(&str, &str)> {
    let to = spoken_to.filter(|to| *to < text.len() && text.is_char_boundary(*to))?;
    let (heard, unheard) = text.split_at(to);
    (!unheard.trim().is_empty()).then_some((heard, unheard))
}

/// One message of the transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub id: String,
    /// When it was sent, in ms since the epoch.
    pub at: f64,
    /// The person's own id for a message they sent, so the saved copy can replace the one shown
    /// while it was on its way.
    pub send_id: Option<String>,
    pub body: Body,
    /// Files it came with.
    pub attachments: Vec<Attached>,
    /// The person's reactions on it.
    pub reactions: Vec<String>,
    /// The bot that said it (a channel has several).
    pub bot_id: Option<String>,
    /// A message written earlier and sent at a set time: when it was for, and whether it went
    /// out late (stage 21).
    pub scheduled: Option<(f64, bool)>,
    /// Sent while the bot worked (stage 29.14): waiting for the turn to end, or steered into it.
    pub held: Held,
    /// A reply read aloud and cut off: how far into it the person heard (voice stage V4b).
    pub spoken_to: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    No,
    /// Waiting for the turn to end (it can be steered in).
    Waiting,
    /// Steered into the turn while it ran.
    Steered,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// Something the person wrote.
    Person(String),
    /// Something the bot wrote (markdown).
    Reply(String),
    /// A step of the bot's work: a tool it used, or a note. `ok` is None while it runs.
    Step { name: String, ok: Option<bool> },
    /// A hand-off the limits held back (stage 32.20): a full line, so the reason and where to
    /// change it can be read.
    Held(String),
    /// A task cut short (stage 36.21), with Continue while `state` is "open"; `auto` when the bot
    /// carries on by itself once the limit lifts.
    Continue { text: String, state: String, auto: bool },
    /// One bot handing the work to another (stage 29.12), by name: drawn as a chip with both.
    Handoff { from: String, to: String },
    /// A line about the team in its team chat (stage 30.2): whose, what kind ("handoff",
    /// "finished", "failed", "waiting"), and the chat it opens (`chat_of` owns `thread`).
    TeamUpdate { bot_id: String, kind: String, thread: String, chat_of: String, text: String },
    /// A picture being asked for and drawn (`pictures.rs`).
    Picture(Box<crate::pictures::Card>),
    TeamChange(Box<crate::team::Change>),
    /// A burst's card (stage 32.16).
    Burst(Box<crate::burst::Burst>),
    /// What a bot did to one of its triggers (`triggers.rs`).
    Trigger(Box<Value>),
    /// Something Catbot wrote for the Chief of Staff: a problem to look at, or a check-in.
    FromCatbot { from: String, text: String },
    /// What a turn changed in the bot's folder, and whether it was undone.
    Changes { summary: String, files: Vec<crate::changes::FileChange>, undone: bool },
    /// An approval card: what the bot asked to do, and how the person answered.
    Card {
        title: String,
        subtitle: String,
        answer: Answer,
        /// The question's id, for answering it.
        request_id: Option<String>,
        /// The tool asked for ("Bash", "Write", ...).
        tool: Option<String>,
        /// The "Always allow" button's words, when this kind of question can be always allowed.
        always: Option<String>,
        /// A question in words instead (stage 32.5): what's asked, and once answered, the answers.
        questions: Vec<Asked>,
        answers: Vec<(String, String)>,
    },
}

/// One question a bot asks in words, with the choices it offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub question: String,
    pub header: String,
    pub multi: bool,
    /// Each choice's label and what it means.
    pub options: Vec<(String, String)>,
}

impl Asked {
    pub fn list(wire: &Value) -> Vec<Asked> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        wire.as_array()
            .map(|all| {
                all.iter()
                    .filter(|q| q["question"].as_str().is_some_and(|t| !t.trim().is_empty()))
                    .map(|q| Asked {
                        question: text(&q["question"]),
                        header: text(&q["header"]),
                        multi: q["multiSelect"] == true,
                        options: q["options"].as_array().map(|o| o.iter().map(|o| (text(&o["label"]), text(&o["description"]))).collect()).unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Waiting,
    Allowed,
    Denied,
    /// The turn ended before anyone answered.
    Dismissed,
}

impl Msg {
    /// A `WireMessage`, or None for a kind this view doesn't draw.
    pub fn from_wire(wire: &Value) -> Option<Msg> {
        let id = wire["id"].as_str()?.to_string();
        let at = wire["at"].as_f64().unwrap_or(0.0);
        let text = || wire["text"].as_str().unwrap_or_default().to_string();
        let body = match (wire["kind"].as_str()?, wire["role"].as_str()) {
            ("text", Some("user")) => match wire["fromCatbot"].as_str() {
                Some(from) => Body::FromCatbot { from: from.to_string(), text: text() },
                None => Body::Person(text()),
            },
            ("text", _) => Body::Reply(text()),
            ("activity", _) if wire["teamUpdate"].is_object() => {
                let update = &wire["teamUpdate"];
                let field = |k: &str| update[k].as_str().unwrap_or_default().to_string();
                let name = wire["tool"]["name"].as_str().unwrap_or_default();
                Body::TeamUpdate { bot_id: field("botId"), kind: field("kind"), thread: field("threadId"), chat_of: field("chatOf"), text: name.strip_prefix("notice: ").unwrap_or(name).to_string() }
            }
            ("activity", _) if wire["continue"].is_object() => {
                let name = wire["tool"]["name"].as_str().unwrap_or_default();
                Body::Continue {
                    text: name.strip_prefix("notice: ").unwrap_or(name).to_string(),
                    state: wire["continue"]["state"].as_str().unwrap_or("open").to_string(),
                    auto: wire["continue"]["auto"].is_string(),
                }
            }
            ("activity", _) if wire["held"] == true => {
                let name = wire["tool"]["name"].as_str().unwrap_or_default();
                Body::Held(name.strip_prefix("notice: ").unwrap_or(name).to_string())
            }
            ("activity", _) if wire["handoff"].is_object() => Body::Handoff {
                from: wire["handoff"]["from"].as_str().unwrap_or_default().to_string(),
                to: wire["handoff"]["to"].as_str().unwrap_or_default().to_string(),
            },
            ("activity", _) => {
                let name = wire["tool"]["name"].as_str().unwrap_or_default();
                Body::Step { name: name.strip_prefix("notice: ").unwrap_or(name).to_string(), ok: wire["tool"]["ok"].as_bool() }
            }
            ("image", _) => Body::Picture(Box::new(crate::pictures::Card::from_wire(&wire["image"]))),
            ("team-change", _) => Body::TeamChange(Box::new(crate::team::Change::from_wire(&wire["teamChange"]))),
            ("burst", _) => Body::Burst(Box::new(crate::burst::Burst::from_wire(&wire["burst"]))),
            ("trigger", _) => Body::Trigger(Box::new(wire["trigger"].clone())),
            ("changes", _) => {
                let changes = &wire["changes"];
                Body::Changes {
                    summary: changes["summary"].as_str().unwrap_or("Changed files").to_string(),
                    files: crate::changes::files(&changes["files"]),
                    undone: changes["undone"].as_bool().unwrap_or(false),
                }
            }
            ("options", _) => {
                let card = &wire["card"];
                let answer = match card["answered"].as_str() {
                    Some("allow" | "always" | "answer") if card["dismissed"] != true => Answer::Allowed,
                    Some(_) if card["dismissed"] == true => Answer::Dismissed,
                    Some(_) => Answer::Denied,
                    None if card["dismissed"] == true => Answer::Dismissed,
                    None => Answer::Waiting,
                };
                Body::Card {
                    title: card["title"].as_str().unwrap_or("Approval needed").to_string(),
                    subtitle: card["subtitle"].as_str().unwrap_or_default().to_string(),
                    answer,
                    request_id: card["requestId"].as_str().map(str::to_string),
                    tool: card["tool"].as_str().map(str::to_string),
                    always: card["always"].as_str().filter(|_| card["options"].as_array().is_some_and(|o| o.iter().any(|x| x == "Always allow"))).map(str::to_string),
                    questions: if card["requestType"] == "question" { Asked::list(&card["questions"]) } else { Vec::new() },
                    answers: card["answers"].as_object().map(|a| a.iter().filter_map(|(q, v)| Some((q.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default(),
                }
            }
            _ => return None,
        };
        let send_id = wire["sendId"].as_str().map(str::to_string);
        let attachments = Attached::list(&wire["attachments"]);
        let reactions = wire["reactions"].as_array().map(|r| r.iter().filter_map(|e| e.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let bot_id = wire["botId"].as_str().map(str::to_string);
        let scheduled = wire["scheduled"]["for"].as_f64().map(|due| (due, wire["scheduled"]["late"] == true));
        let held = if wire["held"] == true {
            Held::Waiting
        } else if wire["steered"] == true {
            Held::Steered
        } else {
            Held::No
        };
        let spoken_to = wire["spokenTo"].as_u64().map(|to| to as usize);
        Some(Msg { id, at, send_id, body, attachments, reactions, bot_id, scheduled, held, spoken_to })
    }

    fn is_step(&self) -> bool {
        matches!(self.body, Body::Step { .. })
    }
}

/// What the transcript draws: single messages, and runs of two or more steps folded into a line.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Item {
    One(Msg),
    Run(Vec<Msg>),
}

impl Item {
    fn first(&self) -> &Msg {
        match self {
            Item::One(m) => m,
            Item::Run(steps) => &steps[0],
        }
    }

    fn key(&self) -> String {
        match self {
            Item::One(m) => m.id.clone(),
            Item::Run(steps) => format!("run:{}", steps[0].id),
        }
    }
}

/// Their `groupTranscript`, for Catbot's kinds: neighbouring steps on the same day fold together.
pub fn group(messages: &[Msg]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut run: Vec<Msg> = Vec::new();
    let flush = |run: &mut Vec<Msg>, items: &mut Vec<Item>| match run.len() {
        0 => {}
        1 => items.push(Item::One(run.remove(0))),
        _ => items.push(Item::Run(std::mem::take(run))),
    };
    for m in messages {
        if m.is_step() {
            if run.first().is_some_and(|first| day(first.at) != day(m.at)) {
                flush(&mut run, &mut items);
            }
            run.push(m.clone());
        } else {
            flush(&mut run, &mut items);
            items.push(Item::One(m.clone()));
        }
    }
    flush(&mut run, &mut items);
    items
}

/// Their `describeRun`: "3 steps · Read ×2, Bash".
pub fn describe_run(steps: &[Msg]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for step in steps {
        let Body::Step { name, .. } = &step.body else { continue };
        match counts.iter_mut().find(|(n, _)| n == name) {
            Some((_, count)) => *count += 1,
            None => counts.push((name.clone(), 1)),
        }
    }
    let names: Vec<String> = counts.iter().map(|(n, c)| if *c > 1 { format!("{n} ×{c}") } else { n.clone() }).collect();
    let mut tools = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 3 {
        tools.push_str(&format!(" +{} more", names.len() - 3));
    }
    format!("{} steps · {tools}", steps.len())
}

/// The person's local day number for a time, so two times can be compared by day.
pub fn day(at: f64) -> i64 {
    let offset_ms = js_offset_minutes(at) * 60_000.0;
    ((at - offset_ms) / 86_400_000.0).floor() as i64
}

#[cfg(target_arch = "wasm32")]
fn js_offset_minutes(at: f64) -> f64 {
    js_sys::Date::new(&at.into()).get_timezone_offset()
}

/// In the desktop app, the computer's own time zone (minutes behind UTC, as JavaScript counts).
#[cfg(not(target_arch = "wasm32"))]
fn js_offset_minutes(at: f64) -> f64 {
    use chrono::{Local, Offset, TimeZone};
    match Local.timestamp_millis_opt(at as i64).single() {
        Some(when) => -f64::from(when.offset().fix().local_minus_utc()) / 60.0,
        None => 0.0,
    }
}

/// How close to the bottom (px) still counts as reading the newest messages, so new ones scroll into view.
const FOLLOW_WITHIN: f64 = 120.0;

#[component]
pub fn Chat(bot: Bot) -> Element {
    let thread = bot.thread_id.clone();
    // Which chat a file opened from it goes beside (stage 34.6).
    use_context_provider(|| crate::attach::InChat(thread.clone()));
    let mut state = use_context::<Signal<State>>();
    let mut live_turns = use_context::<crate::live::LiveTurns>();
    let thread_live = use_hook({
        let thread = thread.clone();
        move || live_turns.signal_for(&thread)
    });
    let live_working = use_memo(move || thread_live.read().is_some());
    let live_steerable = use_memo(move || thread_live.read().as_ref().is_some_and(|l| l.steerable));
    // Reading replies aloud and voice chat (stage 22), one for each chat.
    let speaker = use_context_provider(|| crate::voice::Speaker::new(bot.id.clone()));
    let mut loading_latest = use_signal(|| false);
    let mut loading_earlier = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    // Whether the person is at the end of the conversation; new messages then scroll into view.
    let mut following = use_signal(|| true);

    // The newest page, whenever this conversation isn't loaded (first open, or after reconnecting).
    let first_thread = thread.clone();
    use_effect(move || {
        let loaded = state.read().threads.get(&first_thread).is_some_and(|t| t.loaded);
        if loaded || *loading_latest.peek() {
            return;
        }
        let thread = first_thread.clone();
        loading_latest.set(true);
        spawn(async move {
            match api::get(&format!("/api/threads/{thread}/messages?limit={PAGE}")).await {
                Ok(page) => {
                    state.write().loaded(&thread, page_messages(&page), page["hasMore"] == true, false);
                    problem.set(None);
                    following.set(true);
                }
                Err(err) => problem.set(Some(err)),
            }
            loading_latest.set(false);
        });
    });

    // Earlier messages, kept in place on screen while the page grows above them.
    let older_thread = thread.clone();
    let load_earlier = move || {
        let thread = older_thread.clone();
        async move {
            if *loading_earlier.peek() {
                return;
            }
            let before = state.peek().threads.get(&thread).and_then(|t| t.messages.iter().find(|m| !m.id.starts_with("optimistic-")).map(|m| m.id.clone()));
            let Some(before) = before else { return };
            loading_earlier.set(true);
            let keep = document::eval(
                r#"const el = document.getElementById("chat-scroll");
                   const height = el.scrollHeight, top = el.scrollTop;
                   await dioxus.recv();
                   requestAnimationFrame(() => { el.scrollTop = el.scrollHeight - height + top; });"#,
            );
            match api::get(&format!("/api/threads/{thread}/messages?limit={PAGE}&before={before}")).await {
                Ok(page) => state.write().loaded(&thread, page_messages(&page), page["hasMore"] == true, true),
                Err(err) => problem.set(Some(err)),
            }
            let _ = keep.send(true);
            loading_earlier.set(false);
        }
    };

    let earlier_button = load_earlier.clone();
    let (messages, more, loaded) = {
        let state = state.read();
        match state.threads.get(&thread) {
            Some(t) => (t.messages.clone(), t.more, t.loaded),
            None => (Vec::new(), false, false),
        }
    };
    let is_live = live_working();

    // The bot's own finished reply, when it's the chat's last word: a suggestion may follow it
    // (stage 32.10).
    let last_reply = match messages.last() {
        Some(Msg { id, body: Body::Reply(_), bot_id, .. }) if bot.activity == Activity::Idle && !is_live && !id.starts_with("optimistic-") && bot_id.as_deref().is_none_or(|by| by == bot.id) => Some(id.clone()),
        _ => None,
    };
    // New saved rows scroll into view while the person is at the end (coalesced via rAF guard).
    let size = messages.len();
    use_effect(use_reactive!(|size| {
        let _ = size;
        if *following.peek() {
            scroll_chat_to_end();
        }
    }));

    // Each item, with the day line above it when it starts a new day.
    let today = day(js_now());
    let mut previous_day: Option<i64> = None;
    let rows: Vec<(Item, Option<String>)> = group(&messages)
        .into_iter()
        .map(|item| {
            let at = item.first().at;
            let this_day = day(at);
            let stamp = (previous_day != Some(this_day)).then(|| format!("{} {}", day_label(at, today), clock(at)));
            previous_day = Some(this_day);
            (item, stamp)
        })
        .collect();
    let working = bot.activity != Activity::Idle || is_live;
    // A chat where more than one bot talks (a channel, or guests a hand-off brought in): every
    // reply is named, and the header shows who's in it (stage 29.12).
    let guests = guests_of(&messages, &bot.id);
    let room = bot.channel.is_some() || !guests.is_empty();
    let faces: Vec<String> = match &bot.channel {
        Some(info) => info.members.iter().map(|m| m.0.clone()).collect(),
        None if room => std::iter::once(bot.id.clone()).chain(guests).collect(),
        None => Vec::new(),
    };
    // Whether what's waiting can be steered into the running turn (stage 29.14).
    let steerable = live_steerable();
    // The newest hand-off is still going while the chat works.
    let handing = messages.iter().rev().find(|m| matches!(m.body, Body::Handoff { .. })).map(|m| m.id.clone()).filter(|_| working);
    let replies: Vec<(String, String)> = messages.iter().filter_map(|m| match &m.body {
        Body::Reply(text) => Some((m.id.clone(), text.clone())),
        _ => None,
    }).collect();
    // Questions waiting for the person: unanswered cards, while the bot is actually waiting.
    // (A card left unanswered by a turn that's gone, say after a restart, isn't asking anymore.)
    let asking = bot.activity == Activity::WaitingOnYou;
    let pending: Vec<Pending> = if asking { pending_approvals(&messages) } else { Vec::new() };
    rsx! {
        main { class: "relative flex h-full min-w-0 flex-1 flex-col bg-app",
            ChatHead { bot: bot.clone(), faces }
            if let Some(info) = bot.channel.as_ref().filter(|c| c.team_chat) {
                PinnedNotes { text: info.instructions.clone() }
            }
            FindBar { key: "{bot.thread_id}" }
            div {
                id: "chat-scroll",
                class: "glass-scroller min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-y-contain px-5 [overflow-anchor:none]",
                onscroll: move |e| {
                    let data = e.data();
                    let from_end = data.scroll_height() as f64 - data.scroll_top() - data.client_height() as f64;
                    following.set(from_end < FOLLOW_WITHIN);
                    if data.scroll_top() < LOAD_EARLIER_AT && more && !loading_earlier() {
                        spawn(load_earlier.clone()());
                    }
                },
                div {
                    // Not their `glass-scroller-content`: it sets the bottom padding from glass-bar sizes this view has no use for.
                    class: "chat-column relative flex w-full flex-col gap-3 pt-2 pb-8",
                    role: "log",
                    "aria-live": "off",
                    "aria-label": "Conversation with {bot.name}",
                    if loading_earlier() && loaded {
                        div { class: "flex items-center justify-center gap-2 py-3 text-xs text-ink-tertiary",
                            span { class: "inline-block h-3.5 w-3.5 animate-spin rounded-full border-2 border-accent border-t-transparent" }
                            span { "Loading earlier messages…" }
                        }
                    } else if loaded && more {
                        // Scrolling up loads them too, but a short chat may have nothing to scroll.
                        div { class: "flex justify-center py-2",
                            button { r#type: "button", "data-load-earlier": true,
                                class: "rounded-full px-3 py-1 text-[12px] text-ink-secondary hover:bg-raised hover:text-ink",
                                onclick: move |_| { spawn(earlier_button.clone()()); },
                                "Show earlier messages"
                            }
                        }
                    }
                    if let Some(err) = problem() {
                        div { role: "alert", class: "w-fit max-w-[min(var(--chat-bubble-max),var(--chat-bubble-pct))] rounded-xl border border-danger/30 bg-danger/10 px-3.5 py-2.5 text-[14px] text-danger",
                            "Couldn't load this conversation: {err}"
                        }
                    }
                    if loaded && messages.is_empty() && !is_live && problem().is_none() {
                        EmptyChat { bot: bot.clone() }
                    }
                    for (item, stamp) in rows {
                        div { key: "{item.key()}", class: "contents",
                            if let Some(stamp) = stamp {
                                div { class: "py-3 text-center text-[13px] text-ink-secondary", "{stamp}" }
                            }
                            {
                                match item {
                                    Item::One(m) => {
                                        let handing = handing.as_deref() == Some(m.id.as_str());
                                        rsx! { Row { message: m, bot_name: bot.name.clone(), bot_color: Some(bot.color.clone()), asking, thread: bot.thread_id.clone(), bot_id: bot.id.clone(), working, speakers: bot.channel.clone(), room, handing, steerable } }
                                    }
                                    Item::Run(steps) => rsx! { Run { steps, bot_name: bot.name.clone(), asking } },
                                }
                            }
                        }
                    }
                    if is_live {
                        LiveTurn { live_signal: thread_live, following, room, bot_id: bot.id.clone(), bot_color: Some(bot.color.clone()), speakers: bot.channel.clone(), thread: bot.thread_id.clone() }
                    } else if working {
                        TurnLine { thread: bot.thread_id.clone(), color: bot.color.clone(), mark: bot.mark.clone() }
                    }
                }
            }
            crate::voice::Reader { replies, loaded, thread: bot.thread_id.clone() }
            crate::voice::LiveReader { live: thread_live }
            if (speaker.chat_open)() {
                crate::voice::VoiceChat { bot_id: bot.id.clone(), thread: bot.thread_id.clone(), name: bot.name.clone(), working, waiting_on: pending.first().map(|p| (p.request_id.clone(), crate::voice::waiting_line(p.tool.as_deref(), !p.questions.is_empty()))) }
            } else {
                Composer { bot: bot.clone(), working, pending, after: last_reply, on_send: move |_| following.set(true) }
            }
        }
    }
}

/// Coalesces rapid auto-scroll requests to a single animation frame.
fn scroll_chat_to_end() {
    document::eval(
        r#"if (!window.__catbotScrollPending) {
            window.__catbotScrollPending = true;
            requestAnimationFrame(() => {
                window.__catbotScrollPending = false;
                const el = document.getElementById("chat-scroll");
                if (el) el.scrollTop = el.scrollHeight;
            });
        }"#,
    );
}

/// The turn as it happens: its steps, then the reply streaming in. Subscribes ONLY to this
/// thread's `LiveTurns` signal so token deltas never re-render the rest of the chat.
#[component]
fn LiveTurn(
    live_signal: Signal<Option<Live>>,
    following: Signal<bool>,
    /// A chat with several bots: the reply is named, and so is who's working.
    #[props(default)]
    room: bool,
    #[props(default)] bot_id: String,
    #[props(default)] bot_color: Option<String>,
    #[props(default)] speakers: Option<crate::bots::ChannelInfo>,
    /// The chat, for when its turn last sent anything.
    #[props(default)]
    thread: String,
) -> Element {
    // The hook comes before the early return, so every render calls the same hooks.
    let size = live_signal.read().as_ref().map_or(0, |live| live.text.len() + live.steps.len() * 1000);
    use_effect(use_reactive!(|size| {
        let _ = size;
        if *following.peek() {
            scroll_chat_to_end();
        }
    }));
    let Some(live) = live_signal() else { return rsx! {} };
    let who = live.bot_id.clone().filter(|_| room);
    // The working line's cat wears the colour of the bot at work (or of the chat's own bot).
    let tint = {
        let state = consume_context::<Signal<State>>();
        let state = state.peek();
        let id = live.bot_id.as_deref().unwrap_or(bot_id.as_str());
        state.bots.iter().find(|b| b.id == id).map(|b| (b.color.clone(), b.mark.clone()))
    };
    let (tint, mark) = tint.unzip();
    rsx! {
        div { class: "contents", "data-live-turn": true,
            if !live.text.is_empty() {
                Row { message: Msg { id: "live".into(), at: js_now(), send_id: None, body: Body::Reply(live.text), attachments: Vec::new(), reactions: Vec::new(), bot_id: live.bot_id, scheduled: None, held: Held::No, spoken_to: None }, bot_id, bot_color, speakers, room, live: true }
            }
            TurnLine { steps: live.steps, started: live.started, thinking: live.thinking, writing: live.writing, thread, who, color: tint, mark: mark.unwrap_or_default() }
        }
    }
}

/// How full the bot's memory of this chat is, over the message box (stage 34.5, after MausBot
/// 0.1.187's context menu), from `/context`; `/compact` opens it compacting. Shows the AI's own
/// reading from its last turn, or Catbot's guess; Compact now; ✕ or Esc closes it.
#[component]
fn ContextCard(thread: String, compact_now: bool, on_close: EventHandler<()>) -> Element {
    let mut reading = use_signal(|| None::<serde_json::Value>);
    let mut problem = use_signal(|| None::<String>);
    let mut asked = use_signal(|| false);
    let path = format!("/api/threads/{thread}/context");
    let compact_path = format!("/api/threads/{thread}/compact");
    let start = use_callback(move |_: ()| {
        let compact_path = compact_path.clone();
        spawn(async move {
            problem.set(None);
            match api::post(&compact_path, &serde_json::json!({})).await {
                Ok(_) => {
                    asked.set(true);
                    if let Some(now) = reading.write().as_mut() {
                        now["compacting"] = serde_json::json!(true);
                    }
                }
                Err(err) => problem.set(Some(err)),
            }
        });
    });
    // Read now, then again every few seconds (every second while it compacts).
    use_future(move || {
        let path = path.clone();
        async move {
            if compact_now {
                start.call(());
            }
            let mut second = 0u32;
            loop {
                // Every second once Compact was pressed here (or while it compacts), so its end
                // shows at once; every five otherwise.
                let busy = *asked.peek() || compact_now || reading.peek().as_ref().is_some_and(|r| r["compacting"] == true);
                if second.is_multiple_of(5) || busy {
                    match api::get(&path).await {
                        Ok(now) => reading.set(Some(now)),
                        Err(err) => problem.set(Some(err)),
                    }
                }
                second = second.wrapping_add(1);
                crate::events::pause(1000).await;
            }
        }
    });
    use_effect(|| {
        document::eval(r#"document.querySelector("[data-context-card]")?.focus();"#);
    });
    let now = reading();
    let tokens = now.as_ref().and_then(|r| r["tokens"].as_u64()).unwrap_or(0);
    // Compacted by Claude or Codex, not read since: its size comes with the next reply.
    let pending = now.as_ref().is_some_and(|r| r["pending"] == true);
    let window = now.as_ref().and_then(|r| r["window"].as_u64()).filter(|w| *w > 0);
    let estimated = now.as_ref().is_some_and(|r| r["estimated"] == true);
    let compacting = now.as_ref().is_some_and(|r| r["compacting"] == true);
    let busy = now.as_ref().is_some_and(|r| r["busy"] == true);
    let how = now.as_ref().and_then(|r| r["how"].as_str()).unwrap_or("catbot").to_string();
    let name = now.as_ref().and_then(|r| r["botName"].as_str()).map(str::to_string);
    let title = name.as_ref().map_or("This chat's context".to_string(), |n| format!("{n}'s memory of this chat"));
    let share = window.filter(|_| !pending).map(|w| ((tokens as f64 / w as f64) * 100.0).round().min(100.0) as u64);
    let about = if estimated { "About " } else { "" };
    let amount = match window {
        Some(w) => format!("{about}{} of {} tokens", token_count(tokens), token_count(w)),
        None => format!("{about}{} tokens", token_count(tokens)),
    };
    let bar = match share {
        Some(p) if p >= 85 => "bg-danger",
        _ => "bg-accent",
    };
    let last = now.as_ref().and_then(|r| r["compacted"]["at"].as_f64()).map(|at| {
        let by = match now.as_ref().and_then(|r| r["compacted"]["how"].as_str()) {
            Some("claude") => "by Claude",
            Some("codex") => "by Codex",
            _ => "with Catbot's summary",
        };
        format!("Compacted {} {by}.", ago(at))
    });
    let what = match how.as_str() {
        "claude" => "Compact asks Claude to summarize the chat and carry on from that.",
        "codex" => "Compact asks Codex to summarize the chat and carry on from that.",
        _ => "Compact has Catbot write a summary that stands in for the chat so far; the bot starts afresh from it.",
    };
    rsx! {
        div {
            class: "mb-2 flex flex-col gap-2 rounded-xl border border-hairline/50 bg-card px-3 py-2.5 text-[13px] focus:outline-none",
            role: "dialog",
            "aria-label": "{title}",
            tabindex: "-1",
            "data-context-card": true,
            onkeydown: move |e: KeyboardEvent| {
                if e.key() == Key::Escape {
                    on_close.call(());
                }
            },
            div { class: "flex items-center gap-2",
                span { class: "min-w-0 flex-1 truncate font-medium text-ink", "{title}" }
                button { r#type: "button", class: "flex size-5 shrink-0 items-center justify-center rounded text-ink-secondary hover:bg-control", "aria-label": "Close", onclick: move |_| on_close.call(()), "×" }
            }
            if now.is_none() {
                p { class: "text-ink-tertiary", "Reading…" }
            } else {
                if pending {
                    p { class: "text-ink-secondary", "data-context-pending": true,
                        {format!("Its new size shows after {}'s next reply.", name.clone().unwrap_or_else(|| "the bot".into()))}
                    }
                } else {
                div { class: "flex items-baseline gap-2", "data-context-amount": "{tokens}",
                    span { class: "text-ink", "{amount}" }
                    if let Some(p) = share {
                        span { class: "tabular-nums text-ink-secondary", "· {p}%" }
                    }
                    if estimated {
                        span { class: "text-[12px] text-ink-tertiary", title: "Catbot's guess from the chat's length; the AI's own reading comes after its next turn.", "(a guess)" }
                    }
                }
                }
                if let Some(p) = share {
                    div { class: "h-1.5 w-full overflow-hidden rounded-full bg-raised", role: "progressbar", "aria-valuenow": "{p}", "aria-valuemin": "0", "aria-valuemax": "100",
                        div { class: "h-full rounded-full {bar}", style: "width: {p}%" }
                    }
                }
                if let Some(last) = last {
                    p { class: "text-[12px] text-ink-secondary", "data-context-last": true, "{last}" }
                }
                div { class: "flex items-center gap-2 pt-0.5",
                    button {
                        r#type: "button",
                        class: "rounded-md bg-raised px-2.5 py-1 text-[12px] font-medium text-ink hover:bg-control disabled:opacity-50",
                        disabled: compacting || busy,
                        "data-context-compact": true,
                        onclick: move |_| start.call(()),
                        if compacting { "Compacting…" } else { "Compact now" }
                    }
                    span { class: "min-w-0 text-[12px] leading-snug text-ink-tertiary",
                        if busy && !compacting { "It's working: compact once it's done." } else { "{what}" }
                    }
                }
                if asked() && !compacting && problem().is_none() {
                    p { class: "text-[12px] text-ink-secondary", "data-context-done": true, "Done: the chat says how it went." }
                }
            }
            if let Some(err) = problem() {
                p { role: "alert", class: "text-[12px] text-danger", "{err}" }
            }
        }
    }
}

/// How long ago a time (ms since the epoch) was, in words: "just now", "5 min ago", "3 h ago",
/// "yesterday", "2 days ago"; nothing for no time.
pub fn ago(then: f64) -> String {
    if !then.is_finite() || then <= 0.0 {
        return String::new();
    }
    let minutes = ((js_now() - then) / 60_000.0).max(0.0) as i64;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => match minutes / 1440 {
            1 => "yesterday".into(),
            d => format!("{d} days ago"),
        },
    }
}

/// A count of tokens, short: 640, 8.4k, 84k, 1.2M.
pub fn token_count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1000.0).replace(".0k", "k"),
        10_000..=999_999 => format!("{}k", (n as f64 / 1000.0).round() as u64),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

/// The working line (stage 33, MausBot's `TurnPresence`; Moo, 2026-12-02: "it brings me comfort
/// that the bot is currently working"). One line for the whole turn: the robot cat at its laptop
/// in the bot's colour, "Working", how long the turn has run, and what it's doing now in plain
/// words ("Running scrape.py"), rotating through a few others ("Checking the output") while a
/// step runs long; "nothing new for 3 min" when the turn has gone quiet. With steps, the line
/// opens a card of the latest ones: ✓ done, ✕ failed, ● running. In a chat with several bots,
/// `who` (a bot's id) names the one at work: "Kiwi is working".
#[component]
fn TurnLine(
    #[props(default)] steps: Vec<crate::live::LiveStep>,
    /// When the turn started (ms since the epoch); 0 when this window didn't see it start.
    #[props(default)]
    started: f64,
    #[props(default)] thinking: bool,
    #[props(default)] writing: bool,
    #[props(default)] thread: String,
    #[props(default)] who: Option<String>,
    #[props(default)] color: Option<String>,
    #[props(default)] mark: String,
) -> Element {
    use crate::step_words::{phrase_at, phrase_step, step_words, THINKING, THINKING_ALTERNATES};
    let mut open = use_signal(|| false);
    let mut all = use_signal(|| false);
    let mounted = use_hook(js_now);
    let mut tick = use_signal(js_now);
    use_future(move || async move {
        loop {
            crate::events::pause(1000).await;
            tick.set(js_now());
        }
    });
    // When the phrase now showing began, for when to turn to the next one.
    let phase_began = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new((String::new(), 0.0))));
    let now = tick().max(mounted);
    let who = who.and_then(|id| speaker(&consume_context::<Signal<State>>().peek(), &id));
    let color = who.as_ref().map(|w| w.color.clone()).or(color);
    let lead = who.as_ref().map_or("Working".to_string(), |w| format!("{} is working", w.name));
    let since = if started > 0.0 { started } else { mounted };
    let elapsed = elapsed_label(now - since);

    // What it's doing now: the step running, else writing its reply, else thinking.
    let running = steps.iter().rev().find(|s| s.ok.is_none() && !s.title.is_empty());
    let (phase, phrases, hover) = if let Some(step) = running {
        let words = step_words(&step.title, &step.summary);
        let phrases: Vec<String> = std::iter::once(words.now).chain(words.alternates.iter().map(|a| a.to_string())).collect();
        (format!("step:{}", step.id), phrases, Some(step.name.clone()))
    } else if writing {
        ("reply".to_string(), vec!["Writing a reply".to_string()], None)
    } else if thinking {
        ("thinking".to_string(), std::iter::once(THINKING).chain(THINKING_ALTERNATES.iter().copied()).map(str::to_string).collect(), None)
    } else {
        (String::new(), Vec::new(), None)
    };
    let held = {
        let mut began = phase_began.borrow_mut();
        if began.0 != phase {
            *began = (phase.clone(), now);
        }
        now - began.1
    };
    let seed = format!("{thread}|{phase}");
    let choices: Vec<&str> = phrases.iter().map(String::as_str).collect();
    let current = phrase_at(&choices, &seed, phrase_step(&seed, held)).to_string();
    // A turn that has sent nothing for two minutes says so.
    let silence = (!thread.is_empty()).then(|| now - crate::live::heard_since(&thread)).filter(|quiet| *quiet >= 120_000.0).map(|quiet| {
        let minutes = (quiet / 60_000.0) as u64;
        if minutes < 60 { format!("nothing new for {minutes} min") } else { format!("nothing new for {} h", minutes / 60) }
    });

    let expandable = !steps.is_empty();
    let shown_from = if all() { 0 } else { steps.len().saturating_sub(4) };
    let more = steps.len() > 4;
    let total = steps.len();
    let status = rsx! {
        span { class: "flex min-w-0 flex-wrap items-baseline gap-x-1.5 gap-y-1 leading-none", "data-turn-status": true,
            if current.is_empty() {
                Shimmer { text: lead.clone(), class: "text-[13px]" }
            } else {
                span { class: "text-[13px] text-ink-secondary",
                    if let Some(w) = &who {
                        span { class: "bot-identity font-semibold", "data-bot-color": "{w.color}", "{w.name}" }
                        " is working"
                    } else {
                        "Working"
                    }
                }
            }
            Dot {}
            span { class: "text-[12px] tabular-nums text-ink-tertiary", "data-turn-timer": true, "{elapsed}" }
            if !current.is_empty() {
                Dot {}
                // One phrase at a time; a new one fades in where the last one was.
                span { class: "relative grid min-w-0 max-w-full text-[13px]", title: hover.clone(), "data-turn-now": "{current}",
                    Shimmer { key: "{current}", text: current.clone(), class: "truncate turn-phrase-in" }
                }
            }
            if let Some(silence) = silence {
                Dot {}
                span { class: "text-[12px] text-ink-tertiary", "data-turn-silent": true, "{silence}" }
            }
        }
    };
    rsx! {
        div { class: "flex justify-start", role: "status", "aria-label": "{lead}", "data-turn-line": "{total}",
            "data-working-bot": who.as_ref().map(|w| w.name.clone()),
            onkeydown: move |e: KeyboardEvent| {
                if e.key() == Key::Escape && open() {
                    open.set(false);
                }
            },
            div { class: "grid min-w-0 max-w-full grid-cols-[auto_minmax(0,1fr)] items-center gap-x-2",
                span { class: "flex shrink-0 items-center", "aria-hidden": "true",
                    if let Some(color) = color {
                        // A dog bot's is the robot dog (Dogbot).
                        crate::cat_anim::TypingCat { color, mark: who.as_ref().map(|w| w.mark.clone()).unwrap_or(mark) }
                    } else {
                        span { class: "flex items-center gap-1",
                            for i in 0..3 {
                                span { key: "{i}", class: "size-1.5 animate-pulse rounded-full bg-ink-secondary", style: "animation-delay: {i * 200}ms" }
                            }
                        }
                    }
                }
                if expandable {
                    div { class: "flex min-w-0 justify-start",
                        button { r#type: "button", class: "turn-now-toggle", "aria-expanded": "{open()}", "aria-label": "What it's doing",
                            onclick: move |_| open.toggle(),
                            {status}
                            if open() {
                                Icon { path: CHEVRON_DOWN, class: "turn-now-chevron rotate-180", size: 12 }
                            } else {
                                Icon { path: CHEVRON_DOWN, class: "turn-now-chevron", size: 12 }
                            }
                        }
                    }
                } else {
                    {status}
                }
                if expandable && open() {
                    div { class: "turn-now-card col-start-2", role: "region", "aria-label": "What it's doing", "data-now-card": true,
                        ol { class: "flex flex-col gap-1",
                            for step in steps.into_iter().skip(shown_from) {
                                NowStep { key: "{step.id}", step }
                            }
                        }
                        if more {
                            button { r#type: "button", class: "mt-2 self-start rounded text-[13px] text-ink-secondary underline-offset-2 hover:text-ink hover:underline",
                                onclick: move |_| all.toggle(),
                                if all() { "Show the latest" } else { "Show all {total} steps" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One step in the working line's card: "✓ Ran scrape.py", "✕ Ran for f", "● Running a command".
#[component]
fn NowStep(step: crate::live::LiveStep) -> Element {
    let (mark, state) = match step.ok {
        Some(true) => ("✓", "done"),
        Some(false) => ("✕", "failed"),
        None => ("●", "now"),
    };
    // An error the engine reported has no tool: its message is its words.
    let label = if step.title.is_empty() {
        step.name.clone()
    } else {
        let words = crate::step_words::step_words(&step.title, &step.summary);
        if step.ok.is_none() { words.now } else { words.done }
    };
    let tone = if step.ok.is_none() { "text-ink" } else { "text-ink-secondary" };
    rsx! {
        li { class: "flex min-w-0 items-baseline gap-2 text-[13px] leading-5", "data-now-step": state,
            span { "aria-hidden": "true", class: "w-3 shrink-0 text-center text-[11px] text-ink-tertiary", "{mark}" }
            span { class: "min-w-0 truncate {tone}", title: "{step.name}", "{label}" }
            span { class: "sr-only", "{state}" }
        }
    }
}

/// The working line's "·".
#[component]
fn Dot() -> Element {
    rsx! { span { "aria-hidden": "true", class: "text-[12px] text-ink-tertiary", " · " } }
}

/// A phrase with light passing over it, while it's live (`.thinking-shimmer`).
#[component]
fn Shimmer(text: String, #[props(default)] class: &'static str) -> Element {
    // Every phrase's light keeps the same beat, wherever it starts.
    let delay = use_hook(|| format!("-{}ms", (js_now() as u64) % 2000));
    rsx! {
        span { class: "thinking-shimmer {class}", style: "grid-area: 1 / 1; --sheen-period: 2000ms; --sheen-delay: {delay}",
            "{text}"
            span { "aria-hidden": "true", class: "thinking-sheen", span { "data-text": "{text}" } }
        }
    }
}

/// The typing box, as their full-layout composer: a floating rounded box, Enter sends,
/// Shift+Enter starts a new line. While the bot works the box stays open; what's sent then goes
/// in the chat at once and the bot reads it when its turn ends (stage 29.11). Stop ends the turn.
#[component]
fn Composer(bot: Bot, working: bool, pending: Vec<Pending>, after: Option<String>, on_send: EventHandler<()>) -> Element {
    let mut state = use_context::<Signal<State>>();
    // A suggested next message (stage 32.10): asked for once per reply, while the box is empty.
    let looks = use_context::<Signal<crate::looks::Looks>>();
    let mut suggestion = use_signal(|| None::<(String, String)>);
    let mut asked_after = use_signal(|| None::<String>);
    // This chat's draft, if one was left here (`drafts.rs`).
    let drafts = use_context::<Signal<crate::drafts::Drafts>>();
    let draft = use_hook(|| drafts.peek().get(&bot.thread_id).cloned().unwrap_or_default());
    let mut text = use_signal(|| draft.text.clone());
    let mut problem = use_signal(|| None::<String>);
    // The context card over the box (stage 34.5): open, and whether to compact at once.
    let mut context_open = use_signal(|| None::<bool>);
    // Files picked for the next message, uploading or ready.
    let mut tray = use_signal(|| {
        draft.files.iter().map(|f| Tray { key: live::send_id(), name: f.name.clone(), state: TrayState::Ready(f.clone()) }).collect::<Vec<_>>()
    });
    // The box keeps its own text, so a draft is put back into it once it's there.
    let restored = draft.text.clone();
    use_effect(move || {
        if !restored.is_empty() {
            set_box(&restored);
        }
    });
    // Whatever's typed or attached is the chat's draft until it's sent.
    let draft_thread = bot.thread_id.clone();
    use_effect(move || {
        let files = tray.read().iter().filter_map(|t| match &t.state {
            TrayState::Ready(file) => Some(file.clone()),
            _ => None,
        }).collect();
        crate::drafts::keep(drafts, &draft_thread, crate::drafts::Draft { text: text(), files });
    });
    let waiting_on_you = bot.activity == Activity::WaitingOnYou;
    {
        let (bot_id, thread) = (bot.id.clone(), bot.thread_id.clone());
        use_effect(use_reactive!(|after, bot_id, thread| {
            let Some(after) = after.clone().filter(|_| looks().suggested) else { return };
            if asked_after.peek().as_ref() == Some(&after) || !text.peek().is_empty() {
                return;
            }
            asked_after.set(Some(after.clone()));
            let path = format!("/api/bots/{bot_id}/tasks/{thread}/suggest");
            spawn(async move {
                if let Ok(answer) = api::post(&path, &serde_json::json!({ "after": after })).await
                    && let Some(line) = answer["text"].as_str().filter(|t| !t.trim().is_empty())
                {
                    suggestion.set(Some((after, line.to_string())));
                }
            });
        }));
    }
    // Shown only for the reply it follows, while the box is empty.
    let shown: Option<String> = suggestion()
        .filter(|(for_reply, _)| Some(for_reply) == after.as_ref())
        .map(|(_, line)| line)
        .filter(|_| text.read().is_empty() && looks().suggested && !waiting_on_you && !working);
    let use_suggestion = move |line: &str| {
        set_box(line);
        text.set(line.to_string());
        suggestion.set(None);
        document::eval(r#"document.getElementById("composer-box")?.focus()"#);
    };

    let add_bot = bot.id.clone();
    let add_files = use_callback(move |files: Vec<dioxus::html::FileData>| {
        for file in files {
            let bot_id = add_bot.clone();
            let key = live::send_id();
            let name = file.name();
            tray.write().push(Tray { key: key.clone(), name: name.clone(), state: TrayState::Uploading });
            spawn(async move {
                let mime = file.content_type().filter(|m| !m.is_empty()).unwrap_or_else(|| "application/octet-stream".into());
                let result = match file.read_bytes().await {
                    Ok(bytes) => crate::attach::upload(&bot_id, &name, &mime, bytes.to_vec()).await,
                    Err(err) => Err(format!("couldn't read {name}: {err}")),
                };
                if let Some(item) = tray.write().iter_mut().find(|t| t.key == key) {
                    item.state = match result {
                        Ok(attached) => TrayState::Ready(attached),
                        Err(err) => TrayState::Failed(err),
                    };
                }
            });
        }
    });

    // A picture pasted into the box (a screenshot, say) is attached, as a chosen file is (Moo,
    // 2026-11-27). The page hands it over as base64; the bot it goes to follows the open chat.
    let mut paste_bot = use_signal(|| bot.id.clone());
    {
        let id = bot.id.clone();
        use_effect(use_reactive!(|id| paste_bot.set(id)));
    }
    use_future(move || async move {
        use base64::Engine;
        #[cfg(target_os = "android")]
        let script = format!("{PASTE_PICTURES}{PHONE_PICK}{KEEP_LISTENING}");
        #[cfg(not(target_os = "android"))]
        let script = format!("{PASTE_PICTURES}{KEEP_LISTENING}");
        let mut pasted = document::eval(&script);
        while let Ok(file) = pasted.recv::<Value>().await {
            if file["tooBig"] == true {
                // Picked on the phone, but past what a chat takes (stage 37.8).
                let name = file["name"].as_str().unwrap_or("A file").to_string();
                let problem = format!("{name} is bigger than 25 MB, the most a chat takes.");
                tray.write().push(Tray { key: live::send_id(), name, state: TrayState::Failed(problem) });
                continue;
            }
            let (name, mime, bytes) = if file["system"] == true {
                // The page got no picture, though one may be on the clipboard: the Linux app's
                // web view doesn't pass a copied screenshot on (Moo, 2026-11-28). Read it there.
                let Some(png) = crate::attach::clipboard_picture().await else { continue };
                ("Pasted picture.png".to_string(), "image/png".to_string(), png)
            } else {
                let (Some(name), Some(mime), Some(data)) = (file["name"].as_str(), file["mime"].as_str(), file["data"].as_str()) else { continue };
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { continue };
                (name.to_string(), mime.to_string(), bytes)
            };
            let (key, bot_id) = (live::send_id(), paste_bot.peek().clone());
            tray.write().push(Tray { key: key.clone(), name: name.clone(), state: TrayState::Uploading });
            spawn(async move {
                let result = crate::attach::upload(&bot_id, &name, &mime, bytes).await;
                if let Some(item) = tray.write().iter_mut().find(|t| t.key == key) {
                    item.state = match result {
                        Ok(attached) => TrayState::Ready(attached),
                        Err(err) => TrayState::Failed(err),
                    };
                }
            });
        }
    });

    use_drop(|| {
        document::eval(
            r#"if (window.__catbotPaste) { document.removeEventListener("paste", window.__catbotPaste, true); delete window.__catbotPaste; }
            if (window.__catbotPasteKey) { document.removeEventListener("keydown", window.__catbotPasteKey, true); delete window.__catbotPasteKey; }
            if (window.__catbotPick) { document.removeEventListener("click", window.__catbotPick, true); delete window.__catbotPick; }"#,
        );
    });

    let send_bot = bot.clone();
    let send = use_callback(move |(words, files): (String, Vec<Attached>)| {
        let bot = send_bot.clone();
        spawn(async move {
            let id = live::send_id();
            state.write().sending(&bot.thread_id, live::optimistic(&words, &id, js_now(), files.clone()));
            let ids: Vec<&str> = files.iter().map(|f| f.id.as_str()).collect();
            let body = serde_json::json!({ "text": words, "threadId": bot.thread_id, "sendId": id, "attachments": ids });
            if let Err(err) = api::post_within(&format!("/api/bots/{}/messages", bot.id), &body, SEND_WITHIN_MS).await {
                // Arrived after all (its saved copy came over the live feed): nothing to undo.
                let pending = format!("optimistic-{id}");
                if !state.peek().threads.get(&bot.thread_id).is_some_and(|t| t.messages.iter().any(|m| m.id == pending)) {
                    return;
                }
                state.write().unsend(&bot.thread_id, &id);
                problem.set(Some(err));
                // Put the files back too.
                for file in files {
                    tray.write().push(Tray { key: live::send_id(), name: file.name.clone(), state: TrayState::Ready(file) });
                }
                // Give the words back, ahead of anything typed since.
                let typed = text.peek().clone();
                let back = if typed.trim().is_empty() { words } else { format!("{words}\n{typed}") };
                set_box(&back);
                text.set(back);
            }
        });
    });

    // (A signal, so the submit stays copyable.)
    let image_target = use_signal(|| (bot.id.clone(), bot.thread_id.clone()));
    let mut submit = move || {
        let words = text.peek().trim().to_string();
        // `/context` and `/compact` alone (stage 34.5, after MausBot 0.1.187): the context card,
        // nothing sent to the bot.
        let command = words.to_ascii_lowercase();
        if command == "/context" || command == "/compact" {
            problem.set(None);
            text.set(String::new());
            set_box("");
            context_open.set(Some(command == "/compact"));
            return;
        }
        // `/image <what>`: a picture, whichever AI the person then picks to draw it.
        if let Some(prompt) = words.strip_prefix("/image").filter(|p| p.starts_with(char::is_whitespace)).map(str::trim).filter(|p| !p.is_empty()) {
            problem.set(None);
            text.set(String::new());
            set_box("");
            on_send.call(());
            let (bot_id, thread) = image_target.peek().clone();
            let (prompt, typed) = (prompt.to_string(), words.clone());
            spawn(async move {
                let body = serde_json::json!({ "prompt": prompt, "threadId": thread });
                if let Err(err) = api::post(&format!("/api/bots/{bot_id}/images"), &body).await {
                    problem.set(Some(err));
                    text.set(typed.clone());
                    set_box(&typed);
                }
            });
            return;
        }
        let uploading = tray.peek().iter().any(|t| t.state == TrayState::Uploading);
        let files: Vec<Attached> = tray.peek().iter().filter_map(|t| match &t.state {
            TrayState::Ready(file) => Some(file.clone()),
            _ => None,
        }).collect();
        if (words.is_empty() && files.is_empty()) || waiting_on_you {
            return;
        }
        if uploading {
            problem.set(Some("Wait a moment: a file is still uploading.".into()));
            return;
        }
        problem.set(None);
        text.set(String::new());
        tray.set(Vec::new());
        set_box("");
        on_send.call(());
        // Busy or not, it goes in the chat now; a busy bot reads it as soon as its turn ends
        // (the server holds it, stage 29.11).
        send((words, files));
    };

    // The clock beside Send: these words, at a time chosen (stage 21).
    let mut scheduling = use_signal(|| false);
    let later_target = use_signal(|| (bot.id.clone(), bot.thread_id.clone()));
    let send_later = move |at: f64| {
        scheduling.set(false);
        let words = text.peek().trim().to_string();
        if words.is_empty() {
            return;
        }
        if !tray.peek().is_empty() {
            problem.set(Some("A scheduled message carries words only: send the files now, or take them off first.".into()));
            return;
        }
        problem.set(None);
        text.set(String::new());
        set_box("");
        let (bot_id, thread) = later_target.peek().clone();
        spawn(async move {
            if let Err(err) = crate::scheduled::schedule(&bot_id, &thread, &words, at).await {
                problem.set(Some(err));
                text.set(words.clone());
                set_box(&words);
            }
        });
    };

    // The microphone (stage 22): its words go in the box, or are sent, as Settings › Voice says.
    let voice = use_context::<crate::voice::VoiceInfo>();
    let speaker = use_context::<crate::voice::Speaker>();
    let talk_on = voice.listen_on() && !waiting_on_you;
    let heard = move |words: String| {
        let typed = text.peek().trim().to_string();
        let next = if typed.is_empty() { words } else { format!("{typed} {words}") };
        text.set(next.clone());
        set_box(&next);
        if voice.send_at_once() {
            submit();
        } else {
            document::eval(r#"document.getElementById("composer-box")?.focus();"#);
        }
    };

    let stop_bot = bot.clone();
    let stop = use_callback(move |_: ()| {
        let bot = stop_bot.clone();
        spawn(async move {
            let body = serde_json::json!({ "threadId": bot.thread_id });
            if let Err(err) = api::post(&format!("/api/bots/{}/interrupt", bot.id), &body).await {
                problem.set(Some(err));
            }
        });
    });

    let placeholder = if let Some(line) = &shown {
        line.clone()
    } else if waiting_on_you && pending.first().is_some_and(|p| !p.questions.is_empty()) {
        "Type your answer, or pick one above".to_string()
    } else if waiting_on_you {
        "Answer the approval above to continue".to_string()
    } else if working {
        format!("{} is working. Sends when this turn finishes", bot.name)
    } else if let Some(info) = &bot.channel {
        format!("Message {} · @Name asks one bot, otherwise {} answers", bot.name, info.lead_name())
    } else {
        format!("Message {}", bot.name)
    };
    // In a channel, typing @ offers the members whose names start with what follows it.
    let mentions: Vec<(String, String, String, String)> = match &bot.channel {
        Some(info) => {
            let typed = text.read().clone();
            match typed.rsplit([' ', '\n']).next().filter(|w| w.starts_with('@')) {
                Some(word) => {
                    let start = word[1..].to_lowercase();
                    let mut found: Vec<_> = info.members.iter().filter(|m| m.1.to_lowercase().starts_with(&start)).cloned().collect();
                    if "everyone".starts_with(&start) && info.members.len() > 1 {
                        found.push(("everyone".into(), "everyone".into(), String::new(), String::new()));
                    }
                    found
                }
                None => Vec::new(),
            }
        }
        None => Vec::new(),
    };
    // Typing / at the start offers the bot's skills (and /image), and /compact and /context.
    let commands: Vec<String> = {
        let typed = text.read().clone();
        match typed.strip_prefix('/').filter(|rest| !rest.contains(char::is_whitespace)) {
            Some(start) => {
                let own: Vec<String> = if bot.channel.is_none() { std::iter::once("image".to_string()).chain(bot.skills.iter().cloned()).collect() } else { Vec::new() };
                own.into_iter().chain(["compact".to_string(), "context".to_string()]).filter(|name| name.starts_with(start) && name != start).collect()
            }
            _ => Vec::new(),
        }
    };
    let has_words = !text.read().trim().is_empty();
    let has_text = has_words || tray.read().iter().any(|t| matches!(t.state, TrayState::Ready(_)));
    let pick = move |e: FormEvent| {
        add_files(e.files());
        // Picking the same file again should work too.
        document::eval(r#"const input = document.getElementById("composer-file"); if (input) input.value = "";"#);
    };
    let button_style = format!("--bot-button: var(--identity-{}); --bot-button-ink: #ffffff; --bot-button-hover: color-mix(in srgb, var(--identity-{}) 88%, #000000);", bot.color, bot.color);
    rsx! {
        div { class: "pointer-events-none relative shrink-0 px-5 pb-3",
            div { class: "chat-column pointer-events-auto relative w-full",
                if let Some(err) = problem() {
                    div { role: "alert", class: "mb-2 flex items-center gap-2 rounded-lg border border-danger/30 bg-danger/10 px-3 py-2 text-[13px] text-danger",
                        span { class: "min-w-0 flex-1", "{err}" }
                        if at_a_limit(&err) {
                            LimitRetry { on_result: move |said: Option<String>| problem.set(said) }
                        }
                        crate::voice::MicSettings { said: err.clone() }
                        button { r#type: "button", class: "flex size-5 shrink-0 items-center justify-center rounded hover:bg-danger/10", "aria-label": "Dismiss", onclick: move |_| problem.set(None), "×" }
                    }
                }
                if let Some(now) = context_open() {
                    ContextCard { key: "{bot.thread_id}", thread: bot.thread_id.clone(), compact_now: now, on_close: move |_| context_open.set(None) }
                }
                HandoffRows { thread: bot.thread_id.clone() }
                for question in pending.first().cloned().into_iter() {
                    if question.questions.is_empty() {
                        ApprovalPanel { key: "{question.request_id}", bot: bot.clone(), pending: question, count: pending.len(), on_cancel_turn: move |_| stop(()) }
                    } else {
                        QuestionPanel { key: "{question.request_id}", bot: bot.clone(), pending: question, count: pending.len() }
                    }
                }
                crate::scheduled::List { bot_id: bot.id.clone(), thread_id: bot.thread_id.clone() }
                div { class: "relative",
                    div { "aria-hidden": "true", class: "pointer-events-none absolute -left-5 -right-5 -bottom-3 top-1/2 bg-app" }
                    div {
                        "data-composer": true,
                        class: "composer-shell relative z-[1] rounded-[22px] p-2 has-[textarea:focus]:ring-ink/[0.22] hover:ring-ink/[0.22] {ELEVATED_COMPOSER}",
                        ondragover: move |e| e.prevent_default(),
                        ondrop: move |e| {
                            e.prevent_default();
                            add_files(e.files());
                        },
                        if !tray.read().is_empty() {
                            div { class: "flex flex-wrap gap-1.5 px-1 pb-1.5 pt-1", "data-composer-tray": true,
                                for item in tray.read().iter().cloned() {
                                    {
                                        let key = item.key.clone();
                                        let (note, tone) = match &item.state {
                                            TrayState::Uploading => ("uploading…".to_string(), "text-ink-tertiary"),
                                            TrayState::Ready(file) => (crate::attach::size_words(file.size), "text-ink-tertiary"),
                                            TrayState::Failed(err) => (err.clone(), "text-danger"),
                                        };
                                        rsx! {
                                            span { key: "{key}", "data-tray-file": true, class: "flex max-w-[260px] items-center gap-1.5 rounded-lg bg-raised px-2 py-1 text-[12px] text-ink",
                                                span { class: "min-w-0 truncate", "{item.name}" }
                                                span { class: "shrink-0 truncate {tone}", "{note}" }
                                                button {
                                                    r#type: "button",
                                                    "aria-label": "Remove {item.name}",
                                                    class: "flex size-4 shrink-0 items-center justify-center rounded text-ink-secondary hover:bg-control",
                                                    onclick: move |_| tray.write().retain(|t| t.key != key),
                                                    "×"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if !commands.is_empty() {
                            div { class: "flex flex-wrap gap-1.5 px-1 pb-1.5 pt-1", "data-commands": true,
                                for name in commands {
                                    button {
                                        key: "{name}",
                                        r#type: "button",
                                        "data-command": "{name}",
                                        class: "rounded-full bg-raised px-2.5 py-0.5 font-mono text-[12px] text-ink hover:bg-control",
                                        onclick: move |_| {
                                            // These two act at once; the rest go in the box to be finished.
                                            if name == "compact" || name == "context" {
                                                text.set(String::new());
                                                set_box("");
                                                context_open.set(Some(name == "compact"));
                                                return;
                                            }
                                            let next = format!("/{name} ");
                                            text.set(next.clone());
                                            set_box(&next);
                                            document::eval(r#"document.getElementById("composer-box")?.focus();"#);
                                        },
                                        "/{name}"
                                    }
                                }
                            }
                        }
                        if !mentions.is_empty() {
                            div { class: "flex flex-wrap gap-1.5 px-1 pb-1.5 pt-1", "data-mentions": true,
                                for (id, name, _, _) in mentions {
                                    button {
                                        key: "{id}",
                                        r#type: "button",
                                        "data-mention": "{name}",
                                        class: "rounded-full bg-raised px-2.5 py-0.5 text-[12px] text-ink hover:bg-control",
                                        onclick: move |_| {
                                            let typed = text.peek().clone();
                                            let cut = typed.rfind(['@']).unwrap_or(typed.len());
                                            let next = format!("{}@{} ", &typed[..cut], name);
                                            text.set(next.clone());
                                            set_box(&next);
                                            document::eval(r#"document.getElementById("composer-box")?.focus();"#);
                                        },
                                        "@{name}"
                                    }
                                }
                            }
                        }
                        div { class: "flex items-end gap-2",
                            input { id: "composer-file", r#type: "file", multiple: true, class: "hidden", onchange: pick }
                            // Their +: with one thing to add (files), it adds it straight away.
                            span { class: "flex h-8 shrink-0 items-center",
                            button {
                                r#type: "button",
                                "aria-label": "Add photos & files",
                                title: "Add photos & files",
                                "data-attach": true,
                                disabled: waiting_on_you,
                                class: "{SIMPLE_CONTROL}",
                                onclick: move |_| { document::eval(r#"document.getElementById("composer-file")?.click();"#); },
                                crate::sidebar::Icon { name: "plus", size: 16 }
                            }
                            }
                            textarea {
                                id: "composer-box",
                                rows: 1,
                                // The box keeps its own text; the program only listens (and clears it after
                                // sending). Writing it back on every key loses keys in the desktop app, where
                                // each key's round trip takes longer than the next key.
                                disabled: waiting_on_you,
                                placeholder: "{placeholder}",
                                "aria-label": "Message {bot.name}",
                                class: "block max-h-[9rem] min-h-8 w-full resize-none overflow-y-auto bg-transparent px-0.5 py-1 text-[15px] leading-6 placeholder:text-ink-tertiary focus:outline-none",
                                oninput: move |e| {
                                    text.set(e.value());
                                    document::eval(RESIZE_BOX);
                                },
                                "data-suggested": shown.is_some(),
                                onkeydown: {
                                    let (tab_fill, mut use_it) = (shown.clone(), use_suggestion);
                                    move |e: KeyboardEvent| {
                                        if e.key() == Key::Enter && !e.modifiers().shift() && !e.data().is_composing() {
                                            e.prevent_default();
                                            submit();
                                        } else if let Some(line) = tab_fill.as_ref().filter(|_| e.key() == Key::Tab && e.modifiers().is_empty()) {
                                            // Tab takes the suggested reply (stage 32.10); Escape drops it.
                                            e.prevent_default();
                                            use_it(line);
                                        } else if tab_fill.is_some() && e.key() == Key::Escape {
                                            suggestion.set(None);
                                        }
                                    }
                                },
                            }
                            if let Some(line) = shown.clone() {
                                div { class: "-mt-1 mb-1 flex items-center gap-2 text-[11px] text-ink-tertiary",
                                    span { class: "pointer-coarse:hidden", "Tab to use the suggestion · Esc to dismiss" }
                                    button {
                                        r#type: "button",
                                        "data-use-suggestion": true,
                                        class: "hidden rounded-full bg-ink/[0.07] px-2.5 py-0.5 font-medium text-ink-secondary pointer-coarse:inline-flex",
                                        onclick: {
                                            let mut use_it = use_suggestion;
                                            move |_| use_it(&line)
                                        },
                                        "Use"
                                    }
                                }
                            }
                            div { class: "flex h-8 items-center gap-2",
                                if bot.channel.is_none() {
                                    crate::model_menu::UsageGauge { bot: bot.clone(), working }
                                }
                                if working {
                                    button {
                                        r#type: "button",
                                        "aria-label": "Stop this turn",
                                        title: "Stop",
                                        class: "{SIMPLE_CONTROL}",
                                        onclick: move |_| stop(()),
                                        svg { width: "11", height: "11", view_box: "0 0 24 24", fill: "currentColor", rect { x: "3", y: "3", width: "18", height: "18", rx: "3" } }
                                    }
                                }
                                if talk_on {
                                    crate::voice::MicButton { disabled: false, on_words: heard, on_problem: move |p: String| problem.set(Some(p)) }
                                    button {
                                        r#type: "button",
                                        "aria-label": "Voice chat",
                                        title: "Voice chat",
                                        "data-voice-chat-open": true,
                                        class: "{SIMPLE_CONTROL}",
                                        onclick: move |_| { let mut open = speaker.chat_open; open.set(true); },
                                        crate::sidebar::Icon { name: "audio-lines", size: 15 }
                                    }
                                }
                                if !waiting_on_you {
                                    span { class: "relative flex items-center",
                                        button {
                                            r#type: "button",
                                            "aria-label": "Send later",
                                            "aria-haspopup": "menu",
                                            title: "Send later",
                                            "data-schedule": true,
                                            disabled: !has_words,
                                            class: "{SIMPLE_CONTROL}",
                                            onclick: move |_| scheduling.toggle(),
                                            crate::sidebar::Icon { name: "clock", size: 15 }
                                        }
                                        if scheduling() {
                                            crate::scheduled::Picker { on_pick: send_later, on_close: move |_| scheduling.set(false) }
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        "aria-label": if working { "Send when this turn finishes" } else { "Send" },
                                        title: if working { "Sends when this turn finishes" } else { "Send" },
                                        style: if working { "" } else { "{button_style}" },
                                        class: if working { "flex size-8 shrink-0 items-center justify-center rounded-full bg-raised text-ink-secondary hover:bg-raised-hover disabled:opacity-40" } else { "bot-button flex size-8 shrink-0 items-center justify-center rounded-full disabled:opacity-40" },
                                        disabled: !has_text,
                                        "data-send": true,
                                        onclick: move |_| submit(),
                                        if working {
                                            svg { width: "15", height: "15", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                                                circle { cx: "12", cy: "12", r: "10" }
                                                path { d: "M12 6v6l4 2" }
                                            }
                                        } else {
                                            svg { width: "16", height: "16", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "1.75", stroke_linecap: "round", stroke_linejoin: "round",
                                                path { d: "m5 12 7-7 7 7" }
                                                path { d: "M12 19V5" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A file picked for the next message.
#[derive(Clone, Debug, PartialEq)]
struct Tray {
    key: String,
    name: String,
    state: TrayState,
}

#[derive(Clone, Debug, PartialEq)]
enum TrayState {
    Uploading,
    Ready(Attached),
    Failed(String),
}

/// Puts text in the typing box (and fits its height to it).
fn set_box(text: &str) {
    let text = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    document::eval(&format!(r#"const box = document.getElementById("composer-box"); if (box) {{ box.value = {text}; }} {RESIZE_BOX}"#));
}

/// The typing box grows with its text, up to its max height.
/// Pictures pasted into the message box, handed to the program one by one as
/// `{ name, mime, data }` (base64). Text pastes as ever.
const PASTE_PICTURES: &str = r#"
if (window.__catbotPaste) document.removeEventListener("paste", window.__catbotPaste, true);
if (window.__catbotPasteKey) document.removeEventListener("keydown", window.__catbotPasteKey, true);
let waiting = null;
const fromSystem = () => { waiting = null; dioxus.send({ system: true }); };
window.__catbotPaste = async (e) => {
    if (!e.target || e.target.id !== "composer-box") return;
    if (waiting) { clearTimeout(waiting); waiting = null; }
    const items = [...((e.clipboardData && e.clipboardData.items) || [])].filter((i) => i.kind === "file" && i.type.startsWith("image/"));
    const files = items.map((i) => i.getAsFile()).filter(Boolean);
    if (!files.length) {
        // No picture came through. If no words did either, the picture may still be on the
        // clipboard where this web view can't see it: ask the app to look.
        const words = e.clipboardData ? e.clipboardData.getData("text/plain") : "";
        if (!words) { e.preventDefault(); fromSystem(); }
        return;
    }
    e.preventDefault();
    let n = 0;
    for (const file of files) {
        const bytes = new Uint8Array(await file.arrayBuffer());
        let bin = "";
        for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
        const ext = (file.type.split("/")[1] || "png").replace("jpeg", "jpg").replace("+xml", "");
        const named = file.name && !/^image\.\w+$/.test(file.name);
        n += 1;
        dioxus.send({ name: named ? file.name : `Pasted picture${n > 1 ? " " + n : ""}.${ext}`, mime: file.type, data: btoa(bin) });
    }
};
// Ctrl+V with only a picture on the clipboard may bring no paste event at all: if none comes
// soon after the keys, ask the app to look.
window.__catbotPasteKey = (e) => {
    if (!e.target || e.target.id !== "composer-box") return;
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.key.toLowerCase() !== "v") return;
    if (waiting) clearTimeout(waiting);
    waiting = setTimeout(fromSystem, 250);
};
document.addEventListener("paste", window.__catbotPaste, true);
document.addEventListener("keydown", window.__catbotPasteKey, true);
"#;

/// The phone's + (stage 37.8): Android's own picker, from a file field of the page's own. Dioxus
/// answers a click on its file fields with a desktop file dialog, which on Android is an empty
/// stub, so the + did nothing (Moo, 2026-12-14). A field Dioxus didn't make goes to the web
/// view's picker. What's chosen is read here and handed over as a pasted picture is; one past
/// the server's 25 MB is named, not read.
#[cfg(target_os = "android")]
const PHONE_PICK: &str = r#"
if (window.__catbotPick) document.removeEventListener("click", window.__catbotPick, true);
window.__catbotPick = (e) => {
    const button = e.target && e.target.closest && e.target.closest("[data-attach]");
    if (!button || button.disabled) return;
    e.preventDefault();
    e.stopPropagation();
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = true;
    input.style.display = "none";
    input.addEventListener("change", async () => {
        const files = [...(input.files || [])];
        input.remove();
        for (const file of files) {
            const name = file.name || "File";
            if (file.size > 25 * 1024 * 1024) { dioxus.send({ name, tooBig: true }); continue; }
            const bytes = new Uint8Array(await file.arrayBuffer());
            let bin = "";
            for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
            dioxus.send({ name, mime: file.type || "application/octet-stream", data: btoa(bin) });
        }
    });
    document.body.appendChild(input);
    input.click();
};
document.addEventListener("click", window.__catbotPick, true);
"#;

/// Keeps a script's channel open, for what it sends later.
const KEEP_LISTENING: &str = "await new Promise(() => {});";

const RESIZE_BOX: &str = r#"requestAnimationFrame(() => { const box = document.getElementById("composer-box"); if (box) { box.style.height = "auto"; box.style.height = box.scrollHeight + "px"; } });"#;

fn page_messages(page: &Value) -> Vec<Msg> {
    page["messages"].as_array().map(|list| list.iter().filter_map(Msg::from_wire).collect()).unwrap_or_default()
}

/// The bar above the conversation: the bot's picture and name, in their floating pill.
/// Clicking it opens the bot's settings, as theirs opens the profile.
#[component]
fn ChatHead(
    bot: Bot,
    /// Who's in a chat with several bots (stage 29.12): their faces sit beside the name.
    #[props(default)]
    faces: Vec<String>,
) -> Element {
    let mut ui = use_context::<crate::settings::Ui>();
    let state = use_context::<Signal<State>>();
    let faces: Vec<Speaker> = faces.iter().filter_map(|id| speaker(&state.read(), id)).collect();
    let shown = faces.len().min(FACES_SHOWN);
    let more = faces.len() - shown;
    let who = faces.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
    let open = (ui.settings_open)();
    // Which chat this is, once the bot has more than one (their `ChatHeadPill`).
    let conversation = (bot.chats.len() > 1).then(|| bot.open_chat().map(|c| c.title.clone()).unwrap_or_else(|| "New chat".into()));
    let label = match &conversation {
        Some(chat) => format!("Open settings for {}, {chat}", bot.name),
        None => format!("Open settings for {}", bot.name),
    };
    let elsewhere = bot.busy_elsewhere();
    let bot_id = bot.id.clone();
    rsx! {
        div { class: "relative z-[25] shrink-0 bg-app/85 px-5 py-3 backdrop-blur-md",
            // Three parts in a row (stage 36.12): the pill stays centred while there's room, and
            // gives way (its name cut short) before it would run under the model pill, as it did
            // in a narrow window with the right panel open.
            div { class: "flex items-center gap-2",
                // Room for the phone's back button.
                div { class: "flex-1", style: "min-width:40px" }
                button {
                    r#type: "button",
                    "data-chathead-pill": true,
                    title: if bot.channel.is_some() { "Open channel settings" } else { "Open bot settings" },
                    "aria-label": "{label}",
                    "aria-expanded": "{open}",
                    class: "group flex min-w-0 max-w-full items-center gap-2 rounded-full py-0.5 pl-1.5 pr-3 text-ink {ELEVATED_FLOAT} transition-colors duration-[120ms] hover:bg-[color-mix(in_srgb,var(--color-composer),var(--color-ink)_7%)]",
                    onclick: move |_| ui.settings_open.toggle(),
                    BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 24, mark: bot.mark.clone(), state: bot.activity.mood() }
                    span { class: "truncate text-[14px] font-semibold text-ink", "{bot.name}" }
                    if let Some(chat) = conversation {
                        svg { "aria-hidden": "true", class: "shrink-0 text-ink-tertiary", width: "12", height: "12", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                            path { d: "m9 18 6-6-6-6" }
                        }
                        span { "data-chathead-conversation": true, dir: "auto", class: "min-w-0 max-w-[180px] truncate text-[14px] font-medium leading-5 text-ink-secondary", "{chat}" }
                    }
                    if !faces.is_empty() {
                        span { "data-chathead-faces": true, class: "ml-1 flex shrink-0 items-center", title: "In this chat: {who}", "aria-label": "In this chat: {who}",
                            for (i, face) in faces.into_iter().take(shown).enumerate() {
                                span { key: "{face.id}", class: "inline-flex rounded-full ring-2 ring-app", style: if i > 0 { "margin-left:-6px" } else { "" },
                                    BotMark { picture: face.picture.clone(), color: face.color.clone(), initial: face.initial(), size: 20, mark: face.mark.clone() }
                                }
                            }
                            if more > 0 {
                                span { class: "ml-1 text-[12px] tabular-nums text-ink-tertiary", "+{more}" }
                            }
                        }
                    }
                    if elsewhere {
                        span { role: "img", "data-chathead-elsewhere": true, "aria-label": "Another chat is busy", title: "Another chat is busy", class: "size-1.5 shrink-0 rounded-full bg-accent" }
                    }
                }
                // The right side (their header): the model pill, the bot's computer, a new chat.
                div { class: "flex flex-1 items-center justify-end gap-2",
                    if bot.channel.is_none() {
                        crate::model_menu::ModelPill { bot: bot.clone() }
                        ComputerButton { bot_id: bot.id.clone(), name: bot.name.clone() }
                    }
                    button {
                        r#type: "button",
                        "data-new-chat": true,
                        "aria-label": "New chat with {bot.name}",
                        title: "New chat (Ctrl+Shift+N)",
                        class: "flex size-8 shrink-0 items-center justify-center rounded-full text-ink-secondary hover:bg-raised hover:text-ink",
                        onclick: move |_| crate::chats::start(state, ui, bot_id.clone()),
                        // Lucide `SquarePen` (ISC).
                        svg { "aria-hidden": "true", width: "17", height: "17", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                            path { d: "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" }
                            path { d: "M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z" }
                        }
                    }
                }
            }
            // On a phone: back to the bot list.
            button {
                r#type: "button",
                "data-back-to-list": true,
                "aria-label": "Back to bots",
                class: "absolute left-3 top-1/2 flex size-9 -translate-y-1/2 items-center justify-center rounded-full text-ink-secondary hover:bg-raised hover:text-ink md:hidden",
                onclick: move |_| ui.showing_chat.set(false),
                svg { "aria-hidden": "true", width: "20", height: "20", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                    path { d: "m15 18-6-6 6-6" }
                }
            }
        }
    }
}

/// The find bar's search (in the page, so it can mark text): marks every match in the chat with
/// the browser's highlights and scrolls to one; `step` 0 starts at the newest, -1 and 1 move.
/// Returns `[which, of]`, counted from the oldest.
const FIND_JS: &str = r#"if (!window.catbotFind) window.catbotFind = function (q, step) {
  const root = document.getElementById('chat-scroll');
  const hl = (typeof CSS !== 'undefined' && CSS.highlights && typeof Highlight !== 'undefined') ? CSS.highlights : null;
  if (hl) { hl.delete('catbot-find'); hl.delete('catbot-find-now'); }
  document.querySelectorAll('[data-find-now]').forEach(e => e.removeAttribute('data-find-now'));
  q = (q || '').trim().toLowerCase();
  if (!root || !q) { window.catbotFindAt = 0; return [0, 0]; }
  const ranges = [];
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, { acceptNode(n) {
    const p = n.parentElement;
    return !p || p.closest('button, [aria-hidden="true"], .sr-only') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
  } });
  let n;
  while ((n = walk.nextNode())) {
    const t = n.nodeValue.toLowerCase();
    for (let i = t.indexOf(q); i >= 0; i = t.indexOf(q, i + q.length)) {
      const r = new Range(); r.setStart(n, i); r.setEnd(n, i + q.length); ranges.push(r);
    }
  }
  const of = ranges.length;
  if (!of) { window.catbotFindAt = 0; return [0, 0]; }
  let at = window.catbotFindAt || 0;
  if (step === 0 || at < 1 || at > of) at = of; else { at += step; if (at < 1) at = of; if (at > of) at = 1; }
  window.catbotFindAt = at;
  const now = ranges[at - 1];
  if (hl) { hl.set('catbot-find', new Highlight(...ranges)); hl.set('catbot-find-now', new Highlight(now)); }
  const el = now.startContainer.parentElement;
  if (el) { if (!hl) el.setAttribute('data-find-now', ''); el.scrollIntoView({ block: 'center' }); }
  return [at, of];
};"#;

/// Find in conversation: a bar under the header that marks the words wherever they're shown in
/// the chat (the browser's highlights) and steps through them, the newest first.
#[component]
fn FindBar() -> Element {
    let mut ui = use_context::<crate::settings::Ui>();
    let mut found = use_signal(|| (0usize, 0usize));
    let Some(query) = (ui.find)() else {
        return rsx! {};
    };
    let look = move |step: i32| {
        let q = (ui.find)().unwrap_or_default();
        spawn(async move {
            let script = format!("{FIND_JS}\nreturn catbotFind({}, {step});", serde_json::to_string(&q).unwrap_or_default());
            if let Ok(answer) = document::eval(&script).await {
                let at = answer.get(0).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                let of = answer.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                found.set((at, of));
            }
        });
    };
    let mut close = move || {
        let _ = document::eval("window.catbotFind && catbotFind('', 0);");
        ui.find.set(None);
    };
    let (at, of) = found();
    rsx! {
        div { class: "relative z-[24] mx-auto mb-1 flex w-[min(520px,calc(100%-2.5rem))] items-center gap-2 rounded-full bg-composer px-3 py-1.5 ring-1 ring-inset ring-ink/[0.07] shadow-(--shadow-float)", "data-find-bar": true,
            span { class: "shrink-0 text-ink-tertiary", crate::sidebar::Icon { name: "search", size: 15 } }
            input {
                r#type: "text",
                "aria-label": "Find in conversation",
                placeholder: "Find in conversation",
                autofocus: true,
                class: "min-w-0 flex-1 bg-transparent text-[14px] text-ink placeholder:text-ink-tertiary focus:outline-none",
                value: "{query}",
                oninput: move |e| {
                    ui.find.set(Some(e.value()));
                    look(0);
                },
                onkeydown: move |e| match e.key() {
                    Key::Enter => look(if e.modifiers().shift() { 1 } else { -1 }),
                    Key::Escape => close(),
                    _ => {}
                },
                onmounted: move |e| async move { let _ = e.set_focus(true).await; },
            }
            span { class: "shrink-0 text-[12px] tabular-nums text-ink-tertiary", "data-find-count": true,
                if query.trim().is_empty() { "" } else if of == 0 { "None" } else { "{at} of {of}" }
            }
            button { r#type: "button", "aria-label": "Earlier", title: "Earlier (Enter)", class: "flex size-6 items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06] disabled:opacity-40", disabled: of == 0, onclick: move |_| look(-1),
                svg { "aria-hidden": "true", width: "14", height: "14", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round", path { d: "m18 15-6-6-6 6" } }
            }
            button { r#type: "button", "aria-label": "Later", title: "Later (Shift+Enter)", class: "flex size-6 items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06] disabled:opacity-40", disabled: of == 0, onclick: move |_| look(1),
                svg { "aria-hidden": "true", width: "14", height: "14", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round", path { d: "m6 9 6 6 6-6" } }
            }
            button { r#type: "button", "aria-label": "Close find", class: "flex size-6 items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06]", onclick: move |_| close(),
                crate::sidebar::Icon { name: "x", size: 14 }
            }
        }
    }
}

/// The round computer button in the chat's header: the bot's screen, live, when it has a
/// computer; otherwise Settings › Computers & secrets, where one is given.
#[component]
fn ComputerButton(bot_id: String, name: String) -> Element {
    let ui = use_context::<crate::settings::Ui>();
    let id = bot_id.clone();
    rsx! {
        button {
            r#type: "button",
            "data-open-computer": true,
            "aria-label": "{name}'s computer",
            title: "{name}'s computer",
            class: "flex size-9 shrink-0 items-center justify-center rounded-full bg-composer text-ink/90 ring-1 ring-inset ring-ink/[0.07] shadow-(--shadow-float) hover:bg-[color-mix(in_srgb,var(--color-composer),var(--color-ink)_7%)] max-md:hidden",
            onclick: move |_| {
                let id = id.clone();
                spawn(async move {
                    let list = crate::api::get("/api/computers").await.ok();
                    let entry = list.as_ref().and_then(|l| l["bots"].as_array()).and_then(|all| all.iter().find(|e| e["botId"] == id.as_str()).cloned());
                    match entry {
                        // In the side panel, on its Computer tab (stage 36.15).
                        Some(_) => {
                            let (mut computer, mut open) = (ui.computer, ui.settings_open);
                            computer.set(Some(id.clone()));
                            open.set(true);
                        }
                        None => {
                            let mut prefs = ui.prefs;
                            prefs.set(Some("computers".into()));
                        }
                    }
                });
            },
            crate::sidebar::Icon { name: "monitor", size: 16 }
        }
    }
}

#[component]
fn EmptyChat(bot: Bot) -> Element {
    rsx! {
        div { class: "flex flex-col items-center gap-3 py-24 text-center", "data-empty-chat": true,
            // Hello: the robot cat in the bot's colour, waving (stage 31).
            crate::cat_anim::WavingCat { color: bot.color.clone(), mark: bot.mark.clone() }
            p { class: "flex items-center gap-2 text-[15px] font-semibold text-ink",
                BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 24, mark: bot.mark.clone(), state: bot.activity.mood() }
                "{bot.name}"
            }
            p { class: "text-[13px] text-ink-secondary", "Send a message to start the conversation." }
        }
    }
}

/// One message: the person's bubble on the right, the bot's reply on the left, a step, or a card.
#[component]
fn Row(
    message: Msg,
    #[props(default)] bot_name: String,
    #[props(default)] bot_color: Option<String>,
    #[props(default)] asking: bool,
    #[props(default)] thread: String,
    #[props(default)] bot_id: String,
    #[props(default)] working: bool,
    /// In a channel: its members, to name who said each reply.
    #[props(default)]
    speakers: Option<crate::bots::ChannelInfo>,
    /// A chat where more than one bot talks: every reply carries its speaker's name (stage 29.12).
    #[props(default)]
    room: bool,
    /// A hand-off still going (the chat's newest, while it works).
    #[props(default)]
    handing: bool,
    /// The reply streaming in now.
    #[props(default)]
    live: bool,
    /// The running turn takes words mid-turn: a waiting message gets Steer now (stage 29.14).
    #[props(default)]
    steerable: bool,
) -> Element {
    let when = clock(message.at);
    let full_time = full_date(message.at);
    // Your own messages wear the bot's colour (their default; Settings › Appearance turns it off).
    let looks = use_context::<Signal<crate::looks::Looks>>();
    // Looked up every render (a hook is never called only sometimes), read only when needed.
    let all_bots = use_context::<Signal<State>>();
    let colour = bot_color.or_else(|| all_bots.peek().bots.iter().find(|b| b.id == bot_id).map(|b| b.color.clone()));
    // In simple mode theirs is one even fill (no sheen), with white ink on every colour.
    let (own_class, own_style) = match colour.filter(|_| looks.read().color_mine) {
        Some(c) => ("text-ink antialiased user-bubble-colored".to_string(), format!("background-color: var(--identity-{c}); --color-bubble-user: var(--identity-{c}); --color-ink: #ffffff; --color-ink-secondary: rgb(255 255 255 / 0.82); --color-ink-tertiary: rgb(255 255 255 / 0.7)")),
        None => ("bg-bubble-user text-ink".to_string(), String::new()),
    };
    match &message.body {
        Body::Person(text) => rsx! {
            div { class: "group flex w-full flex-col items-end gap-1.5 animate-msg-in",
                crate::attach::Attachments { files: message.attachments.clone(), end: true }
                if !text.trim().is_empty() {
                div { class: "flex w-full items-center justify-end gap-1.5",
                    span { class: "order-first mr-2 self-end pb-1 text-[11px] tabular-nums text-ink-tertiary opacity-0 transition-opacity group-hover:opacity-100", "{when}" }
                    div {
                        class: "w-fit min-w-9 {SIMPLE_BUBBLE_MAX} rounded-[18px] px-3 py-[7px] text-[15px] leading-[22px] whitespace-pre-wrap [overflow-wrap:anywhere] {own_class}",
                        style: "{own_style}",
                        "data-own-bubble": true,
                        "data-chat-bubble": "simple",
                        title: "{full_time}",
                        div { class: "chat-text", "{text}" }
                    }
                }
                }
                match message.held {
                    Held::Waiting => rsx! { HeldNote { thread: thread.clone(), message: message.id.clone(), steerable: steerable && working } },
                    Held::Steered => rsx! {
                        span { "data-steered": true, class: "flex items-center gap-1 pr-1 text-[11px] text-ink-tertiary", "Steered into the turn" }
                    },
                    Held::No => rsx! {},
                }
                if let Some((due, late)) = message.scheduled {
                    span { "data-scheduled-note": if late { "late" } else { "on-time" }, class: "flex items-center gap-1 pr-1 text-[11px] text-ink-tertiary", title: "Written earlier and sent at the time set",
                        crate::sidebar::Icon { name: "clock", size: 11 }
                        if late { "Scheduled for {ahead_when(due)} · sent late" } else { "Scheduled" }
                    }
                }
                crate::react::Reactions { thread: thread.clone(), message: message.id.clone(), reactions: message.reactions.clone(), end: true, bot_id: bot_id.clone(), working }
            }
        },
        Body::FromCatbot { from, text } => {
            let label = match from.as_str() {
                "watch" => "Catbot's watch",
                "check-in" => "Timed check-in",
                "brief" => "Daily brief",
                "trigger" => "Trigger",
                "board" => "Task board",
                // An expansion's own message to the bot, by its name (stage E4b).
                f if f.starts_with("expansion:") => &f["expansion:".len()..],
                _ => "Catbot",
            };
            // The Chief's notes are for the Chief; a trigger's, a board item's or an expansion's are for whichever bot it starts.
            let whom = if matches!(from.as_str(), "trigger" | "board") || from.starts_with("expansion:") { "" } else { " · for the Chief" };
            rsx! {
                div { class: "flex w-full justify-start", "data-from-catbot": "{from}",
                    div { class: "flex w-full max-w-[min(var(--chat-prose-max),var(--chat-card-pct))] flex-col gap-1 rounded-xl border border-dashed border-hairline/60 px-3 py-2.5 text-[13px]", title: "{full_time}",
                        span { class: "text-[11px] font-semibold uppercase tracking-wide text-ink-tertiary", "{label}{whom} · {when}" }
                        div { class: "whitespace-pre-wrap [overflow-wrap:anywhere] text-ink-secondary", "{text}" }
                    }
                }
            }
        }
        Body::Reply(text) => {
            let (formatted, html) = if live {
                (markdown::is_formatted(text), markdown::to_html(text))
            } else {
                markdown::to_html_cached(text)
            };
            let shape = if formatted {
                "w-full max-w-[min(var(--chat-prose-max),var(--chat-card-pct))] rounded-2xl px-1 text-[15px] leading-relaxed text-ink"
            } else {
                "w-fit min-w-9 max-w-[min(var(--chat-bubble-max),var(--chat-bubble-pct),calc(100%-82px))] rounded-[18px] bg-card bubble-finish px-3 py-[7px] text-[15px] leading-[22px] text-ink"
            };
            // Who said it, in a chat where several bots talk; and whom it hands to, if anyone.
            let (speaker, to) = {
                let state = consume_context::<Signal<State>>();
                let state = state.peek();
                let said_by = message.bot_id.clone().unwrap_or_else(|| bot_id.clone());
                let named = room || message.bot_id.as_deref().is_some_and(|id| id != bot_id);
                let who = named.then(|| speaker(&state, &said_by).or_else(|| {
                    // A channel member the app hasn't heard of yet: the channel's own record.
                    let info = speakers.as_ref()?;
                    let (id, name, mark, color) = info.members.iter().find(|m| m.0 == said_by)?.clone();
                    Some(Speaker { id, name, mark, color, picture: None })
                })).flatten();
                let to = match &who {
                    Some(w) => handed_to(text, &candidates(&state, speakers.as_ref()), &w.id),
                    None => Vec::new(),
                };
                (who, to)
            };
            rsx! {
                div { class: "group flex w-full flex-col items-start",
                    if let Some(who) = speaker {
                        SpeakerTag { who, to, working: live, hop: !live && crate::cat_anim::just_arrived(message.at, js_now()) }
                    }
                    div { class: "flex w-full items-center justify-start gap-1.5",
                        div { class: "{shape}", title: "{full_time}",
                            // Read aloud and cut off (voice stage V4b): what was heard as usual, a
                            // mark, and the rest a little dimmer.
                            if let Some((heard, unheard)) = (!live).then(|| cut_off(text, message.spoken_to)).flatten() {
                                if !heard.trim().is_empty() {
                                    div { class: "chat-md min-w-0 [&>*+*]:mt-2", dangerous_inner_html: "{markdown::to_html_cached(heard).1}" }
                                }
                                div { "data-cut-off": true, class: "my-1.5 flex items-center gap-2 text-[11px] text-ink-tertiary",
                                    span { class: "h-px flex-1 bg-hairline" }
                                    span { "Cut off here" }
                                    span { class: "h-px flex-1 bg-hairline" }
                                }
                                div { "data-unheard": true, class: "chat-md min-w-0 opacity-55 [&>*+*]:mt-2", dangerous_inner_html: "{markdown::to_html_cached(unheard).1}" }
                            } else {
                                div { class: "chat-md min-w-0 [&>*+*]:mt-2", dangerous_inner_html: "{html}" }
                            }
                        }
                        crate::voice::SpeakButton { id: message.id.clone(), text: text.clone() }
                        span { class: "ml-2 self-end pb-1 text-[11px] tabular-nums text-ink-tertiary opacity-0 transition-opacity group-hover:opacity-100", "{when}" }
                    }
                    if !message.attachments.is_empty() {
                        div { class: "mt-1.5 w-full", crate::attach::Attachments { files: message.attachments.clone(), end: false } }
                    }
                    crate::react::Reactions { thread: thread.clone(), message: message.id.clone(), reactions: message.reactions.clone(), end: false, bot_id: bot_id.clone(), working }
                }
            }
        }
        Body::Step { name, ok } => rsx! { Step { name: name.clone(), ok: *ok } },
        Body::Held(text) => rsx! {
            div { class: "flex w-full justify-start", "data-handoff-held": true,
                p { class: "flex max-w-[min(var(--chat-prose-max),var(--chat-card-pct))] items-start gap-2 rounded-lg bg-inset px-3 py-1.5 text-[13px] leading-snug text-ink-secondary",
                    span { class: "shrink-0 text-warning", "aria-hidden": "true", "⏸" }
                    span { class: "min-w-0", "{text}" }
                }
            }
        },
        Body::Continue { text, state, auto } => rsx! {
            ContinueLine { thread: thread.clone(), message: message.id.clone(), text: text.clone(), state: state.clone(), auto: *auto }
        },
        Body::Handoff { from, to } => rsx! { HandoffChip { from: from.clone(), to: to.clone(), going: handing, at: full_time.clone() } },
        Body::TeamUpdate { bot_id: whose, kind, thread: there, chat_of, text } => rsx! {
            TeamUpdateLine { bot_id: whose.clone(), kind: kind.clone(), thread: there.clone(), chat_of: chat_of.clone(), text: text.clone(), at: full_time.clone(), when: when.clone() }
        },
        Body::Picture(card) => rsx! {
            crate::pictures::PictureCard { thread: thread.clone(), message: message.id.clone(), card: (**card).clone() }
        },
        Body::Burst(burst) => rsx! {
            crate::burst::BurstCard { thread: thread.clone(), message: message.id.clone(), burst: (**burst).clone() }
        },
        Body::TeamChange(change) => rsx! {
            crate::team::TeamChangeCard { thread: thread.clone(), message: message.id.clone(), change: (**change).clone() }
        },
        Body::Trigger(card) => rsx! {
            crate::triggers::TriggerCard { card: (**card).clone() }
        },
        Body::Changes { summary, files, undone } => rsx! {
            crate::changes::ChangesRow { thread: thread.clone(), message: message.id.clone(), summary: summary.clone(), files: files.clone(), undone: *undone, working }
        },
        Body::Card { questions, answers, answer, .. } if !questions.is_empty() => {
            let answer = settled_answer(*answer, asking);
            rsx! { QuestionRow { name: bot_name.clone(), questions: questions.clone(), answers: answers.clone(), answer } }
        }
        Body::Card { subtitle, answer, tool, .. } => {
            let answer = settled_answer(*answer, asking);
            rsx! { ApprovalRow { line: approval_line(&bot_name, tool.as_deref()), detail: approval_detail(subtitle, tool.as_deref()), answer } }
        }
    }
}

/// A team chat's pinned notes (its department's shared instructions), under its header (stage 30.4): one line until opened; Edit
/// opens them in its settings.
#[component]
fn PinnedNotes(text: String) -> Element {
    let mut ui = use_context::<crate::settings::Ui>();
    let mut open = use_signal(|| false);
    let text = text.trim().to_string();
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_string();
    let more = text.lines().filter(|l| !l.trim().is_empty()).count() > 1;
    rsx! {
        div { "data-pinned-notes": true, class: "relative z-[24] shrink-0 border-b border-hairline/40 bg-app/85 px-5 py-2 backdrop-blur-md",
            div { class: "chat-column mx-auto flex w-full items-start gap-2 text-[13px]",
                span { class: "shrink-0 pt-0.5 text-[11px] font-semibold uppercase tracking-wide text-ink-tertiary", "Pinned" }
                if text.is_empty() {
                    span { class: "min-w-0 flex-1 text-ink-tertiary", "No notes yet: who does what, the goals, a checklist. Every bot here reads them." }
                } else if open() {
                    div { class: "min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere] text-ink-secondary", "{text}" }
                } else {
                    span { class: "min-w-0 flex-1 truncate text-ink-secondary", "{first}" }
                }
                if more {
                    button { r#type: "button", "data-pinned-toggle": true, class: "shrink-0 text-ink-tertiary hover:text-ink hover:underline", onclick: move |_| open.toggle(),
                        if open() { "Less" } else { "More" }
                    }
                }
                button { r#type: "button", "data-pinned-edit": true, class: "shrink-0 text-ink-tertiary hover:text-ink hover:underline", onclick: move |_| ui.settings_open.set(true),
                    if text.is_empty() { "Add" } else { "Edit" }
                }
            }
        }
    }
}

/// Under a message sent while the bot worked: it waits for the turn to end, and Steer now sends
/// it into the running turn when its AI can take it (stage 29.14).
#[component]
fn HeldNote(thread: String, message: String, steerable: bool) -> Element {
    let (unsend_thread, unsend_message) = (thread.clone(), message.clone());
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    rsx! {
        div { "data-held": true, class: "flex flex-col items-end gap-0.5 pr-1 text-[11px] text-ink-tertiary",
            span { class: "flex items-center gap-1.5",
                crate::sidebar::Icon { name: "clock", size: 11 }
                "Waiting for the turn to end"
                if steerable {
                    button {
                        r#type: "button",
                        "data-steer": true,
                        disabled: busy(),
                        title: "Send this into what the bot is doing now",
                        class: "rounded-full bg-raised px-2 py-0.5 text-[11px] font-medium text-ink hover:bg-control disabled:opacity-40",
                        onclick: move |_| {
                            let (thread, message) = (thread.clone(), message.clone());
                            spawn(async move {
                                busy.set(true);
                                let body = serde_json::json!({ "messageId": message });
                                problem.set(api::call("POST", &format!("/api/threads/{thread}/steer"), Some(&body)).await.err());
                                busy.set(false);
                            });
                        },
                        if busy() { "Steering…" } else { "Steer now" }
                    }
                }
                // Taken back before the bot reads it (Moo, 2026-11-27).
                button {
                    r#type: "button",
                    "data-unsend": true,
                    disabled: busy(),
                    title: "Delete this message before it's sent",
                    "aria-label": "Delete this message before it's sent",
                    class: "flex size-5 items-center justify-center rounded-full text-ink-tertiary hover:bg-raised hover:text-danger disabled:opacity-40",
                    onclick: move |_| {
                        let (thread, message) = (unsend_thread.clone(), unsend_message.clone());
                        spawn(async move {
                            busy.set(true);
                            let body = serde_json::json!({ "messageId": message });
                            problem.set(api::call("POST", &format!("/api/threads/{thread}/unsend"), Some(&body)).await.err());
                            busy.set(false);
                        });
                    },
                    crate::sidebar::Icon { name: "x", size: 12 }
                }
            }
            if let Some(err) = problem() {
                span { role: "alert", class: "text-right text-danger", style: "max-width:320px", "{err}" }
            }
        }
    }
}

/// How many faces the header shows before "+3".
const FACES_SHOWN: usize = 5;

/// A bot as a chat draws it beside what it said (stage 29.12).
#[derive(Clone, Debug, PartialEq)]
pub struct Speaker {
    pub id: String,
    pub name: String,
    pub mark: String,
    pub color: String,
    pub picture: Option<crate::mascots::Picture>,
}

impl Speaker {
    fn of(bot: &Bot) -> Speaker {
        Speaker { id: bot.id.clone(), name: bot.name.clone(), mark: bot.mark.clone(), color: bot.color.clone(), picture: bot.picture.clone() }
    }

    fn initial(&self) -> String {
        self.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }
}

/// A bot by its id (not a channel).
fn speaker(state: &State, id: &str) -> Option<Speaker> {
    state.bots.iter().find(|b| b.id == id && b.channel.is_none()).map(Speaker::of)
}

/// A bot by its name, as a hand-off note gives it.
fn speaker_named(state: &State, name: &str) -> Option<Speaker> {
    state.bots.iter().find(|b| b.name == name && b.channel.is_none()).map(Speaker::of)
}

/// The bots a reply could hand to: a channel's members, or every bot.
fn candidates(state: &State, channel: Option<&crate::bots::ChannelInfo>) -> Vec<Speaker> {
    match channel {
        Some(info) => info.members.iter().filter_map(|m| speaker(state, &m.0)).collect(),
        None => state.bots.iter().filter(|b| b.channel.is_none()).map(Speaker::of).collect(),
    }
}

/// The other bots who answered in a bot's own chat (guests a hand-off brought in), in order.
pub fn guests_of(messages: &[Msg], own: &str) -> Vec<String> {
    let mut guests: Vec<String> = Vec::new();
    for m in messages {
        if let (Body::Reply(_), Some(id)) = (&m.body, &m.bot_id)
            && id != own
            && !guests.contains(id)
        {
            guests.push(id.clone());
        }
    }
    guests
}

/// Whom a reply hands to: the bots @named in its last paragraph, as the server reads it
/// (`handoffs::named`): whole names, longest first, in the order they appear.
pub fn handed_to(reply: &str, candidates: &[Speaker], writer: &str) -> Vec<Speaker> {
    let last = reply.trim_end().rsplit("\n\n").next().unwrap_or_default().to_lowercase();
    let mut others: Vec<&Speaker> = candidates.iter().filter(|c| c.id != writer).collect();
    others.sort_by_key(|c| std::cmp::Reverse(c.name.len()));
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let mut named: Vec<(usize, Speaker)> = Vec::new();
    for bot in others {
        let tag = format!("@{}", bot.name.to_lowercase());
        let mut from = 0;
        while let Some(found) = last[from..].find(&tag) {
            let at = from + found;
            let end = at + tag.len();
            let whole = last[end..].chars().next().is_none_or(|c| !c.is_alphanumeric())
                && last[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
            if whole && !taken.iter().any(|(s, e)| at < *e && end > *s) {
                taken.push((at, end));
                if !named.iter().any(|(_, b)| b.id == bot.id) {
                    named.push((at, bot.clone()));
                }
                break;
            }
            from = end;
        }
    }
    named.sort_by_key(|(at, _)| *at);
    named.into_iter().map(|(_, b)| b).collect()
}

/// A bot's name in its own colour.
#[component]
fn SpeakerName(who: Speaker) -> Element {
    rsx! { span { class: "bot-identity font-semibold", "data-bot-color": "{who.color}", "{who.name}" } }
}

/// Over a reply in a chat with several bots: the speaker's face and name, and "→ Kiwi" when it
/// hands to someone (their `ClusterLabel`).
#[component]
fn SpeakerTag(
    who: Speaker,
    #[props(default)] to: Vec<Speaker>,
    #[props(default)] working: bool,
    /// The reply has only just arrived: its speaker's picture gives a small hop (stage 31).
    #[props(default)]
    hop: bool,
) -> Element {
    let last = to.len().saturating_sub(1);
    rsx! {
        div { class: "mb-1 flex flex-wrap items-center gap-1.5 text-[13px] text-ink-secondary", "data-speaker": "{who.name}",
            BotMark { picture: who.picture.clone(), color: who.color.clone(), initial: who.initial(), size: 20, mark: who.mark.clone(), state: if working { "working" } else { "idle" }, hop }
            SpeakerName { who: who.clone() }
            if !to.is_empty() {
                span { class: "text-ink-tertiary", "data-hands-to": true, "→" }
                for (i, one) in to.into_iter().enumerate() {
                    span { key: "{one.id}", class: "inline-flex items-center",
                        SpeakerName { who: one }
                        if i < last { span { class: "text-ink-tertiary", "," } }
                    }
                }
            }
        }
    }
}

/// Whether a refusal is an AI's usage limit (Retry asks again: stage 36.25).
pub fn at_a_limit(said: &str) -> bool {
    ["turned the last turn away at its usage limit", "plan is at its limit"].iter().any(|w| said.contains(w))
}

/// Retry (stage 36.25, Moo's ask after a free reset Catbot didn't see): Catbot forgets the limits
/// it holds and reads the plans afresh. `on_result`: None when there's room again, else what
/// still holds.
#[component]
pub fn LimitRetry(on_result: EventHandler<Option<String>>) -> Element {
    let mut asking = use_signal(|| false);
    let press = move |_| {
        asking.set(true);
        spawn(async move {
            let said = match api::post("/api/limits/retry", &serde_json::json!({})).await {
                Ok(answer) => {
                    let still: Vec<String> = answer["still"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|s| format!("{} is still at its usage limit until {}.", s["name"].as_str().unwrap_or("The AI"), s["clock"].as_str().unwrap_or("later")))
                        .collect();
                    (!still.is_empty()).then(|| still.join(" "))
                }
                Err(err) => Some(format!("Couldn't ask again: {err}")),
            };
            asking.set(false);
            on_result.call(said);
        });
    };
    rsx! {
        button { r#type: "button", "data-limit-retry": true, disabled: asking(),
            class: "shrink-0 rounded-lg px-2 py-0.5 text-[13px] font-semibold text-danger ring-1 ring-inset ring-danger/40 hover:bg-danger/10 disabled:opacity-40",
            onclick: press,
            if asking() { "Asking…" } else { "Retry" }
        }
    }
}

/// A task cut short, and Continue (stage 36.21): the bot, or a backup if its AI can't go yet,
/// picks up where it stopped.
#[component]
fn ContinueLine(thread: String, message: String, text: String, state: String, auto: bool) -> Element {
    let mut going = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let open = state == "open";
    let after = match state.as_str() {
        "continued" => "Continued.",
        "carried-on" => "Carried on by itself.",
        _ if auto => "It carries on by itself when the limit lifts.",
        _ => "",
    };
    let press = move |_| {
        let (thread, message) = (thread.clone(), message.clone());
        going.set(true);
        problem.set(None);
        spawn(async move {
            if let Err(err) = api::post(&format!("/api/threads/{thread}/continue"), &serde_json::json!({ "messageId": message })).await {
                problem.set(Some(err));
            }
            going.set(false);
        });
    };
    rsx! {
        div { class: "flex w-full justify-start", "data-continue": "{state}",
            div { class: "flex max-w-[min(var(--chat-prose-max),var(--chat-card-pct))] flex-wrap items-center gap-x-2 gap-y-1 rounded-lg bg-inset px-3 py-1.5 text-[13px] leading-snug text-ink-secondary",
                span { class: "shrink-0 text-warning", "aria-hidden": "true", "⏸" }
                span { class: "min-w-0", "{text}" }
                if !after.is_empty() {
                    span { class: "text-ink-tertiary", "{after}" }
                }
                if open {
                    button { r#type: "button", "data-continue-go": true, disabled: going(),
                        class: "shrink-0 rounded-lg bg-accent px-2.5 py-0.5 text-[13px] font-semibold text-white disabled:opacity-40",
                        onclick: press,
                        if going() { "Continuing…" } else { "Continue" }
                    }
                }
                if let Some(err) = problem() {
                    span { class: "basis-full text-[12px] text-danger", "{err}" }
                    if at_a_limit(&err) {
                        LimitRetry { on_result: move |said: Option<String>| problem.set(said) }
                    }
                }
            }
        }
    }
}

/// A line about the team in its team chat: the bot's face, what happened, and Open for the chat
/// it happened in (stage 30.2).
#[component]
fn TeamUpdateLine(bot_id: String, kind: String, thread: String, chat_of: String, text: String, at: String, when: String) -> Element {
    let state = use_context::<Signal<State>>();
    let ui = use_context::<crate::settings::Ui>();
    let who = speaker(&state.read(), &bot_id);
    let dot = match kind.as_str() {
        "waiting" => "bg-warning",
        "failed" => "bg-danger",
        "finished" => "bg-success",
        _ => "bg-accent",
    };
    let can_open = !thread.is_empty() && !chat_of.is_empty() && state.read().bots.iter().any(|b| b.id == chat_of);
    rsx! {
        div { class: "flex justify-start", "data-team-update": "{kind}",
            div { class: "flex min-w-0 max-w-full items-center gap-2 text-[13px] text-ink-secondary", title: "{at}",
                span { "aria-hidden": "true", class: "size-1.5 shrink-0 rounded-full {dot}" }
                if let Some(w) = &who {
                    BotMark { picture: w.picture.clone(), color: w.color.clone(), initial: w.initial(), size: 18, mark: w.mark.clone() }
                }
                span { class: "min-w-0 truncate", "{text}" }
                span { class: "shrink-0 text-[11px] tabular-nums text-ink-tertiary", "{when}" }
                if can_open {
                    button { r#type: "button", "data-team-update-open": true, class: "shrink-0 text-[12px] text-ink-tertiary hover:text-ink hover:underline",
                        onclick: move |_| crate::chats::open(state, ui, &chat_of, &thread),
                        "Open"
                    }
                }
            }
        }
    }
}

/// One bot handing the work to another: both faces, and whether it's still going
/// (their `HandoffStatusChip`).
#[component]
fn HandoffChip(from: String, to: String, going: bool, #[props(default)] at: String) -> Element {
    let state = consume_context::<Signal<State>>();
    let (giver, taker) = {
        let state = state.read();
        (speaker_named(&state, &from), speaker_named(&state, &to))
    };
    let face = |who: &Option<Speaker>, name: &str, state: &'static str| match who {
        Some(w) => rsx! {
            BotMark { picture: w.picture.clone(), color: w.color.clone(), initial: w.initial(), size: 18, mark: w.mark.clone(), state }
            SpeakerName { who: w.clone() }
        },
        None => rsx! { span { class: "font-semibold", "{name}" } },
    };
    let (dot, status) = if going { ("bg-accent animate-pulse", "Working") } else { ("bg-success", "Handed over") };
    rsx! {
        div { class: "flex justify-start", "data-handoff": "{from}→{to}", "data-handoff-state": if going { "working" } else { "done" },
            div { class: "ui-pill text-[13px] text-ink-secondary", role: "status", title: "{from} handed this to {to} · {at}",
                {face(&giver, &from, "idle")}
                // Where their arrow was: a paw print passing from one to the other (stage 31).
                crate::cat_anim::PawPass { going, color: giver.as_ref().map(|w| w.color.clone()), dog: giver.as_ref().is_some_and(|w| crate::mascots::is_dog(&w.mark)) }
                {face(&taker, &to, if going { "working" } else { "idle" })}
                span { class: "inline-flex items-center gap-1.5 text-[12px] text-ink-tertiary",
                    span { "aria-hidden": "true", class: "size-1.5 shrink-0 rounded-full {dot}" }
                    "{status}"
                }
            }
        }
    }
}

/// One tool step, as their `ToolActivity` chip draws it closed.
#[component]
fn Step(name: String, ok: Option<bool>, #[props(default)] live: bool) -> Element {
    let failed = ok == Some(false);
    let tone = if failed { "text-danger" } else { "text-ink-secondary" };
    rsx! {
        div { class: "flex min-w-0 justify-start",
            div { "data-testid": "tool-activity", class: "w-fit max-w-full rounded-xl border border-hairline/40 bg-panel text-[13px]",
                div { class: "flex min-h-8 items-center gap-2 rounded-xl px-3 py-1.5 {tone}",
                    span { class: "shrink-0", "aria-hidden": "true",
                        {
                            match ok {
                                Some(true) => rsx! { Icon { path: CHECK, class: "text-success" } },
                                Some(false) => rsx! { Icon { path: CROSS, class: "" } },
                                // Still running: their working dots; a step that never reported back: a circle.
                                None if live => rsx! { span { class: "inline-block size-3 animate-spin rounded-full border-[1.5px] border-ink-secondary border-t-transparent" } },
                                None => rsx! { Icon { path: CIRCLE, class: "" } },
                            }
                        }
                    }
                    span { class: "min-w-0 max-w-[30rem] truncate font-mono leading-5", title: "{name}", "{name}" }
                }
            }
        }
    }
}

/// How long something has run: "8s", "2m 13s", "1h 4m".
pub fn elapsed_label(ms: f64) -> String {
    let s = (ms / 1000.0).max(0.0) as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

/// Two or more steps in a row, folded into one line that opens to show them (their `ActivityRun`).
#[component]
fn Run(steps: Vec<Msg>, #[props(default)] bot_name: String, #[props(default)] asking: bool) -> Element {
    let mut open = use_signal(|| false);
    let summary = describe_run(&steps);
    let pill = "flex min-w-0 max-w-full items-center gap-2 rounded-full border border-hairline/40 bg-panel px-3 py-1.5 text-[13px] text-ink-secondary hover:bg-control";
    if open() {
        return rsx! {
            div { class: "flex flex-col gap-1",
                div { class: "flex min-w-0 justify-start",
                    button { r#type: "button", "aria-expanded": "true", class: "{pill}", onclick: move |_| open.set(false),
                        Icon { path: CHEVRON, class: "rotate-90" }
                        span { class: "min-w-0 truncate font-medium leading-5", "{summary}" }
                    }
                }
                for step in steps {
                    Row { key: "{step.id}", message: step, bot_name: bot_name.clone(), asking }
                }
            }
        };
    }
    rsx! {
        div { class: "flex min-w-0 justify-start",
            button { r#type: "button", "aria-expanded": "false", class: "{pill}", onclick: move |_| open.set(true),
                Icon { path: CHECK, class: "text-success" }
                span { class: "min-w-0 max-w-[480px] truncate font-medium leading-5", "{summary}" }
                Icon { path: CHEVRON, class: "" }
            }
        }
    }
}

/// A question the bot is waiting on, for the panel above the typing box.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request_id: String,
    pub tool: Option<String>,
    pub subtitle: String,
    /// The "Always allow" button's words, if it can be offered.
    pub always: Option<String>,
    /// A question in words, when it's one (stage 32.5).
    pub questions: Vec<Asked>,
}

/// Unanswered approval cards, oldest first (their `pendingApprovals`).
pub fn pending_approvals(messages: &[Msg]) -> Vec<Pending> {
    messages
        .iter()
        .filter_map(|m| match &m.body {
            Body::Card { answer: Answer::Waiting, request_id: Some(id), tool, subtitle, always, questions, .. } => {
                Some(Pending { request_id: id.clone(), tool: tool.clone(), subtitle: subtitle.clone(), always: always.clone(), questions: questions.clone() })
            }
            _ => None,
        })
        .collect()
}

/// How a card reads now: one still marked waiting whose bot isn't asking anymore had its turn end.
fn settled_answer(answer: Answer, asking: bool) -> Answer {
    if answer == Answer::Waiting && !asking { Answer::Dismissed } else { answer }
}

/// Their tool phrases (`toolLabel`): "run a command", "write a file"…
pub fn tool_phrase(tool: Option<&str>) -> String {
    match tool {
        None => "take an action".into(),
        Some("Bash" | "shell") => "run a command".into(),
        Some("Read" | "read") => "read a file".into(),
        Some("Write") => "write a file".into(),
        Some("Edit" | "MultiEdit" | "edit") => "edit a file".into(),
        Some("WebFetch" | "fetch") => "fetch a web page".into(),
        Some("WebSearch") => "search the web".into(),
        Some("delete") => "delete a file".into(),
        Some("tool") => "use a tool".into(),
        Some(other) => match other.strip_prefix("mcp__").map(|rest| rest.splitn(2, "__").collect::<Vec<_>>()) {
            Some(parts) if parts.len() == 2 => format!("{} · {}", parts[0], parts[1].replace('_', " ")),
            _ => other.replace('_', " "),
        },
    }
}

/// "Kiwi wants to run a command".
pub fn approval_line(bot_name: &str, tool: Option<&str>) -> String {
    let action = tool_phrase(tool);
    if bot_name.is_empty() { format!("Wants to {action}") } else { format!("{bot_name} wants to {action}") }
}

/// What exactly it wants to do: the card's summary without the tool's name in front.
pub fn approval_detail(subtitle: &str, tool: Option<&str>) -> String {
    let subtitle = subtitle.trim();
    match tool.and_then(|tool| subtitle.strip_prefix(tool)) {
        Some(rest) if rest.starts_with(' ') => rest.trim().to_string(),
        Some("") => String::new(),
        _ => subtitle.to_string(),
    }
}

/// Their code chip for a request's detail (`APPROVAL_CODE_CHIP`).
const APPROVAL_CODE_CHIP: &str = "inline-flex min-w-0 max-w-full items-baseline rounded-full bg-inset px-2 pb-px pt-[3px] font-mono text-[13px] leading-5 text-ink";

/// A row above the message box for each hand-off running from this chat (stage 32.13, after
/// OpenMausBot 0.1.180): who asked whom, where, for how long; Open shows that talk, Stop ends it
/// alone (the asking bot still reports back).
#[component]
fn HandoffRows(thread: String) -> Element {
    let mut state = use_context::<Signal<State>>();
    // What's running when the chat opens; the server's frames keep it up to date after.
    use_effect(use_reactive!(|thread| {
        let already = state.peek().running_handoffs.contains_key(&thread);
        if already {
            return;
        }
        spawn(async move {
            if let Ok(answer) = api::get(&format!("/api/threads/{thread}/handoffs")).await {
                let list = answer["running"].as_array().cloned().unwrap_or_default();
                let mut s = state.write();
                // Don't overwrite newer SSE updates that arrived while this GET was in flight.
                if !s.running_handoffs.contains_key(&thread) && !list.is_empty() {
                    s.running_handoffs.insert(thread.clone(), list);
                }
            }
        });
    }));
    let rows = state.read().running_handoffs.get(&thread).cloned().unwrap_or_default();
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! { HandoffRowsActive { thread, rows } }
}

/// Only mounted while at least one hand-off is running, so idle chats have no 1 Hz timer.
#[component]
fn HandoffRowsActive(thread: String, rows: Vec<Value>) -> Element {
    let state = use_context::<Signal<State>>();
    let ui = use_context::<crate::settings::Ui>();
    let mut tick = use_signal(|| 0u64);
    use_future(move || async move {
        loop {
            crate::events::pause(1000).await;
            tick += 1;
        }
    });
    let _ = tick();
    rsx! {
        div { class: "mb-2 flex flex-col gap-1", "data-handoff-rows": true,
            for row in rows {
                {
                    let id = row["id"].as_str().unwrap_or_default().to_string();
                    let (from, to, place) = (row["from"].as_str().unwrap_or("A bot").to_string(), row["to"].as_str().unwrap_or("another bot").to_string(), row["place"].as_str().unwrap_or("").to_string());
                    let stopped = row["stopped"] == true;
                    let since = elapsed_label((js_now() - row["startedAt"].as_f64().unwrap_or_else(js_now)).max(0.0));
                    let (room, chat_of) = (row["room"].as_str().unwrap_or_default().to_string(), row["chatOf"].as_str().unwrap_or_default().to_string());
                    let can_open = !room.is_empty() && state.peek().bots.iter().any(|b| b.id == chat_of);
                    let stop_path = format!("/api/threads/{thread}/handoffs/{id}/stop");
                    rsx! {
                        div { key: "{id}", class: "flex min-w-0 items-center gap-2 rounded-full bg-composer px-3 py-1.5 text-[13px] ring-[0.5px] ring-ink/10", "data-handoff-row": "{id}",
                            span { class: "shrink-0 text-ink-secondary", crate::sidebar::Icon { name: "handoff", size: 14 } }
                            span { class: "min-w-0 flex-1 truncate text-ink",
                                "{from} ⇄ {to}"
                                span { class: "text-ink-tertiary", if place.is_empty() { " · " } else { " · in {place} · " } }
                                span { class: "tabular-nums text-ink-tertiary", if stopped { "stopping…" } else { "working · {since}" } }
                            }
                            if can_open {
                                button { r#type: "button", "data-handoff-open": true, class: "shrink-0 rounded-full px-2 py-0.5 text-[12px] font-medium text-ink-secondary hover:bg-ink/[0.06]",
                                    onclick: move |_| crate::chats::open(state, ui, &chat_of, &room), "Open" }
                            }
                            button { r#type: "button", "data-handoff-stop": true, disabled: stopped, title: "Stop just this hand-off; {from} still reports back",
                                class: "shrink-0 rounded-full bg-ink/[0.07] px-2.5 py-0.5 text-[12px] font-medium text-ink hover:bg-ink/[0.11] disabled:opacity-40",
                                onclick: move |_| {
                                    let path = stop_path.clone();
                                    spawn(async move { let _ = api::post(&path, &serde_json::json!({})).await; });
                                },
                                "Stop"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A question in words in the conversation (stage 32.5): what was asked, and once answered, the
/// answers. While it waits, the panel above the typing box asks it.
#[component]
fn QuestionRow(name: String, questions: Vec<Asked>, answers: Vec<(String, String)>, answer: Answer) -> Element {
    if answer == Answer::Waiting {
        return rsx! {
            div { "data-question-row": "pending", class: "sr-only", "{name} asks: {questions[0].question}. Waiting for your answer below" }
        };
    }
    let (status, icon, icon_class) = match answer {
        Answer::Allowed => ("You answered", CHECK, "text-success"),
        Answer::Denied => ("Closed without an answer", CROSS, ""),
        _ => ("No answer before the turn ended", CLOCK, ""),
    };
    rsx! {
        div { "data-question-row": "settled", class: "w-full max-w-[840px] text-[13px] text-ink-tertiary",
            div { class: "flex min-w-0 items-baseline gap-2 leading-5",
                span { class: "shrink-0 self-center", Icon { path: icon, class: icon_class, size: 14 } }
                span { class: "min-w-0", "{name} asked · {status}" }
            }
            ul { class: "mt-1 space-y-1 ps-6",
                for asked in questions {
                    li { key: "{asked.question}", class: "leading-5",
                        span { class: "text-ink-secondary", "{asked.question}" }
                        if let Some((_, said)) = answers.iter().find(|(q, _)| *q == asked.question) {
                            span { class: "text-ink", " → {said}" }
                        }
                    }
                }
            }
        }
    }
}

/// A bot's question in words, above the typing box (stage 32.5; their `AskCard`): each question
/// with its choices. One question with one pick sends on the click; otherwise Send once each
/// has an answer. What's typed in the box answers them too.
#[component]
fn QuestionPanel(bot: Bot, pending: Pending, count: usize) -> Element {
    let questions = pending.questions.clone();
    let req_id = pending.request_id.clone();
    let q_len = questions.len();
    // Each question's picks, in its choices' order.
    let mut picked = use_signal(|| vec![Vec::<String>::new(); q_len]);
    let mut answering = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    use_effect(use_reactive!(|(req_id, q_len)| {
        let _ = req_id;
        picked.set(vec![Vec::<String>::new(); q_len]);
        answering.set(false);
        problem.set(None);
    }));
    let thread = bot.thread_id.clone();
    let request = pending.request_id.clone();
    let send = move |body: Value| {
        if answering() {
            return;
        }
        answering.set(true);
        problem.set(None);
        let (thread, request) = (thread.clone(), request.clone());
        spawn(async move {
            let mut body = body;
            body["requestId"] = serde_json::json!(request);
            if let Err(err) = api::post(&format!("/api/threads/{thread}/respond"), &body).await {
                problem.set(Some(err));
                answering.set(false);
            }
        });
    };
    let answers = {
        let questions = questions.clone();
        move || -> serde_json::Map<String, Value> {
            questions.iter().zip(picked.read().iter()).filter(|(_, p)| !p.is_empty()).map(|(q, p)| (q.question.clone(), serde_json::json!(p.join(", ")))).collect()
        }
    };
    let quick = questions.len() == 1 && !questions[0].multi;
    let ready = answers().len() == questions.len();
    let line = if questions.len() == 1 { format!("{} asks", bot.name) } else { format!("{} asks {} questions", bot.name, questions.len()) };
    let (mut send_all, mut skip) = (send.clone(), send.clone());
    let style = format!("--bot-button: var(--identity-{c}); --bot-button-ink: #ffffff; --bot-button-hover: color-mix(in srgb, var(--identity-{c}) 88%, #000000);", c = bot.color);
    rsx! {
        div { class: "mb-2 max-h-[50vh] overflow-y-auto rounded-[18px] bg-composer ring-[0.5px] ring-ink/10",
            div { role: "region", "aria-label": "A question for you", "data-ask-card": "question", class: "px-4 pb-3.5 pt-3",
                div { class: "flex min-w-0 items-center gap-2 text-[13px] leading-[18px] text-ink-secondary",
                    span { "aria-hidden": "true", class: "flex shrink-0", BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 16, mark: bot.mark.clone(), state: bot.activity.mood() } }
                    span { class: "min-w-0 flex-1 truncate", "{line}" }
                    if count > 1 {
                        span { class: "shrink-0 rounded-full bg-ink/[0.06] px-2 text-[12px] leading-5 tabular-nums", "1 of {count}" }
                    }
                }
                for (at, asked) in questions.iter().cloned().enumerate() {
                    div { key: "{at}", class: "mt-3",
                        if !asked.header.is_empty() {
                            span { class: "rounded-full bg-ink/[0.06] px-2 py-0.5 text-[11px] font-medium uppercase tracking-wide text-ink-secondary", "{asked.header}" }
                        }
                        p { dir: "auto", class: "mt-1.5 text-[15px] leading-6 text-ink", "{asked.question}" }
                        if asked.multi {
                            p { class: "text-[12px] text-ink-tertiary", "Pick any that fit" }
                        }
                        div { class: "mt-2 flex flex-wrap gap-2",
                            for (label, meaning) in asked.options.iter().cloned() {
                                {
                                    let on = picked.read().get(at).is_some_and(|p| p.contains(&label));
                                    let (label_for, multi, question) = (label.clone(), asked.multi, asked.question.clone());
                                    let mut send_one = send.clone();
                                    let order: Vec<String> = asked.options.iter().map(|(l, _)| l.clone()).collect();
                                    rsx! {
                                        button {
                                            key: "{label}",
                                            r#type: "button",
                                            "aria-pressed": "{on}",
                                            title: "{meaning}",
                                            disabled: answering(),
                                            class: if on { "{ASK_BUTTON_SHAPE} {ASK_LOOK} bot-button flex-col !items-start text-start" } else { "{ASK_BUTTON_SHAPE} {ASK_LOOK} {ASK_SECONDARY} flex-col !items-start text-start" },
                                            style: if on { "{style}" } else { "" },
                                            onclick: move |_| {
                                                if quick {
                                                    send_one(serde_json::json!({ "behavior": "answer", "answers": { question.clone(): label_for.clone() } }));
                                                    return;
                                                }
                                                let mut all = picked.write();
                                                if all.len() <= at {
                                                    all.resize_with(at + 1, Vec::new);
                                                }
                                                let mine = &mut all[at];
                                                if mine.contains(&label_for) {
                                                    mine.retain(|l| l != &label_for);
                                                } else if multi {
                                                    mine.push(label_for.clone());
                                                    mine.sort_by_key(|l| order.iter().position(|o| o == l));
                                                } else {
                                                    *mine = vec![label_for.clone()];
                                                }
                                            },
                                            span { "{label}" }
                                            if !meaning.is_empty() {
                                                span { class: "text-[12px] font-normal opacity-75", "{meaning}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(err) = problem() {
                    p { role: "alert", class: "mt-2 text-[13px] leading-[18px] text-warning", "Couldn't answer: {err}" }
                }
                div { class: "mt-3 flex flex-wrap items-center gap-2",
                    span { class: "min-w-0 flex-1 text-[12px] text-ink-tertiary", "Or type your answer below." }
                    button {
                        r#type: "button",
                        disabled: answering(),
                        title: "{bot.name} goes on with its own judgement",
                        class: "{ASK_BUTTON_SHAPE} {ASK_LOOK} {ASK_QUIET}",
                        onclick: move |_| skip(serde_json::json!({ "behavior": "deny" })),
                        "Skip"
                    }
                    if !quick {
                        button {
                            r#type: "button",
                            disabled: answering() || !ready,
                            class: "bot-button {ASK_BUTTON_SHAPE} {ASK_LOOK}",
                            style: "{style}",
                            onclick: move |_| send_all(serde_json::json!({ "behavior": "answer", "answers": Value::Object(answers()) })),
                            "Send"
                        }
                    }
                }
            }
        }
    }
}

/// An approval in the conversation, as their `CompactApprovalRow`: who wanted what, and how it
/// ended. While the question is open the row stays out of sight; the panel above the typing
/// box asks it.
#[component]
fn ApprovalRow(line: String, detail: String, answer: Answer) -> Element {
    let mut open = use_signal(|| false);
    if answer == Answer::Waiting {
        return rsx! {
            div { "data-approval-row": "pending", class: "sr-only", "{line} {detail}. Waiting for your answer below" }
        };
    }
    let (status, icon, icon_class) = match answer {
        Answer::Allowed => ("Allowed", CHECK, "text-success"),
        Answer::Denied => ("Denied", CROSS, ""),
        _ => ("No answer before the turn ended", CLOCK, ""),
    };
    rsx! {
        div { "data-approval-row": "settled", class: "w-full max-w-[840px] text-[13px] text-ink-tertiary",
            div { class: "flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1 leading-5",
                span { class: "shrink-0 self-center", Icon { path: icon, class: icon_class, size: 14 } }
                span { class: "min-w-0 break-words", "{line}" }
                if !detail.is_empty() {
                    span { role: "group", "aria-label": "Details", class: "min-w-0 max-w-full",
                        button {
                            r#type: "button",
                            "aria-expanded": "{open}",
                            title: "{detail}",
                            class: "{APPROVAL_CODE_CHIP} text-left hover:bg-control focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus",
                            onclick: move |_| open.toggle(),
                            span { class: "truncate", "{detail}" }
                        }
                    }
                }
                span { class: "shrink-0", "aria-live": "polite", "· {status}" }
            }
            if open() {
                pre {
                    tabindex: 0,
                    "aria-label": "Details",
                    class: "mt-1.5 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-2xl bg-inset px-4 py-3 font-mono text-[12px] leading-relaxed text-ink",
                    "{detail}"
                }
            }
        }
    }
}

// Their answer buttons (`AskCard.tsx`).
const ASK_LOOK: &str = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus disabled:opacity-40";
const ASK_BUTTON_SHAPE: &str = "inline-flex min-h-9 shrink-0 items-center justify-center gap-1.5 rounded-full px-4 py-1.5 text-center text-[14px] font-medium leading-5 transition-colors [&>svg]:shrink-0 disabled:cursor-not-allowed pointer-coarse:min-h-11";
const ASK_SECONDARY: &str = "bg-ink/[0.07] text-ink enabled:hover:bg-ink/[0.11] enabled:active:bg-ink/[0.15]";
const ASK_QUIET: &str = "text-ink-secondary enabled:hover:bg-ink/[0.06] enabled:hover:text-ink enabled:active:bg-ink/[0.1]";
const ASK_QUIET_BUTTON: &str = "inline-flex h-7 shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-full px-3 text-[13px] font-medium leading-5 transition-colors -my-1 text-ink-tertiary hover:bg-ink/[0.07] hover:text-ink-secondary";

/// The question waiting for an answer, above the typing box, as their `PendingApprovalPanel`:
/// who asks and what for, the exact request, then Deny and Allow once. Cancel turn is under
/// the details arrow.
#[component]
fn ApprovalPanel(bot: Bot, pending: Pending, count: usize, on_cancel_turn: EventHandler<()>) -> Element {
    let mut open = use_signal(|| false);
    let mut answering = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let req_id = pending.request_id.clone();
    use_effect(use_reactive!(|req_id| {
        let _ = req_id;
        open.set(false);
        answering.set(false);
        problem.set(None);
    }));
    let line = approval_line(&bot.name, pending.tool.as_deref());
    let detail = approval_detail(&pending.subtitle, pending.tool.as_deref());
    let thread = bot.thread_id.clone();
    let request = pending.request_id.clone();
    let decide = move |behavior: &'static str| {
        if answering() {
            return;
        }
        answering.set(true);
        problem.set(None);
        let (thread, request) = (thread.clone(), request.clone());
        spawn(async move {
            let body = serde_json::json!({ "requestId": request, "behavior": behavior });
            if let Err(err) = api::post(&format!("/api/threads/{thread}/respond"), &body).await {
                problem.set(Some(err));
                answering.set(false);
            }
            // On success the saved card changes and the panel goes away with it.
        });
    };
    let allow_style = format!(
        "--bot-button: var(--identity-{c}); --bot-button-ink: #ffffff; --bot-button-hover: color-mix(in srgb, var(--identity-{c}) 88%, #000000); --bot-button-pressed: color-mix(in srgb, var(--identity-{c}) 80%, #000000);",
        c = bot.color
    );
    let details_id = format!("approval-details-{}", pending.request_id);
    let (mut deny, mut allow, mut always) = (decide.clone(), decide.clone(), decide);
    let chevron: &'static str = if open() { "rotate-180 motion-safe:transition-transform" } else { "motion-safe:transition-transform" };
    rsx! {
        div { class: "mb-2 overflow-hidden rounded-[18px] bg-composer ring-[0.5px] ring-ink/10",
            div { role: "region", "aria-label": "Approval needed", "data-ask-card": "approval", class: "px-4 pb-3.5 pt-3",
                div { class: "flex min-w-0 items-center gap-2", "aria-live": "polite",
                    div { class: "min-w-0 flex-1",
                        div { "data-ask-header": true, class: "flex min-w-0 items-center gap-1.5 text-[13px] leading-[18px] text-ink-secondary",
                            span { "aria-hidden": "true", class: "flex shrink-0", BotMark { picture: bot.picture.clone(), color: bot.color.clone(), initial: bot.initial(), size: 16, mark: bot.mark.clone(), state: bot.activity.mood() } }
                            span { dir: "auto", class: "min-w-0 truncate", "{line}" }
                        }
                    }
                    if count > 1 {
                        span { class: "shrink-0 rounded-full bg-ink/[0.06] px-2 text-[12px] leading-5 tabular-nums text-ink-secondary", "1 of {count}" }
                    }
                    button {
                        r#type: "button",
                        "aria-expanded": "{open}",
                        "aria-controls": "{details_id}",
                        "aria-label": if open() { "Hide details" } else { "Details" },
                        title: if open() { "Hide details" } else { "Details" },
                        class: "{ASK_QUIET_BUTTON} -me-2 w-7 px-0",
                        onclick: move |_| open.toggle(),
                        Icon { path: CHEVRON_DOWN, class: chevron, size: 16 }
                    }
                }
                if !detail.is_empty() {
                    div { class: "mt-2",
                        div { dir: "auto", "aria-label": "Review the details", class: "rounded-xl bg-ink/[0.045] px-3 py-2 font-mono text-[12px] leading-[18px] whitespace-pre-wrap text-ink-secondary [overflow-wrap:anywhere]", "{detail}" }
                    }
                }
                if let Some(err) = problem() {
                    p { role: "alert", class: "mt-2 text-[13px] leading-[18px] text-warning", "Couldn't answer: {err}" }
                }
                div { class: "mt-3 flex flex-wrap items-center justify-end gap-2",
                    button {
                        r#type: "button",
                        "data-approval-action": "deny",
                        disabled: answering(),
                        class: "{ASK_BUTTON_SHAPE} {ASK_LOOK} {ASK_SECONDARY}",
                        onclick: move |_| deny("deny"),
                        "Deny"
                    }
                    button {
                        r#type: "button",
                        "data-approval-action": "allow",
                        disabled: answering(),
                        class: "bot-button {ASK_BUTTON_SHAPE} {ASK_LOOK}",
                        style: "{allow_style}",
                        onclick: move |_| allow("allow"),
                        "Allow once"
                    }
                    if let Some(words) = pending.always.clone() {
                        button {
                            r#type: "button",
                            "data-approval-action": "always",
                            disabled: answering(),
                            title: "{bot.name} won't ask about this again, anywhere it works. Remove it in its settings.",
                            class: "{ASK_BUTTON_SHAPE} {ASK_LOOK} {ASK_SECONDARY}",
                            onclick: move |_| always("always"),
                            "{words}"
                        }
                    }
                }
                div { id: "{details_id}", hidden: !open(), class: "mt-3 space-y-2",
                    div { class: "flex flex-wrap items-center gap-2",
                        button { r#type: "button", class: "{ASK_BUTTON_SHAPE} {ASK_LOOK} {ASK_QUIET}", onclick: move |_| on_cancel_turn.call(()), "Cancel turn" }
                    }
                }
            }
        }
    }
}

// Lucide shapes (ISC, see NOTICE), drawn at 13px.
const CHECK: &str = "M20 6 9 17l-5-5";
const CROSS: &str = "M18 6 6 18M6 6l12 12";
const CHEVRON: &str = "m9 18 6-6-6-6";
const CIRCLE: &str = "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20";
const CLOCK: &str = "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20M12 6v6l4 2";
const CHEVRON_DOWN: &str = "m6 9 6 6 6-6";

#[component]
fn Icon(path: &'static str, class: &'static str, #[props(default = 13)] size: u32) -> Element {
    rsx! {
        svg {
            class: "shrink-0 {class}",
            width: "{size}",
            height: "{size}",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            path { d: path }
        }
    }
}

/// How long a send waits for Catbot before saying it wasn't sent.
const SEND_WITHIN_MS: u32 = 20_000;

pub fn js_now() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now();
    #[cfg(not(target_arch = "wasm32"))]
    return chrono::Utc::now().timestamp_millis() as f64;
}

/// An RFC 3339 time as ms since the epoch (NaN if it isn't one).
pub fn parse_time(at: &str) -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::parse(at);
    #[cfg(not(target_arch = "wasm32"))]
    return chrono::DateTime::parse_from_rfc3339(at).map(|t| t.timestamp_millis() as f64).unwrap_or(f64::NAN);
}

/// "Today", "Yesterday", or "Sat, Nov 14", as their `dayLabel` says it in English.
fn day_label(at: f64, today: i64) -> String {
    match today - day(at) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => date_string(at, &[("weekday", "short"), ("month", "short"), ("day", "numeric")], false),
    }
}

/// When a chat was last used, short: "3:41 PM" today, "Yesterday", else "Nov 12".
pub fn short_when(at: f64) -> String {
    match day(js_now()) - day(at) {
        0 => clock(at),
        1 => "Yesterday".into(),
        _ => date_string(at, &[("month", "short"), ("day", "numeric")], false),
    }
}

/// When something is due, ahead: "Today 8:00 PM", "Tomorrow 9:00 AM", "Thu, Nov 26, 9:00 AM"
/// (or behind, for one that went out: "Yesterday 9:00 AM").
pub fn ahead_when(at: f64) -> String {
    match day(at) - day(js_now()) {
        0 => format!("Today {}", clock(at)),
        1 => format!("Tomorrow {}", clock(at)),
        -1 => format!("Yesterday {}", clock(at)),
        _ => format!("{}, {}", date_string(at, &[("weekday", "short"), ("month", "short"), ("day", "numeric")], false), clock(at)),
    }
}

/// "Dec 1".
pub fn month_day(at: f64) -> String {
    #[cfg(target_arch = "wasm32")]
    return date_string(at, &[("month", "short"), ("day", "numeric")], false);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use chrono::{Local, TimeZone};
        Local.timestamp_millis_opt(at as i64).single().map(|t| t.format("%b %-d").to_string()).unwrap_or_default()
    }
}

/// "Tuesday".
pub fn weekday(at: f64) -> String {
    #[cfg(target_arch = "wasm32")]
    return date_string(at, &[("weekday", "long")], false);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use chrono::{Local, TimeZone};
        Local.timestamp_millis_opt(at as i64).single().map(|t| t.format("%A").to_string()).unwrap_or_default()
    }
}

/// "3:41 PM".
pub fn clock(at: f64) -> String {
    date_string(at, &[("hour", "numeric"), ("minute", "2-digit")], true)
}

/// The full date and time, for a message's tooltip.
fn full_date(at: f64) -> String {
    date_string(at, &[("dateStyle", "medium"), ("timeStyle", "short")], false)
}

#[cfg(target_arch = "wasm32")]
fn date_string(at: f64, fields: &[(&str, &str)], time_only: bool) -> String {
    let date = js_sys::Date::new(&at.into());
    if date.get_time().is_nan() {
        return String::new();
    }
    let options = js_sys::Object::new();
    for (key, value) in fields {
        let _ = js_sys::Reflect::set(&options, &(*key).into(), &(*value).into());
    }
    if time_only {
        date.to_locale_time_string_with_options("en-US", &options).into()
    } else {
        date.to_locale_string("en-US", &options).into()
    }
}

/// The same three shapes in the desktop app, from the computer's clock and time zone.
#[cfg(not(target_arch = "wasm32"))]
fn date_string(at: f64, fields: &[(&str, &str)], time_only: bool) -> String {
    use chrono::{Local, TimeZone};
    let Some(when) = Local.timestamp_millis_opt(at as i64).single() else { return String::new() };
    let pattern = if time_only {
        "%-I:%M %p" // 3:41 PM
    } else if fields.iter().any(|(k, _)| *k == "weekday") {
        "%a, %b %-d" // Sat, Nov 14
    } else {
        "%b %-d, %Y, %-I:%M %p" // Nov 14, 2026, 3:41 PM
    };
    when.format(pattern).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_cut_off_aloud_splits_where_it_was_heard_to() {
        let text = "Heard this. Not this.";
        assert_eq!(cut_off(text, Some(12)), Some(("Heard this. ", "Not this.")));
        assert_eq!(cut_off(text, None), None);
        assert_eq!(cut_off(text, Some(text.len())), None, "heard to the end");
        assert_eq!(cut_off("Done.   ", Some(5)), None, "only spaces left");
        assert_eq!(cut_off("é", Some(1)), None, "not a place in it");
    }

    #[test]
    fn token_counts_read_short() {
        assert_eq!([token_count(640), token_count(8_400), token_count(9_000), token_count(84_321), token_count(200_000), token_count(1_000_000), token_count(1_250_000)],
            ["640", "8.4k", "9k", "84k", "200k", "1M", "1.2M"]);
    }
    use serde_json::json;

    fn step(id: &str, name: &str, at: f64) -> Msg {
        Msg { id: id.into(), at, send_id: None, body: Body::Step { name: name.into(), ok: Some(true) }, attachments: Vec::new(), reactions: Vec::new(), bot_id: None, scheduled: None, held: Held::No, spoken_to: None }
    }

    #[test]
    fn wire_messages() {
        let person = Msg::from_wire(&json!({ "id": "cb-1", "at": 5.0, "role": "user", "kind": "text", "text": "hi" })).unwrap();
        assert_eq!(person.body, Body::Person("hi".into()));
        let note = Msg::from_wire(&json!({ "id": "cb-2", "at": 6.0, "role": "bot", "kind": "activity", "tool": { "name": "notice: stopped", "ok": true } })).unwrap();
        assert_eq!(note.body, Body::Step { name: "stopped".into(), ok: Some(true) });
        let card = |card: Value| match Msg::from_wire(&json!({ "id": "cb-3", "at": 7.0, "role": "bot", "kind": "options", "card": card })).unwrap().body {
            Body::Card { answer, .. } => answer,
            other => panic!("{other:?}"),
        };
        assert_eq!(card(json!({ "title": "Approval needed" })), Answer::Waiting);
        assert_eq!(card(json!({ "answered": "allow" })), Answer::Allowed);
        assert_eq!(card(json!({ "answered": "deny" })), Answer::Denied);
        assert_eq!(card(json!({ "answered": "deny", "dismissed": true })), Answer::Dismissed);
        assert!(Msg::from_wire(&json!({ "id": "x", "kind": "screen" })).is_none());
    }

    #[test]
    fn a_question_card_is_read_with_its_questions_and_answers() {
        let wire = json!({ "id": "cb-9", "at": 7.0, "role": "bot", "kind": "options", "card": {
            "title": "A question for you", "subtitle": "Which colour?", "requestId": "q1", "requestType": "question", "tool": "AskUserQuestion",
            "questions": [{ "question": "Which colour?", "header": "Colour", "multiSelect": false, "options": [{ "label": "Red", "description": "Warm" }] }, { "question": "  " }],
        } });
        let waiting = Msg::from_wire(&wire).unwrap();
        let pending = pending_approvals(std::slice::from_ref(&waiting));
        assert_eq!(pending[0].questions, [Asked { question: "Which colour?".into(), header: "Colour".into(), multi: false, options: vec![("Red".into(), "Warm".into())] }]);
        let mut answered = wire.clone();
        answered["card"]["answered"] = json!("answer");
        answered["card"]["answers"] = json!({ "Which colour?": "Red" });
        match Msg::from_wire(&answered).unwrap().body {
            Body::Card { answer, answers, .. } => assert_eq!((answer, answers), (Answer::Allowed, vec![("Which colour?".to_string(), "Red".to_string())])),
            other => panic!("{other:?}"),
        }
        // An approval card has no questions.
        let approval = Msg::from_wire(&json!({ "id": "cb-8", "kind": "options", "card": { "requestId": "r1", "tool": "Bash" } })).unwrap();
        assert!(pending_approvals(&[approval])[0].questions.is_empty());
    }

    fn bot_said(id: &str, by: Option<&str>, text: &str) -> Msg {
        Msg { id: id.into(), at: 1.0, send_id: None, body: Body::Reply(text.into()), attachments: Vec::new(), reactions: Vec::new(), bot_id: by.map(str::to_string), scheduled: None, held: Held::No, spoken_to: None }
    }

    fn who(id: &str, name: &str) -> Speaker {
        Speaker { id: id.into(), name: name.into(), mark: "cat-head".into(), color: "teal".into(), picture: None }
    }

    #[test]
    fn a_hand_off_note_is_a_chip_not_a_step() {
        let note = Msg::from_wire(&json!({ "id": "n1", "at": 1.0, "role": "bot", "kind": "activity", "tool": { "name": "notice: Palette handed this to Gamewright.", "ok": true }, "handoff": { "from": "Palette", "to": "Gamewright" } })).unwrap();
        assert_eq!(note.body, Body::Handoff { from: "Palette".into(), to: "Gamewright".into() });
        // It stands on its own line, between steps.
        let items = group(&[step("a", "Read", 1.0), note, step("b", "Read", 1.0)]);
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn a_message_sent_while_the_bot_works_waits_or_was_steered() {
        let mine = |extra: Value| {
            let mut wire = json!({ "id": "cb-9", "at": 1.0, "role": "user", "kind": "text", "text": "and the beans" });
            wire.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Msg::from_wire(&wire).unwrap().held
        };
        assert_eq!((mine(json!({ "held": true })), mine(json!({ "steered": true })), mine(json!({}))), (Held::Waiting, Held::Steered, Held::No));
    }

    #[test]
    fn a_team_update_knows_its_bot_and_chat() {
        let held = Msg::from_wire(&json!({ "id": "n3", "at": 1.0, "role": "bot", "kind": "activity", "tool": { "name": "notice: Consultant asked Gamewright to help, but hand-offs go only 6 deep (Settings › Hand-offs).", "ok": true }, "held": true })).unwrap();
        assert_eq!(held.body, Body::Held("Consultant asked Gamewright to help, but hand-offs go only 6 deep (Settings › Hand-offs).".into()));
        let cut = Msg::from_wire(&json!({ "id": "n3", "at": 1.0, "role": "bot", "kind": "activity", "tool": { "name": "notice: Scout's task stopped at its AI's usage limit.", "ok": true }, "continue": { "state": "open", "auto": "2026-12-07T21:41:00Z" } })).unwrap();
        assert!(at_a_limit("Claude turned the last turn away at its usage limit until Mon 4:19 PM."));
        assert!(at_a_limit("Claude's plan is at its limit (5-hour window)"));
        assert!(!at_a_limit("Scout is already working here"));
        assert_eq!(cut.body, Body::Continue { text: "Scout's task stopped at its AI's usage limit.".into(), state: "open".into(), auto: true });
        let line = Msg::from_wire(&json!({ "id": "n2", "at": 1.0, "role": "bot", "kind": "activity", "tool": { "name": "notice: Kiwi is waiting for you in its chat: Bash echo hi.", "ok": true }, "teamUpdate": { "botId": "k", "kind": "waiting", "threadId": "t9", "chatOf": "k" } })).unwrap();
        assert_eq!(line.body, Body::TeamUpdate { bot_id: "k".into(), kind: "waiting".into(), thread: "t9".into(), chat_of: "k".into(), text: "Kiwi is waiting for you in its chat: Bash echo hi.".into() });
        assert!(!line.is_step());
    }

    #[test]
    fn guests_are_the_other_bots_who_answered() {
        let messages = [bot_said("1", Some("pal"), "hi"), bot_said("2", Some("game"), "yo"), bot_said("3", None, "x"), bot_said("4", Some("game"), "again")];
        assert_eq!(guests_of(&messages, "pal"), ["game"]);
        assert!(guests_of(&messages[..1], "pal").is_empty());
    }

    #[test]
    fn a_reply_hands_to_the_bots_named_at_its_end() {
        let team = [who("p", "Palette"), who("g", "Gamewright"), who("g2", "Gamewright Two"), who("k", "Kiwi")];
        let names = |text: &str| handed_to(text, &team, "p").into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names("Done.\n\nOver to @Kiwi and @gamewright two."), ["Kiwi", "Gamewright Two"]);
        // Only the last paragraph, whole names, never the writer.
        assert!(names("As @Kiwi said, all good.\n\nThanks!").is_empty());
        assert!(names("Ask @Kiwis or @Palette").is_empty());
    }

    #[test]
    fn steps_fold_into_runs() {
        let reply = Msg { id: "r".into(), at: 3.0, send_id: None, body: Body::Reply("done".into()), attachments: Vec::new(), reactions: Vec::new(), bot_id: None, scheduled: None, held: Held::No, spoken_to: None };
        let items = group(&[step("a", "Read", 1.0), step("b", "Read", 1.0), step("c", "Bash", 2.0), reply.clone(), step("d", "Edit", 4.0)]);
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[0], Item::Run(steps) if steps.len() == 3));
        assert_eq!(items[1], Item::One(reply));
        assert!(matches!(&items[2], Item::One(m) if m.id == "d"));
        if let Item::Run(steps) = &items[0] {
            assert_eq!(describe_run(steps), "3 steps · Read ×2, Bash");
        }
        let many: Vec<Msg> = ["A", "B", "C", "D", "E"].iter().enumerate().map(|(i, n)| step(&i.to_string(), n, 1.0)).collect();
        assert_eq!(describe_run(&many), "5 steps · A, B, C +2 more");
        assert_eq!((elapsed_label(8_400.0), elapsed_label(133_000.0), elapsed_label(3_840_000.0), elapsed_label(-5.0)), ("8s".into(), "2m 13s".into(), "1h 4m".into(), "0s".into()));
    }

    #[test]
    fn approvals_read_like_theirs() {
        assert_eq!(approval_line("Kiwi", Some("Bash")), "Kiwi wants to run a command");
        assert_eq!(approval_line("Kiwi", Some("Write")), "Kiwi wants to write a file");
        assert_eq!(approval_line("Kiwi", Some("mcp__catbot__approve_it")), "Kiwi wants to catbot · approve it");
        assert_eq!(approval_detail("Bash cd ~/x && ls", Some("Bash")), "cd ~/x && ls");
        assert_eq!(approval_detail("Bashful thing", Some("Bash")), "Bashful thing");
        assert_eq!(approval_detail("Write", Some("Write")), "");
        assert_eq!(settled_answer(Answer::Waiting, false), Answer::Dismissed);
        assert_eq!(settled_answer(Answer::Waiting, true), Answer::Waiting);
        let card = |id: &str, answered: Option<&str>| {
            let mut card = json!({ "title": "Approval needed", "subtitle": "Bash ls", "requestId": id, "tool": "Bash" });
            if let Some(a) = answered {
                card["answered"] = json!(a);
            }
            Msg::from_wire(&json!({ "id": format!("cb-{id}"), "at": 1.0, "role": "bot", "kind": "options", "card": card })).unwrap()
        };
        let pending = pending_approvals(&[card("r1", Some("allow")), card("r2", None), card("r3", None)]);
        assert_eq!(pending.iter().map(|p| p.request_id.as_str()).collect::<Vec<_>>(), ["r2", "r3"]);
        assert_eq!(pending[0].tool.as_deref(), Some("Bash"));
    }

    #[test]
    fn a_new_day_splits_a_run() {
        let items = group(&[step("a", "Read", 1.0), step("b", "Read", 86_400_000.0 + 1.0)]);
        assert_eq!(items.len(), 2);
    }
}
