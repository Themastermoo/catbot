//! Files attached to messages.
//!
//! - `POST /api/bots/:id/attachments`: the file itself as the body, its name in `X-File-Name`
//!   (percent-encoded) and its type in `Content-Type`. It's saved in the bot's folder under
//!   `attachments/`, where the bot can open it, and the answer describes it (with its `id`).
//! - A message sent with `attachments: [id, …]` carries them; the bot is told where they are,
//!   and a bot on a chat API is shown its pictures directly.
//! - `GET /api/attachments/:id`: the file, for the chat (pictures shown, others downloaded).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{Answer, App, bad, fail};
use crate::store::{Attachment, Bot, Message};

/// The largest file taken.
pub const MOST_BYTES: usize = 25 * 1024 * 1024;

/// Kinds shown in the page as themselves; anything else is offered as a download.
const SHOWN: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp", "application/pdf", "text/plain"];

pub async fn upload(app: &Arc<App>, bot: &Bot, req: Request) -> Answer {
    let name = req
        .headers()
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(decode)
        .unwrap_or_else(|| "file".into());
    let mime = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|m| m.split(';').next().unwrap_or("").trim().to_lowercase())
        .filter(|m| !m.is_empty() && m.contains('/'))
        .unwrap_or_else(|| guess(&name).to_string());
    let bytes = axum::body::to_bytes(req.into_body(), MOST_BYTES)
        .await
        .map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, format!("files can be at most {} MB", MOST_BYTES / 1024 / 1024)))?;
    if bytes.is_empty() {
        return Err(bad("the file is empty"));
    }
    let name = clean(&name);
    let dir = bot.folder.join("attachments");
    tokio::fs::create_dir_all(&dir).await.map_err(fail)?;
    let path = free_path(&dir, &format!("{}-{name}", chrono::Local::now().format("%Y-%m-%d")));
    tokio::fs::write(&path, &bytes).await.map_err(fail)?;
    let attachment = match app.try_store(|store| store.add_attachment(&bot.id, &name, &path, &mime, bytes.len() as u64)) {
        Ok(attachment) => attachment,
        Err(err) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(fail(err));
        }
    };
    Ok((StatusCode::CREATED, json!({ "attachment": describe(&attachment) })))
}

/// `GET /api/attachments/:id`.
pub async fn serve(app: &Arc<App>, id: &str) -> Response {
    let Some(attachment) = app.with_store(|store| store.attachment(id)).flatten() else {
        return (StatusCode::NOT_FOUND, "no such file").into_response();
    };
    let Some(bot) = app.with_store(|store| store.bot_by_id(&attachment.bot_id)).flatten() else {
        return (StatusCode::NOT_FOUND, "no such file").into_response();
    };
    let Ok(meta) = tokio::fs::symlink_metadata(&attachment.path).await else {
        return (StatusCode::NOT_FOUND, "the file is gone from the bot's folder").into_response();
    };
    if !meta.is_file() {
        return (StatusCode::NOT_FOUND, "the file is gone from the bot's folder").into_response();
    }
    let inside = attachment
        .path
        .canonicalize()
        .ok()
        .zip(bot.folder.canonicalize().ok())
        .is_some_and(|(p, f)| p.starts_with(&f));
    if !inside {
        return (StatusCode::NOT_FOUND, "no such file").into_response();
    }
    let Ok(bytes) = tokio::fs::read(&attachment.path).await else {
        return (StatusCode::NOT_FOUND, "the file is gone from the bot's folder").into_response();
    };
    let shown = SHOWN.contains(&attachment.mime.as_str());
    let kind = if shown { attachment.mime.clone() } else { "application/octet-stream".into() };
    let safe_name: String = attachment.name.chars().filter(|c| !c.is_control()).map(|c| if c == '"' { '\'' } else { c }).collect();
    let disposition = format!("{}; filename=\"{safe_name}\"", if shown { "inline" } else { "attachment" });
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, kind),
            (header::CONTENT_DISPOSITION, disposition),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (header::CACHE_CONTROL, "private, max-age=86400".into()),
        ],
        bytes,
    )
        .into_response()
}

/// An attachment for the interface and for a message's detail.
pub fn describe(a: &Attachment) -> Value {
    json!({
        "id": a.id,
        "name": a.name,
        "mime": a.mime,
        "size": a.size,
        "url": format!("/api/attachments/{}", a.id),
        "file": a.path.file_name().map(|n| n.to_string_lossy().into_owned()),
    })
}

/// The attachments a message is sent with: each this bot's own.
pub fn for_message(app: &App, bot: &Bot, ids: &Value) -> Result<Vec<Attachment>, (StatusCode, String)> {
    let mut found = Vec::new();
    for id in ids.as_array().into_iter().flatten().filter_map(Value::as_str) {
        let attachment = app
            .try_store(|store| store.attachment(id))
            .map_err(fail)?
            .filter(|a| a.bot_id == bot.id)
            .ok_or_else(|| bad(format!("no attachment {id} for this bot")))?;
        found.push(attachment);
    }
    Ok(found)
}

/// What a bot is told about a message's attachments, after the message.
pub fn note(attachments: &[Value]) -> String {
    let files: Vec<String> = attachments
        .iter()
        .filter_map(|a| {
            let file = a["file"].as_str()?;
            let kind = if a["mime"].as_str().is_some_and(|m| m.starts_with("image/")) { "a picture" } else { "a file" };
            Some(format!("attachments/{file} ({kind})"))
        })
        .collect();
    if files.is_empty() {
        return String::new();
    }
    format!("\n\n[Attached, in your working folder: {}. Open them to see them.]", files.join(", "))
}

/// A person's message as the bot reads it: the words, and where its attachments are.
pub fn person_text(m: &Message) -> String {
    let attached = m.detail.as_ref().and_then(|d| d["attachments"].as_array().cloned()).unwrap_or_default();
    format!("{}{}{}", m.body, note(&attached), super::reactions::note_of(m)).trim().to_string()
}

/// The pictures attached to a message, read from the bot's folder: (type, bytes).
/// A message's pictures as files, for AIs that read them from disk (Codex).
pub fn picture_files(m: &Message, folder: &Path) -> Vec<std::path::PathBuf> {
    let attached = m.detail.as_ref().and_then(|d| d["attachments"].as_array().cloned()).unwrap_or_default();
    attached
        .iter()
        .filter(|a| a["mime"].as_str().is_some_and(|m| m.starts_with("image/")))
        .filter_map(|a| Some(folder.join("attachments").join(a["file"].as_str()?)))
        .filter(|p| p.is_file())
        .collect()
}

pub fn pictures(m: &Message, folder: &Path) -> Vec<(String, Vec<u8>)> {
    let attached = m.detail.as_ref().and_then(|d| d["attachments"].as_array().cloned()).unwrap_or_default();
    attached
        .iter()
        .filter(|a| a["mime"].as_str().is_some_and(|m| ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&m)))
        .filter_map(|a| {
            let file = a["file"].as_str()?;
            let bytes = std::fs::read(folder.join("attachments").join(file)).ok()?;
            Some((a["mime"].as_str()?.to_string(), bytes))
        })
        .collect()
}

/// A name safe to save: no folders, no characters file systems or links trip on.
pub(super) fn clean(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base.chars().map(|c| if "<>:\"|?*".contains(c) || c.is_control() { '-' } else { c }).collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim().to_string();
    let cleaned: String = cleaned.chars().take(120).collect();
    if cleaned.is_empty() { "file".into() } else { cleaned }
}

/// `dir/name`, or `name (2)` and so on if that's taken.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

fn guess(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" | "csv" | "log" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- pictures a reply points at (stage 36.7) -------------------------------------------------

/// The most pictures one reply brings into the chat, and the largest.
const MOST_PICTURES: usize = 8;
const LARGEST_PICTURE: u64 = 25 * 1024 * 1024;

/// The places a reply's Markdown pictures point at (`![words](place)`), in order, outside ones
/// (http, data) left out: the chat shows no outside pictures.
pub fn picture_places(reply: &str) -> Vec<String> {
    let mut places = Vec::new();
    let mut rest = reply;
    while let Some(start) = rest.find("![") {
        rest = &rest[start + 2..];
        let Some(close) = rest.find("](") else { break };
        if rest[..close].contains('\n') {
            continue;
        }
        let after = &rest[close + 2..];
        let (place, used) = if let Some(inner) = after.strip_prefix('<') {
            match inner.find('>') {
                Some(end) => (inner[..end].to_string(), end + 2),
                None => continue,
            }
        } else {
            match after.find(')') {
                Some(end) => {
                    let inside = &after[..end];
                    (inside.split_once(" \"").map(|(p, _)| p).unwrap_or(inside).trim().to_string(), end + 1)
                }
                None => continue,
            }
        };
        rest = &after[used.min(after.len())..];
        let lower = place.to_lowercase();
        if place.is_empty() || lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("data:") || places.contains(&place) {
            continue;
        }
        places.push(place);
    }
    places
}

/// A picture's type by its first bytes, so a name alone can't pass something else off.
fn picture_kind(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The pictures a bot's reply points at, as attachments to show with it (stage 36.7: a bot
/// writing `![Goblin A](attachments/goblin_A.png)` showed only its words). Inside the bot's
/// folder a picture is shown where it is; elsewhere in the person's home (outside hidden
/// folders) it's copied into the bot's `attachments/` first. Real pictures only, at most 25 MB,
/// eight to a reply.
pub fn reply_pictures(app: &App, bot: &Bot, reply: &str) -> Vec<Value> {
    let Ok(folder) = bot.folder.canonicalize() else { return Vec::new() };
    let home = crate::store::user_home().canonicalize().unwrap_or_else(|_| crate::store::user_home());
    let mut shown = Vec::new();
    for place in picture_places(reply).into_iter().take(MOST_PICTURES) {
        let place = place.strip_prefix("file://").unwrap_or(&place).replace("%20", " ");
        let path = if let Some(under_home) = place.strip_prefix("~/") {
            home.join(under_home)
        } else if Path::new(&place).is_absolute() {
            PathBuf::from(&place)
        } else {
            folder.join(&place)
        };
        let Ok(path) = path.canonicalize() else { continue };
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() == 0 || meta.len() > LARGEST_PICTURE {
            continue;
        }
        let inside = path.starts_with(&folder);
        let at_home = path.strip_prefix(&home).is_ok_and(|rel| !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')));
        if !inside && !at_home {
            continue;
        }
        let mut head = [0u8; 16];
        let read = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
        let Some(mime) = picture_kind(&head[..read]) else { continue };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "picture".into());
        let kept = if inside {
            path.clone()
        } else {
            let dir = folder.join("attachments");
            if std::fs::create_dir_all(&dir).is_err() {
                continue;
            }
            let copy = free_copy(&dir, &clean(&name));
            if std::fs::copy(&path, &copy).is_err() {
                continue;
            }
            copy
        };
        if let Some(attachment) = app.with_store(|store| store.add_attachment(&bot.id, &name, &kept, mime, meta.len())) {
            shown.push(describe(&attachment));
        }
    }
    shown
}

// ---- a bot attaching a file (stage 36.28) ----------------------------------------------------

/// The `attach_file` tool (stage 36.28, Moo 2026-12-09: "catbot can attach a file directly", after
/// Moxie had to send links to three PDFs).
pub fn tools() -> Vec<Value> {
    vec![json!({
        "name": "attach_file",
        "description": "Attach a file to this chat, so the person can open, preview or download it: a PDF, a document, a picture, a spreadsheet, a zip, anything. It appears at once as a message from you with the file on it (PDFs, pictures, text and web pages open in a panel beside the chat). Use it whenever you've made or found a file the person should have, instead of telling them where it is. The file must be in your folder, or in the person's home folder outside hidden folders.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Where the file is: relative to your folder, absolute, or ~/… for the person's home folder." },
                "note": { "type": "string", "description": "Optional: a line to go with it (otherwise the file's name)." },
            },
            "required": ["path"],
        },
    })]
}

/// `attach_file`: the file, on a message from the bot in the chat the call came from. In the bot's
/// folder it's attached where it is; elsewhere in the person's home (outside hidden folders) it's
/// copied into the bot's `attachments/` first. No size limit (Moo's choice).
pub fn attach_file(app: &App, grant: &super::bot_tools::Grant, args: &Value) -> Result<String, String> {
    let place = args["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("say which file (\"path\")")?;
    let bot = app.with_store(|store| store.bot_by_id(&grant.bot_id)).flatten().ok_or("you're not a bot here")?;
    let folder = bot.folder.canonicalize().map_err(|e| format!("your folder: {e}"))?;
    let home = crate::store::user_home().canonicalize().unwrap_or_else(|_| crate::store::user_home());
    let place = place.strip_prefix("file://").unwrap_or(place).replace("%20", " ");
    let path = if let Some(under_home) = place.strip_prefix("~/") {
        home.join(under_home)
    } else if Path::new(&place).is_absolute() {
        PathBuf::from(&place)
    } else {
        folder.join(&place)
    };
    let path = path.canonicalize().map_err(|_| format!("There's no file at {place}."))?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{place}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{place} isn't a file. To send a folder, zip it first."));
    }
    let inside = path.starts_with(&folder);
    let at_home = path.strip_prefix(&home).is_ok_and(|rel| !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')));
    if !inside && !at_home {
        return Err("Only a file in your folder, or in the person's home folder outside hidden folders, can be attached.".into());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let mut head = [0u8; 16];
    let read = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).map_err(|e| format!("{place}: {e}"))?;
    // A picture by what it is, not its name; anything else by its name.
    let mime = picture_kind(&head[..read]).unwrap_or_else(|| guess(&name));
    let kept = if inside {
        path.clone()
    } else {
        let dir = folder.join("attachments");
        std::fs::create_dir_all(&dir).map_err(|e| format!("your attachments folder: {e}"))?;
        let copy = free_copy(&dir, &clean(&name));
        // A second name for the same file where the disk allows it, else a copy.
        if std::fs::hard_link(&path, &copy).is_err() {
            std::fs::copy(&path, &copy).map_err(|e| format!("copying {name}: {e}"))?;
        }
        copy
    };
    let attachment = app.try_store(|store| store.add_attachment(&bot.id, &name, &kept, mime, meta.len())).map_err(|e| e.to_string())?;
    let note = args["note"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| name.clone());
    let detail = json!({ "botId": bot.id, "attachments": [describe(&attachment)] });
    super::turns::save_and_send(app, &grant.thread, crate::store::Role::Bot, &note, Some(&detail)).ok_or("couldn't put it in the chat")?;
    Ok(format!("Attached {name} to the chat. The person can open it there; no need to say where it is."))
}

/// A free name for a copy in `dir`: the name itself, or "name (2).png" and on.
fn free_copy(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = name.rsplit_once('.').map(|(s, e)| (s.to_string(), format!(".{e}"))).unwrap_or((name.to_string(), String::new()));
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}


#[cfg(test)]
mod tests {
    #[test]
    fn a_reply_s_pictures_are_found_by_their_places() {
        let reply = "Here:\n\n![Goblin A, grounded](attachments/goblin_A.png)\n![B](<my pics/b c.png>)\n![C](/abs/c.png \"title\")\n![web](https://x.com/a.png) ![again](attachments/goblin_A.png) ![x](data:image/png;base64,AA)";
        assert_eq!(super::picture_places(reply), ["attachments/goblin_A.png", "my pics/b c.png", "/abs/c.png"]);
        assert!(super::picture_places("no pictures [link](a.png)").is_empty());
        assert_eq!(super::picture_kind(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(super::picture_kind(b"#!/bin/sh\n"), None);
    }

    use super::*;

    #[test]
    fn names_are_made_safe_and_kept_apart() {
        assert_eq!(clean("../../etc/passwd"), "passwd");
        assert_eq!(clean("C:\\Users\\me\\plan?.md"), "plan-.md");
        assert_eq!(clean("..."), "file");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), "x").unwrap();
        assert_eq!(free_path(dir.path(), "a.png"), dir.path().join("a (2).png"));
        assert_eq!(decode("garden%20plan.md"), "garden plan.md");
        assert_eq!(guess("Photo.JPG"), "image/jpeg");
    }

    #[test]
    fn the_bot_is_told_where_attachments_are() {
        let attached = vec![json!({ "file": "2026-11-15-a.png", "mime": "image/png" }), json!({ "file": "2026-11-15-b.csv", "mime": "text/plain" })];
        let said = note(&attached);
        assert!(said.contains("attachments/2026-11-15-a.png (a picture)") && said.contains("attachments/2026-11-15-b.csv (a file)"), "{said}");
        assert_eq!(note(&[]), "");
    }
}
