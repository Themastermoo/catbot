//! The desktop's icons, as small places a pet can jump onto ([[Catbot Desktop Pet]], stage 38.5).
//!
//! **KDE Plasma only**, for now. Plasma keeps the icons' places in
//! `~/.config/plasma-org.kde.plasma.desktop-appletsrc`: each screen's desktop (a "folder view")
//! has a `positions=` line, and the panels are in the same file (their thickness is in
//! `plasmashellrc`). The line is Plasma's own, not a published format. As Plasma 6 writes it
//! (seen on Moo's 6.6.7, 2026-12-16):
//!
//! ```text
//! positions={"1920x1080":["7","17","desktop:/a.desktop","0","14","desktop:/b.desktop","2","0"]}
//! ```
//!
//! For each screen size: how many stripes are in use, how many icons fit in a stripe, then each
//! icon's name, stripe and place in the stripe. A stripe is a row when the icons are arranged in
//! rows (the default), a column when in columns. That is a grid, not pixels, so the cells are
//! worked out the way Plasma's folder view does it (`FolderView.qml`): a cell is at least the
//! icon and its label, and what is left over on the screen is shared out among the cells.
//! The numbers that go into that (18 for Plasma's grid unit, 4 for its small spacing) are right
//! for the default font; with another font the rows can be some pixels off, more so lower down.
//!
//! Icons that are gone but still in the line (Plasma leaves them), and icons under a window,
//! are left out.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::pet_tops::Surface;
#[cfg(test)]
use crate::pet_tops::is_icon;

/// Plasma's grid unit and small spacing with the default font, and its icon sizes by the
/// setting's number.
const GRID_UNIT: f64 = 18.0;
const SMALL: f64 = 4.0;
const ICON_SIZES: [f64; 6] = [16.0, 22.0, 32.0, 48.0, 64.0, 128.0];
/// A panel's thickness when `plasmashellrc` doesn't say.
const PANEL: f64 = 44.0;

/// A screen, in the pet program's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

/// One screen's desktop, as Plasma saved it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Folder {
    screen: usize,
    positions: String,
    /// Arranged in columns (stripes go down), not rows.
    columns: bool,
    /// Lined up from the right.
    from_right: bool,
    icon_size: Option<usize>,
    text_lines: Option<f64>,
    /// Sorted by Plasma (the saved places then don't count).
    sorted: bool,
}

/// A panel that keeps its edge of a screen to itself: which screen, which edge (Plasma's
/// number: 3 top, 4 bottom, 5 left, 6 right) and how thick.
#[derive(Clone, Debug, PartialEq)]
struct Panel {
    screen: usize,
    edge: i64,
    thick: f64,
}

/// The groups of a KDE settings file: each `[a][b]` heading's parts, with its keys.
fn groups(text: &str) -> Vec<(Vec<String>, HashMap<String, String>)> {
    let mut out: Vec<(Vec<String>, HashMap<String, String>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((inner.split("][").map(str::to_string).collect(), HashMap::new()));
        } else if let (Some((key, value)), Some(group)) = (line.split_once('='), out.last_mut()) {
            group.1.insert(key.to_string(), value.to_string());
        }
    }
    out
}

/// The desktops and the panels in Plasma's layout file, with the panels' thickness from
/// `plasmashellrc` (panels that hide, or let windows over them, take no room and are left out).
fn layout(appletsrc: &str, shellrc: &str) -> (Vec<Folder>, Vec<Panel>) {
    let shell = groups(shellrc);
    let view = |id: &str, tail: &[&str], key: &str| {
        shell.iter().find(|(g, _)| g.len() == 2 + tail.len() && g[0] == "PlasmaViews" && g[1] == format!("Panel {id}") && g[2..].iter().map(String::as_str).eq(tail.iter().copied())).and_then(|(_, keys)| keys.get(key).cloned())
    };
    let all = groups(appletsrc);
    let (mut folders, mut panels) = (Vec::new(), Vec::new());
    for (group, keys) in all.iter().filter(|(g, _)| g.len() == 2 && g[0] == "Containments") {
        let Some(screen) = keys.get("lastScreen").and_then(|s| s.parse::<i64>().ok()).filter(|s| *s >= 0) else { continue };
        let screen = screen as usize;
        match keys.get("plugin").map(String::as_str) {
            Some("org.kde.plasma.folder") => {
                let general = all.iter().find(|(g, _)| g.len() == 3 && g[..2] == group[..] && g[2] == "General").map(|(_, k)| k);
                let get = |key: &str| general.and_then(|k| k.get(key));
                folders.push(Folder {
                    screen,
                    positions: get("positions").cloned().unwrap_or_default(),
                    columns: get("arrangement").is_some_and(|v| v == "1"),
                    from_right: get("alignment").is_some_and(|v| v == "1"),
                    icon_size: get("iconSize").and_then(|v| v.parse().ok()),
                    text_lines: get("textLines").and_then(|v| v.parse().ok()),
                    sorted: get("sortMode").is_none_or(|v| v != "-1"),
                });
            }
            Some("org.kde.panel") => {
                let stays = view(&group[1], &[], "panelVisibility").is_none_or(|v| v == "0");
                let edge = keys.get("location").and_then(|l| l.parse::<i64>().ok()).unwrap_or(4);
                if stays && (3..=6).contains(&edge) {
                    let thick = view(&group[1], &["Defaults"], "thickness").and_then(|t| t.parse().ok()).unwrap_or(PANEL);
                    panels.push(Panel { screen, edge, thick });
                }
            }
            _ => {}
        }
    }
    (folders, panels)
}

/// The size of a cell of the icon grid on a desktop `view` big (what the panels leave), with
/// `per_stripe` icons to a stripe: (width, height, the icon's size). The icon's size comes from
/// the setting, or (the setting unsaid) is the one that makes that many fit.
fn cell(view: (f64, f64), per_stripe: usize, folder: &Folder) -> Option<(f64, f64, f64)> {
    if per_stripe == 0 || view.0 < 100.0 || view.1 < 100.0 {
        return None;
    }
    let lines = folder.text_lines.unwrap_or(2.0);
    // The least a cell is, for an icon size; the label is 6 small icons wide at least.
    let least = |icon: f64| ((icon + 2.0 * GRID_UNIT + 2.0 * SMALL).max(16.0 * 6.0), icon + GRID_UNIT * lines + 6.0 * SMALL);
    // What is left over is shared out among the cells that fit.
    let spread = |least: f64, room: f64| {
        let fit = (room / least).floor().max(1.0);
        (fit, least + ((room - fit * least).max(0.0) / fit).floor())
    };
    let fits = |icon: f64| {
        let (w, h) = least(icon);
        if folder.columns { spread(h, view.1).0 } else { spread(w, view.0).0 }
    };
    let icon = match folder.icon_size.and_then(|i| ICON_SIZES.get(i).copied()) {
        Some(icon) => icon,
        None => ICON_SIZES.iter().rev().copied().find(|i| fits(*i) as usize == per_stripe).unwrap_or(48.0),
    };
    let (w, h) = least(icon);
    Some((spread(w, view.0).1, spread(h, view.1).1, icon))
}

/// The icons of one desktop as surfaces, in the pet program's pixels: `screen` is where that
/// desktop's screen is, `scale` how many of the pet's pixels one of Plasma's is, and `there`
/// says whether a file is still on the desktop.
fn icons_of(folder: &Folder, panels: &[Panel], screen: Screen, scale: f64, there: &dyn Fn(&str) -> bool) -> Vec<Surface> {
    if folder.sorted || scale <= 0.0 {
        return Vec::new();
    }
    let Ok(saved) = serde_json::from_str::<serde_json::Value>(&folder.positions) else { return Vec::new() };
    let Some(saved) = saved.as_object() else { return Vec::new() };
    // The line for this screen's size (Plasma's own pixels), or the only one there is.
    let size = ((screen.w as f64 / scale).round(), (screen.h as f64 / scale).round());
    let line = saved.get(&format!("{}x{}", size.0, size.1)).or_else(|| if saved.len() == 1 { saved.values().next() } else { None });
    let Some(list) = line.and_then(|l| l.as_array()) else { return Vec::new() };
    let words: Vec<&str> = list.iter().filter_map(|v| v.as_str()).collect();
    let Some(per_stripe) = words.get(1).and_then(|n| n.parse::<usize>().ok()) else { return Vec::new() };
    // What the panels leave of the screen.
    let (mut left, mut top, mut wide, mut high) = (0.0, 0.0, size.0, size.1);
    for panel in panels.iter().filter(|p| p.screen == folder.screen) {
        match panel.edge {
            3 => (top, high) = (top + panel.thick, high - panel.thick),
            4 => high -= panel.thick,
            5 => (left, wide) = (left + panel.thick, wide - panel.thick),
            _ => wide -= panel.thick,
        }
    }
    let Some((cell_w, cell_h, icon)) = cell((wide, high), per_stripe, folder) else { return Vec::new() };
    let mut taken = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in words[2.min(words.len())..].chunks_exact(3) {
        let (Ok(stripe), Ok(place)) = (entry[1].parse::<f64>(), entry[2].parse::<f64>()) else { continue };
        let Some(name) = entry[0].strip_prefix("desktop:/") else { continue };
        let (row, col) = if folder.columns { (place, stripe) } else { (stripe, place) };
        let x = if folder.from_right { wide - (col + 1.0) * cell_w } else { col * cell_w };
        let y = row * cell_h;
        if x < 0.0 || x + cell_w > wide + 1.0 || y + cell_h > high + 1.0 || !there(name) || !taken.insert((row as i64, col as i64)) {
            continue;
        }
        // The cell's frame across (a pet's width, near enough), from the top of its picture down.
        let px = |v: f64| (v * scale).round() as i32;
        let (l, r, t) = (screen.x + px(left + x + SMALL), screen.x + px(left + x + cell_w - SMALL), screen.y + px(top + y + 2.0 * SMALL));
        out.push(Surface { id: format!("icon:{}:{name}", folder.screen), left: l, right: r, y: t, whole: (l, r), bottom: t + px(icon) });
    }
    out
}

/// Plasma's screens in its own order, as well as the pet program can tell: the main screen,
/// then the others from the left.
fn in_plasma_order(screens: &[Screen]) -> Vec<Screen> {
    let mut sorted = screens.to_vec();
    sorted.sort_by_key(|s| (!s.primary, s.x, s.y));
    sorted
}

/// Every desktop's icons (see [`icons_of`]).
fn icons(appletsrc: &str, shellrc: &str, screens: &[Screen], scale: f64, there: &dyn Fn(&str) -> bool) -> Vec<Surface> {
    let (folders, panels) = layout(appletsrc, shellrc);
    let screens = in_plasma_order(screens);
    folders.iter().filter_map(|f| Some(icons_of(f, &panels, *screens.get(f.screen)?, scale, there))).flatten().collect()
}

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
}

/// The person's desktop folder: `XDG_DESKTOP_DIR` in `user-dirs.dirs`, or `~/Desktop`.
fn desktop_dir(config: &std::path::Path) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let said = std::fs::read_to_string(config.join("user-dirs.dirs")).ok().and_then(|text| {
        let line = text.lines().find_map(|l| l.trim().strip_prefix("XDG_DESKTOP_DIR="))?.trim_matches('"').to_string();
        Some(match line.strip_prefix("$HOME/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(line),
        })
    });
    Some(said.filter(|p| p.is_absolute()).unwrap_or_else(|| home.join("Desktop")))
}

/// The icons as last read, when, and for which screens.
type Read = (Instant, Vec<Screen>, Vec<Surface>);
static READ: Mutex<Option<Read>> = Mutex::new(None);

/// The desktop's icons a pet can see now, for these screens (`screen_width` is how wide the
/// pet program's whole desktop is): read from Plasma's files every few seconds, less the ones a
/// window is over. None where the desktop isn't Plasma or can't say where its windows are.
pub fn shown(screens: &[Screen], screen_width: f64) -> Vec<Surface> {
    let Some(scale) = crate::pet_tops::scale(screen_width) else { return Vec::new() };
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = read.as_ref().is_some_and(|(at, seen, _)| at.elapsed() < Duration::from_secs(3) && seen == screens);
    if !fresh {
        let found = config_dir()
            .and_then(|config| {
                let applets = std::fs::read_to_string(config.join("plasma-org.kde.plasma.desktop-appletsrc")).ok()?;
                let shell = std::fs::read_to_string(config.join("plasmashellrc")).unwrap_or_default();
                let desktop = desktop_dir(&config)?;
                Some(icons(&applets, &shell, screens, scale, &|name| !name.contains("..") && desktop.join(name).exists()))
            })
            .unwrap_or_default();
        *read = Some((Instant::now(), screens.to_vec(), found));
    }
    let all = read.as_ref().map(|(_, _, icons)| icons.clone()).unwrap_or_default();
    all.into_iter().filter(|s| !crate::pet_tops::covered(screen_width, (s.left, s.y, s.right, s.bottom))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layout file as Plasma 6 writes it: a desktop on the main screen with a folder widget
    /// on it (not a desktop), a bottom panel, and a second screen's desktop.
    const APPLETS: &str = r#"[ActionPlugins][0]
RightButton;NoModifier=org.kde.contextmenu

[Containments][1]
activityId=aaaa
formfactor=0
lastScreen=0
location=0
plugin=org.kde.plasma.folder
wallpaperplugin=org.kde.image

[Containments][1][Applets][52]
lastScreen=-1
plugin=org.kde.plasma.folder

[Containments][1][Applets][52][Configuration][General]
url=file:///home/someone/Projects

[Containments][1][General]
positions={"1920x1080":["7","17","desktop:/Notes.desktop","0","14","desktop:/gone.desktop","0","1","desktop:/Paint.desktop","0","1","desktop:/Game One.desktop","6","16","desktop:/Mail.desktop","2","0"]}
sortMode=-1

[Containments][2]
formfactor=2
lastScreen=0
location=4
plugin=org.kde.panel

[Containments][2][Applets][3]
plugin=org.kde.plasma.kickoff

[Containments][38]
lastScreen=1
plugin=org.kde.plasma.folder

[Containments][38][General]
positions={"1920x1080":["3","17","desktop:/Notes.desktop","1","16"]}
sortMode=-1
"#;
    const SHELL: &str = "[PlasmaViews][Panel 2]\nfloating=0\npanelVisibility=0\n\n[PlasmaViews][Panel 2][Defaults]\nthickness=54\n";

    fn main_screen() -> Screen {
        Screen { x: 0, y: 0, w: 1920, h: 1080, primary: true }
    }

    #[test]
    fn plasmas_layout_file_is_read() {
        let (folders, panels) = layout(APPLETS, SHELL);
        assert_eq!(folders.len(), 2, "the two desktops, not the folder widget on one of them");
        assert_eq!((folders[0].screen, folders[1].screen), (0, 1));
        assert!(folders[0].positions.starts_with("{\"1920x1080\"") && !folders[0].sorted && !folders[0].columns);
        assert_eq!(panels, [Panel { screen: 0, edge: 4, thick: 54.0 }]);
        // A panel that hides takes no room; one with no thickness saved is 44.
        assert!(layout(APPLETS, "[PlasmaViews][Panel 2]\npanelVisibility=1\n").1.is_empty());
        assert_eq!(layout(APPLETS, "").1[0].thick, 44.0);
        // A desktop that Plasma sorts itself (no sortMode=-1) is marked.
        assert!(layout(&APPLETS.replace("sortMode=-1", "sortMode=0"), SHELL).0[0].sorted);
    }

    #[test]
    fn the_cells_are_worked_out_as_plasma_does() {
        // 1920 by 1080 less a 54 panel, 17 to a row: 64 icons in cells 112 by 128 (8 rows).
        assert_eq!(cell((1920.0, 1026.0), 17, &Folder::default()), Some((112.0, 128.0, 64.0)));
        // No panel: the rows are a little taller.
        assert_eq!(cell((1920.0, 1080.0), 17, &Folder::default()), Some((112.0, 135.0, 64.0)));
        // 20 to a row is the 48 icon (Plasma's own example: 96 wide, 108 high).
        assert_eq!(cell((1920.0, 1080.0), 20, &Folder::default()), Some((96.0, 108.0, 48.0)));
        // The size said outright wins over what would fit.
        assert_eq!(cell((1920.0, 1080.0), 17, &Folder { icon_size: Some(3), ..Folder::default() }), Some((96.0, 108.0, 48.0)));
        // In columns the stripe is a column: 8 to a column is the 64 icon again.
        assert_eq!(cell((1920.0, 1026.0), 8, &Folder { columns: true, ..Folder::default() }), Some((112.0, 128.0, 64.0)));
        assert_eq!(cell((1920.0, 1026.0), 0, &Folder::default()), None);
    }

    #[test]
    fn icons_become_small_places_to_stand() {
        let there = |name: &str| name != "gone.desktop";
        let found = icons(APPLETS, SHELL, &[main_screen()], 1.0, &there);
        let at = |name: &str| found.iter().find(|s| s.id == format!("icon:0:{name}")).map(|s| (s.left, s.right, s.y, s.bottom));
        // Row 0, column 14: the cell's frame across, from the top of the picture down.
        assert_eq!(at("Notes.desktop"), Some((14 * 112 + 4, 15 * 112 - 4, 8, 72)));
        assert_eq!(at("Mail.desktop"), Some((4, 108, 2 * 128 + 8, 2 * 128 + 72)));
        assert_eq!(at("Game One.desktop"), Some((16 * 112 + 4, 17 * 112 - 4, 6 * 128 + 8, 6 * 128 + 72)));
        // A file that is gone is left out, and the one that took its cell is there.
        assert_eq!(at("gone.desktop"), None);
        assert!(at("Paint.desktop").is_some());
        assert_eq!(found.len(), 4, "the second screen isn't there");
        assert!(found.iter().all(|s| is_icon(&s.id) && s.whole == (s.left, s.right)));

        // Two screens: the second desktop's icons are on the screen beside the main one (no
        // panel there, so its rows are 135). The main screen need not be the left one.
        let screens = [Screen { x: 0, y: 0, w: 1920, h: 1080, primary: false }, Screen { x: 1920, y: 0, w: 1920, h: 1080, primary: true }];
        let found = icons(APPLETS, SHELL, &screens, 1.0, &there);
        let second = found.iter().find(|s| s.id == "icon:1:Notes.desktop").unwrap();
        assert_eq!((second.left, second.y), (16 * 112 + 4, 135 + 8));
        assert!(found.iter().filter(|s| s.id.starts_with("icon:0:")).all(|s| s.left >= 1920));

        // A pet program with bigger pixels than Plasma's (a scaled screen): everything doubles.
        let big = icons(APPLETS, SHELL, &[Screen { x: 0, y: 0, w: 3840, h: 2160, primary: true }], 2.0, &there);
        assert_eq!(big.iter().find(|s| s.id == "icon:0:Mail.desktop").map(|s| (s.left, s.right, s.y)), Some((8, 216, 528)));

        // Sorted by Plasma, an older Plasma's line, or no line for this screen's size among several: none.
        assert!(icons(&APPLETS.replace("sortMode=-1", "sortMode=0"), SHELL, &[main_screen()], 1.0, &there).is_empty());
        assert!(icons(&APPLETS.replace("{\"1920x1080\":[", "1,17,").replace("]}", ""), SHELL, &[main_screen()], 1.0, &there).is_empty());
        let two = APPLETS.replace("{\"1920x1080\":[\"7\"", "{\"800x600\":[],\"2560x1440\":[\"7\"");
        let on = icons(&two, SHELL, &screens, 1.0, &there);
        assert!(!on.is_empty() && on.iter().all(|s| s.id.starts_with("icon:1:")));
    }
}
