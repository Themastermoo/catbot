//! Maps of the bots' vaults, for their standing instructions (stage 37.9).
//!
//! Instead of telling a bot to read notes before it answers, its instructions carry a map of
//! what's where, and it opens a note only when a question needs it. How much the map shows
//! depends on the AI:
//!
//! - `Depth::Notes`, for AIs that take their instructions once a conversation (Claude, Codex,
//!   Pi, agent programs): every note's path and the one-line `summary` (or `description`) from its
//!   frontmatter, grouped by folder. If that grows past `MOST_NOTES_TEXT`, the biggest folders are
//!   folded down to a count until it fits.
//! - `Depth::Folders`, for AIs whose instructions travel with every step (models on this computer,
//!   chat APIs): the folders and how many notes each holds, and the notes at the top. A bot finds the
//!   rest by searching or listing.
//!
//! Hidden folders (`.obsidian`, `.git`, `.trash`) are skipped and links aren't followed, so the
//! memory vault's map doesn't take in the Codex it links to. Maps are kept for a minute.

use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// How much of a vault a map shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Depth {
    /// Every note, with its summary.
    Notes,
    /// Folders and how many notes each holds.
    Folders,
}

/// How long a map is kept before the vault is looked at again.
const KEEP: Duration = Duration::from_secs(60);
/// The most a summary takes, in characters.
const MOST_SUMMARY: usize = 160;
/// The most an every-note map takes, in bytes, before folders are folded to a count.
const MOST_NOTES_TEXT: usize = 120_000;
/// The most notes looked at in one vault.
const MOST_NOTES: usize = 20_000;
/// How much of a note's start is read for its summary.
const HEAD_BYTES: u64 = 4096;

type Kept = HashMap<(PathBuf, Depth), (Instant, String)>;
static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// The map of the vault at `root`, from the last minute's if there is one. Empty when the vault
/// has no notes.
pub fn map(root: &Path, depth: Depth) -> String {
    let key = (root.to_path_buf(), depth);
    if let Some((when, text)) = KEPT.lock().expect("map lock").get_or_insert_with(HashMap::new).get(&key)
        && when.elapsed() < KEEP
    {
        return text.clone();
    }
    let text = make(root, depth);
    KEPT.lock().expect("map lock").get_or_insert_with(HashMap::new).insert(key, (Instant::now(), text.clone()));
    text
}

/// One note: its path in the vault (with `/`) and its summary, if it has one.
struct Note {
    path: String,
    summary: Option<String>,
}

fn make(root: &Path, depth: Depth) -> String {
    let notes = notes(root, depth == Depth::Notes);
    if notes.is_empty() {
        return String::new();
    }
    match depth {
        Depth::Notes => every_note(&notes),
        Depth::Folders => folders(&notes),
    }
}

/// The vault's notes, sorted by path.
fn notes(root: &Path, summaries: bool) -> Vec<Note> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(here) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&here) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && name.to_lowercase().ends_with(".md") {
                let Ok(relative) = path.strip_prefix(root) else { continue };
                let relative = relative.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                found.push(Note { summary: if summaries { summary(&path) } else { None }, path: relative });
                if found.len() >= MOST_NOTES {
                    stack.clear();
                    break;
                }
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// The `summary:` (or `description:`) line of a note's frontmatter, cut to `MOST_SUMMARY`.
pub(crate) fn summary(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(HEAD_BYTES).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let head = head.strip_prefix('\u{feff}').unwrap_or(&head);
    let rest = head.strip_prefix("---\n").or_else(|| head.strip_prefix("---\r\n"))?;
    let front = rest.split("\n---").next().unwrap_or(rest);
    let mut found = None;
    for line in front.lines() {
        for key in ["summary:", "description:"] {
            if let Some(value) = line.strip_prefix(key) {
                let value = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                if !value.is_empty() && (key == "summary:" || found.is_none()) {
                    found = Some(value.to_string());
                }
            }
        }
    }
    found.map(|s| cut(&s, MOST_SUMMARY))
}

/// `text` cut to `most` characters, at a word where it can be, with an ellipsis.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let short: String = text.chars().take(most).collect();
    let short = match short.rfind(' ') {
        Some(at) if at > most / 2 => &short[..at],
        _ => short.as_str(),
    };
    format!("{}…", short.trim_end_matches([' ', ',', ';', '.', '—', '-']))
}

/// The folder a note is in (`""` at the top) and its name.
fn split(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => ("", path),
    }
}

/// Every note, grouped by folder: a `Folder/` line, then `- Name.md — summary` lines.
fn every_note(notes: &[Note]) -> String {
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for note in notes {
        let (folder, name) = split(&note.path);
        let line = match &note.summary {
            Some(summary) => format!("- {name} — {summary}\n"),
            None => format!("- {name}\n"),
        };
        groups.entry(folder).or_default().push(line);
    }
    let size = |lines: &[String]| lines.iter().map(String::len).sum::<usize>();
    let mut folded: Vec<&str> = Vec::new();
    let mut total: usize = groups.iter().map(|(folder, lines)| folder.len() + 2 + size(lines)).sum();
    while total > MOST_NOTES_TEXT {
        let Some((&folder, lines)) = groups.iter().filter(|(f, _)| !folded.contains(f)).max_by_key(|(_, lines)| size(lines)) else { break };
        total -= size(lines);
        folded.push(folder);
    }
    let mut out = String::new();
    for (folder, lines) in &groups {
        let heading = if folder.is_empty() { "(top of the vault)".to_string() } else { format!("{folder}/") };
        if folded.contains(folder) {
            out.push_str(&format!("{heading} — {} notes (too many to list; list or search the folder)\n", lines.len()));
            continue;
        }
        out.push_str(&heading);
        out.push('\n');
        for line in lines {
            out.push_str(line);
        }
    }
    out
}

/// The notes at the top, then each top folder with how many notes it holds (counting its
/// subfolders) and its subfolders' counts.
fn folders(notes: &[Note]) -> String {
    const MOST_TOP_NOTES: usize = 12;
    const MOST_SUBFOLDERS: usize = 8;
    let mut top_notes = Vec::new();
    let mut tops: BTreeMap<&str, (usize, BTreeMap<&str, usize>)> = BTreeMap::new();
    for note in notes {
        let mut parts = note.path.splitn(3, '/');
        let first = parts.next().unwrap_or_default();
        match (parts.next(), parts.next()) {
            (None, _) => top_notes.push(first),
            (Some(_), None) => tops.entry(first).or_default().0 += 1,
            (Some(sub), Some(_)) => {
                let top = tops.entry(first).or_default();
                top.0 += 1;
                *top.1.entry(sub).or_default() += 1;
            }
        }
    }
    let mut out = String::new();
    if !top_notes.is_empty() {
        let shown: Vec<&str> = top_notes.iter().take(MOST_TOP_NOTES).copied().collect();
        out.push_str(&format!("At the top: {}", shown.join(", ")));
        if top_notes.len() > MOST_TOP_NOTES {
            out.push_str(&format!(" and {} more", top_notes.len() - MOST_TOP_NOTES));
        }
        out.push('\n');
    }
    for (folder, (count, subs)) in &tops {
        out.push_str(&format!("{folder}/ — {count} note{}", if *count == 1 { "" } else { "s" }));
        if !subs.is_empty() {
            let shown: Vec<String> = subs.iter().take(MOST_SUBFOLDERS).map(|(sub, n)| format!("{sub}/ {n}")).collect();
            out.push_str(&format!(" (in {}", shown.join(", ")));
            if subs.len() > MOST_SUBFOLDERS {
                out.push_str(&format!(", and {} more folders", subs.len() - MOST_SUBFOLDERS));
            }
            out.push(')');
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("00 Home.md", "---\ntype: moc\nsummary: \"Front door of the vault.\"\n---\n# Home\n");
        write("AGENTS.md", "# How to keep the vault\n");
        write("20 Projects/Catbot.md", "---\ndescription: The chat app.\nsummary: Moo's Rust chat app for a team of bots.\n---\n");
        write("20 Projects/Catbot/Catbot Design.md", &format!("---\nsummary: {}\n---\n", "word ".repeat(80)));
        write("20 Projects/Garden/Beds.md", "---\ndescription: Where the beds are.\n---\n");
        write(".obsidian/workspace.md", "hidden");
        write("70 Journal/notes.txt", "not a note");
        dir
    }

    #[test]
    fn every_note_is_listed_by_folder_with_its_summary() {
        let dir = vault();
        let text = make(dir.path(), Depth::Notes);
        assert!(text.starts_with("(top of the vault)\n- 00 Home.md — Front door of the vault.\n- AGENTS.md\n"), "{text}");
        assert!(text.contains("20 Projects/\n- Catbot.md — Moo's Rust chat app for a team of bots.\n"), "summary wins over description: {text}");
        assert!(text.contains("20 Projects/Garden/\n- Beds.md — Where the beds are.\n"));
        let design = text.lines().find(|l| l.starts_with("- Catbot Design.md")).unwrap();
        assert!(design.ends_with('…') && design.chars().count() < 190, "{design}");
        assert!(!text.contains("obsidian") && !text.contains("notes.txt"));
    }

    #[test]
    fn the_folder_map_counts_notes() {
        let dir = vault();
        let text = make(dir.path(), Depth::Folders);
        assert_eq!(text, "At the top: 00 Home.md, AGENTS.md\n20 Projects/ — 3 notes (in Catbot/ 1, Garden/ 1)\n");
    }

    #[test]
    fn a_huge_vault_folds_its_biggest_folders() {
        let dir = vault();
        for n in 0..2000 {
            let path = dir.path().join(format!("70 Journal/2026-01-01 Scout {n}.md"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("---\nsummary: {}\n---\n", "a day of work ".repeat(10))).unwrap();
        }
        let text = make(dir.path(), Depth::Notes);
        assert!(text.len() <= MOST_NOTES_TEXT);
        assert!(text.contains("70 Journal/ — 2000 notes (too many to list"), "{}", &text[..300.min(text.len())]);
        assert!(text.contains("- Catbot.md — Moo's Rust chat app"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let dir = vault();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("Elsewhere.md"), "x").unwrap();
        std::os::unix::fs::symlink(other.path(), dir.path().join("Codex")).unwrap();
        assert!(!make(dir.path(), Depth::Notes).contains("Elsewhere"));
    }

    #[test]
    fn an_empty_vault_has_no_map() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(map(dir.path(), Depth::Folders), "");
    }
}
