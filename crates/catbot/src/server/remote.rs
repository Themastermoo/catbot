//! The remote door: the second listener, for devices away from home (the phone app).
//!
//! It listens on this machine only (127.0.0.1:8789 unless `--remote` says otherwise), and
//! Tailscale Funnel carries Catbot's public https address to it. Nothing here is open without
//! a paired device's key, except trading a pairing code for one:
//!
//! * `POST /api/pair` `{ code, name }` → `{ key, device }` (see `devices.rs`)
//!
//! With `Authorization: Bearer <key>`, a device gets Catbot's own routes, the same as at home:
//! its bots, chats, messages, approvals and live events. It does not get the reference server
//! (nothing is passed on), the interface's files, or the device list (devices are paired and
//! removed only at home).
//!
//! Stage 35.1 (Moo, 2026-12-03, "Home setup, full"): the rest of what's been built since the
//! phone came along goes through too, handed to home's own routes so it acts the same: teams
//! (departments and the team map), channels, the task board, automations, archived bots, the
//! Chief, pages, email, skills, hand-offs, pets, and home setup (computers, connected apps,
//! Composio, ComfyUI, Blender, the move from Grok Bot), and the audit log (stage 36.5). Keys still come back only as their last
//! four. Expansions (stage E1 on) and their pages at `/x/<id>/` (E4) come through too. Home-only still: pairing and removing devices, updates, a computer's live screen (its
//! page can't carry a device's key), and anything the reference server answers.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::Response,
};
use serde_json::json;

use super::{App, bad, bot_route, create_bot, devices, events, json_body, owns_bot, owns_thread, respond, thread_route};
use crate::store::Device;

pub fn router(app: Arc<App>) -> Router {
    Router::new().fallback(dispatch).with_state(app)
}

/// The device a request's key belongs to, if it's paired.
fn device(app: &App, req: &Request) -> Option<Device> {
    let value = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let key = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?.trim();
    if key.len() != 64 {
        return None;
    }
    let device = app.with_store(|store| store.device_by_key_hash(&devices::key_hash(key))).flatten()?;
    // Heard from: noted at most once a minute.
    let stale = device
        .last_seen_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .is_none_or(|at| chrono::Utc::now().signed_duration_since(at) > chrono::Duration::seconds(60));
    if stale {
        app.with_store(|store| store.device_seen(&device.id));
    }
    Some(device)
}

fn unauthorized() -> Response {
    respond(Err((StatusCode::UNAUTHORIZED, "this device isn't paired with Catbot".into())))
}

/// A request from a paired device away from home, by its name (stage 36.2).
#[derive(Clone)]
pub struct Away(pub String);

async fn dispatch(State(app): State<Arc<App>>, mut req: Request) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if segments.as_slice() == ["api", "pair"] && method == Method::POST {
        return respond(pair(&app, req).await);
    }
    // Published pages are for anyone with the link (`pages.rs`).
    if let ["p", id, rest @ ..] = segments.as_slice()
        && method == Method::GET
    {
        return super::pages::serve(&app, id, rest).await;
    }
    // A webhook's address is for the app that calls it, with its secret (`hooks.rs`).
    if let ["hooks", id, rest @ ..] = segments.as_slice() {
        let (id, rest): (String, Vec<String>) = (id.to_string(), rest.iter().map(|s| s.to_string()).collect());
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        return super::hooks::receive(&app, &id, &rest, req).await;
    }
    // An expansion's page inside Catbot's window: its ticket or cookie, in place of the
    // device's key, which a page can't carry (stage E5).
    if let ["x", id, rest @ ..] = segments.as_slice()
        && device(&app, &req).is_none()
        && let Some((who, cookie)) = super::expansions::page_pass(&app, id, &req)
    {
        let (id, rest): (String, Vec<String>) = (id.to_string(), rest.iter().map(|s| s.to_string()).collect());
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        req.extensions_mut().insert(Away(who));
        let mut answer = super::expansions::pass_through(&app, &id, &rest, req).await;
        if let Some(cookie) = cookie
            && let Ok(value) = header::HeaderValue::from_str(&cookie)
        {
            answer.headers_mut().append(header::SET_COOKIE, value);
        }
        return answer;
    }
    let Some(device) = device(&app, &req) else { return unauthorized() };
    req.extensions_mut().insert(Away(device.name.clone()));
    if home_too(segments.as_slice(), &method) {
        return super::dispatch(State(app), req).await;
    }
    match segments.as_slice() {
        ["api", "device"] if method == Method::GET => {
            respond(Ok((StatusCode::OK, json!({ "device": { "id": device.id, "name": device.name } }))))
        }
        ["api", "events"] if method == Method::GET => events::events(app, req, events::Door::Away { device: device.id }).await,
        ["api", "bots"] if method == Method::GET => super::catbot_bots(&app, &req),
        ["api", "memory", rest @ ..] if method == Method::GET => respond(super::memory::route(&app, rest, &req)),
        ["api", "attachments", id] if method == Method::GET => super::attachments::serve(&app, id).await,
        ["api", "usage", rest @ ..] if method == Method::GET => super::usage_route(&app, rest, super::usage_query(&req)).await,
        ["api", "limits"] if method == Method::GET => respond(super::limits::route(&app, &method, None, false).await),
        ["api", "engines", rest @ ..] => {
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            respond(super::engines::route(&app, &method, &rest, req, false).await)
        }
        // The Inbox and AIs in trouble, on the phone too (stage 27).
        ["api", "inbox", rest @ ..] => respond(super::inbox::route(&app, &method, rest)),
        ["api", "ai-trouble", rest @ ..] => respond(super::health::route(&app, &method, rest).await),
        ["api", "local-ai"] if method == Method::GET => respond(super::local_ai::route(&app, &method, &[], None, json!({}), false).await),
        ["api", "voice", rest @ ..] => {
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            super::voice::route(&app, method, &rest, req, false).await
        }
        // Expansions: any paired device may see, install and remove them (Moo, 2026-12-09).
        ["api", "expansions", rest @ ..] => {
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            let who = req.extensions().get::<Away>().map(|a| a.0.clone());
            let body = if method == Method::GET { json!({}) } else {
                match json_body(req).await {
                    Ok(body) => body,
                    Err(err) => return respond(Err(err)),
                }
            };
            respond(super::expansions::route(&app, &method, &rest, body, who.as_deref()).await)
        }
        ["api", "scheduled", rest @ ..] => {
            // Scheduling from the phone too (stage 21).
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            let bot = super::query_param(&req, "botId").map(super::urlencoding_decode);
            let thread = super::query_param(&req, "threadId").map(super::urlencoding_decode);
            let body = if method == Method::GET { json!({}) } else {
                match json_body(req).await {
                    Ok(body) => body,
                    Err(err) => return respond(Err(err)),
                }
            };
            respond(super::scheduled::route(&app, &method, &rest, bot, thread, body))
        }
        ["api", "bots"] if method == Method::POST => respond(create_bot(&app, req).await),
        ["api", "bots", id, "picture"] if method == Method::GET && owns_bot(&app, id) => super::profiles::serve(&app, id).await,
        ["api", "bots", id, rest @ ..] if owns_bot(&app, id) => {
            let id = id.to_string();
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            respond(bot_route(&app, &id, &rest, req).await)
        }
        ["api", "threads", id, rest @ ..] if owns_thread(&app, id) => {
            let id = id.to_string();
            let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
            respond(thread_route(&app, &id, &rest, req).await)
        }
        _ => respond(Err((StatusCode::NOT_FOUND, "not available away from home".into()))),
    }
}

/// Home's own routes a paired device reaches as well (stage 35.1), with exactly the methods home
/// answers itself, so nothing falls through to the reference server.
fn home_too(segments: &[&str], method: &Method) -> bool {
    match segments {
        [
            "api",
            "departments" | "team-map" | "board" | "triggers" | "computers" | "composio" | "comfyui" | "blender" | "apps" | "grok-move" | "chief" | "pages"
            | "email" | "skills",
            ..,
        ] => true,
        ["api", "archived-bots" | "audit"] => method == Method::GET,
        ["api", "handoffs" | "pets"] => method == Method::GET || method == Method::PUT,
        ["api", "channels"] => method == Method::POST,
        ["api", "teams", "preview" | "import" | "export"] => method == Method::POST,
        // An expansion's pages and routes, with the device's key (stage E4).
        ["x", ..] => true,
        _ => false,
    }
}

/// `POST /api/pair`: a pairing code (from the QR code at home) for this device's own key.
async fn pair(app: &Arc<App>, req: Request) -> super::Answer {
    let body = json_body(req).await?;
    let code = body["code"].as_str().ok_or_else(|| bad("a pairing needs its code"))?;
    let name = body["name"].as_str().unwrap_or("");
    let (device, key) = devices::redeem(app, code, name)?;
    Ok((StatusCode::CREATED, json!({ "key": key, "device": { "id": device.id, "name": device.name } })))
}
