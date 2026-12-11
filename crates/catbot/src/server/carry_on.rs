//! Continue (stage 36.21, Moo's ask on 2026-12-07): a task a usage limit, an outage or a silent
//! failure cut short, or that a backup AI took over, gets a note in its chat with a Continue
//! button. Continue goes now, on any AI that can (the bot's own, or a backup), telling the bot to
//! pick up where it stopped.
//!
//! A bot can also carry on by itself (`carry-on:<bot id>` in the settings, off unless switched
//! on in its settings): a task its AI's usage limit stopped, with no backup to take it, goes
//! again when the limit lifts, if nothing has happened in the chat since. That waits in Catbot,
//! so a restart forgets it (the Continue button stays).

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::{Answer, App, bad, turns};
use crate::store::{Bot, Role};

/// What the bot is told when it continues.
const PICK_UP: &str = "Your last turn was cut short before it finished. If the task isn't done, carry on from where you stopped; if it is, say so in a line.";

fn key(bot_id: &str) -> String {
    format!("carry-on:{bot_id}")
}

/// Whether the bot carries on by itself when a usage limit lifts.
pub fn by_itself(app: &App, bot_id: &str) -> bool {
    app.with_store(|store| store.setting(&key(bot_id))).flatten().is_some_and(|v| v == true)
}

/// Keeps the switch (from a PATCH's `carryOn`).
pub fn set(app: &App, bot_id: &str, on: &Value) -> Result<(), String> {
    let on = on.as_bool().ok_or("carryOn is true or false")?;
    app.try_store(|store| store.set_setting(&key(bot_id), &json!(on))).map_err(|e| e.to_string())
}

/// How the turn ended, for the note.
pub enum Cut {
    /// Its AI's usage limit stopped it and no backup took it: lifts then, if known.
    Limit(Option<DateTime<Utc>>),
    /// It failed another way, and why, if it said (stage 36.30).
    Failed(Option<String>),
    /// A backup AI took the turn.
    Backup,
}

/// The note with Continue under a task that was cut short (only in a bot's own chats).
pub fn offer(app: &Arc<App>, thread: &str, bot: &Bot, cut: Cut) {
    let text = match &cut {
        Cut::Limit(_) => format!("{}'s task stopped at its AI's usage limit.", bot.name),
        Cut::Failed(None) => format!("{}'s task stopped before it finished.", bot.name),
        Cut::Failed(Some(why)) => format!("{}'s task stopped before it finished: {}", bot.name, super::team_chat::short(why)),
        Cut::Backup => format!("A fallback AI answered for {}. If its task isn't finished, it can carry on.", bot.name),
    };
    let carry = matches!(cut, Cut::Limit(_)) && by_itself(app, &bot.id);
    let lifts = if let Cut::Limit(lifts) = cut { lifts } else { None };
    let detail = json!({ "continue": { "state": "open", "auto": carry.then(|| lifts.map(|t| t.to_rfc3339())).flatten() } });
    let Some(note) = turns::save_and_send(app, thread, Role::Note, &text, Some(&detail)) else { return };
    let Some(id) = note["id"].as_str().and_then(super::wire::parse_message_id) else { return };
    if carry && let Some(lifts) = lifts {
        let (app, thread) = (app.clone(), thread.to_string());
        tokio::spawn(async move {
            // A minute past the lift, so the AI knows it too.
            let wait = (lifts - Utc::now() + chrono::Duration::minutes(1)).to_std().unwrap_or_default();
            tokio::time::sleep(wait).await;
            let since = app.with_store(|store| store.messages_after(&thread, id)).unwrap_or_default();
            if since.is_empty() && still_open(&app, id) {
                let _ = go(&app, &thread, id, "carry-on");
            }
        });
    }
}

fn still_open(app: &App, note: i64) -> bool {
    app.with_store(|store| store.message(note)).flatten().and_then(|m| m.detail).is_some_and(|d| d["continue"]["state"] == "open")
}

/// Continue now: the bot (or a backup, if its AI can't go) picks up where it stopped.
fn go(app: &Arc<App>, thread: &str, note: i64, from: &str) -> Result<(), String> {
    let conversation = app.with_store(|store| store.conversation(thread)).flatten().ok_or("that chat is gone")?;
    let bot = app.with_store(|store| store.bot_by_id(&conversation.bot_id)).flatten().ok_or("that bot is gone")?;
    if app.turns.busy(thread) || app.channel_busy(thread) {
        return Err(format!("{} is already working here", bot.name));
    }
    let runner = match super::backups::choose(app, &bot)? {
        Some((stand_in, why)) => {
            turns::save_and_send(app, thread, Role::Note, &why, None);
            stand_in
        }
        None => bot.clone(),
    };
    // The note's button is spent.
    let wire = app.with_store(|store| {
        let mut message = store.message(note)?.ok_or("note vanished")?;
        let mut detail = message.detail.clone().unwrap_or_else(|| json!({}));
        detail["continue"]["state"] = json!(if from == "carry-on" { "carried-on" } else { "continued" });
        store.update_detail(note, &detail)?;
        message.detail = Some(detail);
        Ok(super::wire::message(&message, store.previous_message_id(thread, note)?))
    });
    if let Some(wire) = wire {
        app.hub.send(json!({ "kind": "message.patch", "threadId": thread, "message": wire }));
    }
    let message = turns::save_and_send(app, thread, Role::Person, PICK_UP, Some(&json!({ "fromCatbot": from }))).ok_or("couldn't write to the chat")?;
    let request_id = message["id"].as_str().and_then(super::wire::parse_message_id).ok_or("couldn't write to the chat")?;
    super::runs::started_by(app, thread, json!({ "kind": "continue", "name": from }));
    turns::start(app.clone(), runner, conversation, request_id, PICK_UP.to_string()).map(|_| ()).map_err(str::to_string)
}

/// `POST /api/threads/{thread}/continue { messageId }`: Continue pressed.
pub fn route(app: &Arc<App>, thread: &str, body: &Value) -> Answer {
    let note = body["messageId"].as_str().and_then(super::wire::parse_message_id).ok_or_else(|| bad("which note?"))?;
    // The note, in this chat.
    let here = app.with_store(|store| store.messages_after(thread, note - 1)).unwrap_or_default();
    let detail = here.into_iter().next().filter(|m| m.id == note).and_then(|m| m.detail);
    if detail.is_none_or(|d| d["continue"].is_null()) {
        return Err((StatusCode::NOT_FOUND, "there's nothing to continue there".into()));
    }
    if !still_open(app, note) {
        return Err((StatusCode::CONFLICT, "it has already continued".into()));
    }
    go(app, thread, note, "continue").map_err(|why| (StatusCode::CONFLICT, why))?;
    Ok((StatusCode::ACCEPTED, json!({ "ok": true })))
}
