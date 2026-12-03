//! The audit log (stage 36.5): a permanent record of what the bots did and what was decided
//! about it, as Catbot saw it. Moo's choice (2026-12-03): kept forever.
//!
//! What's written: every tool call a turn reports (and the ones that failed); every approval a
//! bot asked for, granted by a rule, or answered by the person (and from which device); each of
//! Catbot's own tools, written before it runs; a computer handed over and back; a computer's
//! internet changed. Each line carries what started its turn (`runs::started_by`).
//!
//! What it can't be: Claude Code, Codex and the other agent programs run most of their own tools
//! inside themselves, so Catbot writes those as the programs report them, not before. Its own
//! tools and every approval do pass through Catbot first.
//!
//! - `GET /api/audit?botId=&kind=&before=&limit=` the newest lines first (at most 500 a page).

use std::collections::HashMap;

use hyper::StatusCode;
use serde_json::{Value, json};

use super::{Answer, App, fail};
use crate::store::AuditLine;

/// Writes a line, for the turn running in `thread` (its starter, if it has one).
pub fn note(app: &App, bot_id: &str, thread: &str, kind: &str, what: &str, detail: Value) {
    let by = app.turn_by.lock().unwrap_or_else(|e| e.into_inner()).get(thread).cloned().unwrap_or(Value::Null);
    note_by(app, bot_id, thread, kind, what, detail, by);
}

/// Writes a line with who did it said outright (the person answering, for one).
pub fn note_by(app: &App, bot_id: &str, thread: &str, kind: &str, what: &str, detail: Value, by: Value) {
    let what: String = what.chars().take(500).collect();
    let line = AuditLine { at: chrono::Local::now().to_rfc3339(), bot_id: bot_id.into(), thread: thread.into(), kind: kind.into(), what, detail, started_by: by, ..AuditLine::default() };
    if app.with_store(|store| store.add_audit(&line)).is_some() {
        app.hub.send(json!({ "kind": "audit" }));
    }
}

fn shown(line: &AuditLine, names: &HashMap<String, String>) -> Value {
    json!({
        "id": line.id,
        "at": line.at,
        "botId": line.bot_id,
        "bot": names.get(&line.bot_id),
        "threadId": line.thread,
        "kind": line.kind,
        "what": line.what,
        "detail": line.detail,
        "startedBy": line.started_by,
    })
}

/// `GET /api/audit`.
pub fn route(app: &App, query: &HashMap<String, String>) -> Answer {
    let limit = query.get("limit").and_then(|n| n.parse().ok()).unwrap_or(100usize).clamp(1, 500);
    let before = query.get("before").and_then(|n| n.parse().ok());
    let bot = query.get("botId").map(String::as_str).filter(|b| !b.is_empty());
    let kind = query.get("kind").map(String::as_str).filter(|k| !k.is_empty());
    let lines = app.try_store(|store| store.audit(bot, kind, before, limit)).map_err(fail)?;
    let names: HashMap<String, String> = app.with_store(|store| store.bots()).unwrap_or_default().into_iter().map(|b| (b.id, b.name)).collect();
    let more = lines.len() == limit;
    Ok((StatusCode::OK, json!({ "lines": lines.iter().map(|l| shown(l, &names)).collect::<Vec<_>>(), "more": more })))
}
