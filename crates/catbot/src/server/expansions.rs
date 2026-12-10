//! Expansions: optional downloads, like game DLC, that add to Catbot (expansion stages E1 to E6,
//! from 2026-12-09). The first is Catbot Studio (github.com/Themastermoo/catbot-studio).
//!
//! Each expansion is its own program, built and released in its own repo. Catbot lists the ones
//! it knows, downloads one from its GitHub release, checks it, keeps it in `expansions/<id>/`
//! beside Catbot's data, and starts its engine beside Catbot's server. An expansion describes
//! itself in an `expansion.toml` (`catbot_expansion::Manifest`), with the Catbot versions it
//! works with; one that doesn't fit the running Catbot is switched off, not let break.
//!
//! Moo's choices (2026-12-09): an installed expansion's engine runs whenever Catbot runs; it may
//! reach bots, chats and approvals through a key of its own, never secrets; when a new version is
//! out Catbot says so and Moo presses Update, with the old version kept; any paired device may
//! install and remove expansions.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::App;
use catbot_expansion::Manifest;

/// An expansion Catbot knows where to find.
pub struct Known {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    /// Its GitHub repo, where its releases are.
    pub repo: &'static str,
}

/// The expansions Settings › Expansions offers.
pub const KNOWN: &[Known] = &[Known {
    id: "studio",
    name: "Catbot Studio",
    summary: "A Studio tab with its own bot team, led by the Studio Producer, that makes pictures, sound and video from start to finish, with ComfyUI doing the work underneath.",
    repo: "Themastermoo/catbot-studio",
}];

/// What's installed: the version in use, and the one before it, kept to go back to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub version: String,
    #[serde(default)]
    pub previous: Option<String>,
}

const SETTING: &str = "expansions";

/// Where expansions are kept: `<Catbot's data>/expansions/<id>/<version>/`.
pub fn dir(app: &App) -> PathBuf {
    app.with_store(|store| Ok(store.home().join("expansions"))).unwrap_or_else(|| PathBuf::from("expansions"))
}

/// The folder of one installed version.
pub fn version_dir(app: &App, id: &str, version: &str) -> PathBuf {
    dir(app).join(id).join(version)
}

/// Every installed expansion, by id.
pub fn installed(app: &App) -> std::collections::BTreeMap<String, Installed> {
    app.with_store(|store| store.setting(SETTING)).flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// An installed version's own description, read from its folder.
pub fn manifest(app: &App, id: &str, version: &str) -> Result<Manifest, String> {
    let file = version_dir(app, id, version).join(catbot_expansion::FILE);
    let text = std::fs::read_to_string(&file).map_err(|_| format!("its {} is missing", catbot_expansion::FILE))?;
    let manifest = Manifest::parse(&text)?;
    if manifest.id != id {
        return Err(format!("its {} names \"{}\", not \"{id}\"", catbot_expansion::FILE, manifest.id));
    }
    Ok(manifest)
}

/// How an expansion shows in Settings › Expansions.
fn shown(app: &App, known: &Known, installed: Option<&Installed>) -> Value {
    let installed = installed.map(|i| {
        let mut shown = json!({ "version": i.version, "previous": i.previous });
        match manifest(app, known.id, &i.version) {
            Ok(m) => {
                let fits = m.fits(super::version::VERSION);
                shown["fits"] = json!(fits);
                shown["worksWith"] = json!(m.works_with.to_string());
                shown["licence"] = json!(m.licence);
                if !fits {
                    shown["problem"] = json!(format!("{} needs an update: this version works with Catbot {}, and this is Catbot {}.", known.name, m.works_with, super::version::VERSION));
                }
            }
            Err(why) => {
                shown["fits"] = json!(false);
                shown["problem"] = json!(format!("{} can't be read: {why}. Remove it and install it again.", known.name));
            }
        }
        shown
    });
    json!({
        "id": known.id,
        "name": known.name,
        "summary": known.summary,
        "repo": known.repo,
        "page": format!("https://github.com/{}", known.repo),
        "installed": installed,
    })
}

/// `GET /api/expansions`: what can be added, and what's added.
pub fn list(app: &App) -> Value {
    let installed = installed(app);
    json!({
        "catbot": super::version::VERSION,
        "expansions": KNOWN.iter().map(|k| shown(app, k, installed.get(k.id))).collect::<Vec<_>>(),
    })
}

/// `/api/expansions/…`, at home and from paired devices alike (Moo's choice: any paired device
/// may install and remove expansions).
pub async fn route(app: &std::sync::Arc<App>, method: &axum::http::Method, rest: &[&str], _body: Value) -> super::Answer {
    use axum::http::{Method, StatusCode};
    match (method, rest) {
        (&Method::GET, []) => Ok((StatusCode::OK, list(app))),
        _ => Err((StatusCode::NOT_FOUND, "expansions don't do that".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_is_the_first_known_expansion() {
        assert_eq!(KNOWN[0].id, "studio");
        assert!(KNOWN.iter().all(|k| catbot_expansion::id_ok(k.id)));
        assert_eq!(KNOWN[0].repo, "Themastermoo/catbot-studio");
    }
}
