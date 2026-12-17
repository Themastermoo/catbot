//! Runs a bot's turn for the interface: the driver's events become live frames, approval
//! questions become cards, and the exchange is saved.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{App, hub::runtime, wire};
use crate::{
    api,
    approval::{Answerer, Decision},
    chat,
    claude::{self, Event, Outcome, Running, Session},
    engines,
    console::{Step, summarize},
    store::{Bot, Conversation, Role},
};

/// A turn in progress, as the web side sees it.
struct Handle {
    turn_id: String,
    /// The bot taking the turn (in a channel, whichever member it is).
    bot_id: String,
    answerer: Option<Answerer>,
    /// How to steer it, when its AI takes words mid-turn (stage 29.14).
    steer: Option<claude::Steer>,
    cancel: Arc<Notify>,
    /// Approval cards still waiting for the person: request id → the card's message id.
    open_cards: HashMap<String, i64>,
    /// Of those, the ones asking questions in words (stage 32.5): request id → each question.
    questions: HashMap<String, Vec<String>>,
}

/// The turns running now, one at most per conversation.
#[derive(Default)]
pub struct Turns {
    running: Mutex<HashMap<String, Handle>>,
}

impl Turns {
    /// Whether any bot is in the middle of a turn (an update waits for none).
    pub fn any_busy(&self) -> bool {
        !self.running.lock().expect("turns lock").is_empty()
    }

    pub fn busy(&self, thread_id: &str) -> bool {
        self.running.lock().expect("turns lock").contains_key(thread_id)
    }

    /// What the conversation's bot is doing: "idle", "working" or "waiting-on-you".
    pub fn activity(&self, thread_id: &str) -> &'static str {
        match self.running.lock().expect("turns lock").get(thread_id) {
            None => "idle",
            Some(handle) if !handle.open_cards.is_empty() => "waiting-on-you",
            Some(_) => "working",
        }
    }

    fn add_card(&self, thread_id: &str, request_id: &str, message_id: i64) {
        if let Some(handle) = self.running.lock().expect("turns lock").get_mut(thread_id) {
            handle.open_cards.insert(request_id.to_string(), message_id);
        }
    }

    /// An open card's bot (the one asking) and message.
    pub fn card_of(&self, thread_id: &str, request_id: &str) -> Option<(String, i64)> {
        let running = self.running.lock().expect("turns lock");
        let handle = running.get(thread_id)?;
        handle.open_cards.get(request_id).map(|m| (handle.bot_id.clone(), *m))
    }

    /// Takes a card off the open list, returning its message id.
    fn close_card(&self, thread_id: &str, request_id: &str) -> Option<i64> {
        let mut running = self.running.lock().expect("turns lock");
        let handle = running.get_mut(thread_id)?;
        handle.questions.remove(request_id);
        handle.open_cards.remove(request_id)
    }

    fn add_question(&self, thread_id: &str, request_id: &str, questions: Vec<String>) {
        if let Some(handle) = self.running.lock().expect("turns lock").get_mut(thread_id) {
            handle.questions.insert(request_id.to_string(), questions);
        }
    }

    /// A question card's questions, if the request is one.
    pub fn question_of(&self, thread_id: &str, request_id: &str) -> Option<Vec<String>> {
        self.running.lock().expect("turns lock").get(thread_id)?.questions.get(request_id).cloned()
    }

    /// The question in words waiting in this chat (the first asked, if several), and its questions.
    pub fn open_question(&self, thread_id: &str) -> Option<(String, Vec<String>)> {
        let running = self.running.lock().expect("turns lock");
        let handle = running.get(thread_id)?;
        let first = handle.questions.keys().min_by_key(|id| handle.open_cards.get(*id).copied().unwrap_or(i64::MAX))?;
        Some((first.clone(), handle.questions[first].clone()))
    }

    /// Every approval card waiting now: its chat, the bot asking, the request and the card's message.
    pub fn all_open_cards(&self) -> Vec<(String, String, String, i64)> {
        let running = self.running.lock().expect("turns lock");
        let mut cards: Vec<(String, String, String, i64)> = running
            .iter()
            .flat_map(|(thread, h)| h.open_cards.iter().map(move |(request, message)| (thread.clone(), h.bot_id.clone(), request.clone(), *message)))
            .collect();
        cards.sort_by_key(|c| c.3);
        cards
    }

    fn open_cards(&self, thread_id: &str) -> Vec<String> {
        self.running.lock().expect("turns lock").get(thread_id).map(|h| h.open_cards.keys().cloned().collect()).unwrap_or_default()
    }

    /// Stops the conversation's turn. False if none was running.
    pub fn interrupt(&self, thread_id: &str) -> bool {
        match self.running.lock().expect("turns lock").get(thread_id) {
            Some(handle) => {
                handle.cancel.notify_one();
                true
            }
            None => false,
        }
    }

    /// Answers an approval question. Returns the turn id it belonged to, or None if there is
    /// no such open question.
    pub fn answer(&self, thread_id: &str, request_id: &str, decision: Decision) -> Option<String> {
        let running = self.running.lock().expect("turns lock");
        let handle = running.get(thread_id)?;
        let answerer = handle.answerer.as_ref()?;
        answerer.answer(request_id, decision).then(|| handle.turn_id.clone())
    }

    /// How to steer the conversation's running turn, if it can be.
    pub fn steer(&self, thread_id: &str) -> Option<claude::Steer> {
        self.running.lock().expect("turns lock").get(thread_id)?.steer.clone()
    }

    fn set_steer(&self, thread_id: &str, steer: Option<claude::Steer>) {
        if let Some(handle) = self.running.lock().expect("turns lock").get_mut(thread_id) {
            handle.steer = steer;
        }
    }

    fn set_answerer(&self, thread_id: &str, answerer: Option<Answerer>) {
        if let Some(handle) = self.running.lock().expect("turns lock").get_mut(thread_id) {
            handle.answerer = answerer;
        }
    }

    fn finish(&self, thread_id: &str) {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).remove(thread_id);
    }
}

/// Ensures `turns.finish` and `doing.remove` always run even if a turn task panics.
struct TurnGuard {
    app: Arc<App>,
    thread_id: String,
    active: bool,
}

impl TurnGuard {
    fn new(app: Arc<App>, thread_id: String) -> Self {
        Self { app, thread_id, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if self.active {
            self.app.turns.finish(&self.thread_id);
            self.app.doing.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.thread_id);
        }
    }
}

/// Starts a turn on a conversation. Fails if one is already running there.
pub fn start(app: Arc<App>, bot: Bot, conversation: Conversation, request_id: i64, text: String) -> Result<String, &'static str> {
    let (turn_id, cancel) = register(&app, &conversation.id, &bot.id)?;
    let id = turn_id.clone();
    tokio::spawn(async move {
        let thread_id = conversation.id.clone();
        let mut guard = TurnGuard::new(app.clone(), thread_id.clone());
        let reply = run(&app, &bot, conversation, request_id, &text, &id, cancel, false).await;
        // A reply that ends with @Name brings that bot in (`handoffs.rs`); the chat stays busy.
        let next = reply.as_deref().map(|r| super::handoffs::next_after(&app, &bot, r)).unwrap_or_default();
        if !next.is_empty() {
            app.set_channel_busy(&thread_id, true);
        }
        app.turns.finish(&thread_id);
        app.doing.lock().unwrap_or_else(|e| e.into_inner()).remove(&thread_id);
        guard.disarm();
        app.announce_bot(&bot.id);
        let handed = !next.is_empty();
        if let Some(reply) = reply.filter(|_| handed) {
            super::handoffs::after_reply(&app, &bot, &thread_id, request_id, &reply, next).await;
        }
        // The person asked it directly and it has the review check on: their Inbox gets a card to
        // look it over (stage 32.14).
        super::review::ask_the_person(&app, &bot, &thread_id, request_id);
        // What the person said meanwhile (stage 29.11).
        super::release_held(&app, &thread_id);
        // Board work that waited for this bot (stage 30.3).
        super::board::tick(&app);
    });
    Ok(turn_id)
}

/// What a tool says a bot is doing: writing code, designing, or looking things up. None
/// leaves what it was doing as it was.
pub fn doing_of(tool: &str) -> Option<&'static str> {
    let t = tool.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["blender", "comfy", "image", "picture", "draw", "design", "figma", "svg", "canvas", "render", "sketch"]) {
        Some("designing")
    } else if has(&["bash", "edit", "write", "patch", "command", "shell", "notebook", "terminal", "exec", "filechange"]) {
        Some("coding")
    } else if has(&["read", "grep", "glob", "search", "fetch", "web", "browse", "list", "find", "view"]) || t == "ls" {
        Some("researching")
    } else {
        None
    }
}

/// Runs a turn to its end, for bots answering one after another (a channel's, or a chain of
/// hand-offs), and gives back its reply. A `guest` is a bot answering in another bot's chat: it
/// starts afresh, shown the chat, and leaves that bot's session alone.
pub async fn run_through(app: &Arc<App>, bot: &Bot, conversation: Conversation, request_id: i64, text: &str, guest: bool) -> Result<Option<String>, &'static str> {
    let (turn_id, cancel) = register(app, &conversation.id, &bot.id)?;
    let thread_id = conversation.id.clone();
    let _guard = TurnGuard::new(app.clone(), thread_id.clone());
    let reply = run(app, bot, conversation, request_id, text, &turn_id, cancel, guest).await;
    Ok(reply)
}

/// A chat kept busy for something other than a turn (compacting it, stage 34.5): messages sent
/// meanwhile wait, as they do for a turn, until this is dropped.
pub struct Held {
    _guard: TurnGuard,
}

pub fn hold(app: &Arc<App>, thread: &str, bot_id: &str) -> Result<Held, &'static str> {
    register(app, thread, bot_id)?;
    Ok(Held { _guard: TurnGuard::new(app.clone(), thread.to_string()) })
}

/// Marks a conversation busy with a new turn: its id and its stop signal.
fn register(app: &App, thread: &str, bot_id: &str) -> Result<(String, Arc<Notify>), &'static str> {
    let turn_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(Notify::new());
    let mut running = app.turns.running.lock().expect("turns lock");
    if running.contains_key(thread) {
        return Err("this bot is still working on the last message");
    }
    running.insert(thread.to_string(), Handle { turn_id: turn_id.clone(), bot_id: bot_id.to_string(), answerer: None, steer: None, cancel: cancel.clone(), open_cards: HashMap::new(), questions: HashMap::new() });
    Ok((turn_id, cancel))
}

/// What one run of the CLI produced.
/// How long an AI that didn't answer gets before it's tried once more (stage 27).
const RETRY_SECONDS: u64 = 5;
/// A turn turned down within this many seconds counts as failing at once (stage 36.17).
const QUICK_FAILURE_SECONDS: u64 = 10;

/// A turn that failed going on with an old conversation, with nothing done, for a reason that
/// a fresh conversation might get past: not stopped, no reply, no tool run, and not a usage
/// limit or an outage (those have their own way on).
fn fails_on_resume(result: &Result_) -> bool {
    if result.stopped || !result.reply.trim().is_empty() || result.steps.iter().any(|s| !matches!(s, Step::Error { .. })) {
        return false;
    }
    let failed = result.outcome.as_ref().is_some_and(|o| !o.ok) || !result.errors.is_empty();
    let said: String = result.outcome.as_ref().and_then(|o| o.result.clone()).into_iter().chain(result.errors.iter().cloned()).collect::<Vec<_>>().join(" ");
    let lower = said.to_lowercase();
    let elsewhere = super::backups::says_limit(&said) || ["overloaded", "rate limit", "529", "503", "502", "timed out", "network", "connection", "login", "api key", "unauthorized", "401", "403"].iter().any(|w| lower.contains(w));
    failed && !elsewhere
}

/// A turn that couldn't answer: not stopped by the person, nothing said, and it failed or erred
/// (stage 37.6: any such turn goes to the bot's fallback AIs).
fn gave_up(result: &Result_) -> bool {
    !result.stopped
        && result.reply.trim().is_empty()
        && (result.outcome.as_ref().is_some_and(|o| !o.ok) || !result.errors.is_empty() || (!result.steps.is_empty() && result.steps.iter().all(|s| matches!(s, Step::Error { .. }))))
}

/// " (what it said)", shortened, or nothing when it said nothing.
fn because(said: &str) -> String {
    let said = short(said, 120);
    if said.is_empty() { String::new() } else { format!(" ({said})") }
}

/// At most `most` characters of what an AI said, on one line.
fn short(said: &str, most: usize) -> String {
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.chars().count() <= most { said } else { format!("{}…", said.chars().take(most).collect::<String>()) }
}

#[derive(Default)]
struct Result_ {
    /// The model the AI said it's using.
    model: Option<String>,
    reply: String,
    steps: Vec<Step>,
    outcome: Option<Outcome>,
    errors: Vec<String>,
    stopped: bool,
    /// How full the model's context was on its latest call, and how much it holds, as the AI
    /// said (stage 34.5).
    context: (Option<u64>, Option<u64>),
}

/// What to tell the chat when a turn ended badly and nothing it did is shown: no reply, no
/// error row, not stopped by the person. Its AI's own words when it gave any; a full
/// conversation is said plainly, with what to do.
fn silent_failure(name: &str, result: &Result_) -> Option<String> {
    if result.stopped || !result.reply.trim().is_empty() || result.steps.iter().any(|s| matches!(s, Step::Error { .. })) {
        return None;
    }
    let failed = match &result.outcome {
        Some(outcome) => !outcome.ok,
        // It ended without finishing: nothing shown means nothing happened.
        None => result.steps.is_empty(),
    };
    if !failed {
        return None;
    }
    let said: String = result.outcome.as_ref().and_then(|o| o.result.clone()).into_iter().chain(result.errors.iter().cloned()).collect::<Vec<_>>().join(" ");
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = said.to_lowercase();
    if ["prompt is too long", "context length", "context window", "too many tokens", "maximum context"].iter().any(|w| lower.contains(w)) {
        return Some(format!("{name}'s conversation is too long for its AI to read any more, so it couldn't answer. Type /compact to have it summed up and carry on, or start a new chat with it."));
    }
    let said: String = said.chars().take(400).collect();
    Some(if said.is_empty() { format!("{name} couldn't answer: its AI stopped without saying why.") } else { format!("{name} couldn't answer: {said}") })
}

#[allow(clippy::too_many_arguments)]
async fn run(
    app: &Arc<App>,
    bot: &Bot,
    conversation: Conversation,
    request_id: i64,
    text: &str,
    turn_id: &str,
    cancel: Arc<Notify>,
    guest: bool,
) -> Option<String> {
    let thread = conversation.id.as_str();
    // What happens is kept as it's sent, for the bot panel's Activity and Inspector.
    let mut record = super::runs::Recorder::new();
    record.by = super::runs::take_started_by(app, thread);
    let began = std::time::Instant::now();
    let emit = |event: Value| {
        record.push(&event);
        app.hub.send(runtime(thread, turn_id, event))
    };
    // Which bot answers, for "Kiwi is working…" in a chat with several (stage 29.12).
    emit(json!({ "type": "turn.started", "botId": bot.id }));
    // The Chief of Staff is told its role and the whole team, wherever it answers.
    let mut dressed = bot.clone();
    if let Some(chief) = super::chief::chief(app).filter(|c| c.id == bot.id) {
        dressed.instructions.push_str(&super::chief::note(app, &chief));
        // And the task board (stage 30.3).
        dressed.instructions.push_str(&super::board::chief_note(app));
    }
    // Its role and description (stage 23).
    dressed.instructions.push_str(&super::profiles::note(app, bot));
    // Its department: teammates, who leads it, the person's shared instructions, its memory note.
    dressed.instructions.push_str(&super::departments::note(app, bot));
    // The bot's skills, in its folder for this turn (and told where, for AIs that don't look).
    let told = super::skills::place(app, &dressed, &dressed.folder);
    dressed.instructions.push_str(&told);
    // Catbot's own tools for the turn (its mailbox, for one), on a key good until the turn ends.
    let open = super::bot_tools::open(app, &dressed, thread);
    let bot = &dressed;
    app.announce_bot(&bot.id);

    let codex = chat::codex_dir(bot, &app.codex);
    app.seed_memory(bot);
    // In a channel several bots share the transcript, so each turn starts a fresh session shown
    // everything said there (a bot's own session wouldn't hold what the others said). A guest
    // in another bot's chat does the same, and keeps out of that bot's session.
    let fresh = conversation.channel_id.is_some() || guest;
    let mut session = match &conversation.session_id {
        Some(id) if !fresh => Session::Resume(id.clone()),
        _ => Session::New(uuid::Uuid::new_v4().to_string()),
    };
    if let (Session::New(id), false) = (&session, guest) {
        app.with_store(|store| store.set_session(thread, id));
    }

    // The bot's folder as it was before the turn, to show (and undo) what the turn changes.
    let points = super::changes::of(app, bot);
    let before = super::changes::snapshot(points.clone(), "before a turn").await;

    let item_id = format!("item-{turn_id}");
    // A fresh session (a branched chat, or one Claude lost, or a failover backup) is shown what was said before.
    let prompt_for = |who: &Bot, session: &Session| match session {
        Session::New(_) if who.engine == engines::CLAUDE => format!("{}{text}", so_far(app, thread, if fresh { i64::MAX } else { request_id }, who)),
        _ => text.to_string(),
    };
    let tried = std::time::Instant::now();
    let mut result = drive(app, bot, &session, &prompt_for(bot, &session), codex.clone(), thread, &item_id, &cancel, &emit, open.as_ref(), !guest).await;
    let quick = tried.elapsed() < std::time::Duration::from_secs(QUICK_FAILURE_SECONDS);
    let lost = result.outcome.as_ref().is_some_and(|o| !o.ok && o.result.as_deref().is_some_and(chat::says_lost))
        || result.errors.iter().any(|e| chat::says_lost(e));
    if matches!(session, Session::Resume(_)) && lost && !result.stopped {
        // Claude no longer has this conversation: carry on in a new session.
        let id = uuid::Uuid::new_v4().to_string();
        app.with_store(|store| store.set_session(thread, &id));
        let note = "Claude no longer had this conversation, so it continued in a fresh one.";
        save_and_send(app, thread, Role::Note, note, None);
        session = Session::New(id);
        result = drive(app, bot, &session, &prompt_for(bot, &session), codex.clone(), thread, &item_id, &cancel, &emit, open.as_ref(), !guest).await;
    } else if matches!(session, Session::Resume(_)) && quick && fails_on_resume(&result) {
        // Stage 36.17 (Moo's ask, 2026-12-05): a turn going on with an old conversation that the
        // AI turned down at once, for no reason Catbot knows (not a limit, not an outage), goes
        // again in a fresh conversation, shown what was said. Church Center Upgrades' turns all
        // failed in 0.7 s until Moo switched its AI and back, which did just that. Each time is
        // in the audit log ("Fresh conversation"), to see whether it happens a lot.
        let said = result.outcome.as_ref().and_then(|o| o.result.clone()).into_iter().chain(result.errors.iter().cloned()).collect::<Vec<_>>().join(" ");
        let said: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
        let id = uuid::Uuid::new_v4().to_string();
        app.with_store(|store| store.set_session(thread, &id));
        super::audit::note(app, &bot.id, thread, "session.fresh", &format!("Its conversation with {} failed at once, so it started a fresh one: {}", engines::find(&bot.engine).map(|e| e.name).unwrap_or(&bot.engine), if said.is_empty() { "no reason given" } else { said.as_str() }), json!({ "engine": bot.engine, "said": said, "seconds": tried.elapsed().as_secs_f64() }));
        save_and_send(app, thread, Role::Note, "Its AI turned this conversation down straight away, so it went on in a fresh one, shown what was said here.", None);
        session = Session::New(id);
        result = drive(app, bot, &session, &prompt_for(bot, &session), codex.clone(), thread, &item_id, &cancel, &emit, open.as_ref(), !guest).await;
    }

    // The bot's AI couldn't answer: a usage limit, or any error that stopped the turn with
    // nothing said (stage 37.6, Moo 2026-12-11: "if one errors out or rate limits it
    // automatically goes through the next in line"). Its fallback AIs are tried in order until one
    // answers, each switch said in the chat. The next message starts with its own AI again, even
    // one at its limit (Moo's choice). An outage is first tried once more after a few seconds, and
    // a known trouble is told (Inbox, Settings, a notification); an AI that answers is fine again.
    let mut ran_on = bot.clone();
    let words = |r: &Result_| r.errors.iter().cloned().chain(r.outcome.as_ref().and_then(|o| o.result.clone())).collect::<Vec<_>>().join(" ");
    let said = words(&result);
    let at_limit = !result.stopped && result.reply.trim().is_empty() && super::backups::says_limit(&said);
    if at_limit {
        let stated = super::backups::lifts_at(&said);
        let until = stated.unwrap_or_else(|| super::backups::lifts_guess(&said));
        app.limited_until.lock().unwrap_or_else(|e| e.into_inner()).insert(bot.engine.clone(), (until, stated.is_some()));
        super::usage::forget(app);
        // Claude didn't say when (stage 36.20): its plan is read now, for the reset the Claude
        // app shows, before the note says when.
        if stated.is_none() && bot.engine == engines::CLAUDE && super::usage::billing(&bot.engine) == "plan" {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(15), super::usage::plans(app)).await;
        }
    }
    let engine = engines::find(&bot.engine);
    let mut trouble = if at_limit { None } else { engine.and_then(|e| super::health::classify(e, &said)) };
    if !at_limit
        && gave_up(&result)
        && trouble == Some("down")
        && let Some(engine) = engine
        // An AI on this computer was already tried again as often as Settings says (stage 37.12).
        && !engines::on_this_computer(engine)
    {
        save_and_send(app, thread, Role::Note, &format!("{} didn't answer, so Catbot is trying again in a few seconds.", engine.name), None);
        let waited = tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(RETRY_SECONDS)) => true,
            _ = cancel.notified() => false,
        };
        if waited {
            result = drive(app, bot, &session, &prompt_for(bot, &session), codex.clone(), thread, &item_id, &cancel, &emit, open.as_ref(), !guest).await;
            trouble = super::health::classify(engine, &words(&result)).or(trouble);
        } else {
            result.stopped = true;
        }
    }
    if gave_up(&result) {
        let name = engine.map(|e| e.name).unwrap_or(bot.engine.as_str());
        if let (Some(engine), Some(what)) = (engine, trouble.filter(|_| !at_limit)) {
            super::health::broke(app, engine, what, &words(&result), &bot.id, thread);
        }
        let mut why = if at_limit {
            super::backups::limit_why(app, bot)
        } else if let (Some(engine), Some(what)) = (engine, trouble) {
            super::health::why(engine, what)
        } else {
            format!("{name} couldn't answer{}", because(&words(&result)))
        };
        let mut tried: Vec<super::backups::Backup> = Vec::new();
        while let Ok((stand_in, note, backup)) = super::backups::stand_in(app, bot, why.clone(), &tried) {
            save_and_send(app, thread, Role::Note, &note, None);
            if !guest {
                app.with_store(|store| store.clear_session(thread));
            }
            let fresh_session = Session::New(uuid::Uuid::new_v4().to_string());
            let keep = !guest && stand_in.engine == bot.engine && stand_in.model == bot.model;
            result = drive(app, &stand_in, &fresh_session, &prompt_for(&stand_in, &fresh_session), codex.clone(), thread, &item_id, &cancel, &emit, open.as_ref(), keep).await;
            ran_on = stand_in;
            if !gave_up(&result) {
                break;
            }
            // This one couldn't either: on to the next in line.
            let also = words(&result);
            if super::backups::says_limit(&also) {
                let until = super::backups::lifts_at(&also).unwrap_or_else(|| super::backups::lifts_guess(&also));
                app.limited_until.lock().unwrap_or_else(|e| e.into_inner()).insert(backup.engine.clone(), (until, true));
            }
            why = format!("{} couldn't answer either{}", super::backups::label(&backup), because(&also));
            tried.push(backup);
        }
        // No fallback answered: it goes again once the person has fixed the AI (stage 32.6).
        if tried.is_empty()
            && ran_on.engine == bot.engine
            && !guest
            && conversation.channel_id.is_none()
            && let (Some(engine), Some(what)) = (engine, trouble.filter(|_| !at_limit))
            && super::health::waits_for_fix(what)
        {
            super::health::stopped(app, engine, what, thread, request_id, text);
        }
    }
    if !gave_up(&result) && !result.stopped {
        super::health::works(app, &ran_on.engine);
    }
    // How the task was cut short, if it was, for the note with Continue (stage 36.21): the bot as
    // kept, since a backup may have been given the turn before it began.
    let own = app.with_store(|store| store.bot_by_id(&bot.id)).flatten().unwrap_or_else(|| bot.clone());
    let conversation_in_channel = conversation.channel_id.is_some();
    let cut = if guest || conversation_in_channel || result.stopped {
        None
    } else if result.reply.trim().is_empty() && (result.outcome.as_ref().is_none_or(|o| !o.ok) || !result.errors.is_empty()) {
        let said: String = result.errors.iter().cloned().chain(result.outcome.as_ref().and_then(|o| o.result.clone())).collect::<Vec<_>>().join(" ");
        Some(if super::backups::says_limit(&said) {
            super::carry_on::Cut::Limit(super::limits::lifts(app, &ran_on.engine))
        } else {
            super::carry_on::Cut::Failed(result.errors.first().cloned().filter(|e| !e.trim().is_empty()))
        })
    } else if let Some(stall) = result.errors.iter().find(|e| e.starts_with(crate::api::STALLED)) {
        // It said something, then stopped mid-task even after Catbot told it to go on (stage 36.30).
        Some(super::carry_on::Cut::Failed(Some(stall.clone())))
    } else if ran_on.engine != own.engine || ran_on.model != own.model {
        Some(super::carry_on::Cut::Backup)
    } else {
        None
    };
    let bot = &ran_on;

    // Close the cards of questions nobody answered before the turn ended.
    for request in app.turns.open_cards(thread) {
        emit(json!({ "type": "request.resolved", "requestId": request, "behavior": "deny", "source": "system" }));
        settle_card(app, thread, &request, "deny", true);
    }
    // Keep what happened, and show the kept rows (they replace the live ones).
    for step in &result.steps {
        save_step(app, thread, step);
    }
    // A turn that ended badly with nothing to show for it says why (stage 36.16: Church Center
    // Upgrades failed in 0.7 s, again and again, and its chat showed nothing at all).
    if let Some(note) = silent_failure(&bot.name, &result) {
        save_and_send(app, thread, Role::Note, &note, None);
    }
    // Pictures the bot asked for come out of its reply, each with a card asking which AI draws it.
    let (reply, pictures) = super::images::take_requests(&result.reply);
    result.reply = reply;
    // The Chief of Staff's proposed team changes come out too, each a card asking the person.
    let chief = super::chief::chief(app).filter(|c| c.id == bot.id);
    let mut proposed = Vec::new();
    let mut board_added = Vec::new();
    if chief.is_some() {
        let (reply, found) = super::team::take(&result.reply);
        result.reply = reply;
        proposed = found;
        // Work it puts on the task board (stage 30.3).
        let (reply, found) = super::board::take_added(&result.reply);
        result.reply = reply;
        board_added = found;
    }
    // In a task board item's chat, how the turn settles it.
    let mut settled = None;
    if super::board::is_item_thread(app, thread) {
        let (reply, found) = super::board::take(&result.reply);
        result.reply = reply;
        settled = found;
    }
    // Skills any bot offers come out the same way.
    let (reply, offered) = super::skills::take(&result.reply);
    result.reply = reply;
    // A burst it proposes, in its own chat (not in a burst's part, a channel or as a guest).
    let mut burst = None;
    let own_chat = !guest
        && app.with_store(|store| store.conversation(thread)).flatten().is_some_and(|c| c.channel_id.is_none() && c.bot_id == bot.id && !c.title.as_deref().is_some_and(|t| t.starts_with("Burst · ")));
    if own_chat {
        let (reply, found) = super::burst::take(&result.reply);
        result.reply = reply;
        burst = found;
    }
    // In the Team Chat, new pinned notes a bot proposes (stage 30.1).
    let mut notes = None;
    if super::team_chat::is_thread(app, thread) {
        let (reply, found) = super::team_chat::take(&result.reply);
        result.reply = reply;
        notes = found;
    }
    if !result.reply.is_empty() {
        let outcome = result.outcome.as_ref();
        let mut detail = json!({
            "item_id": item_id,
            "turn_id": turn_id,
            "request_message_id": wire::message_id(request_id),
            "botId": bot.id,
            "cost_usd": outcome.and_then(|o| o.cost_usd),
            "duration_ms": outcome.and_then(|o| o.duration_ms),
        });
        // Pictures it points at in its folder, shown with the reply (stage 36.7).
        let pictures = super::attachments::reply_pictures(app, bot, &result.reply);
        if !pictures.is_empty() {
            detail["attachments"] = json!(pictures);
            detail["picture"] = json!(true);
        }
        save_and_send(app, thread, Role::Bot, &result.reply, Some(&detail));
        super::inbox::answered_in(app, thread);
    }
    for prompt in pictures {
        super::images::card(app, thread, &prompt, &bot.name);
    }
    if let Some(chief) = &chief {
        super::team::propose(app, thread, chief, proposed);
        if !board_added.is_empty() {
            super::board::add_from_chief(app, thread, chief, board_added);
        }
    }
    super::skills::propose(app, thread, bot, offered);
    if let Some(raw) = &burst {
        super::burst::propose(app, thread, bot, raw);
    }
    if let Some(text) = &notes {
        super::team_chat::propose(app, thread, bot, text);
    }
    super::changes::after_turn(app, thread, &bot.id, points, before).await;
    // A backup answered: the bot's own AI starts afresh next time, shown everything said.
    let own_engine = app.with_store(|store| store.bot_by_id(&bot.id)).flatten().map(|b| b.engine);
    if !guest && own_engine.is_some_and(|own| own != bot.engine) {
        app.with_store(|store| store.clear_session(thread));
    }
    if let Some(outcome) = &result.outcome {
        let model = result.model.clone().or_else(|| bot.model.clone()).unwrap_or_default();
        super::usage::record(app, bot, thread, &bot.engine, &model, outcome.tokens, outcome.cost_usd);
        // How full the chat's context is now, for `/context` (stage 34.5); not a guest's.
        if !guest {
            super::context::note(app, thread, bot, &model, result.context.0, result.context.1);
        }
    }
    if result.stopped {
        save_and_send(app, thread, Role::Note, "Stopped.", None);
    }
    if let Some(cut) = cut {
        super::carry_on::offer(app, thread, &own, cut);
    }
    // In a channel, or handed the work as a guest, a turn whose error went only into its folded
    // steps leaves a line saying so and why (a failure with no error step has `silent_failure`'s
    // line already): the chain no longer just goes quiet (stage 36.30, Moo: "my game design team
    // stops working at some point").
    let error_folded = result.steps.iter().any(|s| matches!(s, Step::Error { .. }));
    if (guest || conversation_in_channel) && error_folded && !result.stopped && result.reply.trim().is_empty() {
        let why = result.errors.first().map(|e| format!(": {}", super::team_chat::short(e))).unwrap_or_else(|| ".".into());
        save_and_send(app, thread, Role::Note, &format!("{} couldn't answer{why}", bot.name), None);
    }
    let model = result.model.clone().or_else(|| bot.model.clone()).unwrap_or_default();
    let outcome = result.outcome.unwrap_or_default();
    emit(json!({
        "type": "turn.completed",
        "ok": outcome.ok && !result.stopped,
        "stopReason": if result.stopped { Some("interrupted".to_string()) } else { outcome.stop_reason.clone() },
        "cost": outcome.cost_usd,
        "denials": outcome.permission_denials.iter().filter_map(|d| d["tool_name"].as_str()).collect::<Vec<_>>(),
    }));
    let how = if result.stopped { "stopped" } else if outcome.ok && result.errors.is_empty() { "done" } else { "failed" };
    let tools = result.steps.iter().filter(|s| matches!(s, Step::Tool { .. })).count();
    record.finish(app, bot, thread, turn_id, how, &model, tools, result.errors.len(), outcome.cost_usd);
    // News for the Team Chat: a turn that failed, or took a while (stage 30.2).
    super::team_chat::after_turn(app, bot, thread, how, began.elapsed(), result.errors.first().map(String::as_str));
    super::board::turn_ended(app, bot, thread, how, if result.stopped { "" } else { &result.reply }, settled);
    (!result.stopped && !result.reply.trim().is_empty()).then_some(result.reply)
}

/// Runs the CLI once, turning its events into live frames.
#[allow(clippy::too_many_arguments)]
async fn drive(
    app: &Arc<App>,
    bot: &Bot,
    session: &Session,
    text: &str,
    codex: Option<std::path::PathBuf>,
    thread: &str,
    item_id: &str,
    cancel: &Notify,
    emit: &impl Fn(Value),
    tools: Option<&super::bot_tools::Open>,
    // Whether the AI's session becomes the chat's. Not a guest's (stage 29.11): a bot handed into
    // another bot's chat answering there must not leave its session for the chat's own bot to
    // resume (it then went on as the guest).
    keep_session: bool,
) -> Result_ {
    // A hand-off can run a bot at a freer level than its own (stage 32.4): that level holds for
    // the turn's questions too, on top of the bot's own as it is now.
    let lifted = app.with_store(|store| store.bot_by_id(&bot.id)).flatten().filter(|own| own.mode != bot.mode).map(|_| bot.mode);
    let mut result = Result_::default();
    let started = if bot.engine == engines::CLAUDE {
        let mut turn = chat::bot_turn(bot, text.to_string(), session.clone(), app.cli.clone(), app.helper.clone(), codex, app.memory.clone());
        turn.catbot_tools = tools.map(|t| t.access.clone());
        claude::start(&turn).await.map_err(|err| err.to_string())
    } else if engines::find(&bot.engine).is_some_and(|e| e.kind == engines::Kind::Agent) {
        start_agent(app, bot, thread, session, codex, tools)
    } else if bot.engine == engines::CODEX {
        start_codex(app, bot, thread, session, codex, tools, None)
    } else if bot.engine == engines::CHATGPT {
        // The ChatGPT plan (stage 29.10): a fresh token, and a model the plan offers.
        match app.chatgpt.access_token().await {
            Ok(token) => {
                let mut bot = bot.clone();
                if bot.model.as_deref().is_none_or(str::is_empty) {
                    bot.model = app.chatgpt.models().await.ok().and_then(|m| m.first().and_then(|f| f["id"].as_str().map(str::to_string)));
                }
                start_codex(app, &bot, thread, session, codex, tools, Some((token, app.chatgpt.resource().to_string())))
            }
            Err(problem) => Err(problem),
        }
    } else if bot.engine == engines::PI {
        start_pi(app, bot, thread, session, codex, tools)
    } else {
        start_api(app, bot, thread, codex, tools)
    };
    let mut running = match started {
        Ok(running) => running,
        Err(err) => {
            let message = err;
            emit(json!({ "type": "runtime.error", "message": message, "setup": true }));
            result.steps.push(Step::Error { message: message.clone() });
            result.errors.push(message);
            return result;
        }
    };
    app.turns.set_answerer(thread, running.answerer());
    // Whether the person can steer it (stage 29.14): the app shows Steer now on what they sent meanwhile.
    let steer = running.steer();
    emit(json!({ "type": "turn.steerable", "steerable": steer.is_some() }));
    app.turns.set_steer(thread, steer);

    let mut tools: HashMap<String, usize> = HashMap::new();
    let mut gap = false; // a text block ended; the next one starts a new paragraph
    // Streamed text goes out in batches, one frame at most every BATCH (QA, 2026-11-29): a long
    // reply came as hundreds of tiny frames, each sent to every window and drawn there. Anything
    // else that happens sends what's waiting first, so the order stays as it was.
    let mut waiting: Option<Streamed> = None;
    let send_waiting = |waiting: &mut Option<Streamed>| {
        if let Some(Streamed { thinking, text, .. }) = waiting.take() {
            if thinking {
                emit(json!({ "type": "content.delta", "streamKind": "reasoning_text", "delta": text, "itemId": format!("{item_id}-thinking") }));
            } else {
                emit(json!({ "type": "content.delta", "streamKind": "assistant_text", "delta": text, "itemId": item_id }));
            }
        }
    };
    loop {
        let due = waiting.as_ref().map(|w| w.since + BATCH);
        let event = tokio::select! {
            event = running.events.recv() => event,
            _ = cancel.notified() => {
                send_waiting(&mut waiting);
                running.stop().await;
                result.stopped = true;
                break;
            }
            _ = async move {
                match due {
                    Some(due) => tokio::time::sleep_until(due).await,
                    None => std::future::pending().await,
                }
            } => {
                send_waiting(&mut waiting);
                continue;
            }
        };
        let Some(event) = event else { break };
        // Streamed text joins what's waiting; anything else sends it first.
        let streamed = match &event {
            Event::TextDelta { text } => {
                let delta = if gap { format!("\n\n{text}") } else { text.clone() };
                gap = false;
                Some((false, delta))
            }
            Event::ThinkingDelta { text } => Some((true, text.clone())),
            _ => None,
        };
        if let Some((thinking, delta)) = streamed {
            if waiting.as_ref().is_some_and(|w| w.thinking != thinking) {
                send_waiting(&mut waiting);
            }
            let now = tokio::time::Instant::now();
            let batch = waiting.get_or_insert_with(|| Streamed { thinking, text: String::new(), since: now });
            batch.text.push_str(&delta);
            if now >= batch.since + BATCH {
                send_waiting(&mut waiting);
            }
            continue;
        }
        send_waiting(&mut waiting);
        match event {
            Event::Started { session_id, model } => {
                if model.is_some() {
                    result.model = model.clone();
                }
                emit(json!({ "type": "session.started", "sessionId": session_id, "model": model }));
            }
            // Taken in batches above.
            Event::TextDelta { .. } | Event::ThinkingDelta { .. } => {}
            Event::Text { text } => {
                if !result.reply.is_empty() {
                    result.reply.push_str("\n\n");
                }
                result.reply.push_str(text.trim_end());
                gap = true;
            }
            Event::ToolStarted { id, name, input } => {
                // What the bot is at, for its desktop pet (stage 29.8).
                if let Some(kind) = doing_of(&name) {
                    let before = app.doing.lock().expect("doing lock").insert(thread.to_string(), kind);
                    if before != Some(kind) {
                        app.announce_bot(&bot.id);
                    }
                }
                let detail = summarize(&input);
                super::audit::note(app, &bot.id, thread, "tool", format!("{name} {detail}").trim(), json!({ "tool": name }));
                emit(json!({ "type": "item.started", "itemType": "tool", "itemId": id, "title": name, "summary": detail, "input": detail }));
                tools.insert(id, result.steps.len());
                result.steps.push(Step::Tool { name, detail, ok: None, note: None });
            }
            Event::ToolFinished { id, ok, output } => {
                let short: String = output.chars().take(500).collect();
                if !ok {
                    let name = tools.get(&id).and_then(|i| result.steps.get(*i)).and_then(|s| match s { Step::Tool { name, .. } => Some(name.clone()), _ => None }).unwrap_or_default();
                    super::audit::note(app, &bot.id, thread, "tool.failed", &format!("{name} failed: {}", output.lines().next().unwrap_or_default()), json!({ "tool": name }));
                }
                emit(json!({ "type": "item.completed", "itemType": "tool", "itemId": id, "ok": ok, "output": short }));
                if let Some(Step::Tool { ok: done, note, .. }) = tools.get(&id).and_then(|i| result.steps.get_mut(*i)) {
                    *done = Some(ok);
                    if !ok {
                        *note = Some(output.lines().next().unwrap_or("").chars().take(200).collect());
                    }
                }
            }
            Event::ApprovalRequested { id, tool, input } => {
                // A question in words (Claude's AskUserQuestion) is the person's to answer, at any
                // approval level: a card of its questions, answered there or by typing (stage 32.5).
                if tool == ASK_USER_QUESTION {
                    ask_question(app, bot, thread, &id, &input, &emit);
                    continue;
                }
                let summary = format!("{tool} {}", summarize(&input)).trim().to_string();
                // Its approval level as it is now, or an "Always allow" it was given: no card.
                if super::allowed::covers(app, &bot.id, lifted, &tool, &input) && app.turns.answer(thread, &id, Decision::Allow).is_some() {
                    super::audit::note(app, &bot.id, thread, "allowed", &format!("Allowed by its approval level or a rule: {summary}"), json!({ "tool": tool }));
                    emit(json!({ "type": "request.resolved", "requestId": id, "behavior": "allow", "source": "rule", "tool": tool, "summary": summary }));
                    continue;
                }
                super::audit::note(app, &bot.id, thread, "asked", &format!("Asked: {summary}"), json!({ "tool": tool }));
                emit(json!({ "type": "request.opened", "requestId": id, "requestType": "permission", "tool": tool, "summary": summary }));
                // The card the person answers, as the reference server draws it.
                let always = super::allowed::offer(&tool, &input);
                let mut options = vec!["Allow"];
                if always.is_some() {
                    options.push("Always allow");
                }
                options.push("Deny");
                let card = json!({
                    "title": "Approval needed",
                    "subtitle": summary,
                    "options": options,
                    "requestId": id,
                    "requestType": "permission",
                    "tool": tool,
                    "always": always,
                    "rules": super::allowed::rules_for(&tool, &input),
                });
                if let Some((message_id, wire)) = save_message(app, thread, Role::Card, &summary, Some(&json!({ "card": card }))) {
                    app.turns.add_card(thread, &id, message_id);
                    app.hub.send(json!({ "kind": "message", "threadId": thread, "message": wire }));
                    app.announce_bot(&bot.id);
                    super::inbox::changed(app);
                    super::team_chat::waiting(app, bot, thread, &summary);
                }
            }
            Event::Notice { text } => {
                save_and_send(app, thread, Role::Note, &text, None);
            }
            Event::Context { tokens, window } => {
                result.context.0 = tokens.or(result.context.0);
                result.context.1 = window.or(result.context.1);
            }
            // A local model's chat summarised to fit its memory (stage 37.10): the summary
            // stands in for what it covers from now on, as after /compact.
            Event::Compacted { summary, through } => {
                let record = super::context::Compaction { how: "catbot".into(), at: chrono::Utc::now().timestamp_millis(), through, summary: Some(summary) };
                app.with_store(|store| store.set_setting(&format!("compacted:{thread}"), &json!(record)));
                app.hub.send(json!({ "kind": "context", "threadId": thread }));
            }
            Event::Error { message } => {
                emit(json!({ "type": "runtime.error", "message": message }));
                result.steps.push(Step::Error { message: message.clone() });
                result.errors.push(message);
            }
            Event::Finished(outcome) => {
                if let Some(id) = outcome.session_id.as_deref().filter(|id| !id.is_empty() && keep_session) {
                    app.with_store(|store| store.set_session(thread, id));
                }
                result.outcome = Some(outcome);
            }
        }
    }
    send_waiting(&mut waiting);
    result
}

/// How often a turn's streamed text goes out at most.
const BATCH: std::time::Duration = std::time::Duration::from_millis(50);

/// Streamed text waiting to go out, and since when.
struct Streamed {
    thinking: bool,
    text: String,
    since: tokio::time::Instant,
}

/// Starts a turn on a chat API: its key and model, the conversation so far (the API keeps
/// none), and the folders its tools may use.
fn start_api(app: &Arc<App>, bot: &Bot, thread: &str, codex: Option<std::path::PathBuf>, tools: Option<&super::bot_tools::Open>) -> Result<Running, String> {
    let engine = engines::find(&bot.engine)
        .filter(|e| e.kind == engines::Kind::Api)
        .ok_or_else(|| format!("This bot runs on {}, which Catbot doesn't know. Pick another AI in its settings.", bot.engine))?;
    let saved = app.with_store(|store| store.engine_key(engine.id)).flatten();
    let access = engines::access(engine, saved.as_ref())
        .ok_or_else(|| format!("{} needs an API key first: add it in this bot's settings.", engine.name))?;
    let model = bot.model.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| engine.default_model.to_string());
    let messages = app.with_store(|store| store.messages(thread, 60)).unwrap_or_default();
    // The newest message's pictures, shown to the model itself.
    let pictures = messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Person)
        .map(|m| super::attachments::pictures(m, &bot.folder))
        .unwrap_or_default();
    let messages = with_steps(messages, &owner_of(app, thread, bot), &bot.id);
    let (mut history_ids, history): (Vec<Option<i64>>, Vec<(bool, String)>) = numbered_lines(app, thread, messages, bot).into_iter().unzip();
    let history = with_cue(history, app, thread, bot);
    history_ids.resize(history.len(), None);
    // Its instructions go with every step, so it gets the folders, not every note (stage 37.9).
    let mut system = chat::system_prompt(bot, codex.as_deref(), app.memory.as_deref(), crate::map::Depth::Folders);
    system.push_str(&api::tool_guide(&bot.folder));
    let roots = std::iter::once(bot.folder.clone()).chain(app.memory.clone()).chain(codex).collect();
    let workspace = crate::tools::Workspace { folder: bot.folder.clone(), roots, read_only: bot.read_folders.clone(), mode: bot.mode, catbot: tools.map(|t| (t.access.clone(), t.tools.clone())) };
    let effort = bot.effort.clone().filter(|e| engines::effort_levels(engine, &model).is_some_and(|l| l.contains(&e.as_str())));
    // An Ollama model goes as Catbot's copy with room for a longer chat (stage 37.1).
    let room = (engine.id == "ollama").then(|| Box::pin(super::local_ai::room(app.clone(), model.clone())) as api::Room);
    let patience = super::local_ai::patience(app);
    Ok(api::start(api::ApiTurn { engine, access, model, system, history, history_ids, patience, pictures, workspace, effort }, room))
}

/// Starts a turn on an agent program: the program found on this computer, the session to carry
/// on, and what a new session needs to know.
fn start_agent(app: &Arc<App>, bot: &Bot, thread: &str, session: &Session, codex: Option<std::path::PathBuf>, tools: Option<&super::bot_tools::Open>) -> Result<Running, String> {
    let engine = engines::find(&bot.engine).ok_or("no such agent")?;
    let program = engines::agent_program(engine).ok_or_else(|| match engine.download {
        Some(_) => format!("{} isn't installed yet: install it from this bot's settings.", engine.name),
        None => format!("{} isn't installed on this computer. Install it with `{}`, then sign in with `{}`.", engine.name, engine.install, engine.sign_in),
    })?;
    if engines::agent_signed_in(engine) == Some(false) {
        return Err(format!("{} isn't signed in: {}.", engine.name, engine.sign_in));
    }
    let env = engines::agent_env(engine, &program);
    let messages = app.with_store(|store| store.messages(thread, 60)).unwrap_or_default();
    let mut history = with_cue(lines(app, thread, messages, bot), app, thread, bot);
    let text = match history.last() {
        Some((true, _)) => history.pop().map(|(_, text)| text).unwrap_or_default(),
        _ => String::new(),
    };
    let instructions = chat::system_prompt(bot, codex.as_deref(), app.memory.as_deref(), crate::map::Depth::Notes);
    let roots = std::iter::once(bot.folder.clone()).chain(app.memory.clone()).chain(codex).collect();
    let workspace = crate::tools::Workspace { folder: bot.folder.clone(), roots, read_only: bot.read_folders.clone(), mode: bot.mode, catbot: tools.map(|t| (t.access.clone(), t.tools.clone())) };
    let session = match session {
        Session::Resume(id) => Some(id.clone()),
        Session::New(_) => None,
    };
    let model = bot.model.clone().unwrap_or_default();
    let mcp = tools.and_then(|t| super::bot_tools::acp_server(app, t)).into_iter().collect();
    let effort = bot.effort.clone();
    crate::acp::start(crate::acp::AcpTurn { engine, program, model, session, instructions, earlier: history, text, workspace, mcp, env, effort }).map_err(|e| e.to_string())
}

/// Starts a turn on Codex: the program, Catbot's Codex home with the person's sign-in linked in,
/// the thread to carry on, and what a new thread needs to know.
fn start_codex(
    app: &Arc<App>,
    bot: &Bot,
    thread: &str,
    session: &Session,
    codex: Option<std::path::PathBuf>,
    tools: Option<&super::bot_tools::Open>,
    plan: Option<(String, String)>,
) -> Result<Running, String> {
    let engine = engines::find(if plan.is_some() { engines::CHATGPT } else { engines::CODEX }).ok_or("no Codex")?;
    let program = engines::agent_program(engine)
        .ok_or_else(|| format!("Codex isn't installed on this computer. Install it with `{}`, then sign in from this bot's settings.", engine.install))?;
    let messages = app.with_store(|store| store.messages(thread, 60)).unwrap_or_default();
    let pictures = messages.iter().rev().find(|m| m.role == Role::Person).map(|m| super::attachments::picture_files(m, &bot.folder)).unwrap_or_default();
    let mut history = with_cue(lines(app, thread, messages, bot), app, thread, bot);
    let text = match history.last() {
        Some((true, _)) => history.pop().map(|(_, text)| text).unwrap_or_default(),
        _ => String::new(),
    };
    let instructions = chat::system_prompt(bot, codex.as_deref(), app.memory.as_deref(), crate::map::Depth::Notes);
    let roots = std::iter::once(bot.folder.clone()).chain(app.memory.clone()).chain(codex).collect();
    let workspace = crate::tools::Workspace { folder: bot.folder.clone(), roots, read_only: bot.read_folders.clone(), mode: bot.mode, catbot: tools.map(|t| (t.access.clone(), t.tools.clone())) };
    let session = match session {
        Session::Resume(id) => Some(id.clone()),
        Session::New(_) => None,
    };
    // The plan's turns have a Codex home of their own, with no Codex sign-in in it.
    let home = app
        .with_store(|store| Ok(if plan.is_some() { store.home().join("providers").join("chatgpt").join("codex") } else { crate::codex::bots_home(store.home()) }))
        .ok_or("no Catbot home")?;
    let model = bot.model.clone().unwrap_or_default();
    let mcp = tools.and_then(|t| super::bot_tools::acp_server(app, t));
    let effort = bot.effort.clone();
    crate::codex::start(crate::codex::CodexTurn { program, home, model, session, instructions, earlier: history, text, pictures, workspace, mcp, effort, plan })
}

/// Starts a turn on Pi: the program, Catbot's folder for this bot's Pi sessions, the session (a new
/// one gets the conversation so far), and Catbot's extension.
fn start_pi(app: &Arc<App>, bot: &Bot, thread: &str, session: &Session, codex: Option<std::path::PathBuf>, tools: Option<&super::bot_tools::Open>) -> Result<Running, String> {
    let engine = engines::find(engines::PI).ok_or("no Pi")?;
    let program = engines::agent_program(engine).ok_or_else(|| format!("Pi isn't installed on this computer. Install it with `{}`, then sign it in to a provider (`{}`).", engine.install, engine.sign_in))?;
    let messages = app.with_store(|store| store.messages(thread, 60)).unwrap_or_default();
    let pictures = messages.iter().rev().find(|m| m.role == Role::Person).map(|m| super::attachments::pictures(m, &bot.folder)).unwrap_or_default();
    let mut history = with_cue(lines(app, thread, messages, bot), app, thread, bot);
    let text = match history.last() {
        Some((true, _)) => history.pop().map(|(_, text)| text).unwrap_or_default(),
        _ => String::new(),
    };
    let instructions = chat::system_prompt(bot, codex.as_deref(), app.memory.as_deref(), crate::map::Depth::Notes);
    let roots = std::iter::once(bot.folder.clone()).chain(app.memory.clone()).chain(codex).collect();
    let workspace = crate::tools::Workspace { folder: bot.folder.clone(), roots, read_only: bot.read_folders.clone(), mode: bot.mode, catbot: tools.map(|t| (t.access.clone(), t.tools.clone())) };
    let (session, new) = match session {
        Session::Resume(id) => (id.clone(), false),
        Session::New(id) => (id.clone(), true),
    };
    let home = app.with_store(|store| Ok(store.home().join("pi"))).ok_or("no Catbot home")?;
    let model = bot.model.clone().unwrap_or_default();
    let mcp = tools.and_then(|t| super::bot_tools::acp_server(app, t));
    let effort = bot.effort.clone().filter(|e| crate::engines::EFFORT_WORDS.contains(&e.as_str()));
    crate::pi::start(crate::pi::PiTurn { program, folder: home.join(&bot.id), extension: home.join("catbot-pi.ts"), model, session, new, instructions, earlier: history, text, pictures, workspace, mcp, effort })
}

/// Marks an approval card answered (`dismissed` when nobody answered it) and shows the change.
/// Claude Code's tool for asking the person questions.
pub const ASK_USER_QUESTION: &str = "AskUserQuestion";

/// A question in words: as many as six, each with its choices (as many as twelve).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Question {
    pub question: String,
    pub header: String,
    #[serde(rename = "multiSelect")]
    pub multi_select: bool,
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

/// AskUserQuestion's questions, the ones with words in them.
pub fn questions_in(input: &Value) -> Vec<Question> {
    let text = |v: &Value| v.as_str().map(str::trim).unwrap_or_default().to_string();
    input["questions"]
        .as_array()
        .map(|all| {
            all.iter()
                .filter(|q| !text(&q["question"]).is_empty())
                .take(6)
                .map(|q| Question {
                    question: text(&q["question"]),
                    header: text(&q["header"]),
                    multi_select: q["multiSelect"] == true,
                    options: q["options"]
                        .as_array()
                        .map(|o| o.iter().filter(|o| !text(&o["label"]).is_empty()).take(12).map(|o| Choice { label: text(&o["label"]), description: text(&o["description"]) }).collect())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What the person typed, as the answers to every question asked (stage 32.5).
pub fn typed_answers(questions: &[String], typed: &str) -> Value {
    Value::Object(questions.iter().map(|q| (q.clone(), json!(typed.trim()))).collect())
}

/// Opens a question card for the bot's AskUserQuestion.
fn ask_question(app: &Arc<App>, bot: &Bot, thread: &str, id: &str, input: &Value, emit: &impl Fn(Value)) {
    let questions = questions_in(input);
    if questions.is_empty() {
        let why = "Catbot: this AskUserQuestion had no question text, so nobody was shown it. Ask again with the question in it, or go on without it.";
        app.turns.answer(thread, id, Decision::Deny(why.into()));
        return;
    }
    let summary = match questions.as_slice() {
        [one] => one.question.clone(),
        [first, ..] => format!("{} (and {} more)", first.question, questions.len() - 1),
        [] => unreachable!(),
    };
    emit(json!({ "type": "request.opened", "requestId": id, "requestType": "question", "tool": ASK_USER_QUESTION, "summary": summary, "questions": questions }));
    let card = json!({
        "title": if questions.len() == 1 { "A question for you" } else { "Questions for you" },
        "subtitle": summary,
        "requestId": id,
        "requestType": "question",
        "tool": ASK_USER_QUESTION,
        "questions": questions,
    });
    if let Some((message_id, wire)) = save_message(app, thread, Role::Card, &summary, Some(&json!({ "card": card }))) {
        app.turns.add_card(thread, id, message_id);
        app.turns.add_question(thread, id, questions.iter().map(|q| q.question.clone()).collect());
        app.hub.send(json!({ "kind": "message", "threadId": thread, "message": wire }));
        app.announce_bot(&bot.id);
        super::inbox::changed(app);
        super::team_chat::waiting(app, bot, thread, &summary);
    }
}

/// Answers a question card: the bot goes on with the answers, and the card shows them.
/// None if no such question is open.
pub fn answer_question(app: &App, thread: &str, request_id: &str, answers: Value) -> Option<String> {
    let turn_id = app.turns.answer(thread, request_id, Decision::Answer(answers.clone()))?;
    app.hub.send(runtime(thread, &turn_id, json!({ "type": "request.resolved", "requestId": request_id, "behavior": "answer", "source": "user" })));
    settle_card_with(app, thread, request_id, "answer", false, Some(answers));
    Some(turn_id)
}

pub fn settle_card(app: &App, thread: &str, request_id: &str, behavior: &str, dismissed: bool) {
    settle_card_with(app, thread, request_id, behavior, dismissed, None);
}

fn settle_card_with(app: &App, thread: &str, request_id: &str, behavior: &str, dismissed: bool, answers: Option<Value>) {
    let Some(message_id) = app.turns.close_card(thread, request_id) else { return };
    let wire = app.with_store(|store| {
        let mut message = store.message(message_id)?.ok_or("card vanished")?;
        let mut detail = message.detail.clone().unwrap_or_else(|| json!({}));
        if let Some(answers) = answers {
            detail["card"]["answers"] = answers;
        }
        detail["card"]["answered"] = json!(behavior);
        detail["card"]["dismissed"] = json!(dismissed);
        store.update_detail(message_id, &detail)?;
        message.detail = Some(detail);
        Ok(wire::message(&message, store.previous_message_id(thread, message_id)?))
    });
    if let Some(wire) = wire {
        app.hub.send(json!({ "kind": "message.patch", "threadId": thread, "message": wire }));
    }
    super::inbox::changed(app);
}

fn save_step(app: &Arc<App>, thread: &str, step: &Step) {
    let body = match step {
        Step::Tool { name, detail, .. } => format!("{name} {detail}").trim().to_string(),
        Step::Approval { tool, detail, allowed, .. } => {
            format!("{} {tool} {detail}", if *allowed { "allowed" } else { "refused" }).trim().to_string()
        }
        Step::Error { message } => message.clone(),
    };
    let detail = serde_json::to_value(step).ok();
    save_and_send(app, thread, Role::Step, &body, detail.as_ref());
}

/// Bots' names by id (lightweight query without loading full instructions).
fn names(app: &App) -> std::collections::HashMap<String, String> {
    app.with_store(|store| store.bot_names()).unwrap_or_default()
}

/// A conversation as an AI's history: the person's words (and other bots', named, in a
/// channel) on one side, this bot's own replies on the other.
fn lines(app: &App, thread: &str, messages: Vec<crate::store::Message>, bot: &Bot) -> Vec<(bool, String)> {
    numbered_lines(app, thread, messages, bot).into_iter().map(|(_, line)| line).collect()
}

/// `lines`, each with the stored message it came from (none for a summary).
fn numbered_lines(app: &App, thread: &str, messages: Vec<crate::store::Message>, bot: &Bot) -> Vec<(Option<i64>, (bool, String))> {
    let names = names(app);
    let owner = owner_of(app, thread, bot);
    // After Catbot compacted the chat (stage 34.5), its summary stands in for what came before.
    let (summary, messages) = super::context::since_summary(app, thread, messages);
    let summary = summary.map(|s| (None, (true, super::context::summary_line(&s))));
    summary
        .into_iter()
        .chain(messages.into_iter().filter_map(|m| {
            let speaker = m.detail.as_ref().and_then(|d| d["botId"].as_str()).map(str::to_string).unwrap_or_else(|| owner.clone());
            let line = match m.role {
                Role::Person => Some((true, super::attachments::person_text(&m))),
                Role::Bot if m.body.trim().is_empty() => None,
                Role::Bot if speaker != bot.id => Some((true, format!("[{}]: {}", names.get(&speaker).map(String::as_str).unwrap_or("Another bot"), m.body))),
                Role::Bot => Some((false, m.body)),
                _ => None,
            };
            line.map(|line| (Some(m.id), line))
        }))
        .collect()
}

/// The most steps a reply's note names.
const MOST_STEPS_NAMED: usize = 12;

/// For a chat API, which keeps nothing between messages: each of this bot's replies carries a
/// note of the tools it used on the way (what it read, searched, wrote), so a later message
/// knows where it looked without being given everything again (stage 37.9).
fn with_steps(messages: Vec<crate::store::Message>, owner: &str, bot_id: &str) -> Vec<crate::store::Message> {
    let mut used: Vec<String> = Vec::new();
    let mut out = Vec::with_capacity(messages.len());
    for mut m in messages {
        match m.role {
            Role::Step => {
                let tool = m.detail.as_ref().filter(|d| d["kind"] == "tool").map(|_| m.body.trim().to_string()).filter(|b| !b.is_empty());
                if let Some(tool) = tool
                    && !used.contains(&tool)
                {
                    used.push(tool);
                }
            }
            Role::Person => used.clear(),
            Role::Bot => {
                let speaker = m.detail.as_ref().and_then(|d| d["botId"].as_str()).unwrap_or(owner);
                if speaker == bot_id && !used.is_empty() && !m.body.trim().is_empty() {
                    let named: Vec<&str> = used.iter().take(MOST_STEPS_NAMED).map(String::as_str).collect();
                    let more = used.len().saturating_sub(MOST_STEPS_NAMED);
                    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                    m.body = format!(
                        "{}\n\n(Catbot's note, not part of the reply: on the way to it you used {}{more}. What they gave \
                         isn't kept here, so read again whatever you need.)",
                        m.body.trim_end(),
                        named.join("; ")
                    );
                }
                used.clear();
            }
            _ => {}
        }
        out.push(m);
    }
    out
}

/// Where the last word may be another bot's (a channel, or a hand-off): a cue that it's this
/// bot's turn.
fn with_cue(mut history: Vec<(bool, String)>, app: &App, thread: &str, bot: &Bot) -> Vec<(bool, String)> {
    let channel = app.with_store(|store| store.conversation(thread)).flatten().and_then(|c| c.channel_id).is_some();
    let another_bot = history.last().is_some_and(|(person, text)| *person && text.starts_with('['));
    if another_bot || (channel && history.last().is_none_or(|(person, _)| !person)) {
        let place = if channel { "in the channel" } else { "in this chat" };
        history.push((true, format!("(It's your turn to answer {place}, as {}.)", bot.name)));
    }
    history
}

/// Whose a reply with no name on it is: the chat's own bot (a channel's: none in particular).
fn owner_of(app: &App, thread: &str, bot: &Bot) -> String {
    match app.with_store(|store| store.conversation(thread)).flatten() {
        Some(c) if c.channel_id.is_none() => c.bot_id,
        _ => bot.id.clone(),
    }
}

/// The chat before message `before`, for a session that starts without it: the last 30 of the
/// person's messages and the bot's replies, or nothing for a new chat.
fn so_far(app: &App, thread: &str, before: i64, bot: &Bot) -> String {
    let page = app.with_store(|store| store.page(thread, Some(before), 30).map(|(page, _)| page)).unwrap_or_default();
    let (summary, page) = super::context::since_summary(app, thread, page);
    let names = names(app);
    let owner = owner_of(app, thread, bot);
    let earlier: Vec<(String, String)> = page
        .into_iter()
        .filter_map(|m| {
            let speaker = m.detail.as_ref().and_then(|d| d["botId"].as_str()).map(str::to_string).unwrap_or_else(|| owner.clone());
            match m.role {
                Role::Person => Some(("Person".to_string(), super::attachments::person_text(&m))),
                Role::Bot if !m.body.trim().is_empty() => {
                    let who = if speaker == bot.id { "You".to_string() } else { names.get(&speaker).cloned().unwrap_or_else(|| "Another bot".into()) };
                    Some((who, m.body))
                }
                _ => None,
            }
        })
        .collect();
    if earlier.is_empty() && summary.is_none() {
        return String::new();
    }
    let mut said = String::from("<conversation_so_far>\n");
    if let Some(summary) = summary {
        said.push_str(&format!("{}\n\n", super::context::summary_line(&summary)));
    }
    for (who, text) in earlier {
        let short: String = text.chars().take(4000).collect();
        said.push_str(&format!("{who}: {short}\n\n"));
    }
    said.push_str("</conversation_so_far>\n\n");
    said
}

fn save_message(app: &App, thread: &str, role: Role, body: &str, detail: Option<&Value>) -> Option<(i64, Value)> {
    app.with_store(|store| {
        let id = store.add_message(thread, role, body, detail)?;
        let parent = store.previous_message_id(thread, id)?;
        let message = store.message(id)?.ok_or("message vanished")?;
        Ok((id, wire::message(&message, parent)))
    })
}

/// Saves a message and sends it to every open interface.
pub fn save_and_send(app: &App, thread: &str, role: Role, body: &str, detail: Option<&Value>) -> Option<Value> {
    let (_, wire) = save_message(app, thread, role, body, detail)?;
    app.hub.send(json!({ "kind": "message", "threadId": thread, "message": wire }));
    // The person wrote (not a trigger, not Catbot): what the chat sent them is answered.
    if role == Role::Person && detail.is_none_or(|d| d["fromCatbot"].is_null()) {
        super::inbox::person_spoke(app, thread);
    }
    // A card now asks the person something: it's in the Inbox.
    if detail.is_some_and(|d| d["state"] == "asking" || d["state"] == "choosing") {
        super::inbox::changed(app);
    }
    Some(wire)
}

#[cfg(test)]
mod tests {
    use super::{Outcome, Result_, Step, doing_of, fails_on_resume, silent_failure, with_steps};
    use crate::store::{Message, Role};
    use serde_json::json;

    #[test]
    fn a_chat_apis_replies_name_the_tools_used_on_the_way() {
        let m = |role, body: &str, detail| Message { id: 0, role, body: body.into(), detail, at: String::new() };
        let tool = |body: &str| m(Role::Step, body, Some(json!({ "kind": "tool", "name": body.split(' ').next(), "detail": "" })));
        let messages = vec![
            m(Role::Person, "where are the beans?", None),
            tool("Read /v/Projects/Garden.md"),
            tool("Search beans"),
            tool("Read /v/Projects/Garden.md"),
            m(Role::Step, "refused Bash rm", Some(json!({ "kind": "approval" }))),
            m(Role::Bot, "North bed.", Some(json!({ "botId": "b1" }))),
            m(Role::Person, "thanks", None),
            tool("Read /v/x.md"),
            m(Role::Bot, "Another bot's word.", Some(json!({ "botId": "b2" }))),
            m(Role::Bot, "You're welcome.", Some(json!({ "botId": "b1" }))),
        ];
        let out = with_steps(messages, "b1", "b1");
        assert_eq!(
            out[5].body,
            "North bed.\n\n(Catbot's note, not part of the reply: on the way to it you used Read /v/Projects/Garden.md; Search beans. \
             What they gave isn't kept here, so read again whatever you need.)"
        );
        assert_eq!(out[8].body, "Another bot's word.", "another bot's steps aren't this bot's");
        assert_eq!(out[9].body, "You're welcome.", "steps go with the reply they came before");
        assert_eq!(out.len(), 10);
    }

    fn ended(ok: bool, said: Option<&str>) -> Result_ {
        Result_ { outcome: Some(Outcome { ok, result: said.map(str::to_string), ..Outcome::default() }), ..Result_::default() }
    }

    #[test]
    fn a_conversation_turned_down_at_once_goes_on_afresh() {
        assert!(fails_on_resume(&ended(false, Some("Prompt is too long"))));
        assert!(fails_on_resume(&ended(false, None)));
        assert!(fails_on_resume(&Result_ { steps: vec![Step::Error { message: "invalid request".into() }], errors: vec!["invalid request".into()], ..Result_::default() }));
        // Not for a limit, an outage or a sign-in, nor once it has done something, nor when stopped.
        assert!(!fails_on_resume(&ended(false, Some("You've hit your usage limit"))));
        assert!(!fails_on_resume(&ended(false, Some("API Error: 529 Overloaded"))));
        assert!(!fails_on_resume(&ended(false, Some("Invalid API key · Please run /login"))));
        assert!(!fails_on_resume(&Result_ { reply: "Hi".into(), ..ended(false, Some("x")) }));
        assert!(!fails_on_resume(&Result_ { stopped: true, ..ended(false, Some("x")) }));
        assert!(!fails_on_resume(&ended(true, Some(""))));
    }

    #[test]
    fn a_turn_that_failed_silently_says_why() {
        assert_eq!(silent_failure("Ivy", &ended(false, Some("API Error: 500 overloaded"))).as_deref(), Some("Ivy couldn't answer: API Error: 500 overloaded"));
        assert!(silent_failure("Ivy", &ended(false, Some("Prompt is too long"))).unwrap().contains("/compact"));
        assert_eq!(silent_failure("Ivy", &ended(false, None)).as_deref(), Some("Ivy couldn't answer: its AI stopped without saying why."));
        assert_eq!(silent_failure("Ivy", &Result_::default()).as_deref(), Some("Ivy couldn't answer: its AI stopped without saying why."));
        // Answered, shown already, stopped by the person, or fine with nothing to say: nothing more.
        assert_eq!(silent_failure("Ivy", &Result_ { reply: "Hi".into(), ..ended(false, Some("x")) }), None);
        assert_eq!(silent_failure("Ivy", &Result_ { steps: vec![Step::Error { message: "boom".into() }], ..ended(false, Some("x")) }), None);
        assert_eq!(silent_failure("Ivy", &Result_ { stopped: true, ..ended(false, Some("x")) }), None);
        assert_eq!(silent_failure("Ivy", &ended(true, Some(""))), None);
    }

    #[test]
    fn a_tool_says_what_the_bot_is_at() {
        assert_eq!(doing_of("Bash"), Some("coding"));
        assert_eq!(doing_of("Edit"), Some("coding"));
        assert_eq!(doing_of("mcp__blender__run_script"), Some("designing"));
        assert_eq!(doing_of("WebSearch"), Some("researching"));
        assert_eq!(doing_of("Read"), Some("researching"));
        assert_eq!(doing_of("ls"), Some("researching"));
        assert_eq!(doing_of("mcp__catbot__send_mail"), None);
    }
}
