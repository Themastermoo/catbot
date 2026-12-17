//! Where the desktop pets can stand besides the bottom of the screen: the tops of the open
//! windows ([[Catbot Desktop Pet]]).
//!
//! - **KDE Plasma** (Wayland or X11): an app can't see other windows under Wayland, so the pet
//!   program loads a small KWin script (over D-Bus, `org.kde.KWin /Scripting`) that sends it
//!   every normal window's frame on the current desktop whenever one moves, opens, closes or is
//!   activated, by calling `Windows` on the pet program's own D-Bus name
//!   (`org.catbot.Pets.p<pid>`). Its coordinates are KWin's (logical); the pet program runs
//!   under X11, whose may be scaled, so they're scaled by the ratio of the two screens' widths.
//! - **Windows**: the system lists the top-level windows itself (`EnumWindows`).
//! - Elsewhere (another Linux desktop): no window tops, only the bottom of the screen.
//!
//! A surface is a window's top edge where nothing above it in the stacking order covers it.
//! It also carries the window's own left, right and bottom (stage 38.4), so a pet can tell a
//! window's side from where another window merely covers its top.

use std::sync::Mutex;

/// A stretch of a window's top edge a pet can stand on, in the pet window's screen pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    /// The window's own id, to follow it when it moves.
    pub id: String,
    pub left: i32,
    pub right: i32,
    /// The edge's height on the screen (the pet's feet go here).
    pub y: i32,
    /// The whole window (stage 38.4, for its sides): its own left and right, and its bottom.
    /// The stretch ends at a side of the window where `left` or `right` is the window's own.
    pub whole: (i32, i32),
    pub bottom: i32,
}

/// Whether a surface is one of the desktop's icons (stage 38.5, `pet_icons`), not a window top.
pub fn is_icon(id: &str) -> bool {
    id.starts_with("icon:")
}

impl Surface {
    /// A window top with nothing over it: the stretch is the whole top edge.
    #[cfg(test)]
    pub fn of(id: &str, left: i32, right: i32, y: i32, bottom: i32) -> Self {
        Self { id: id.to_string(), left, right, y, whole: (left, right), bottom }
    }
}

/// A window's frame, bottom of the stacking order first, as a backend reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The latest frames, and the width of the screen they're measured on (0: the pet's own).
static FRAMES: Mutex<Option<(Vec<Frame>, f64)>> = Mutex::new(None);

#[cfg(target_os = "linux")]
/// Windows that fill their screen (maximised or full screen): no top to stand on, but they
/// cover what is under them (stage 38.5, for the desktop's icons). In the frames' own pixels.
static FILLING: Mutex<Vec<Frame>> = Mutex::new(Vec::new());

#[cfg(target_os = "linux")]
/// How many of the pet program's pixels one of the desktop's own is, for a pet screen
/// `screen_width` wide; None where the desktop hasn't said where its windows are.
pub fn scale(screen_width: f64) -> Option<f64> {
    let (_, width) = FRAMES.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    Some(if width > 0.0 && screen_width > 0.0 { screen_width / width } else { 1.0 })
}

#[cfg(target_os = "linux")]
/// Whether any window is over a part of the screen (left, top, right, bottom, in the pet
/// program's pixels).
pub fn covered(screen_width: f64, (left, top, right, bottom): (i32, i32, i32, i32)) -> bool {
    let Some(scale) = scale(screen_width) else { return false };
    let frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner()).clone().map(|(f, _)| f).unwrap_or_default();
    let filling = FILLING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    frames.iter().chain(&filling).any(|f| {
        let (x, y, w, h) = (f.x as f64 * scale, f.y as f64 * scale, f.w as f64 * scale, f.h as f64 * scale);
        x < right as f64 && x + w > left as f64 && y < bottom as f64 && y + h > top as f64
    })
}

/// The mouse pointer (stage 29.8, for pouncing): where it is, the width of the screen that's
/// measured on (0: the pet's own), and when it last moved.
static CURSOR: Mutex<Option<(i32, i32, f64, std::time::Instant)>> = Mutex::new(None);

fn keep_cursor(x: i32, y: i32, width: f64) {
    let mut now = CURSOR.lock().unwrap_or_else(|e| e.into_inner());
    let moved = match *now {
        Some((ox, oy, _, at)) if (ox - x).abs() + (oy - y).abs() <= 2 => at,
        _ => std::time::Instant::now(),
    };
    *now = Some((x, y, width, moved));
}

/// Where the mouse pointer is on a screen `screen_width` pixels wide (the pet program's), and
/// how long it has stood still; None where the desktop can't say.
pub fn cursor(screen_width: f64) -> Option<(i32, i32, std::time::Duration)> {
    #[cfg(windows)]
    windows::cursor();
    let (x, y, width, moved) = (*CURSOR.lock().unwrap_or_else(|e| e.into_inner()))?;
    let scale = if width > 0.0 && screen_width > 0.0 { screen_width / width } else { 1.0 };
    Some(((x as f64 * scale) as i32, (y as f64 * scale) as i32, moved.elapsed()))
}

fn keep(frames: Vec<Frame>, width: f64) {
    *FRAMES.lock().unwrap_or_else(|e| e.into_inner()) = Some((frames, width));
}

/// The surfaces now, for a screen `screen_width` pixels wide (the pet program's), or none if
/// this desktop can't say where its windows are.
pub fn surfaces(screen_width: f64) -> Vec<Surface> {
    #[cfg(windows)]
    windows::refresh();
    let Some((frames, width)) = FRAMES.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return Vec::new() };
    let scale = if width > 0.0 && screen_width > 0.0 { screen_width / width } else { 1.0 };
    let frames: Vec<Frame> = frames
        .into_iter()
        .map(|f| Frame { x: (f.x as f64 * scale) as i32, y: (f.y as f64 * scale) as i32, w: (f.w as f64 * scale) as i32, h: (f.h as f64 * scale) as i32, ..f })
        .collect();
    open_tops(&frames)
}

/// Each window's top edge, less what the windows above it cover; pieces too short for a cat
/// (60 pixels) are left out, and so are edges at the very top of the screen.
pub fn open_tops(frames: &[Frame]) -> Vec<Surface> {
    let mut out = Vec::new();
    for (n, frame) in frames.iter().enumerate() {
        if frame.w < 60 || frame.h < 40 || frame.y < 40 {
            continue;
        }
        let mut pieces = vec![(frame.x, frame.x + frame.w)];
        for above in &frames[n + 1..] {
            // A window above covers the edge where it spans it (with room for the cat above).
            if above.y > frame.y || above.y + above.h < frame.y - 60 {
                continue;
            }
            let (a, b) = (above.x, above.x + above.w);
            pieces = pieces
                .into_iter()
                .flat_map(|(l, r)| {
                    if b <= l || a >= r {
                        vec![(l, r)]
                    } else {
                        [(l, a.max(l)), (b.min(r), r)].into_iter().filter(|(x, y)| y > x).collect()
                    }
                })
                .collect();
        }
        for (left, right) in pieces {
            if right - left >= 60 {
                out.push(Surface { id: frame.id.clone(), left, right, y: frame.y, whole: (frame.x, frame.x + frame.w), bottom: frame.y + frame.h });
            }
        }
    }
    out
}

/// Starts listening for where the windows are, if this desktop can say. (`CATBOT_PET_TOPS`, a
/// report as the KWin script sends it, stands in for the desktop: for trying the pets out.)
pub fn start() {
    #[cfg(target_os = "linux")]
    {
        if let Some(report) = std::env::var("CATBOT_PET_TOPS").ok()
            && let Some((frames, width)) = kde::read(&report)
        {
            keep(frames, width);
            *FILLING.lock().unwrap_or_else(|e| e.into_inner()) = kde::filling(&report);
            return;
        }
        kde::start();
    }
}

#[cfg(target_os = "linux")]
mod kde {
    use super::{Frame, keep, keep_cursor};

    /// The KWin script: sends the windows' frames to the pet program on every change.
    const SCRIPT: &str = r#"
const SERVICE = "%SERVICE%";
function all() { return workspace.windowList ? workspace.windowList() : workspace.clientList(); }
function here(w) {
    if (w.onAllDesktops) return true;
    if (w.desktops !== undefined) return w.desktops.indexOf(workspace.currentDesktop) >= 0;
    return w.desktop === workspace.currentDesktop || w.desktop === -1;
}
function send() {
    const out = [];
    const list = all();
    for (let i = 0; i < list.length; i++) {
        const w = list[i];
        if (!w.normalWindow || w.minimized || !here(w)) continue;
        if (String(w.caption) === "Catbot pet") continue;
        const g = w.frameGeometry;
        out.push({ id: String(w.internalId), x: Math.round(g.x), y: Math.round(g.y), w: Math.round(g.width), h: Math.round(g.height), max: (w.maximized || w.fullScreen) ? 1 : 0 });
    }
    callDBus(SERVICE, "/", "org.catbot.Pets", "Windows", JSON.stringify({ width: workspace.workspaceWidth, windows: out }));
}
function watch(w) {
    if (!w) return;
    w.frameGeometryChanged.connect(send);
    if (w.minimizedChanged) w.minimizedChanged.connect(send);
}
const first = all();
for (let i = 0; i < first.length; i++) watch(first[i]);
(workspace.windowAdded || workspace.clientAdded).connect(function (w) { watch(w); send(); });
(workspace.windowRemoved || workspace.clientRemoved).connect(send);
(workspace.windowActivated || workspace.clientActivated).connect(send);
workspace.currentDesktopChanged.connect(send);
send();
// The pointer, for pouncing: at most every tenth of a second.
let lastCursor = 0;
if (workspace.cursorPosChanged) workspace.cursorPosChanged.connect(function () {
    const now = Date.now();
    if (now - lastCursor < 100) return;
    lastCursor = now;
    const c = workspace.cursorPos;
    callDBus(SERVICE, "/", "org.catbot.Pets", "Cursor", JSON.stringify({ width: workspace.workspaceWidth, x: Math.round(c.x), y: Math.round(c.y) }));
});
"#;

    /// The plugin name the script is loaded under (one at a time).
    const PLUGIN: &str = "catbot-pets";

    struct Listener;

    #[zbus::interface(name = "org.catbot.Pets")]
    impl Listener {
        /// The script's report: `{ width, windows: [{ id, x, y, w, h, max }] }`.
        fn windows(&self, report: String) {
            if let Some((frames, width)) = read(&report) {
                keep(frames, width);
                *super::FILLING.lock().unwrap_or_else(|e| e.into_inner()) = filling(&report);
            }
        }

        /// Where the pointer is: `{ width, x, y }`.
        fn cursor(&self, report: String) {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&report) else { return };
            if let (Some(x), Some(y)) = (value["x"].as_i64(), value["y"].as_i64()) {
                keep_cursor(x as i32, y as i32, value["width"].as_f64().unwrap_or(0.0));
            }
        }
    }

    /// The script's report as frames (maximised windows left out: their top is the screen's).
    pub fn read(report: &str) -> Option<(Vec<Frame>, f64)> {
        let value: serde_json::Value = serde_json::from_str(report).ok()?;
        let frames = value["windows"]
            .as_array()?
            .iter()
            .filter(|w| w["max"] != 1)
            .filter_map(|w| Some(Frame { id: w["id"].as_str()?.to_string(), x: w["x"].as_i64()? as i32, y: w["y"].as_i64()? as i32, w: w["w"].as_i64()? as i32, h: w["h"].as_i64()? as i32 }))
            .collect();
        Some((frames, value["width"].as_f64().unwrap_or(0.0)))
    }

    /// The windows in a report that fill their screen (`max`: maximised or full screen).
    pub fn filling(report: &str) -> Vec<Frame> {
        let value: serde_json::Value = serde_json::from_str(report).unwrap_or_default();
        let windows = value["windows"].as_array().cloned().unwrap_or_default();
        windows
            .iter()
            .filter(|w| w["max"] == 1)
            .filter_map(|w| Some(Frame { id: w["id"].as_str()?.to_string(), x: w["x"].as_i64()? as i32, y: w["y"].as_i64()? as i32, w: w["w"].as_i64()? as i32, h: w["h"].as_i64()? as i32 }))
            .collect()
    }

    /// On KDE Plasma: serves `org.catbot.Pets.p<pid>` and loads the script into KWin. Anything
    /// failing leaves the pets on the bottom of the screen.
    pub fn start() {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().contains("KDE")) || std::env::var_os("KDE_FULL_SESSION").is_some();
        if !kde {
            return;
        }
        std::thread::spawn(|| {
            if let Err(err) = zbus::block_on(run()) {
                eprintln!("catbot: the pets can't see the windows (KWin): {err}");
            }
        });
    }

    async fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let service = format!("org.catbot.Pets.p{}", std::process::id());
        let conn = zbus::connection::Builder::session().name(service.clone()).serve_at("/", Listener).build().await?;
        let file = std::env::temp_dir().join(format!("catbot-pets-{}.js", std::process::id()));
        std::fs::write(&file, SCRIPT.replace("%SERVICE%", &service))?;
        // An earlier pet program's script goes first.
        let _ = conn.call_method(Some("org.kde.KWin"), "/Scripting", Some("org.kde.kwin.Scripting"), "unloadScript", &(PLUGIN,)).await;
        let path = file.to_string_lossy().to_string();
        let loaded = conn.call_method(Some("org.kde.KWin"), "/Scripting", Some("org.kde.kwin.Scripting"), "loadScript", &(path.as_str(), PLUGIN)).await?;
        let id: i32 = loaded.body().deserialize()?;
        // Plasma 6 keeps a script at /Scripting/Script<id>, Plasma 5 at /<id>.
        let mut ran = false;
        for object in [format!("/Scripting/Script{id}"), format!("/{id}")] {
            if conn.call_method(Some("org.kde.KWin"), object.as_str(), Some("org.kde.kwin.Script"), "run", &()).await.is_ok() {
                ran = true;
                break;
            }
        }
        let _ = std::fs::remove_file(&file);
        if !ran {
            return Err("KWin didn't run the script".into());
        }
        // Serving, for as long as the pets are out.
        std::future::pending::<()>().await;
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use super::{Frame, keep, keep_cursor};

    /// Where the pointer is now.
    pub fn cursor() {
        let mut at = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) } != 0 {
            keep_cursor(at.x, at.y, 0.0);
        }
    }
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible, IsZoomed, WS_EX_TOOLWINDOW,
    };

    /// Lists the visible top-level windows (top of the stacking order first, as Windows gives
    /// them; kept bottom first).
    pub fn refresh() {
        let mut found: Vec<Frame> = Vec::new();
        unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
            let found = unsafe { &mut *(data as *mut Vec<Frame>) };
            unsafe {
                if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
                    return 1;
                }
                if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0 {
                    return 1;
                }
                let mut cloaked: u32 = 0;
                if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut _, 4) == 0 && cloaked != 0 {
                    return 1;
                }
                let mut title = [0u16; 64];
                let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
                if n <= 0 || String::from_utf16_lossy(&title[..n as usize]) == "Catbot pet" {
                    return 1;
                }
                let mut rect: RECT = std::mem::zeroed();
                if GetWindowRect(hwnd, &mut rect) == 0 {
                    return 1;
                }
                found.push(Frame { id: format!("{:x}", hwnd as usize), x: rect.left, y: rect.top, w: rect.right - rect.left, h: rect.bottom - rect.top });
            }
            1
        }
        unsafe {
            EnumWindows(Some(each), &mut found as *mut Vec<Frame> as LPARAM);
        }
        found.reverse();
        keep(found, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: &str, x: i32, y: i32, w: i32, h: i32) -> Frame {
        Frame { id: id.into(), x, y, w, h }
    }

    #[test]
    fn a_window_above_covers_part_of_the_edge_below() {
        // An editor, and a smaller window over its top edge's middle.
        let tops = open_tops(&[frame("editor", 100, 300, 800, 400), frame("dialog", 400, 250, 200, 200)]);
        assert_eq!(tops, [
            Surface { id: "editor".into(), left: 100, right: 400, y: 300, whole: (100, 900), bottom: 700 },
            Surface { id: "editor".into(), left: 600, right: 900, y: 300, whole: (100, 900), bottom: 700 },
            Surface::of("dialog", 400, 600, 250, 450),
        ]);
        // (the editor's own sides are the first stretch's left and the second's right)
        // A window lower down doesn't cover it; tiny windows and the top of the screen don't count.
        assert_eq!(open_tops(&[frame("a", 0, 200, 300, 300), frame("b", 0, 400, 300, 300)]).len(), 2);
        assert!(open_tops(&[frame("tiny", 0, 200, 40, 300), frame("top", 0, 10, 500, 300)]).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_kwin_script_s_report_is_read() {
        let (frames, width) = kde::read(r#"{"width": 1920, "windows": [{"id": "{a}", "x": 10, "y": 200, "w": 600, "h": 400, "max": 0}, {"id": "{b}", "x": 0, "y": 0, "w": 1920, "h": 1040, "max": 1}]}"#).unwrap();
        assert_eq!((frames.len(), width), (1, 1920.0));
        assert_eq!(frames[0], frame("{a}", 10, 200, 600, 400));
    }

    #[test]
    fn the_pointer_is_scaled_and_its_stillness_kept() {
        keep_cursor(500, 400, 1000.0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        keep_cursor(501, 400, 1000.0);
        let (x, y, still) = cursor(2000.0).unwrap();
        assert_eq!((x, y), (1002, 800));
        assert!(still >= std::time::Duration::from_millis(25), "a pixel's nudge isn't a move");
        keep_cursor(700, 400, 1000.0);
        assert!(cursor(2000.0).unwrap().2 < std::time::Duration::from_millis(25));
    }

    #[test]
    fn frames_are_scaled_to_the_pet_screen() {
        keep(vec![frame("w", 100, 300, 400, 300)], 1000.0);
        assert_eq!(surfaces(2000.0), [Surface::of("w", 200, 1000, 600, 1200)]);
    }
}
