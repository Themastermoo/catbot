//! The plug between Catbot and its expansions (expansion stage E1, 2026-12-09).
//!
//! An expansion, such as Catbot Studio (github.com/Themastermoo/catbot-studio), is a download
//! like game DLC: its own program, built and released on its own. It describes itself in an
//! `expansion.toml`, and says which Catbot versions it works with. Catbot reads that here, and
//! switches off an expansion that doesn't fit the Catbot that's running, instead of letting it
//! break.
//!
//! This crate is Catbot's half of a contract that expansions depend on, pinned to a Catbot
//! release tag. Changes to it only ever add things, so older expansions keep working.
//!
//! ```toml
//! id = "studio"
//! name = "Catbot Studio"
//! version = "0.1.0"
//! licence = "AGPL-3.0-or-later"
//! works_with = ">=0.2.16, <0.3.0"
//! ```

pub use semver;
use semver::{Version, VersionReq};
use serde::Deserialize;

/// The file an expansion describes itself in, at the top of its download.
pub const FILE: &str = "expansion.toml";

/// How Catbot runs an expansion's engine (expansion stage E3). Catbot starts the engine beside
/// its own server whenever Catbot runs, in the engine's own folder, with these set:
pub mod engine {
    /// Where to listen: `127.0.0.1:<port>`, on this computer only.
    pub const LISTEN: &str = "CATBOT_EXPANSION_LISTEN";
    /// The key Catbot sends with every request in the `KEY_HEADER` header. An engine answers
    /// nothing without it, so no other program on the computer can drive it.
    pub const KEY: &str = "CATBOT_EXPANSION_KEY";
    pub const KEY_HEADER: &str = "x-catbot-expansion-key";
    /// The expansion's own folder for its data (projects, settings), kept across updates and
    /// when the expansion is removed.
    pub const DATA: &str = "CATBOT_EXPANSION_DATA";
    /// The Catbot version running it.
    pub const CATBOT_VERSION: &str = "CATBOT_VERSION";
    /// Answered with 200 once the engine is ready. Catbot waits up to 20 seconds for it.
    pub const HEALTH: &str = "/health";
    /// Requests to `/x/<id>/<path>` on Catbot come to the engine as `/<path>` (expansion stage
    /// E4), with these two headers added: where the engine's pages live in Catbot (`/x/<id>`), so
    /// it can make its own links, and who asked ("home", or a paired device's name).
    pub const PREFIX_HEADER: &str = "x-catbot-prefix";
    pub const DEVICE_HEADER: &str = "x-catbot-device";

    /// The engine's way into Catbot (expansion stage E4): Catbot's own address on this computer,
    /// and a token for the `TOKEN_HEADER` header. With it the engine reaches
    /// `/api/from-expansion/`: the bots (`GET bots`), a message to one, which starts its turn
    /// (`POST bots/<bot id>/messages {text}`), a chat's messages
    /// (`GET threads/<thread id>/messages`), and a notice in the person's Inbox
    /// (`POST notices {text, level?, key?}`, level `info`, `warning` or `trouble`; a key keeps one
    /// row per key until read, and `{key, clear: true}` marks it done; twenty an hour). Every
    /// call is written in Catbot's audit log.
    pub const CATBOT_URL: &str = "CATBOT_URL";
    pub const TOKEN: &str = "CATBOT_EXPANSION_TOKEN";
    pub const TOKEN_HEADER: &str = "x-catbot-expansion-token";

    /// An engine's tools for Catbot's bots: `GET /tools` answers
    /// `{"tools": [{"name", "description", "inputSchema"}]}` (lowercase names, at most 32 tools).
    /// A bot sees each as `<id>_<name>`; the person approves every use in the chat first, and
    /// then Catbot calls `POST /tools/<name>` with `{"arguments", "botId", "threadId"}`. The
    /// engine answers `{"text": …}` (or `{"text": …, "isError": true}`).
    pub const TOOLS: &str = "/tools";
}

/// What an expansion says about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// Its id: lowercase letters, digits and dashes, as in Settings › Expansions, its folder and
    /// its address in Catbot (`/x/<id>/`).
    pub id: String,
    pub name: String,
    pub version: Version,
    pub licence: String,
    /// The Catbot versions it works with.
    pub works_with: VersionReq,
    /// One line about it, if it gives one.
    pub summary: Option<String>,
    /// Its engine: the program Catbot starts beside its own server, relative to the download's
    /// top. None: it has no engine.
    pub engine: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    name: String,
    version: String,
    licence: String,
    works_with: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    engine: Option<String>,
}

impl Manifest {
    /// Reads an `expansion.toml`, checking each field.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| format!("{FILE} can't be read: {}", e.message()))?;
        if !id_ok(&raw.id) {
            return Err(format!("\"{}\" isn't an expansion id: use 1 to 32 lowercase letters, digits and dashes", raw.id));
        }
        let name = raw.name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err("an expansion's name is 1 to 60 letters".into());
        }
        let version = Version::parse(raw.version.trim()).map_err(|e| format!("its version \"{}\": {e}", raw.version))?;
        let works_with = VersionReq::parse(raw.works_with.trim()).map_err(|e| format!("works_with \"{}\": {e}", raw.works_with))?;
        if raw.licence.trim().is_empty() {
            return Err("an expansion says its licence".into());
        }
        let engine = raw.engine.map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
        if let Some(engine) = &engine
            && !engine_ok(engine)
        {
            return Err(format!("the engine \"{engine}\" must be a file inside the download"));
        }
        Ok(Manifest {
            id: raw.id,
            name: name.to_string(),
            version,
            licence: raw.licence.trim().to_string(),
            works_with,
            summary: raw.summary.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            engine,
        })
    }

    /// Whether it works with this Catbot version (`CARGO_PKG_VERSION`, say).
    pub fn fits(&self, catbot: &str) -> bool {
        Version::parse(catbot).is_ok_and(|v| self.works_with.matches(&v))
    }
}

/// An expansion id: 1 to 32 lowercase letters, digits and dashes, not starting with a dash.
pub fn id_ok(id: &str) -> bool {
    (1..=32).contains(&id.len()) && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// An engine path stays inside the download: relative, with no `..`.
fn engine_ok(path: &str) -> bool {
    let p = std::path::Path::new(path);
    !p.is_absolute() && !path.starts_with(['/', '\\']) && !path.contains(':') && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUDIO: &str = r#"
        # What Catbot reads to know this expansion.
        id = "studio"
        name = "Catbot Studio"
        version = "0.1.0"
        licence = "AGPL-3.0-or-later"
        works_with = ">=0.2.15, <0.3.0"
    "#;

    #[test]
    fn studio_s_own_description_is_read() {
        let studio = Manifest::parse(STUDIO).unwrap();
        assert_eq!((studio.id.as_str(), studio.name.as_str(), studio.version.to_string()), ("studio", "Catbot Studio", "0.1.0".into()));
        assert_eq!((studio.summary, studio.engine), (None, None));
    }

    #[test]
    fn it_works_only_with_the_catbot_versions_it_names() {
        let studio = Manifest::parse(STUDIO).unwrap();
        assert!(studio.fits("0.2.15"));
        assert!(studio.fits("0.2.99"));
        assert!(!studio.fits("0.2.14"));
        assert!(!studio.fits("0.3.0"));
        assert!(!studio.fits("not a version"));
    }

    #[test]
    fn a_wrong_description_is_turned_away_with_the_reason() {
        let with = |field: &str, value: &str| STUDIO.lines().map(|l| if l.trim_start().starts_with(&format!("{field} =")) { format!("{field} = {value}") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
        assert!(Manifest::parse(&with("id", "\"Studio!\"")).unwrap_err().contains("isn't an expansion id"));
        assert!(Manifest::parse(&with("version", "\"one\"")).unwrap_err().contains("its version"));
        assert!(Manifest::parse(&with("works_with", "\"soon\"")).unwrap_err().contains("works_with"));
        assert!(Manifest::parse(&format!("{STUDIO}\ncolour = \"teal\"")).unwrap_err().contains("can't be read"), "a field Catbot doesn't know");
        assert!(Manifest::parse(&format!("{STUDIO}\nengine = \"../catbot\"")).unwrap_err().contains("inside the download"));
        assert!(Manifest::parse(&format!("{STUDIO}\nengine = \"/usr/bin/sh\"")).is_err());
        assert_eq!(Manifest::parse(&format!("{STUDIO}\nengine = \"bin/studio-engine\"")).unwrap().engine.as_deref(), Some("bin/studio-engine"));
    }

    #[test]
    fn ids_are_short_plain_names() {
        for good in ["studio", "android-kit", "a1"] {
            assert!(id_ok(good), "{good}");
        }
        for bad in ["", "-studio", "Studio", "stu dio", "../x", "a".repeat(33).as_str()] {
            assert!(!id_ok(bad), "{bad}");
        }
    }
}
