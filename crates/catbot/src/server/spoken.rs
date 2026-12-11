//! Where a reply read aloud was cut off (voice stage V4b).
//!
//! When the person talks over a bot in voice chat, or presses Stop speaking, the app tells Catbot
//! how far into the reply they heard: `POST /api/threads/:thread/messages/:id/spoken` with
//! `{ "to": <byte offset into the reply> }` (`null` once it's all been heard). It's kept in the
//! message's detail as `spokenTo`, so the chat can show the rest dimmer with a "cut off here" mark,
//! and it survives closing voice chat. The bot is told once, with the person's next message, as
//! with reactions: `spokenUntold` until then.

use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{Answer, App, bad, fail, wire};
use crate::store::Role;

pub fn mark(app: &Arc<App>, thread: &str, message: &str, body: &Value) -> Answer {
    let id = wire::parse_message_id(message).ok_or_else(|| bad("which message?"))?;
    let to = match &body["to"] {
        Value::Null => None,
        n => Some(n.as_u64().ok_or_else(|| bad("`to` is a place in the reply, or null"))? as usize),
    };
    let changed = app
        .try_store(|store| {
            let Some(message) = store.message_in(thread, id)? else { return Ok(None) };
            if message.role != Role::Bot {
                return Err("only a bot's reply is read aloud".into());
            }
            if let Some(to) = to
                && (to > message.body.len() || !message.body.is_char_boundary(to))
            {
                return Err("that isn't a place in the reply".into());
            }
            let mut detail = message.detail.clone().filter(Value::is_object).unwrap_or_else(|| json!({}));
            let fields = detail.as_object_mut().ok_or("detail isn't an object")?;
            // Heard to its end: no mark.
            match to.filter(|to| *to < message.body.len()) {
                Some(to) => {
                    fields.insert("spokenTo".into(), json!(to));
                    fields.insert("spokenUntold".into(), json!(true));
                }
                None => {
                    fields.remove("spokenTo");
                    fields.remove("spokenUntold");
                }
            }
            store.update_detail(id, &detail)?;
            let parent = store.previous_message_id(thread, id)?;
            let message = store.message(id)?.ok_or("message vanished")?;
            Ok(Some(wire::message(&message, parent)))
        })
        .map_err(|err| {
            let said = err.to_string();
            if said.contains("only a bot") || said.contains("isn't a place") { bad(err) } else { fail(err) }
        })?;
    let wire = changed.ok_or((StatusCode::NOT_FOUND, "no such message in this chat".to_string()))?;
    app.hub.send(json!({ "kind": "message.patch", "threadId": thread, "message": wire }));
    Ok((StatusCode::OK, json!({ "ok": true, "message": wire })))
}

/// What the bot is told about replies cut off since its last turn, and marks them told.
pub fn untold_note(app: &App, thread: &str) -> String {
    let lines = app
        .with_store(|store| {
            let mut lines = Vec::new();
            for message in store.messages(thread, 500)? {
                let Some(detail) = message.detail.as_ref() else { continue };
                if detail["spokenUntold"] != true {
                    continue;
                }
                let Some(to) = detail["spokenTo"].as_u64().map(|to| to as usize).filter(|to| message.body.is_char_boundary(*to)) else { continue };
                lines.push(cut_line(&message.body, to));
                let mut detail = detail.clone();
                detail["spokenUntold"] = json!(false);
                store.update_detail(message.id, &detail)?;
            }
            Ok(lines)
        })
        .unwrap_or_default();
    if lines.is_empty() {
        return String::new();
    }
    format!("\n\n[Read aloud, {}.]", lines.join("; "))
}

/// "your reply “The build…” was cut off after “…and the tests pass.”; they didn't hear the rest".
fn cut_line(body: &str, to: usize) -> String {
    let (heard, _) = body.split_at(to);
    let start: String = body.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
    if heard.trim().is_empty() {
        return format!("your reply “{start}…” was cut off at its start; the person didn't hear it");
    }
    let words: Vec<&str> = heard.split_whitespace().collect();
    let last = words[words.len().saturating_sub(8)..].join(" ");
    format!("your reply “{start}…” was cut off after “…{last}”; the person didn't hear the rest")
}

#[cfg(test)]
mod tests {
    use super::cut_line;

    #[test]
    fn the_bot_hears_where_it_was_cut_off() {
        let body = "The build passed. The tests are next, and then the release notes.";
        let to = body.find("The tests").unwrap();
        assert_eq!(cut_line(body, to), "your reply “The build passed. The tests are…” was cut off after “…The build passed.”; the person didn't hear the rest");
        assert_eq!(cut_line(body, 0), "your reply “The build passed. The tests are…” was cut off at its start; the person didn't hear it");
    }
}
