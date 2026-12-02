//! A chat's context (stage 34.5, after MausBot 0.1.187): how much of the bot's working memory
//! the chat fills, and compacting it, from `/context` and `/compact` in the message box.
//!
//! Moo's choices (2026-12-02): `/context` opens a card over the message box. `/compact` uses
//! Claude's and Codex's own compaction of their sessions; for every other AI (chat APIs, Grok,
//! Pi, local models, and any chat with several bots) Catbot writes a summary of the chat with
//! its small model, the one that names chats, and from then on that summary stands in for what
//! came before it whenever a bot is given the chat.
//!
//! What's kept, in Catbot's settings: `context:<chat>`, the AI's last reading
//! (`{ tokens, window, at, engine, model }`), and `compacted:<chat>`, the last compaction
//! (`{ how, at, through, summary }`, `through` the last message it covers).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Answer, App};
use crate::claude::{self, Event, Session};
use crate::engines;
use crate::store::{Bot, Conversation, Message, Role};

/// The chats being compacted now.
static COMPACTING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn compacting(thread: &str) -> bool {
    COMPACTING.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|all| all.contains(thread))
}

fn set_compacting(thread: &str, on: bool) {
    let mut all = COMPACTING.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(HashSet::new);
    if on {
        all.insert(thread.to_string());
    } else {
        all.remove(thread);
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The last compaction of a chat.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Compaction {
    /// "claude", "codex" or "catbot".
    pub how: String,
    pub at: i64,
    /// The last message it covers.
    pub through: i64,
    /// Catbot's summary, when Catbot wrote one (the AI keeps its own otherwise).
    #[serde(default)]
    pub summary: Option<String>,
}

pub fn compaction(app: &App, thread: &str) -> Option<Compaction> {
    app.with_store(|store| store.setting(&format!("compacted:{thread}"))).flatten().and_then(|v| serde_json::from_value(v).ok())
}

/// Keeps what a turn's AI said about the chat's context (after the turn).
pub fn note(app: &App, thread: &str, bot: &Bot, model: &str, tokens: Option<u64>, window: Option<u64>) {
    let Some(tokens) = tokens.filter(|t| *t > 0) else { return };
    let reading = json!({ "tokens": tokens, "window": window, "at": now_ms(), "engine": bot.engine, "model": model });
    app.with_store(|store| store.set_setting(&format!("context:{thread}"), &reading));
}

/// `messages` as a bot is given them: after a summary Catbot wrote, the summary and only what
/// came after it.
pub fn since_summary(app: &App, thread: &str, messages: Vec<Message>) -> (Option<String>, Vec<Message>) {
    match compaction(app, thread) {
        Some(Compaction { summary: Some(summary), through, .. }) => (Some(summary), messages.into_iter().filter(|m| m.id > through).collect()),
        _ => (None, messages),
    }
}

/// How the summary is put to a bot, at the start of what it's given.
pub fn summary_line(summary: &str) -> String {
    format!("[Summary of this chat up to here, written when it was compacted; the messages after it follow in full.]\n{}", summary.trim())
}

/// How much a model holds, where the AI didn't say: Claude's 200k (or its 1M models).
pub fn window_guess(engine: &str, model: &str) -> Option<u64> {
    let model = model.to_ascii_lowercase();
    if model.contains("[1m]") || model.ends_with("-1m") {
        return Some(1_000_000);
    }
    (engine == engines::CLAUDE).then_some(200_000)
}

/// How a chat is compacted: by Claude, by Codex, or by Catbot's summary.
fn how(conversation: &Conversation, bot: Option<&Bot>) -> &'static str {
    let session = conversation.session_id.as_deref().is_some_and(|s| !s.is_empty());
    match bot {
        Some(bot) if conversation.channel_id.is_none() && session && bot.engine == engines::CLAUDE => "claude",
        Some(bot) if conversation.channel_id.is_none() && session && bot.engine == engines::CODEX => "codex",
        _ => "catbot",
    }
}

/// The chat as the small model reads it, oldest first: who said what.
fn transcript(app: &App, conversation: &Conversation, messages: &[Message]) -> String {
    let names = app.with_store(|store| store.bot_names()).unwrap_or_default();
    let mut lines = Vec::new();
    for m in messages {
        let who = match m.role {
            Role::Person => "Person".to_string(),
            Role::Bot if !m.body.trim().is_empty() => {
                let id = m.detail.as_ref().and_then(|d| d["botId"].as_str()).map(str::to_string).unwrap_or_else(|| conversation.bot_id.clone());
                names.get(&id).cloned().unwrap_or_else(|| "Bot".into())
            }
            _ => continue,
        };
        let text = if m.role == Role::Person { super::attachments::person_text(m) } else { m.body.clone() };
        let text: String = text.chars().take(6_000).collect();
        lines.push(format!("{who}: {}", text.trim()));
    }
    // The newest 80,000 characters at most: the earlier part is in the last summary, if any.
    let mut kept = Vec::new();
    let mut size = 0;
    for line in lines.into_iter().rev() {
        size += line.len() + 2;
        if size > 80_000 && !kept.is_empty() {
            kept.push("(earlier messages left out)".to_string());
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    kept.join("\n\n")
}

/// `GET /api/threads/:id/context` and `POST /api/threads/:id/compact`.
pub async fn route(app: &Arc<App>, thread: &str, action: &str) -> Answer {
    let conversation = app.with_store(|store| store.conversation(thread)).flatten().ok_or((StatusCode::NOT_FOUND, "no such chat".to_string()))?;
    let bot = app.with_store(|store| store.bot_by_id(&conversation.bot_id)).flatten();
    match action {
        "context" => Ok((StatusCode::OK, reading(app, &conversation, bot.as_ref()))),
        _ => compact(app, conversation, bot).map(|started| (StatusCode::ACCEPTED, started)),
    }
}

/// How full the chat's context is: the AI's own reading from its last turn when there's one
/// newer than the last compaction, else Catbot's guess from the chat's length.
fn reading(app: &App, conversation: &Conversation, bot: Option<&Bot>) -> Value {
    let thread = &conversation.id;
    let last = compaction(app, thread);
    let saved = app.with_store(|store| store.setting(&format!("context:{thread}"))).flatten();
    let fresh = saved.filter(|r| {
        let newer = last.as_ref().is_none_or(|c| r["at"].as_i64().unwrap_or(0) > c.at);
        let same_ai = bot.is_none_or(|b| r["engine"].as_str() == Some(b.engine.as_str()));
        newer && same_ai
    });
    let engine = bot.map(|b| b.engine.clone()).unwrap_or_default();
    let model = bot.and_then(|b| b.model.clone()).unwrap_or_default();
    let (tokens, window, estimated, at) = match &fresh {
        Some(r) => (
            r["tokens"].as_u64().unwrap_or(0),
            r["window"].as_u64().or_else(|| window_guess(&engine, r["model"].as_str().unwrap_or(&model))),
            false,
            r["at"].as_i64(),
        ),
        None => {
            // About four characters a token: what the bot would be given now, and its instructions.
            let messages = app.with_store(|store| store.messages(thread, 60)).unwrap_or_default();
            let (summary, messages) = since_summary(app, thread, messages);
            let chars = summary.map_or(0, |s| s.len())
                + messages.iter().map(|m| m.body.len()).sum::<usize>()
                + bot.map_or(0, |b| b.instructions.len());
            ((chars / 4) as u64, window_guess(&engine, &model), true, None)
        }
    };
    let how = how(conversation, bot);
    // Claude's or Codex's own compaction since its last reading: the size of its summary isn't
    // Catbot's to know, so no guess until its next turn says.
    let pending = fresh.is_none() && last.as_ref().is_some_and(|c| c.how != "catbot");
    let tokens = (!pending).then_some(tokens);
    json!({
        "pending": pending,
        "tokens": tokens,
        "window": window,
        "estimated": estimated,
        "at": at,
        "how": how,
        "botName": bot.map(|b| b.name.clone()),
        "busy": app.turns.busy(thread),
        "compacting": compacting(thread),
        "compacted": last.map(|c| json!({ "at": c.at, "how": c.how })),
    })
}

/// Starts compacting a chat, in the background; the card asks after it until it's done.
fn compact(app: &Arc<App>, conversation: Conversation, bot: Option<Bot>) -> Result<Value, (StatusCode, String)> {
    let thread = conversation.id.clone();
    let name = bot.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "The bot".into());
    if compacting(&thread) {
        return Err((StatusCode::CONFLICT, "it's being compacted already".into()));
    }
    // What the person and the bots said, not Catbot's notes (its "Compacted" among them).
    let messages = app.with_store(|store| store.messages(&thread, 60)).unwrap_or_default();
    let Some(newest) = messages.iter().rev().find(|m| matches!(m.role, Role::Person | Role::Bot)).map(|m| m.id) else {
        return Err((StatusCode::BAD_REQUEST, "there's nothing in this chat to compact yet".into()));
    };
    if compaction(app, &thread).is_some_and(|c| c.through >= newest) {
        return Err((StatusCode::BAD_REQUEST, "nothing new since it was last compacted".into()));
    }
    let held = super::turns::hold(app, &thread, &conversation.bot_id).map_err(|_| (StatusCode::CONFLICT, format!("{name} is working: compact once it's done.")))?;
    set_compacting(&thread, true);
    let how = how(&conversation, bot.as_ref());
    let app = app.clone();
    tokio::spawn(async move {
        let done = run(&app, &conversation, bot.as_ref(), how, newest).await;
        let said = match &done {
            Ok(Compaction { how, .. }) if how == "claude" => format!("Compacted: Claude summarized this chat for {name}, who carries on from that."),
            Ok(Compaction { how, .. }) if how == "codex" => format!("Compacted: Codex summarized this chat for {name}, who carries on from that."),
            Ok(_) => format!("Compacted: {name} carries on from a summary of this chat so far, written by Catbot."),
            Err(why) => format!("Couldn't compact this chat: {why}"),
        };
        if let Ok(record) = &done {
            app.with_store(|store| store.set_setting(&format!("compacted:{}", conversation.id), &json!(record)));
        }
        super::turns::save_and_send(&app, &conversation.id, Role::Note, &said, Some(&json!({ "compaction": done.is_ok() })));
        set_compacting(&conversation.id, false);
        drop(held);
        app.hub.send(json!({ "kind": "context", "threadId": conversation.id }));
        // What the person sent while it compacted.
        super::release_held(&app, &conversation.id);
    });
    Ok(json!({ "compacting": true, "how": how }))
}

async fn run(app: &Arc<App>, conversation: &Conversation, bot: Option<&Bot>, how: &str, through: i64) -> Result<Compaction, String> {
    let session = conversation.session_id.clone().unwrap_or_default();
    let record = |how: &str, summary: Option<String>| Compaction { how: how.into(), at: now_ms(), through, summary };
    match (how, bot) {
        ("claude", Some(bot)) => claude_compact(app, bot, &session).await.map(|()| record("claude", None)),
        ("codex", Some(bot)) => match codex_compact(app, bot, &session).await {
            Ok(()) => Ok(record("codex", None)),
            // Codex couldn't (its thread is gone, say): Catbot's summary, and a fresh thread.
            Err(_) => catbot_compact(app, conversation).await.map(|s| record("catbot", Some(s))),
        },
        _ => catbot_compact(app, conversation).await.map(|s| record("catbot", Some(s))),
    }
}

/// Claude Code's own `/compact` on the chat's session.
async fn claude_compact(app: &Arc<App>, bot: &Bot, session: &str) -> Result<(), String> {
    let codex = crate::chat::codex_dir(bot, &app.codex);
    let turn = crate::chat::bot_turn(bot, "/compact".into(), Session::Resume(session.to_string()), app.cli.clone(), app.helper.clone(), codex, app.memory.clone());
    let mut running = claude::start(&turn).await.map_err(|e| e.to_string())?;
    let ended = async {
        let mut said = None;
        while let Some(event) = running.events.recv().await {
            match event {
                Event::Error { message } => said = Some(message),
                Event::Finished(outcome) if outcome.ok => return Ok(()),
                Event::Finished(outcome) => return Err(said.or(outcome.result).unwrap_or_else(|| "Claude didn't compact it".into())),
                _ => {}
            }
        }
        Err(said.unwrap_or_else(|| "Claude stopped before it finished".into()))
    };
    tokio::time::timeout(std::time::Duration::from_secs(300), ended).await.map_err(|_| "Claude took more than five minutes".to_string())?
}

/// Codex's own compaction of the chat's thread.
async fn codex_compact(app: &Arc<App>, bot: &Bot, session: &str) -> Result<(), String> {
    let engine = engines::find(engines::CODEX).ok_or("no Codex")?;
    let program = engines::agent_program(engine).ok_or("Codex isn't installed")?;
    let home = app.with_store(|store| Ok(crate::codex::bots_home(store.home()))).ok_or("no Catbot home")?;
    crate::codex::compact(&program, &home, &bot.folder, session).await
}

/// Catbot's summary of the chat since the last one, by its small model; the bot's AI starts a
/// fresh session from it next turn.
async fn catbot_compact(app: &Arc<App>, conversation: &Conversation) -> Result<String, String> {
    let model = app.title_model.clone().ok_or("Catbot's small model is turned off (CATBOT_TITLE_MODEL), so it can't write a summary")?;
    let earlier = compaction(app, &conversation.id).and_then(|c| c.summary.map(|s| (s, c.through)));
    let messages = match &earlier {
        Some((_, through)) => app.with_store(|store| store.messages_after(&conversation.id, *through)).unwrap_or_default(),
        None => app.with_store(|store| store.messages(&conversation.id, 500)).unwrap_or_default(),
    };
    let said = transcript(app, conversation, &messages);
    if said.trim().is_empty() {
        return Err("there's nothing new to summarize".into());
    }
    let cwd = app.with_store(|store| Ok(store.home().join("titles"))).ok_or("no Catbot home")?;
    let summary = crate::titles::summarize(app.cli.clone(), cwd, model, earlier.as_ref().map(|(s, _)| s.as_str()), &said)
        .await
        .ok_or("Catbot's small model didn't write a summary")?;
    app.with_store(|store| store.clear_session(&conversation.id));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_s_windows_are_guessed_and_others_are_not() {
        assert_eq!(window_guess(engines::CLAUDE, "opus"), Some(200_000));
        assert_eq!(window_guess(engines::CLAUDE, "claude-opus-5-5[1m]"), Some(1_000_000));
        assert_eq!(window_guess("openai", "gpt-test"), None);
        assert!(summary_line("  Notes.  ").ends_with("follow in full.]\nNotes."));
    }
}
