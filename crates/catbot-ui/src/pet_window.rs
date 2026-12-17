//! The desktop pets themselves: with the Linux or Windows app's window closed, each bot ticked as
//! a pet is a small transparent window that walks about the desktop ([[Catbot Desktop Pet]]).
//!
//! - **When**: closing the main window with pets ticked starts this same program again with
//!   `--pets` (`come_out`), then the app closes as usual. Opening Catbot again (from a pet, or
//!   the app's menu entry) sends them home: the new app ends the pet program it finds in
//!   `pets.pid` (`bring_home`).
//! - **Where**: an ordinary Wayland window can't place itself, so on a Wayland desktop the pet
//!   program runs under X11 (XWayland, which KDE Plasma and GNOME include), where it can. On
//!   Windows and X11 desktops it runs as it is.
//! - **What it does**: walks along the bottom of the screen above the taskbar, stops, sits, now
//!   and then lies down to sleep; stands and bobs while its bot works and hops when the bot
//!   needs the person. Drag it to put it somewhere (it drops back to the ground). Click it for a
//!   small chat beside it (it waves hello); right-click for Chat, Open Catbot and Send home.
//! - **Stage 29.8**: at work it sits at what its bot is doing (a laptop on a desk for code, a
//!   drafting table for design, a book for looking things up); a job done gets a happy hop;
//!   sitting, it washes its face now and then; it yawns before a nap and stretches and yawns on
//!   waking; and when the mouse pointer rests on the ground near it, it crouches, wiggles and
//!   pounces (KDE Plasma and Windows, where the pet can see the pointer).
//! - **Stage 31**: left with nothing to do for a long while it curls up for a proper nap, and
//!   wakes when its bot starts work (or after a good sleep); carried, it dangles by the scruff
//!   and swings behind the hand; standing about, now and then it chases its tail; sitting, it
//!   looks around.
//!
//! - **Stage 38.1**: the right-click menu has a row of tricks (`TRICKS`): wave, stretch, yawn,
//!   happy hop, chase its tail, wash, look around, sit, lie down, take a nap. Moo's choice
//!   (2026-12-16): the pet does the one picked once, then carries on with its own life.
//! - **Stage 38.3**: four more tricks (paw at it, roll over, make biscuits or scratch an itch,
//!   zoomies); and unasked, now and then it paws at nothing, rolls over, tucks up as a loaf,
//!   or gets the zoomies: a couple of runs along its floor and a skid to a stop.
//! - **Stage 38.4**: windows are more than a floor. A pet runs to a window's side and climbs it,
//!   hangs from the top corner a moment and pulls itself up (`Wall`, `holds`); at the end of a
//!   window top it may turn round and let itself down over the side to hang, then drop or come
//!   back up; or run and jump to the next window top across a gap (`across`). When the window it
//!   stands on moves it rides along, legs wide and wobbling (`Act::Ride`).
//! - **Stage 38.5** (KDE Plasma): the desktop's icons are small places to stand (`pet_icons`). A
//!   pet jumps up onto one, paws at it, sits or loafs there, jumps from icon to icon, and hops
//!   down again. Icons under a window aren't there for it.
//!
//! One program holds every pet, each its own window; sending the last one home ends it.

use std::path::PathBuf;
use std::time::Duration;

use dioxus::desktop::tao::dpi::{LogicalSize, PhysicalPosition};
use dioxus::desktop::{Config, WindowBuilder};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::api;

/// The pet's window, in logical pixels: the cat and a little air above it.
const PET: (f64, f64) = (104.0, 96.0);
/// The window with its chat open.
const CHAT: (f64, f64) = (340.0, 430.0);
/// Room left at the bottom of the screen for a taskbar or panel (an app can't ask where it is).
const TASKBAR: f64 = 48.0;
/// Walking speed, in logical pixels a second: the art's stride (33 of its 96 units a 0.8 s step)
/// at its drawn size, so the paws don't slide.
const WALK: f64 = 26.0;
/// How often the pet moves, and how long it goes at most without asking after its bot (it asks
/// whenever the main window hears its bot changed: `bot_changed`).
const TICK: Duration = Duration::from_millis(33);
const ASK_EVERY: Duration = Duration::from_secs(60);

/// Word to the pets that a bot changed (started, finished, is at something else, has a reply),
/// from the main window's live "bot" frames: a pet asks after its bot then, not on a timer.
static NEWS: std::sync::OnceLock<tokio::sync::broadcast::Sender<String>> = std::sync::OnceLock::new();

fn news() -> &'static tokio::sync::broadcast::Sender<String> {
    NEWS.get_or_init(|| tokio::sync::broadcast::channel(64).0)
}

/// Tells the pets that this bot changed.
pub fn bot_changed(bot_id: &str) {
    // No pets, no listeners: nothing to do.
    if news().receiver_count() > 0 {
        let _ = news().send(bot_id.to_string());
    }
}

/// The styles the pet windows need (the same files as the app's).
const STYLES: Asset = asset!("/assets/tailwind.css");
const MASCOT_STYLES: Asset = asset!("/assets/mascots.css");
const PET_STYLES: Asset = asset!("/assets/pet.css");

/// One pet, as `GET /api/pets` gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct PetInfo {
    pub bot_id: String,
    pub name: String,
    pub color: String,
    pub mark: String,
}

impl PetInfo {
    fn from_wire(wire: &Value) -> Option<PetInfo> {
        Some(PetInfo {
            bot_id: wire["botId"].as_str()?.to_string(),
            name: wire["name"].as_str().unwrap_or("Bot").to_string(),
            color: wire["color"].as_str().unwrap_or("blue").to_string(),
            mark: wire["mark"].as_str().unwrap_or("cat-head").to_string(),
        })
    }
}

/// Where the pet program writes its process id, beside the app's other files.
fn pid_file() -> Option<PathBuf> {
    crate::drafts::file()?.parent().map(|dir| dir.join("pets.pid"))
}

/// Lets the pets out: starts this program again with `--pets`. Under Wayland it runs on X11
/// (XWayland), where a window may place itself.
pub fn come_out() {
    let Ok(program) = std::env::current_exe() else { return };
    let mut command = std::process::Command::new(program);
    command.arg("--pets");
    if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        command.env("GDK_BACKEND", "x11");
    }
    if let Err(err) = command.spawn() {
        eprintln!("catbot: couldn't let the pets out: {err}");
    }
}

/// Sends the pets home: ends the pet program, if one is running.
pub fn bring_home() {
    let Some(file) = pid_file() else { return };
    let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|p| p.trim().parse::<u32>().ok()) else { return };
    let _ = std::fs::remove_file(&file);
    if pid == std::process::id() {
        return;
    }
    let ended = if cfg!(windows) {
        std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output()
    } else {
        std::process::Command::new("kill").arg(pid.to_string()).output()
    };
    if ended.is_ok_and(|o| o.status.success()) {
        // Its own Catbot (the Windows app's) goes with it; give it a moment.
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Opens Catbot's main window again (a fresh app) and ends the pets.
fn open_catbot() {
    if let Ok(program) = std::env::current_exe() {
        let mut command = std::process::Command::new(program);
        command.env_remove("GDK_BACKEND");
        let _ = command.spawn();
    }
    if let Some(file) = pid_file() {
        let _ = std::fs::remove_file(file);
    }
    std::process::exit(0);
}

/// A pet window's settings: small, see-through, undecorated, above the other windows and out
/// of the taskbar.
fn window_config() -> Config {
    let mut window = WindowBuilder::new()
        .with_title("Catbot pet")
        .with_transparent(true)
        .with_decorations(false)
        .with_always_on_top(true)
        // Resizable, as GTK sizes a fixed-size window to the webview's natural size (200 pixels a
        // side); held to its size by its limits instead (and it has no edges to drag).
        .with_resizable(true)
        .with_inner_size(LogicalSize::new(PET.0, PET.1))
        .with_min_inner_size(LogicalSize::new(PET.0, PET.1))
        .with_max_inner_size(LogicalSize::new(PET.0, PET.1));
    #[cfg(target_os = "linux")]
    {
        use dioxus::desktop::tao::platform::unix::WindowBuilderExtUnix;
        window = window.with_skip_taskbar(true);
    }
    #[cfg(windows)]
    {
        use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
        // No shadow: it gives the window a Windows 11 frame, a rounded white box behind the pet
        // (stage 37.3).
        window = window.with_skip_taskbar(true).with_undecorated_shadow(false);
    }
    Config::new()
        .with_window(window)
        .with_menu(None)
        .with_background_color((0, 0, 0, 0))
        .with_custom_head("<style>html,body,#main{background:transparent!important;margin:0;overflow:hidden;user-select:none}</style>".into())
}

/// The pet program: one window per pet. Started by `come_out`.
pub fn launch() {
    if let Some(file) = pid_file() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, std::process::id().to_string());
    }
    // The Windows app's own Catbot stops with the app that closed; this program starts its own
    // once that one has gone.
    if crate::link::has_own() {
        std::thread::sleep(Duration::from_millis(1500));
        crate::local::start();
    }
    crate::pet_tops::start();
    dioxus::LaunchBuilder::desktop().with_cfg(window_config()).launch(Pets);
}

/// The first window: finds the pets, opens a window for each but the first, and is the first.
#[component]
fn Pets() -> Element {
    let pets = use_resource(|| async {
        let found = api::get("/api/pets").await.ok()?;
        Some(found["pets"].as_array()?.iter().filter_map(PetInfo::from_wire).collect::<Vec<_>>())
    });
    let found = pets.read().clone();
    match found {
        None => rsx! {},
        Some(Some(all)) if !all.is_empty() => {
            let first = all[0].clone();
            let others = all[1..].to_vec();
            rsx! { Opener { others } Pet { pet: first, index: 0 } }
        }
        // No pets (or no Catbot to ask): nothing to do.
        Some(_) => std::process::exit(0),
    }
}

/// Opens the other pets' windows, once.
#[component]
fn Opener(others: Vec<PetInfo>) -> Element {
    use_hook(move || {
        let desktop = dioxus::desktop::window();
        for (n, pet) in others.into_iter().enumerate() {
            let dom = VirtualDom::new_with_props(Pet, PetProps { pet, index: n + 1 });
            let _ = desktop.new_window(dom, window_config());
        }
    });
    rsx! {}
}

/// Discrete reactive pose state (no continuous physics floats inside, so physics ticks
/// never trigger 30 FPS Dioxus re-renders).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Walk,
    Idle,
    Sit,
    Sleep,
    /// The long nap (stage 31): curled up after a long while with nothing to do, until its bot
    /// starts work or it has slept enough.
    Nap,
    Fall,
    Carried,
    Leap,
    Land,
    Chat,
    Crouch,
    Pounce,
    /// Stage 38: flat out along its floor (zoomies, or up to an edge or a wall).
    Run,
    /// Up a window's side.
    Climb,
    /// By its front paws from a window's top corner.
    Hang,
    /// From hanging to standing on top; and the same backwards, down over the edge.
    PullUp,
    LetDown,
    /// The window it stands on is moving under it.
    Ride,
    /// The cat tucked into a loaf (it kneads first); the dog scratches an itch and sits.
    Loaf,
}

/// What a run leads to (stage 38).
#[derive(Clone, Copy, Debug, PartialEq)]
enum After {
    /// Zoomies: round and back again, this many more times, then a skid to a stop.
    Zoom(u8),
    /// Up the wall it ran to.
    Climb,
    /// Round, and down over the edge it ran to.
    LetDown,
    /// A leap from the edge to where the pet's window goes on the far side of a gap.
    Jump((i32, i32)),
}

/// Continuous physics parameters kept locally inside the animation loop.
#[derive(Clone, Copy, Debug)]
enum Motion {
    Fall(f64),
    Carried(i32, i32, f64),
    Leap((i32, i32), (i32, i32), f64),
    Land(f64),
    Crouch(f64, i32),
    Pounce((i32, i32), (i32, i32), f64),
    /// Running to where the window's left goes, and what then.
    Run(i32, After),
    Climb,
    /// Seconds left hanging, and whether it then pulls itself up (or lets go).
    Hang(f64, bool),
    PullUp((i32, i32), (i32, i32), f64),
    LetDown((i32, i32), (i32, i32), f64),
}

/// How fast a pet runs and climbs (CSS pixels a second); the strips play to match.
const RUN: f64 = 110.0;
const CLIMB: f64 = 46.0;
/// The most a pet climbs, the least, and how far it goes for a wall (CSS pixels).
const CLIMB_MOST: f64 = 560.0;
const CLIMB_LEAST: f64 = 70.0;
const WALL_REACH: f64 = 520.0;
/// How far over its feet a window's side may end for a pet to hop up onto it (CSS pixels).
const WALL_HOP: f64 = 240.0;
/// The gaps a pet jumps from one window top to the next, and how much higher or lower the far
/// side may be (CSS pixels).
const GAP: (f64, f64) = (12.0, 300.0);
const GAP_RISE: f64 = 130.0;
/// How far a pet jumps from one desktop icon to another (CSS pixels).
const ICON_HOP: f64 = 300.0;
/// How long a run of the zoomies is at most (CSS pixels), and how long a pet wobbles on after
/// the window under it stops (seconds).
const ZOOM: f64 = 420.0;
const RIDE: f64 = 0.7;

/// Where the wall and the ledge are in the pet's picture (the sheets' list says; CSS pixels in
/// the 96 by 80 frame): the wall's line while it climbs, the ledge's corner while it hangs, where
/// that corner is once it has pulled itself up, and the ground line.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Holds {
    wall: f64,
    hang: (f64, f64),
    top: (f64, f64),
    ground: f64,
}

fn holds(dog: bool) -> Option<Holds> {
    let m = manifest(dog);
    let pair = |v: &Value| Some((v[0].as_f64()?, v[1].as_f64()?));
    Some(Holds { wall: m["climb"]["wall_css_x"].as_f64()?, hang: pair(&m["hang"]["corner_css"])?, top: pair(&m["pull_up"]["to_css"])?, ground: m["ground_css_y"].as_f64()? })
}

/// A window's side a pet is on or making for: the window, where the side is across the screen,
/// where the window's top is, and which side. On the left side the pet faces right.
#[derive(Clone, Debug, PartialEq)]
struct Wall {
    id: String,
    edge: i32,
    top: i32,
    /// Where the side ends, down the screen: a pet under it hops up to it first.
    bottom: i32,
    left_side: bool,
}

impl Wall {
    fn facing_left(&self) -> bool {
        !self.left_side
    }

    /// Where the pet's window goes to climb it, to hang from its top, and once stood on top.
    fn climbing(&self, holds: &Holds, scale: f64) -> i32 {
        window_x(self.edge, holds.wall, self.facing_left(), scale)
    }

    fn hanging(&self, holds: &Holds, h: i32, scale: f64) -> (i32, i32) {
        (window_x(self.edge, holds.hang.0, self.facing_left(), scale), self.top - h + ((holds.ground - holds.hang.1) * scale).round() as i32)
    }

    fn on_top(&self, holds: &Holds, h: i32, scale: f64) -> (i32, i32) {
        (window_x(self.edge, holds.top.0, self.facing_left(), scale), self.top - h)
    }
}

/// Where the pet's window goes (its left) for the point `css_x` of its picture to be at `x` on
/// the screen. The picture is 96 wide in the middle of the window, and mirrored facing left.
fn window_x(x: i32, css_x: f64, facing_left: bool, scale: f64) -> i32 {
    let side = (PET.0 - 96.0) / 2.0;
    let inset = if facing_left { PET.0 - side - css_x } else { side + css_x };
    x - (inset * scale).round() as i32
}

/// A point `t` of the way along a straight line.
fn along(from: (i32, i32), to: (i32, i32), t: f64) -> (i32, i32) {
    let t = t.clamp(0.0, 1.0);
    ((from.0 as f64 + (to.0 - from.0) as f64 * t).round() as i32, (from.1 as f64 + (to.1 - from.1) as f64 * t).round() as i32)
}

/// The side of a window a pet on `p` meets when it walks off that way: the window's own side
/// (not where another window covers its top), with a drop under it.
fn side_of(surfaces: &[crate::pet_tops::Surface], p: &Perch, going_left: bool, drop: i32) -> Option<Wall> {
    let s = surfaces.iter().find(|s| !is_icon(&s.id) && s.id == p.id && s.left == p.left && s.right == p.right)?;
    let own = if going_left { s.left == s.whole.0 } else { s.right == s.whole.1 };
    (own && s.bottom - s.y >= drop).then(|| Wall { id: s.id.clone(), edge: if going_left { s.left } else { s.right }, top: s.y, bottom: s.bottom, left_side: going_left })
}

/// A window's side to climb, for a pet whose middle is at `x` with its feet at `feet`: the top
/// `least` to `most` over its feet, the side coming down to its feet or to within a `hop` over
/// them, within `reach` across. Picked by `roll` (0..1).
fn wall_near(surfaces: &[crate::pet_tops::Surface], x: i32, feet: i32, reach: i32, (least, most): (i32, i32), hop: i32, roll: f64) -> Option<Wall> {
    let mut walls = Vec::new();
    for s in surfaces {
        if is_icon(&s.id) || feet - s.y < least || feet - s.y > most || s.bottom < feet - hop {
            continue;
        }
        for (edge, own, left_side) in [(s.left, s.left == s.whole.0, true), (s.right, s.right == s.whole.1, false)] {
            if own && (edge - x).abs() <= reach {
                walls.push(Wall { id: s.id.clone(), edge, top: s.y, bottom: s.bottom, left_side });
            }
        }
    }
    let n = walls.len();
    (n > 0).then(|| walls.swap_remove(((n as f64 * roll) as usize).min(n - 1)))
}

/// The window top across a gap from the edge of the one the pet is on, the way it is going: the
/// nearest whose gap is within `gap` and whose height is within `rise` of this one, with room
/// for the pet (`half` its width).
fn across(surfaces: &[crate::pet_tops::Surface], p: &Perch, going_left: bool, gap: (i32, i32), rise: i32, half: i32) -> Option<Perch> {
    surfaces
        .iter()
        .filter(|s| !is_icon(&s.id) && (s.y - p.feet).abs() <= rise && s.right - s.left >= half * 2 + 10)
        .map(|s| (if going_left { p.left - s.right } else { s.left - p.right }, s))
        .filter(|(g, _)| *g >= gap.0 && *g <= gap.1)
        .min_by_key(|(g, _)| *g)
        .map(|(_, s)| Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y })
}

use crate::pet_tops::is_icon;

/// A desktop icon to jump onto (stage 38.5), for a pet whose middle is at `x` with its feet at
/// `feet`. From an icon (`on`), another within `hop` of it, any way; from the floor or a window
/// top, one higher up, within `reach` across and twice that up. Picked by `roll` (0..1).
fn icon_near(surfaces: &[crate::pet_tops::Surface], on: Option<&Perch>, x: i32, feet: i32, reach: i32, hop: i32, roll: f64) -> Option<Perch> {
    let from_icon = on.is_some_and(|p| is_icon(&p.id));
    let near: Vec<&crate::pet_tops::Surface> = surfaces
        .iter()
        .filter(|s| is_icon(&s.id) && on.is_none_or(|p| p.id != s.id))
        .filter(|s| {
            let (across, up) = (((s.left + s.right) / 2 - x).abs(), feet - s.y);
            if from_icon { across <= hop && up.abs() <= hop } else { across <= reach && up >= 30 && up <= reach * 2 }
        })
        .collect();
    let s = near.get(((near.len() as f64 * roll) as usize).min(near.len().saturating_sub(1)))?;
    Some(Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y })
}

/// The screens, for finding the desktop's icons on them.
#[cfg(target_os = "linux")]
fn screens(desktop: &dioxus::desktop::DesktopContext) -> Vec<crate::pet_icons::Screen> {
    let main = desktop.window.primary_monitor().map(|m| (m.position().x, m.position().y));
    desktop
        .window
        .available_monitors()
        .map(|m| crate::pet_icons::Screen { x: m.position().x, y: m.position().y, w: m.size().width as i32, h: m.size().height as i32, primary: main == Some((m.position().x, m.position().y)) })
        .collect()
}

/// Where a run of the zoomies ends: `far` on from `x` the way it faces, or the end of its floor
/// (`lo` to `hi`, for the window's left). None with no room to run that way.
fn zoom_to(x: i32, lo: i32, hi: i32, going_left: bool, far: i32) -> Option<i32> {
    let to = if going_left { (x - far).max(lo) } else { (x + far).min(hi) };
    ((to - x).abs() >= far / 4).then_some(to)
}

/// How long a pounce takes, and how often a pet may pounce (seconds).
const POUNCE: f64 = 0.45;
const POUNCE_EVERY: f64 = 25.0;

/// How long a pet is left with nothing to do before the long nap, and how long the nap lasts
/// at least and at most when nothing wakes it (seconds).
const NAP_AFTER: f64 = 300.0;
const NAP_FOR: (f64, f64) = (240.0, 480.0);

/// Whether the long nap is due: its bot idle, nothing playing, on its feet or resting, and
/// `quiet` seconds gone by since anything last happened.
fn nap_due(quiet: f64, now: Act, busy: bool, playing: bool) -> bool {
    !busy && !playing && quiet >= NAP_AFTER && matches!(now, Act::Walk | Act::Idle | Act::Sit | Act::Sleep | Act::Loaf)
}

/// The little extra a pet does instead of its next move, by `roll` (0..1): sitting, it washes
/// its face or looks around; standing about, now and then it chases its tail.
fn aside(now: Act, roll: f64) -> Option<&'static str> {
    match now {
        Act::Sit if roll < 0.3 => Some("groom"),
        Act::Sit if roll < 0.6 => Some("look"),
        Act::Idle | Act::Walk if roll < 0.12 => Some("chase"),
        // Stage 38: a paw at something only it can see; a roll on its back.
        Act::Idle | Act::Walk if roll < 0.19 => Some("paw"),
        Act::Idle | Act::Walk if roll < 0.23 => Some("roll"),
        _ => None,
    }
}

/// A trick the person can ask for from the pet's menu (stage 38.1): what the menu calls it for a
/// cat and for a dog (whose sheets differ: a play bow for the tail chase, a head tilt for the
/// wash), what the pet does for it, and the one-shot pose it plays, if any.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trick {
    cat: &'static str,
    dog: &'static str,
    act: Act,
    pose: Option<&'static str>,
}

impl Trick {
    pub fn label(&self, dog: bool) -> &'static str {
        if dog { self.dog } else { self.cat }
    }
}

pub const TRICKS: [Trick; 14] = [
    Trick { cat: "Wave", dog: "Wave", act: Act::Idle, pose: Some("wave") },
    Trick { cat: "Stretch", dog: "Stretch", act: Act::Idle, pose: Some("stretch") },
    Trick { cat: "Yawn", dog: "Yawn", act: Act::Idle, pose: Some("yawn") },
    Trick { cat: "Happy hop", dog: "Happy hop", act: Act::Idle, pose: Some("happy") },
    Trick { cat: "Chase its tail", dog: "Play bow", act: Act::Idle, pose: Some("chase") },
    Trick { cat: "Wash", dog: "Tilt its head", act: Act::Sit, pose: Some("groom") },
    Trick { cat: "Look around", dog: "Look around", act: Act::Sit, pose: Some("look") },
    Trick { cat: "Sit", dog: "Sit", act: Act::Sit, pose: None },
    Trick { cat: "Lie down", dog: "Lie down", act: Act::Sleep, pose: None },
    Trick { cat: "Take a nap", dog: "Take a nap", act: Act::Nap, pose: None },
    // Stage 38.3.
    Trick { cat: "Paw at it", dog: "Paw at it", act: Act::Idle, pose: Some("paw") },
    Trick { cat: "Roll over", dog: "Roll over", act: Act::Idle, pose: Some("roll") },
    Trick { cat: "Make biscuits", dog: "Scratch an itch", act: Act::Loaf, pose: None },
    Trick { cat: "Zoomies", dog: "Zoomies", act: Act::Run, pose: None },
];

/// How long a pet stays at a trick before it carries on with its own life (seconds): the pose's
/// length and a moment after it; a rest lasts a while, a nap as long as naps do (`roll`, 0..1).
fn trick_seconds(trick: &Trick, played: f64, roll: f64) -> f64 {
    match trick.act {
        Act::Nap => NAP_FOR.0 + roll * (NAP_FOR.1 - NAP_FOR.0),
        Act::Sleep => 20.0 + roll * 20.0,
        Act::Sit => played + 6.0 + roll * 6.0,
        // Kneading, then a while as a loaf (the dog: its scratch, and a sit after it).
        Act::Loaf => played + 6.0 + roll * 8.0,
        _ => played + 1.5,
    }
}

/// Which way a carried pet swings: -1 when the hand moves it left, 1 right, 0 when it has moved
/// less than `least` pixels since the last look.
fn swing(dx: i32, least: i32) -> i8 {
    if dx.abs() < least.max(1) { 0 } else { dx.signum() as i8 }
}

/// How the swing shows on the picture (`data-lean`): the body trails behind the hand, so going
/// the way the cat faces it leans "back", going the other way "fore".
fn lean_name(swing: i8, facing_left: bool) -> &'static str {
    match (swing, facing_left) {
        (0, _) => "",
        (1, false) | (-1, true) => "back",
        _ => "fore",
    }
}

/// How long a one-shot pose plays: its way in, or two rounds of a loop (the happy hop).
fn play_seconds(dog: bool, pose: &str) -> f64 {
    let first = first_of(dog, pose);
    match anim(dog, &first) {
        Some(a) if a.looped => a.seconds * 2.0,
        Some(a) => a.seconds,
        None => 0.0,
    }
}

/// How long a leap takes, and a landing.
const LEAP: f64 = 0.7;
const LANDING: f64 = 0.71;

/// Where a leap is `t` of the way: straight across, up and over in an arc at least `lift` high.
fn arc(from: (i32, i32), to: (i32, i32), t: f64, lift: f64) -> (i32, i32) {
    let t = t.clamp(0.0, 1.0);
    let x = from.0 as f64 + (to.0 - from.0) as f64 * t;
    let rise = (from.1 - to.1).max(0) as f64 * 0.3 + lift;
    let y = from.1 as f64 + (to.1 - from.1) as f64 * t - 4.0 * rise * t * (1.0 - t);
    (x.round() as i32, y.round() as i32)
}

/// Where a pet stands: a window's top edge (by the window's id), or the bottom of the screen.
#[derive(Clone, Debug, PartialEq)]
struct Perch {
    id: String,
    left: i32,
    right: i32,
    /// Where its feet go.
    feet: i32,
}

/// The first surface under a pet's feet at `x` (its middle), from `feet` down, if any.
fn below(surfaces: &[crate::pet_tops::Surface], x: i32, feet: i32) -> Option<Perch> {
    surfaces
        .iter()
        .filter(|s| s.left <= x && x <= s.right && s.y >= feet)
        .min_by_key(|s| s.y)
        .map(|s| Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y })
}

/// A window top within a leap of a pet whose middle is at `x`, feet at `feet`: up to `reach`
/// across and at least 40 up, picked by `roll` (0..1). Gives where to land (the pet's middle) and
/// the surface.
fn leap_to(surfaces: &[crate::pet_tops::Surface], x: i32, feet: i32, reach: i32, half: i32, roll: f64) -> Option<(i32, Perch)> {
    let near: Vec<&crate::pet_tops::Surface> = surfaces
        .iter()
        .filter(|s| !is_icon(&s.id) && s.right - s.left >= half * 2 + 10 && s.y < feet - 40 && feet - s.y < reach * 2 && (x.clamp(s.left + half, s.right - half) - x).abs() <= reach)
        .collect();
    let s = near.get(((near.len() as f64) * roll) as usize % near.len().max(1))?;
    let land = x.clamp(s.left + half, s.right - half);
    Some((land, Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y }))
}

/// The pet's pose for its picture (`data-pet` on Fable's cat; the stand-in cat maps it). At
/// work it sits at what its bot is doing (stage 29.8): a laptop, a drafting table or a book.
fn pose(act: Act, mood: &str, doing: Option<&str>) -> &'static str {
    match act {
        Act::Crouch => "crouch",
        Act::Pounce => "jump",
        Act::Walk => "walk",
        Act::Sit => "sit",
        Act::Sleep => "sleep",
        Act::Nap => "nap",
        Act::Leap => "jump",
        Act::Fall => "air",
        Act::Land => "land",
        // Carried by the scruff, swinging (stage 31; `drag` was the quieter hang before it).
        Act::Carried => "dangle",
        Act::Run => "run",
        Act::Climb => "climb",
        Act::Hang => "hang",
        Act::PullUp => "pull_up",
        // The pull up, played backwards (`PetSprite` knows).
        Act::LetDown => "let_down",
        Act::Ride => "wobble",
        Act::Loaf => "loaf",
        Act::Chat | Act::Idle => match mood {
            "working" => match doing {
                Some("coding") => "coding",
                Some("designing") => "designing",
                Some("researching") => "researching",
                _ => "working",
            },
            "waiting" => "waiting",
            _ => "idle",
        },
    }
}

/// A small random number, 0..1, from a running seed (xorshift).
fn chance(seed: &mut u64) -> f64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed % 10_000) as f64 / 10_000.0
}

/// The bottom of the screen the window is on, above the taskbar: (left, right, ground), in
/// physical pixels, the ground being where the window's top goes (for the window as big as it
/// actually is).
fn screen(desktop: &dioxus::desktop::DesktopContext) -> (i32, i32, i32) {
    let window = &desktop.window;
    let monitor = window.current_monitor().or_else(|| window.primary_monitor());
    let Some(monitor) = monitor else { return (0, 1280, 700) };
    let (pos, size, scale) = (monitor.position(), monitor.size(), monitor.scale_factor());
    let ground = pos.y + size.height as i32 - (TASKBAR * scale) as i32 - window.outer_size().height as i32;
    (pos.x, pos.x + size.width as i32, ground)
}

/// How wide the desktop is, across all its screens (what the window tops are measured against).
fn span(desktop: &dioxus::desktop::DesktopContext) -> f64 {
    let monitors: Vec<_> = desktop.window.available_monitors().collect();
    let left = monitors.iter().map(|m| m.position().x).min().unwrap_or(0);
    let right = monitors.iter().map(|m| m.position().x + m.size().width as i32).max().unwrap_or(0);
    (right - left).max(0) as f64
}

/// Sets the window's size, its limits moving with it.
/// Windows: makes a pet's window see-through again (stage 37.3). tao does it once when the window
/// opens, and Windows can drop it when the screen's drawing restarts (locking the PC, a remote
/// session, a change of display), leaving a white box behind the pet. So it's done again now and
/// then. And the corners aren't rounded: Windows 11 rounds a window's backing.
#[cfg(windows)]
fn keep_see_through(desktop: &dioxus::desktop::DesktopContext) {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Graphics::Dwm::{
        DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmEnableBlurBehindWindow, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject};
    let hwnd = desktop.window.hwnd() as windows_sys::Win32::Foundation::HWND;
    // SAFETY: the window is this pet's own and open; the region is made here and freed here.
    unsafe {
        // An empty region, as tao uses: nothing blurred, all see-through.
        let region = CreateRectRgn(0, 0, -1, -1);
        let behind = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: 1, hRgnBlur: region, fTransitionOnMaximized: 0 };
        let _ = DwmEnableBlurBehindWindow(hwnd, &behind);
        let _ = DeleteObject(region);
        let corners = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &corners as *const i32 as *const _, 4);
    }
}

fn resize(desktop: &dioxus::desktop::DesktopContext, size: (f64, f64)) {
    let window = &desktop.window;
    let size = LogicalSize::new(size.0, size.1);
    window.set_min_inner_size(Some(size));
    window.set_max_inner_size(Some(size));
    window.set_inner_size(size);
}

#[component]
fn Pet(pet: PetInfo, index: usize) -> Element {
    // A bot whose picture is a dog comes out as the robot dog (Dogbot).
    let dog = crate::mascots::is_dog(&pet.mark);
    let desktop = dioxus::desktop::window();
    let mut act = use_signal(|| Act::Walk);
    let mut facing_left = use_signal(|| index % 2 == 1);
    let mut mood = use_signal(|| "idle".to_string());
    let mut last = use_signal(|| None::<String>);
    let mut menu = use_signal(|| false);
    let mut text = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut pressed = use_signal(|| None::<(f64, f64)>);
    // What its bot is at while it works (stage 29.8).
    let mut doing = use_signal(|| None::<String>);
    // A one-shot pose played over whatever it's doing (a stretch, a yawn, grooming, a wave, the
    // happy hop), until when; and the ones lined up after it.
    let mut flourish = use_signal(|| None::<(&'static str, std::time::Instant)>);
    let mut lined_up = use_signal(Vec::<&'static str>::new);
    // Which way it swings while carried (-1 left, 1 right), for the picture's lean.
    let mut swung = use_signal(|| 0i8);
    // A trick picked from the menu (its place in `TRICKS`), for the pet to do next.
    let mut asked = use_signal(|| None::<usize>);

    // Start on the ground, spread out along the screen.
    let start = desktop.clone();
    use_hook(move || {
        // The app's look (its skin carries the bots' colours), and the pet's own size.
        crate::looks::apply_skin(&crate::looks::load().skin);
        resize(&start, PET);
        let (left, right, ground) = screen(&start);
        let scale = start.window.scale_factor();
        let x = left + ((120.0 + index as f64 * 180.0) * scale) as i32;
        start.window.set_outer_position(PhysicalPosition::new(x.min(right - (PET.0 * scale) as i32), ground));
    });

    // On Windows a see-through web view can paint white until its window is first resized
    // (stage 36.6: a white square behind the pet at work); one nudge after it opens settles it.
    // The white came back later (stage 37.3), so the window is made see-through again every few
    // seconds too.
    #[cfg(windows)]
    {
        let nudged = desktop.clone();
        use_future(move || {
            let nudged = nudged.clone();
            async move {
                keep_see_through(&nudged);
                tokio::time::sleep(Duration::from_millis(400)).await;
                resize(&nudged, (PET.0 + 1.0, PET.1 + 1.0));
                tokio::time::sleep(Duration::from_millis(60)).await;
                resize(&nudged, PET);
                loop {
                    keep_see_through(&nudged);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        });
    }

    // Asking after the bot: whether it's working or needs the person, and its last reply.
    let bot_id = pet.bot_id.clone();
    use_future(move || {
        let bot_id = bot_id.clone();
        async move {
            let mut heard = news().subscribe();
            loop {
                // Only its last few messages: the pet needs the latest reply, not 50 of them.
                if let Ok(answer) = api::get(&format!("/api/bots/{bot_id}?messages=12")).await {
                    let bot = &answer["bot"];
                    let now = match bot["activity"].as_str().unwrap_or("idle") {
                        "working" => "working",
                        "waiting-on-you" => "waiting",
                        _ => "idle",
                    };
                    if *mood.peek() != now {
                        // A job done: the happy hop.
                        if *mood.peek() == "working" && now == "idle" {
                            flourish.set(Some(("happy", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "happy")))));
                        }
                        mood.set(now.to_string());
                    }
                    let at = bot["doing"].as_str().map(str::to_string);
                    if *doing.peek() != at {
                        doing.set(at);
                    }
                    let reply = bot["messages"].as_array().and_then(|m| m.iter().rev().find(|m| m["role"] == "bot" && m["kind"] == "text")).and_then(|m| m["text"].as_str()).map(crate::bots::plain);
                    if *last.peek() != reply {
                        last.set(reply);
                    }
                }
                // Until its bot changes, or a minute at most (in case the main window missed it).
                let changed = async {
                    loop {
                        match heard.recv().await {
                            Ok(id) if id == bot_id => break,
                            Ok(_) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
                        }
                    }
                };
                let at_most = crate::events::pause(ASK_EVERY.as_millis() as u32);
                futures_util::future::select(std::pin::pin!(changed), std::pin::pin!(at_most)).await;
            }
        }
    });

    // Moving: a step every tick, and now and then a change of mind. The pet stands on the bottom
    // of the screen or on a window's top edge (`pet_tops`), and follows that window if it moves.
    let mover = desktop.clone();
    use_future(move || {
        let desktop = mover.clone();
        async move {
            let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ (index as u64 + 1).wrapping_mul(0x2545_F491_4F6C_DD1D);
            let mut left_for = 4.0 + chance(&mut seed) * 6.0;
            // Steps go by the time that actually passed (a busy computer ticks late), so the
            // walk keeps pace with the paws.
            let mut ticked = std::time::Instant::now();
            let mut perch: Option<Perch> = None;
            let mut surfaces = Vec::new();
            // Part-pixels walked, carried to the next step.
            let mut walked = 0.0f64;
            let mut looked = 0.0;
            // Seconds since it last pounced (it starts ready, after a little while).
            let mut pounced_ago = POUNCE_EVERY - 8.0;
            // Where the desktop actually put the window when it last landed, for the floor it
            // was asked to stand on: KWin can hold a window a few pixels off where it's asked
            // (by the panel, or rounding a scaled screen), and the pet then "fell" and landed
            // again every second (Moo's screen recording, 2026-11-27).
            let mut placed: Option<(i32, i32)> = None;
            // Seconds with nothing to do (towards the long nap), and how much longer a swing
            // shows after the hand last moved.
            let mut quiet = 0.0f64;
            let mut swing_left = 0.0f64;
            let mut cursor_check = 0.0f64;
            let mut motion: Option<Motion> = None;
            // Stage 38: the window side it is making for or is on; the window top it is about to
            // jump to; runs of the zoomies still to start; and how much longer it wobbles after
            // the window under it last moved.
            let mut wall: Option<Wall> = None;
            let mut jump: Option<Perch> = None;
            let mut zoomies = 0u8;
            let mut rode = 0.0f64;
            let grips = holds(dog);
            loop {
                let is_quiet_act = matches!(*act.peek(), Act::Idle | Act::Sit | Act::Sleep | Act::Nap | Act::Chat | Act::Loaf);
                let sleep_ms = if is_quiet_act { 250u32 } else { TICK.as_millis() as u32 };
                crate::events::pause(sleep_ms).await;
                let dt = ticked.elapsed().as_secs_f64().min(0.35);
                ticked = std::time::Instant::now();
                let now = *act.peek();
                if now == Act::Chat {
                    motion = None;
                    continue;
                }
                let window = &desktop.window;
                let scale = window.scale_factor();
                let Ok(at) = window.outer_position() else { continue };
                let size = window.outer_size();
                let (w, h) = (size.width as i32, size.height as i32);
                let (left, right, ground) = screen(&desktop);
                // Where the windows are, twice a second.
                looked -= dt;
                if looked <= 0.0 {
                    // (more often on a window or its side, to keep up with it when it moves)
                    looked = if perch.is_some() || wall.is_some() { 0.1 } else { 0.5 };
                    surfaces = crate::pet_tops::surfaces(span(&desktop));
                    // The desktop's icons too (stage 38.5; KDE Plasma): small places to stand.
                    #[cfg(target_os = "linux")]
                    surfaces.extend(crate::pet_icons::shown(&screens(&desktop), span(&desktop)));
                }
                if !matches!(now, Act::Run | Act::Leap | Act::Climb | Act::Hang | Act::PullUp | Act::LetDown) {
                    wall = None;
                }
                if !matches!(now, Act::Run | Act::Leap) {
                    jump = None;
                }
                // A trick asked for from the menu (stage 38.1): it does it now, where it stands.
                let trick = *asked.peek();
                if let Some(trick) = trick.and_then(|i| TRICKS.get(i))
                    && matches!(now, Act::Walk | Act::Idle | Act::Sit | Act::Sleep | Act::Nap | Act::Loaf)
                {
                    asked.set(None);
                    lined_up.set(Vec::new());
                    if trick.act == Act::Run {
                        // Zoomies: there and back and there again, from where it stands.
                        flourish.set(None);
                        zoomies = 3;
                        quiet = 0.0;
                        if now != Act::Idle {
                            act.set(Act::Idle);
                        }
                        continue;
                    }
                    let played = trick.pose.map(|p| play_seconds(dog, p)).unwrap_or(if trick.act == Act::Loaf { play_seconds(dog, "loaf") } else { 0.0 });
                    flourish.set(trick.pose.map(|p| (p, std::time::Instant::now() + Duration::from_secs_f64(played))));
                    left_for = trick_seconds(trick, played, chance(&mut seed));
                    quiet = 0.0;
                    if now != trick.act {
                        act.set(trick.act);
                    }
                    continue;
                }
                // A bot at work or waiting holds the pet where it stands.
                let busy = *mood.peek() != "idle";
                quiet = if busy || matches!(now, Act::Carried | Act::Chat | Act::Nap) { 0.0 } else { quiet + dt };
                if now != Act::Carried && *swung.peek() != 0 {
                    swung.set(0);
                }
                // A one-shot pose holds it too while it plays; then the next lined up, if any.
                let current_flourish = *flourish.peek();
                let playing = match current_flourish {
                    Some((_, until)) if std::time::Instant::now() < until => true,
                    Some(_) => {
                        let next = {
                            let mut queue = lined_up.write();
                            if queue.is_empty() { None } else { Some(queue.remove(0)) }
                        };
                        flourish.set(next.map(|p| (p, std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, p)))));
                        next.is_some()
                    }
                    None => false,
                };
                // The window it stands on moved or went: follow it, or fall.
                if let Some(p) = perch.clone() {
                    let middle = at.x + w / 2;
                    let same = surfaces.iter().filter(|s| s.id == p.id).min_by_key(|s| (s.y - p.feet).abs() + (s.left - p.left).abs());
                    match same {
                        Some(s) if !matches!(now, Act::Carried | Act::Chat | Act::Leap | Act::Fall) => {
                            let (dx, dy) = (s.left - p.left, s.y - p.feet);
                            if (dx, dy) != (0, 0) && s.right - s.left == p.right - p.left {
                                window.set_outer_position(PhysicalPosition::new(at.x + dx, at.y + dy));
                                // It rides along (stage 38.4): legs wide, wobbling, till the
                                // window has been still a moment. A run just carries on.
                                rode = RIDE;
                                if let Some(Motion::Run(to, after)) = motion {
                                    motion = Some(Motion::Run(to + dx, after));
                                }
                                if matches!(now, Act::Walk | Act::Idle | Act::Sit | Act::Sleep | Act::Loaf) && !playing {
                                    act.set(Act::Ride);
                                }
                            } else if middle < s.left || middle > s.right {
                                perch = None;
                                motion = Some(Motion::Fall(0.0));
                                act.set(Act::Fall);
                                continue;
                            }
                            perch = Some(Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y });
                        }
                        Some(_) => {}
                        None => {
                            perch = None;
                            if !matches!(now, Act::Carried | Act::Chat | Act::Leap) {
                                motion = Some(Motion::Fall(0.0));
                                act.set(Act::Fall);
                                continue;
                            }
                        }
                    }
                }
                // The window whose side it is on moved or went (stage 38.4): with it, or down.
                if let Some(wl) = wall.clone()
                    && matches!(now, Act::Climb | Act::Hang | Act::PullUp | Act::LetDown)
                {
                    let same = surfaces.iter().filter(|s| s.id == wl.id).min_by_key(|s| (s.y - wl.top).abs() + ((if wl.left_side { s.whole.0 } else { s.whole.1 }) - wl.edge).abs());
                    match same {
                        Some(s) => {
                            let edge = if wl.left_side { s.whole.0 } else { s.whole.1 };
                            let (dx, dy) = (edge - wl.edge, s.y - wl.top);
                            if (dx, dy) != (0, 0) {
                                window.set_outer_position(PhysicalPosition::new(at.x + dx, at.y + dy));
                                motion = match motion {
                                    Some(Motion::PullUp(a, b, t)) => Some(Motion::PullUp((a.0 + dx, a.1 + dy), (b.0 + dx, b.1 + dy), t)),
                                    Some(Motion::LetDown(a, b, t)) => Some(Motion::LetDown((a.0 + dx, a.1 + dy), (b.0 + dx, b.1 + dy), t)),
                                    other => other,
                                };
                                wall = Some(Wall { edge, top: s.y, bottom: s.bottom, ..wl });
                                continue;
                            }
                        }
                        None => {
                            wall = None;
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                            continue;
                        }
                    }
                }
                let (lo, hi, top) = match &perch {
                    Some(p) => (p.left, p.right, p.feet - h),
                    None => (left, right, ground),
                };
                // On a desktop icon there is no room to walk: it sits, plays and jumps about.
                let on_icon = perch.as_ref().is_some_and(|p| is_icon(&p.id));
                // Zoomies asked for (or come over it): off it goes, the way it faces if there is
                // room that way.
                if zoomies > 0 && matches!(now, Act::Walk | Act::Idle | Act::Sit | Act::Sleep | Act::Loaf) {
                    let far = (ZOOM * scale) as i32;
                    let ahead = *facing_left.peek();
                    let run = zoom_to(at.x, lo, hi - w, ahead, far).map(|to| (to, ahead)).or_else(|| zoom_to(at.x, lo, hi - w, !ahead, far).map(|to| (to, !ahead)));
                    let runs = std::mem::take(&mut zoomies);
                    if let Some((to, going_left)) = run {
                        facing_left.set(going_left);
                        flourish.set(None);
                        motion = Some(Motion::Run(to, After::Zoom(runs - 1)));
                        act.set(Act::Run);
                        continue;
                    }
                }
                match now {
                    Act::Chat => continue,
                    Act::Carried => {
                        perch = None;
                        wall = None;
                        jump = None;
                        let (x, y, still) = match motion {
                            Some(Motion::Carried(x, y, still)) => (x, y, still),
                            _ => (at.x, at.y, 0.0),
                        };
                        let held = if (at.x, at.y) == (x, y) { still + dt } else { 0.0 };
                        // It swings behind the hand, and hangs straight again a moment after.
                        let way = swing(at.x - x, (2.0 * scale) as i32);
                        swing_left = if way != 0 { 0.3 } else { swing_left - dt };
                        if (way != 0 || swing_left <= 0.0) && *swung.peek() != way {
                            swung.set(way);
                        }
                        if held > 0.35 && pressed.peek().is_none() {
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                        } else {
                            motion = Some(Motion::Carried(at.x, at.y, held));
                        }
                        continue;
                    }
                    Act::Fall => {
                        let speed = match motion {
                            Some(Motion::Fall(s)) => s,
                            _ => 0.0,
                        } + 2400.0 * scale * dt;
                        let y = at.y + (speed * dt) as i32;
                        // Onto the first window top under it, or the ground.
                        let floor = below(&surfaces, at.x + w / 2, at.y + h).filter(|p| p.feet - h <= ground);
                        let stop = floor.as_ref().map(|p| p.feet - h).unwrap_or(ground);
                        if y >= stop {
                            window.set_outer_position(PhysicalPosition::new(at.x, stop));
                            perch = floor;
                            motion = Some(Motion::Land(LANDING));
                            act.set(Act::Land);
                            left_for = 1.5;
                        } else {
                            window.set_outer_position(PhysicalPosition::new(at.x, y));
                            motion = Some(Motion::Fall(speed));
                        }
                        continue;
                    }
                    Act::Leap => {
                        let Some(Motion::Leap(from, to, t)) = motion else {
                            act.set(Act::Idle);
                            continue;
                        };
                        let t = t + dt / LEAP;
                        let (x, y) = arc(from, to, t, 70.0 * scale);
                        window.set_outer_position(PhysicalPosition::new(x, y));
                        if t >= 1.0 && wall.is_some() {
                            // A hop onto a window's side (stage 38.4): it holds on and climbs.
                            motion = Some(Motion::Climb);
                            act.set(Act::Climb);
                        } else if t >= 1.0 {
                            motion = Some(Motion::Land(LANDING));
                            act.set(Act::Land);
                        } else {
                            motion = Some(Motion::Leap(from, to, t));
                        }
                        continue;
                    }
                    Act::Land => {
                        placed = Some((top, at.y));
                        let left = match motion {
                            Some(Motion::Land(l)) => l - dt,
                            _ => 0.0,
                        };
                        if left <= 0.0 {
                            motion = None;
                            // Landed on a desktop icon: often a paw at it.
                            if on_icon && chance(&mut seed) < 0.5 {
                                flourish.set(Some(("paw", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "paw")))));
                                left_for = play_seconds(dog, "paw") + 1.0 + chance(&mut seed) * 3.0;
                            }
                            act.set(Act::Idle);
                        } else {
                            motion = Some(Motion::Land(left));
                        }
                        continue;
                    }
                    Act::Crouch => {
                        let Some(Motion::Crouch(left, x)) = motion else {
                            act.set(Act::Idle);
                            continue;
                        };
                        if left - dt > 0.0 {
                            motion = Some(Motion::Crouch(left - dt, x));
                        } else {
                            let to = (x - w / 2).clamp(lo, hi - w);
                            motion = Some(Motion::Pounce((at.x, at.y), (to, top), 0.0));
                            act.set(Act::Pounce);
                        }
                        continue;
                    }
                    Act::Pounce => {
                        let Some(Motion::Pounce(from, to, t)) = motion else {
                            act.set(Act::Idle);
                            continue;
                        };
                        let t = t + dt / POUNCE;
                        let (x, y) = arc(from, to, t, 26.0 * scale);
                        window.set_outer_position(PhysicalPosition::new(x, y));
                        if t >= 1.0 {
                            motion = Some(Motion::Land(LANDING));
                            act.set(Act::Land);
                        } else {
                            motion = Some(Motion::Pounce(from, to, t));
                        }
                        continue;
                    }
                    Act::Run => {
                        let Some(Motion::Run(to, after)) = motion else {
                            act.set(Act::Idle);
                            continue;
                        };
                        walked += RUN * scale * dt;
                        let step = walked.floor() as i32;
                        walked -= step as f64;
                        let x = if (to - at.x).abs() <= step { to } else { at.x + (to - at.x).signum() * step };
                        window.set_outer_position(PhysicalPosition::new(x, at.y));
                        if x != to {
                            continue;
                        }
                        // There: what the run was for.
                        let stop = |flourish: &mut Signal<Option<(&'static str, std::time::Instant)>>| {
                            flourish.set(Some(("skid", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "skid")))));
                        };
                        match (after, wall.clone(), grips) {
                            (After::Zoom(more), _, _) if more > 0 => {
                                // Round and back again.
                                let back = !*facing_left.peek();
                                match zoom_to(x, lo, hi - w, back, (ZOOM * scale) as i32) {
                                    Some(to) => {
                                        facing_left.set(back);
                                        motion = Some(Motion::Run(to, After::Zoom(more - 1)));
                                    }
                                    None => {
                                        motion = None;
                                        stop(&mut flourish);
                                        left_for = play_seconds(dog, "skid") + 1.0;
                                        act.set(Act::Idle);
                                    }
                                }
                            }
                            (After::Climb, Some(wl), Some(_)) => {
                                facing_left.set(wl.facing_left());
                                perch = None;
                                if wl.bottom < at.y + h - (12.0 * scale) as i32 {
                                    // The side ends over its head: a hop up onto it first.
                                    motion = Some(Motion::Leap((x, at.y), (x, wl.bottom - h), 0.0));
                                    act.set(Act::Leap);
                                } else {
                                    motion = Some(Motion::Climb);
                                    act.set(Act::Climb);
                                }
                            }
                            (After::LetDown, Some(wl), Some(g)) => {
                                // Round to face the window, and backwards over the edge.
                                facing_left.set(wl.facing_left());
                                perch = None;
                                motion = Some(Motion::LetDown(wl.on_top(&g, h, scale), wl.hanging(&g, h, scale), 0.0));
                                act.set(Act::LetDown);
                            }
                            (After::Jump(land), _, _) if jump.is_some() => {
                                perch = jump.take();
                                motion = Some(Motion::Leap((x, at.y), land, 0.0));
                                act.set(Act::Leap);
                                left_for = 2.0 + chance(&mut seed) * 3.0;
                            }
                            _ => {
                                motion = None;
                                wall = None;
                                stop(&mut flourish);
                                left_for = play_seconds(dog, "skid") + 1.0 + chance(&mut seed) * 2.0;
                                act.set(Act::Idle);
                            }
                        }
                        continue;
                    }
                    Act::Climb => {
                        let (Some(wl), Some(g)) = (wall.clone(), grips) else {
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                            continue;
                        };
                        let (_, hang_y) = wl.hanging(&g, h, scale);
                        walked += CLIMB * scale * dt;
                        let step = walked.floor() as i32;
                        walked -= step as f64;
                        let y = (at.y - step).max(hang_y);
                        window.set_outer_position(PhysicalPosition::new(wl.climbing(&g, scale), y));
                        if y <= hang_y {
                            // At the top: a moment hanging there, and up and over.
                            motion = Some(Motion::Hang(0.5 + chance(&mut seed) * 1.2, true));
                            act.set(Act::Hang);
                        }
                        continue;
                    }
                    Act::Hang => {
                        let (Some(Motion::Hang(left, up)), Some(wl), Some(g)) = (motion, wall.clone(), grips) else {
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                            continue;
                        };
                        let hung = wl.hanging(&g, h, scale);
                        if (at.x, at.y) != hung {
                            window.set_outer_position(PhysicalPosition::new(hung.0, hung.1));
                        }
                        if left - dt > 0.0 {
                            motion = Some(Motion::Hang(left - dt, up));
                        } else if up {
                            motion = Some(Motion::PullUp(hung, wl.on_top(&g, h, scale), 0.0));
                            act.set(Act::PullUp);
                        } else {
                            // It lets go.
                            wall = None;
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                        }
                        continue;
                    }
                    Act::PullUp | Act::LetDown => {
                        let (from, to, t) = match motion {
                            Some(Motion::PullUp(from, to, t)) if now == Act::PullUp => (from, to, t),
                            Some(Motion::LetDown(from, to, t)) if now == Act::LetDown => (from, to, t),
                            _ => {
                                motion = Some(Motion::Fall(0.0));
                                act.set(Act::Fall);
                                continue;
                            }
                        };
                        // The window goes the way the ledge's corner goes in the picture, so
                        // the corner stays put on the screen.
                        let t = t + dt / anim(dog, "pull_up").map(|a| a.seconds).unwrap_or(1.6);
                        let (x, y) = along(from, to, t);
                        window.set_outer_position(PhysicalPosition::new(x, y));
                        if t < 1.0 {
                            motion = Some(if now == Act::PullUp { Motion::PullUp(from, to, t) } else { Motion::LetDown(from, to, t) });
                        } else if now == Act::PullUp {
                            // Up: it stands on the window's top.
                            let middle = x + w / 2;
                            perch = wall.take().and_then(|wl| surfaces.iter().find(|s| s.id == wl.id && s.left <= middle && middle <= s.right)).map(|s| Perch { id: s.id.clone(), left: s.left, right: s.right, feet: s.y });
                            placed = None;
                            motion = None;
                            left_for = 1.5 + chance(&mut seed) * 2.5;
                            act.set(Act::Idle);
                        } else {
                            // Down: hanging by its paws, then mostly it drops; sometimes back up.
                            motion = Some(Motion::Hang(1.0 + chance(&mut seed) * 1.5, chance(&mut seed) < 0.35));
                            act.set(Act::Hang);
                        }
                        continue;
                    }
                    Act::Ride => {
                        rode -= dt;
                        if rode <= 0.0 {
                            left_for = 1.0 + chance(&mut seed) * 2.0;
                            act.set(Act::Idle);
                        }
                        continue;
                    }
                    _ => {}
                }
                if playing {
                    continue;
                }
                // Not where it should stand (the screen changed, say): down it goes. Where it
                // last landed on this same floor counts as standing on it.
                let floor_y = match placed {
                    Some((asked, got)) if asked == top => got,
                    _ => top,
                };
                if (at.y - top).abs() > 2 && (at.y - floor_y).abs() > 2 {
                    perch = None;
                    motion = Some(Motion::Fall(0.0));
                    act.set(Act::Fall);
                    continue;
                }
                // Nothing to do for a long while: a yawn, and it curls up for the long nap.
                if nap_due(quiet, now, busy, playing) {
                    flourish.set(Some(("yawn", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "yawn")))));
                    left_for = NAP_FOR.0 + chance(&mut seed) * (NAP_FOR.1 - NAP_FOR.0);
                    act.set(Act::Nap);
                    continue;
                }
                // The pointer, still for a moment on the ground ahead: crouch, wiggle, pounce.
                pounced_ago += dt;
                cursor_check -= dt;
                if !busy && pounced_ago > POUNCE_EVERY && cursor_check <= 0.0 && matches!(now, Act::Walk | Act::Idle | Act::Sit) {
                    cursor_check = 0.25;
                    if let Some((cx, cy, still)) = crate::pet_tops::cursor(span(&desktop)) {
                        let middle = at.x + w / 2;
                        let feet = at.y + h;
                        let off = (cx - middle).abs();
                        let near_floor = cy <= feet + (10.0 * scale) as i32 && cy >= feet - (150.0 * scale) as i32;
                        let in_reach = off >= (40.0 * scale) as i32 && off <= (300.0 * scale) as i32 && cx > lo + w / 2 && cx < hi - w / 2;
                        if near_floor && in_reach && still.as_secs_f64() > 0.6 && still.as_secs_f64() < 4.0 {
                            pounced_ago = 0.0;
                            facing_left.set(cx < middle);
                            motion = Some(Motion::Crouch(1.2, cx));
                            act.set(Act::Crouch);
                            continue;
                        }
                    }
                }
                left_for -= dt;
                if now == Act::Walk && !busy && on_icon {
                    act.set(Act::Idle);
                    continue;
                }
                if now == Act::Walk && !busy {
                    walked += WALK * scale * dt;
                    let step = walked.floor() as i32;
                    walked -= step as f64;
                    let mut x = if *facing_left.peek() { at.x - step } else { at.x + step };
                    let edge = x <= lo || x + w >= hi;
                    if edge && let Some(p) = perch.clone() {
                        // The edge of a window (stage 38.4): it lets itself down over the side to
                        // hang, or runs and jumps to the next window, or just hops off; else it
                        // turns round.
                        let going_left = x <= lo;
                        let roll = chance(&mut seed);
                        let side = side_of(&surfaces, &p, going_left, (CLIMB_LEAST * scale) as i32);
                        let over = across(&surfaces, &p, going_left, ((GAP.0 * scale) as i32, (GAP.1 * scale) as i32), (GAP_RISE * scale) as i32, w / 2);
                        if roll < 0.28 && let (Some(side), Some(g)) = (side, grips) {
                            motion = Some(Motion::Run(side.on_top(&g, h, scale).0, After::LetDown));
                            wall = Some(side);
                            act.set(Act::Run);
                            continue;
                        }
                        if roll < 0.56 && let Some(over) = over {
                            let land = if going_left { over.right - w - (6.0 * scale) as i32 } else { over.left + (6.0 * scale) as i32 };
                            let brink = if going_left { p.left - w / 4 } else { p.right - w + w / 4 };
                            motion = Some(Motion::Run(brink, After::Jump((land, over.feet - h))));
                            jump = Some(over);
                            act.set(Act::Run);
                            continue;
                        }
                        if roll < 0.68 {
                            perch = None;
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                            continue;
                        }
                    }
                    if x <= lo {
                        x = lo;
                        facing_left.set(false);
                    } else if x + w >= hi {
                        x = hi - w;
                        facing_left.set(true);
                    }
                    window.set_outer_position(PhysicalPosition::new(x, floor_y));
                }
                // Its bot has started work, or it has slept enough: up from the long nap.
                if now == Act::Nap && (busy || left_for <= 0.0) {
                    flourish.set(Some(("wake", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "wake")))));
                    if !busy {
                        lined_up.set(vec!["stretch"]);
                    }
                    left_for = 2.0 + chance(&mut seed) * 3.0;
                    act.set(Act::Idle);
                    continue;
                }
                if busy && now != Act::Idle {
                    act.set(Act::Idle);
                }
                if left_for <= 0.0 && !busy {
                    // What next: mostly walking, sometimes a rest, now and then up onto a window
                    // (or down from one), rarely a nap.
                    let roll = chance(&mut seed);
                    if roll < 0.15 && now != Act::Sleep {
                        let middle = at.x + w / 2;
                        if let Some((land, onto)) = leap_to(&surfaces, middle, at.y + h, (420.0 * scale) as i32, w / 2, chance(&mut seed)) {
                            facing_left.set(land < middle);
                            motion = Some(Motion::Leap((at.x, at.y), (land - w / 2, onto.feet - h), 0.0));
                            act.set(Act::Leap);
                            perch = Some(onto);
                            left_for = 3.0 + chance(&mut seed) * 4.0;
                            continue;
                        }
                        if perch.is_some() {
                            perch = None;
                            motion = Some(Motion::Fall(0.0));
                            act.set(Act::Fall);
                            continue;
                        }
                    }
                    // Desktop icons (stage 38.5): from one to the next, or up onto one from the
                    // floor or a window; and now and then down off them.
                    if (on_icon && roll < 0.42 || !on_icon && (0.30..0.38).contains(&roll))
                        && now != Act::Sleep
                        && let Some(onto) = icon_near(&surfaces, perch.as_ref(), at.x + w / 2, at.y + h, (420.0 * scale) as i32, (ICON_HOP * scale) as i32, chance(&mut seed))
                    {
                        let to = (onto.left + onto.right) / 2 - w / 2;
                        facing_left.set(to < at.x);
                        motion = Some(Motion::Leap((at.x, at.y), (to, onto.feet - h), 0.0));
                        act.set(Act::Leap);
                        perch = Some(onto);
                        left_for = 3.0 + chance(&mut seed) * 5.0;
                        continue;
                    }
                    if on_icon && roll < 0.52 {
                        perch = None;
                        motion = Some(Motion::Fall(0.0));
                        act.set(Act::Fall);
                        continue;
                    }
                    // Up a window's side (stage 38.4): a run to it, the climb, a moment hanging
                    // from the top, and over.
                    if (0.15..0.27).contains(&roll)
                        && now != Act::Sleep
                        && !on_icon
                        && let Some(g) = grips
                        && let Some(wl) = wall_near(&surfaces, at.x + w / 2, at.y + h, (WALL_REACH * scale) as i32, ((CLIMB_LEAST * scale) as i32, (CLIMB_MOST * scale) as i32), (WALL_HOP * scale) as i32, chance(&mut seed))
                    {
                        let to = wl.climbing(&g, scale);
                        if to >= lo - w / 2 && to + w <= hi + w / 2 {
                            facing_left.set(to < at.x);
                            motion = Some(Motion::Run(to, After::Climb));
                            wall = Some(wl);
                            act.set(Act::Run);
                            continue;
                        }
                    }
                    // The zoomies come over it, now and then.
                    if (0.27..0.30).contains(&roll) && now != Act::Sleep {
                        zoomies = 2;
                        continue;
                    }
                    // Sitting, now and then it washes its face instead (stage 29.8) or looks around;
                    // standing about, it may chase its tail (stage 31).
                    if let Some(extra) = aside(now, chance(&mut seed)) {
                        flourish.set(Some((extra, std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, extra)))));
                        left_for = play_seconds(dog, extra) + 1.0 + chance(&mut seed) * 3.0;
                        if now == Act::Walk {
                            act.set(Act::Idle);
                        }
                        continue;
                    }
                    let next = match now {
                        Act::Sleep if roll < 0.7 => Act::Sleep,
                        _ if roll < 0.6 => Act::Walk,
                        _ if roll < 0.82 => Act::Idle,
                        // (a rest: sitting, or tucked up as a loaf)
                        _ if roll < 0.90 => Act::Sit,
                        _ if roll < 0.95 && now != Act::Loaf => Act::Loaf,
                        _ if roll < 0.95 => Act::Sit,
                        _ => Act::Sleep,
                    };
                    let next = if on_icon && next == Act::Walk { Act::Sit } else { next };
                    // A yawn before a nap; on waking, a long stretch and a yawn.
                    if next == Act::Sleep && now != Act::Sleep {
                        flourish.set(Some(("yawn", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "yawn")))));
                    } else if now == Act::Sleep && next != Act::Sleep {
                        flourish.set(Some(("stretch", std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, "stretch")))));
                        lined_up.set(vec!["yawn"]);
                    }
                    if next == Act::Walk && chance(&mut seed) < 0.4 {
                        let turned = !*facing_left.peek();
                        facing_left.set(turned);
                    }
                    left_for = match next {
                        Act::Walk => 3.0 + chance(&mut seed) * 7.0,
                        Act::Sleep => 20.0 + chance(&mut seed) * 40.0,
                        Act::Loaf => play_seconds(dog, "loaf") + 6.0 + chance(&mut seed) * 10.0,
                        _ => 2.0 + chance(&mut seed) * 5.0,
                    };
                    act.set(next);
                }
            }
        }
    });

    let mut open_chat = {
        let desktop = desktop.clone();
        move || {
            let window = &desktop.window;
            let scale = window.scale_factor();
            let Ok(at) = window.outer_position() else { return };
            let (_, right, _) = screen(&desktop);
            let grow = ((CHAT.0 - PET.0) * scale) as i32;
            let up = ((CHAT.1 - PET.1) * scale) as i32;
            // The chat opens to the right of the cat, or to its left near the screen's edge.
            let to_left = at.x + (CHAT.0 * scale) as i32 > right;
            resize(&desktop, CHAT);
            window.set_outer_position(PhysicalPosition::new(if to_left { at.x - grow } else { at.x }, at.y - up));
            facing_left.set(to_left);
            // Hello (up from the long nap first, if it was having one).
            let hello = if *act.peek() == Act::Nap {
                lined_up.set(vec!["wave"]);
                "wake"
            } else {
                "wave"
            };
            act.set(Act::Chat);
            flourish.set(Some((hello, std::time::Instant::now() + Duration::from_secs_f64(play_seconds(dog, hello)))));
        }
    };
    let close_chat = {
        let desktop = desktop.clone();
        move || {
            let window = &desktop.window;
            let scale = window.scale_factor();
            let Ok(at) = window.outer_position() else { return };
            let grow = if *facing_left.peek() { ((CHAT.0 - PET.0) * scale) as i32 } else { 0 };
            let up = ((CHAT.1 - PET.1) * scale) as i32;
            resize(&desktop, PET);
            window.set_outer_position(PhysicalPosition::new(at.x + grow, at.y + up));
            menu.set(false);
            act.set(Act::Idle);
        }
    };

    let send_id = pet.bot_id.clone();
    let mut send = move || {
        let words = text.peek().trim().to_string();
        if words.is_empty() || *sending.peek() {
            return;
        }
        let id = send_id.clone();
        sending.set(true);
        spawn(async move {
            if api::post(&format!("/api/bots/{id}/messages"), &json!({ "text": words })).await.is_ok() {
                text.set(String::new());
                mood.set("working".into());
            }
            sending.set(false);
        });
    };

    let current = act();
    let chatting = current == Act::Chat;
    let shown_pose = match flourish() {
        Some((p, until)) if std::time::Instant::now() < until && !matches!(current, Act::Carried | Act::Fall | Act::Leap | Act::Pounce | Act::Run | Act::Climb | Act::Hang | Act::PullUp | Act::LetDown | Act::Ride) => p,
        _ => pose(current, &mood(), doing().as_deref()),
    };
    let flip = if facing_left() { "transform: scaleX(-1)" } else { "" };
    let lean = lean_name(swung(), facing_left());
    let name = pet.name.clone();
    let drag_window = desktop.clone();
    let mut toggle = {
        let mut open_chat = open_chat.clone();
        let mut close_chat = close_chat.clone();
        move || if *act.peek() == Act::Chat { close_chat() } else { open_chat() }
    };
    let mut close_for_menu = close_chat.clone();
    let close_for_trick = close_chat.clone();
    let mut send_for_key = send.clone();
    rsx! {
        document::Stylesheet { href: STYLES }
        document::Stylesheet { href: MASCOT_STYLES }
        document::Stylesheet { href: PET_STYLES }
        div { class: "flex h-screen w-screen flex-col justify-end", "data-pet-window": "{pet.bot_id}",
            if chatting {
                // min-h-0 (here and on the card): a long reply scrolls inside the card instead of
                // growing it past the top of the window, where it was cut off (Moo, 2026-11-27).
                div { class: if facing_left() { "mx-2 mb-1 mt-2 flex min-h-0 flex-1 flex-col justify-end items-end" } else { "mx-2 mb-1 mt-2 flex min-h-0 flex-1 flex-col justify-end items-start" },
                    div { class: "flex max-h-full min-h-0 w-[300px] flex-col overflow-hidden rounded-2xl bg-panel text-ink shadow-xl ring-1 ring-ink/10", "data-pet-chat": true,
                        div { class: "flex shrink-0 items-center gap-2 px-3 pt-2.5",
                            span { class: "min-w-0 flex-1 truncate text-[13px] font-semibold", "{name}" }
                            span { class: "text-[12px] text-ink-tertiary",
                                match mood().as_str() { "working" => "Working…", "waiting" => "Needs you", _ => "" }
                            }
                            button { r#type: "button", "aria-label": "Close", class: "flex size-6 items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06]", onclick: move |_| close_for_menu(), crate::sidebar::Icon { name: "x", size: 13 } }
                        }
                        div { class: "min-h-0 flex-1 overflow-y-auto px-3 py-2 text-[13px] leading-[19px] text-ink whitespace-pre-wrap",
                            match last() {
                                Some(reply) => rsx! { "{reply}" },
                                None => rsx! { span { class: "text-ink-tertiary", "Nothing from {name} yet." } },
                            }
                        }
                        if menu() {
                            // Tricks (stage 38.1): it does the one picked once, then carries on.
                            div { class: "shrink-0 border-t border-hairline/50 px-2 pb-1 pt-1.5", "data-pet-tricks": true,
                                p { class: "px-0.5 pb-1 text-[11px] font-medium text-ink-tertiary", "Do a trick" }
                                div { class: "flex flex-wrap gap-1",
                                    for (i, trick) in TRICKS.iter().enumerate() {
                                        button {
                                            key: "{i}",
                                            r#type: "button",
                                            "data-pet-trick": "{i}",
                                            class: "rounded-full bg-ink/[0.05] px-2 py-0.5 text-[12px] text-ink hover:bg-ink/[0.1]",
                                            onclick: {
                                                let mut close = close_for_trick.clone();
                                                move |_| {
                                                    close();
                                                    asked.set(Some(i));
                                                }
                                            },
                                            "{trick.label(dog)}"
                                        }
                                    }
                                }
                            }
                            div { class: "shrink-0 border-t border-hairline/50 p-1",
                                button { r#type: "button", class: "flex w-full rounded-lg px-2.5 py-1.5 text-left text-[13px] hover:bg-ink/[0.05]", onclick: move |_| open_catbot(), "Open Catbot" }
                                button { r#type: "button", "data-pet-home": true, class: "flex w-full rounded-lg px-2.5 py-1.5 text-left text-[13px] hover:bg-ink/[0.05]", onclick: move |_| dioxus::desktop::window().close(), "Send {name} home" }
                            }
                        }
                        div { class: "flex shrink-0 items-center gap-1.5 border-t border-hairline/50 p-2",
                            input {
                                class: "min-w-0 flex-1 rounded-full bg-ink/[0.05] px-3 py-1.5 text-[13px] text-ink placeholder:text-ink-tertiary focus:outline-none",
                                placeholder: "Message {name}",
                                value: "{text}",
                                autofocus: true,
                                oninput: move |e| text.set(e.value()),
                                onkeydown: move |e| if e.key() == Key::Enter { send_for_key() },
                            }
                            button { r#type: "button", class: "rounded-full bg-accent px-3 py-1.5 text-[12px] font-medium text-white disabled:opacity-40", disabled: sending() || text().trim().is_empty(), onclick: move |_| send(), "Send" }
                            button { r#type: "button", title: "Open Catbot", "aria-label": "Open Catbot", class: "flex size-7 items-center justify-center rounded-full text-ink-secondary hover:bg-ink/[0.06]", onclick: move |_| open_catbot(), crate::sidebar::Icon { name: "monitor", size: 14 } }
                        }
                    }
                }
            }
            div { class: if facing_left() { "flex justify-end" } else { "flex justify-start" },
                div {
                    class: "relative h-[88px] w-[104px] cursor-grab",
                    style: "{flip}",
                    "data-pet-cat": true,
                    title: "{name}",
                    onmousedown: move |e| {
                        if e.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary) {
                            let p = e.screen_coordinates();
                            pressed.set(Some((p.x, p.y)));
                        }
                    },
                    onmousemove: move |e| {
                        let Some((x, y)) = *pressed.peek() else { return };
                        let p = e.screen_coordinates();
                        if (p.x - x).abs() + (p.y - y).abs() > 5.0 && *act.peek() != Act::Chat {
                            pressed.set(None);
                            act.set(Act::Carried);
                            drag_window.drag();
                        }
                    },
                    onmouseup: move |_| {
                        if pressed.peek().is_some() {
                            pressed.set(None);
                            toggle();
                        }
                    },
                    oncontextmenu: move |e| {
                        e.prevent_default();
                        menu.set(true);
                        if *act.peek() != Act::Chat {
                            open_chat();
                        }
                    },
                    // The lean turns the picture about the scruff while it's carried (pet.css).
                    div { class: "pet-lean", "data-lean": "{lean}",
                        PetSprite { color: pet.color.clone(), pose: shown_pose.to_string(), name: pet.name.clone(), dog }
                    }
                    // Asleep for the long nap: three small z's drift up (turned back the right
                    // way round when the cat faces left).
                    if shown_pose == "nap" {
                        div { class: "pet-nap-zzz", "aria-hidden": "true", style: "color: var(--identity-{pet.color}); {flip}",
                            span { "z" } span { "z" } span { "z" }
                        }
                    }
                }
            }
        }
    }
}

/// The pet cat (stage 25): Fable's robot cat, built and rendered in Blender by
/// `art/pet3d/build_pet.py` into sprite sheets (`assets/pet3d/`). Each animation is a strip of
/// frames in three passes: the cat with a grey shell, the shell's mask (coloured with the bot's
/// colour by multiply) and the shell's gloss (screened back on top). `assets/pet.css` steps
/// through the strip.
const PET3D: Asset = crate::cat_anim::PET3D;
const MANIFEST: &str = include_str!("../assets/pet3d/manifest.json");
/// The robot dog (Dogbot): the same script's dog, in `assets/pet3d/dog/`, with its own list. A
/// bot whose picture is a dog (`mascots::is_dog`) walks the desktop as the dog.
const DOG_MANIFEST: &str = include_str!("../assets/pet3d/dog/manifest.json");

/// The sheets' list: the robot cat's, or the robot dog's.
fn manifest(dog: bool) -> &'static Value {
    static CAT: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    static DOG: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let (parsed, text) = if dog { (&DOG, DOG_MANIFEST) } else { (&CAT, MANIFEST) };
    parsed.get_or_init(|| serde_json::from_str(text).unwrap_or(Value::Null))
}

/// Where a pet's sheets are: the cat's in the folder itself, the dog's in `dog/` inside it.
fn sheets(dog: bool) -> String {
    if dog { format!("{PET3D}/dog") } else { PET3D.to_string() }
}

/// One animation: how many frames, at what speed, whether it loops, and what follows it.
#[derive(Clone, Debug, PartialEq)]
struct Anim {
    frames: u32,
    seconds: f64,
    looped: bool,
    next: Option<String>,
}

fn anim(dog: bool, name: &str) -> Option<Anim> {
    let a = &manifest(dog)["animations"][name];
    let frames = a["frames"].as_u64()? as u32;
    let fps = a["fps"].as_f64().filter(|f| *f > 0.0)?;
    // Walking, running and climbing: the strip plays at the speed the window moves, so the
    // paws don't slide.
    let pace = match name {
        "walk" => Some(WALK),
        "run" => Some(RUN),
        "climb" => Some(CLIMB),
        _ => None,
    };
    let seconds = match pace.zip(manifest(dog)[name]["stride_css_px"].as_f64()) {
        Some((pace, stride)) if stride > 0.0 => stride / pace,
        _ => frames as f64 / fps,
    };
    Some(Anim { frames, seconds, looped: a["loop"] != false, next: a["next"].as_str().map(str::to_string) })
}

/// What plays when the pose becomes `pose` while `now` is playing: a pose named for its own loop
/// (sit, idle, nap) that is already playing carries on, as when a one-shot (washing, a look
/// around, waking) has just led back into it; anything else starts from its way in.
fn start_of(dog: bool, pose: &str, now: &str) -> String {
    if pose == now && manifest(dog)["poses"][pose]["animation"].as_str() == Some(now) { now.to_string() } else { first_of(dog, pose) }
}

/// What a pose plays first: its one-shot way in, if it has one, else its loop.
fn first_of(dog: bool, pose: &str) -> String {
    // Letting itself down over an edge is the pull up, played backwards.
    let pose = if pose == "let_down" { "pull_up" } else { pose };
    let p = &manifest(dog)["poses"][pose];
    p["intro"].as_str().or(p["animation"].as_str()).filter(|n| anim(dog, n).is_some()).unwrap_or(if anim(dog, pose).is_some() { pose } else { "idle" }).to_string()
}

#[component]
fn PetSprite(color: String, pose: String, name: String, #[props(default)] dog: bool) -> Element {
    let mut playing = use_signal(|| first_of(dog, &pose));
    use_effect(use_reactive!(|pose| {
        let next = start_of(dog, &pose, &playing.peek());
        playing.set(next);
    }));
    let now = playing();
    let Some(a) = anim(dog, &now) else { return rsx! {} };
    let folder = sheets(dog);
    let style = format!(
        "--frames: {}; --dur: {:.3}s; --tint: var(--identity-{color}); --base: url({folder}/base_{now}.png); --mask: url({folder}/mask_{now}.png); --gloss: url({folder}/gloss_{now}.png)",
        a.frames, a.seconds
    );
    // Backwards for letting itself down (stage 38.4): the pull up from its end, then hanging.
    let back = pose == "let_down";
    let strip = match (a.looped, back) {
        (true, _) => "pet3d-strip pet3d-loop",
        (false, false) => "pet3d-strip pet3d-once",
        (false, true) => "pet3d-strip pet3d-once pet3d-back",
    };
    let next = if back { Some("hang".to_string()) } else { a.next.clone() };
    let ground = manifest(dog)["ground_css_y"].as_f64().map(|y| 80.0 - y).unwrap_or(0.0);
    rsx! {
        div {
            class: "pet3d absolute bottom-0 left-1/2",
            style: "{style}; transform: translate(-50%, {ground:.1}px)",
            "data-pet": "{pose}",
            "data-pet-kind": if dog { "dog" } else { "cat" },
            "data-playing": "{now}",
            "aria-label": "{name}",
            // Keyed, so a new animation starts from its first frame.
            for shown in [if back { format!("{now}-back") } else { now.clone() }] {
                div {
                    key: "{shown}",
                    class: strip,
                    onanimationend: {
                        let next = next.clone();
                        move |_| if let Some(next) = next.clone() { playing.set(next) }
                    },
                    div { class: "pet3d-base" }
                    div { class: "pet3d-tint" }
                    div { class: "pet3d-gloss" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_trick_has_something_to_play_for_cat_and_dog() {
        for dog in [false, true] {
            for trick in TRICKS {
                if let Some(pose) = trick.pose {
                    assert!(play_seconds(dog, pose) > 0.3, "{} ({pose}) plays", trick.label(dog));
                    assert!(manifest(dog)["poses"][pose].is_object(), "{pose} is a pose in the {} sheets", if dog { "dog's" } else { "cat's" });
                }
                assert!(!trick.label(dog).is_empty());
                // What the pet is left doing is something the sheets can show.
                assert!(anim(dog, &first_of(dog, pose(trick.act, "idle", None))).is_some());
            }
        }
        // A dog's sheets differ: it bows and tilts its head where a cat chases its tail and washes.
        assert_eq!((TRICKS[4].label(false), TRICKS[4].label(true)), ("Chase its tail", "Play bow"));
        // A one-shot is held for its length and a moment; a rest longer; a nap as long as naps go.
        assert_eq!(trick_seconds(&TRICKS[0], 1.5, 0.5), 3.0);
        assert_eq!(trick_seconds(&TRICKS[7], 0.0, 0.0), 6.0);
        assert!(trick_seconds(&TRICKS[9], 0.0, 0.0) >= NAP_FOR.0);
    }

    /// Stage 38: the wall and the ledge, the runs, and what a pet finds at a window's edge.
    #[test]
    fn a_pet_climbs_hangs_pulls_up_and_jumps_the_gap() {
        use crate::pet_tops::Surface;
        for dog in [false, true] {
            // The sheets say where the wall and the ledge are in the picture.
            let g = holds(dog).expect("the sheets place the wall and the ledge");
            assert!(g.wall > 48.0 && g.wall < 96.0, "the wall is on the pet's right");
            assert_eq!(g.hang.0, g.wall, "it hangs from the top of the wall it climbed");
            assert!(g.hang.1 < 40.0, "the ledge is high in the picture while it hangs");
            assert!(g.top.0 < 48.0 && (g.top.1 - g.ground).abs() < 2.0, "pulled up, the corner is at its heels");
            for name in ["paw", "run", "skid", "wobble", "roll_over", "climb", "hang", "pull_up"] {
                assert!(anim(dog, name).is_some(), "{name}");
            }
            // Running and climbing strips play at the pace the window moves.
            for (name, pace) in [("run", RUN), ("climb", CLIMB)] {
                let stride = manifest(dog)[name]["stride_css_px"].as_f64().unwrap();
                assert!((anim(dog, name).unwrap().seconds - stride / pace).abs() < 1e-9, "{name}");
            }
            // Letting itself down is the pull up backwards; the loaf is the cat's (the dog scratches).
            assert_eq!(first_of(dog, "let_down"), "pull_up");
            assert_eq!(first_of(dog, "loaf"), if dog { "scratch" } else { "knead" });
            assert_eq!(first_of(dog, pose(Act::Ride, "idle", None)), "wobble");
        }
        assert_eq!(pose(Act::LetDown, "idle", None), "let_down");

        // A point of the picture on a place on the screen: the picture is 96 wide in a 104 wide
        // window, and mirrored when the pet faces left.
        assert_eq!(window_x(1000, 74.0, false, 1.0), 1000 - 78);
        assert_eq!(window_x(1000, 74.0, true, 1.0), 1000 - 26);
        assert_eq!(window_x(1000, 74.0, false, 2.0), 1000 - 156);
        let g = Holds { wall: 74.0, hang: (74.0, 22.0), top: (30.0, 77.0), ground: 77.0 };
        let left = Wall { id: "w".into(), edge: 500, top: 300, bottom: 700, left_side: true };
        let right = Wall { edge: 900, left_side: false, ..left.clone() };
        assert!(!left.facing_left() && right.facing_left(), "it faces the window");
        assert_eq!(left.climbing(&g, 1.0), 422);
        assert_eq!(left.hanging(&g, 96, 1.0), (422, 300 - 96 + 55), "the ledge 55 over its feet");
        assert_eq!(left.on_top(&g, 96, 1.0), (466, 204), "feet on the top");
        assert_eq!(right.climbing(&g, 1.0), 900 - 26);
        assert!(left.on_top(&g, 96, 1.0).0 + 52 > 500 && right.on_top(&g, 96, 1.0).0 + 52 < 900, "its middle is over the window");
        assert_eq!((along((0, 100), (40, 20), 0.0), along((0, 100), (40, 20), 0.5), along((0, 100), (40, 20), 2.0)), ((0, 100), (20, 60), (40, 20)));

        // Window tops: "a" whole; "b" with its left end under another window; one too high.
        let tops = vec![
            Surface::of("a", 400, 900, 500, 1000),
            Surface { id: "b".into(), left: 1200, right: 1500, y: 480, whole: (1000, 1500), bottom: 800 },
            Surface::of("high", 2000, 2400, 100, 1000),
        ];
        // From the ground (feet at 1000): the near side of "a", whose side comes down to it.
        let wall = wall_near(&tops, 200, 1000, 520, (70, 560), 12, 0.9).unwrap();
        assert_eq!((wall.id.as_str(), wall.edge, wall.top, wall.bottom, wall.left_side), ("a", 400, 500, 1000, true));
        assert!(!wall_near(&tops, 1000, 1000, 520, (70, 560), 12, 0.0).unwrap().left_side, "its right side from the right");
        assert_eq!(wall_near(&tops, 200, 560, 520, (70, 560), 12, 0.0), None, "the top is not far enough over it");
        assert_eq!(wall_near(&tops, 2200, 1000, 520, (70, 560), 12, 0.0), None, "too high to climb");
        // "b" ends 200 over the ground: only a pet that can hop that high gets onto its side.
        assert_eq!(wall_near(&tops, 1600, 1000, 520, (70, 560), 12, 0.0), None);
        assert_eq!(wall_near(&tops, 1600, 1000, 520, (70, 560), 240, 0.0).unwrap().id, "b");
        // On "b", only its right end is its own side.
        let on_b = Perch { id: "b".into(), left: 1200, right: 1500, feet: 480 };
        assert_eq!(side_of(&tops, &on_b, true, 70), None);
        let side = side_of(&tops, &on_b, false, 70).unwrap();
        assert_eq!((side.edge, side.top, side.left_side), (1500, 480, false));
        assert_eq!(side_of(&tops, &on_b, false, 400), None, "no drop to speak of");
        // From the right end of "a", "b" is across a gap; nothing is across its left end.
        let on_a = Perch { id: "a".into(), left: 400, right: 900, feet: 500 };
        assert_eq!(across(&tops, &on_a, false, (12, 300), 130, 52).unwrap().id, "b");
        assert_eq!(across(&tops, &on_a, false, (12, 200), 130, 52), None, "too wide");
        assert_eq!(across(&tops, &on_a, false, (12, 300), 10, 52), None, "too much higher");
        assert_eq!(across(&tops, &on_a, true, (12, 300), 130, 52), None);

        // Desktop icons (stage 38.5): small places, not windows. From the ground a pet jumps up
        // onto one in reach; from an icon, to one near it, up or down; never onto its own.
        let mut with_icons = tops.clone();
        with_icons.extend([Surface::of("icon:0:a.desktop", 4, 108, 264, 328), Surface::of("icon:0:b.desktop", 116, 220, 264, 328), Surface::of("icon:0:far.desktop", 1796, 1900, 8, 72)]);
        assert!(is_icon("icon:0:a.desktop") && !is_icon("a"));
        let up = icon_near(&with_icons, None, 150, 1000, 420, 300, 0.0).unwrap();
        assert_eq!((up.id.as_str(), up.feet), ("icon:0:a.desktop", 264));
        let on_a = Perch { id: "icon:0:a.desktop".into(), left: 4, right: 108, feet: 264 };
        assert_eq!(icon_near(&with_icons, Some(&on_a), 56, 264, 420, 300, 0.99).unwrap().id, "icon:0:b.desktop");
        assert_eq!(icon_near(&tops, None, 150, 1000, 420, 300, 0.0), None, "no icons, nothing to jump onto");
        // An icon is no wall to climb, no side to hang from, and no window top to leap or jump to.
        assert_eq!(wall_near(&with_icons, 56, 400, 520, (70, 560), 240, 0.0), None);
        assert_eq!(side_of(&with_icons, &on_a, true, 10), None);
        assert_eq!(across(&with_icons, &Perch { id: "x".into(), left: -200, right: -10, feet: 264 }, false, (12, 300), 130, 40), None);
        assert_eq!(leap_to(&with_icons[3..], 56, 700, 420, 40, 0.0), None);

        // Zoomies run on the way it faces, to the end of its floor at most, if there is room.
        assert_eq!(zoom_to(500, 0, 2000, false, 400), Some(900));
        assert_eq!(zoom_to(500, 0, 2000, true, 400), Some(100));
        assert_eq!(zoom_to(1900, 0, 2000, false, 400), Some(2000));
        assert_eq!(zoom_to(1950, 0, 2000, false, 400), None);

        // The new tricks, and the little extras a pet does unasked.
        assert_eq!((TRICKS[12].label(false), TRICKS[12].label(true)), ("Make biscuits", "Scratch an itch"));
        assert_eq!((TRICKS[13].label(false), TRICKS[13].act), ("Zoomies", Act::Run));
        assert_eq!(trick_seconds(&TRICKS[12], 3.0, 0.0), 9.0);
        assert_eq!((aside(Act::Idle, 0.15), aside(Act::Walk, 0.21), aside(Act::Idle, 0.5), aside(Act::Sit, 0.15)), (Some("paw"), Some("roll"), None, Some("groom")));
        assert!(nap_due(NAP_AFTER, Act::Loaf, false, false) && !nap_due(NAP_AFTER, Act::Climb, false, false));
    }

    #[test]
    fn pets_hear_when_their_bot_changes() {
        // No pets listening: nothing is sent.
        bot_changed("nobody-listens");
        let mut heard = news().subscribe();
        bot_changed("kiwi");
        bot_changed("scout");
        assert_eq!(heard.try_recv().unwrap(), "kiwi");
        assert_eq!(heard.try_recv().unwrap(), "scout");
        assert!(heard.try_recv().is_err());
    }

    #[test]
    fn the_long_nap_comes_after_a_long_quiet() {
        assert!(!nap_due(NAP_AFTER - 1.0, Act::Idle, false, false), "not yet");
        for resting in [Act::Walk, Act::Idle, Act::Sit, Act::Sleep] {
            assert!(nap_due(NAP_AFTER, resting, false, false), "{resting:?}");
        }
        assert!(!nap_due(NAP_AFTER * 2.0, Act::Idle, true, false), "never while its bot works or waits");
        assert!(!nap_due(NAP_AFTER * 2.0, Act::Idle, false, true), "a one-shot pose finishes first");
        for held in [Act::Carried, Act::Chat, Act::Fall, Act::Nap, Act::Crouch] {
            assert!(!nap_due(NAP_AFTER * 2.0, held, false, false), "{held:?}");
        }
        assert_eq!(pose(Act::Nap, "idle", None), "nap");
        // It curls up on the way in, sleeps in a loop, and waking leads to standing.
        assert_eq!(first_of(false, "nap"), "curl_up");
        assert_eq!(anim(false, "curl_up").unwrap().next.as_deref(), Some("nap"));
        assert!(anim(false, "nap").unwrap().looped);
        assert_eq!(anim(false, "wake").unwrap().next.as_deref(), Some("idle"));
        assert!(NAP_FOR.0 < NAP_FOR.1);
    }

    #[test]
    fn a_carried_pet_dangles_and_swings_behind_the_hand() {
        assert_eq!(pose(Act::Carried, "idle", None), "dangle");
        assert!(anim(false, "dangle").unwrap().looped);
        assert_eq!((swing(9, 4), swing(-9, 4), swing(3, 4), swing(0, 0)), (1, -1, 0, 0));
        // Going the way it faces, the body trails back; the other way, it swings fore.
        assert_eq!(lean_name(1, false), "back");
        assert_eq!(lean_name(-1, true), "back");
        assert_eq!(lean_name(-1, false), "fore");
        assert_eq!(lean_name(1, true), "fore");
        assert_eq!(lean_name(0, true), "");
    }

    #[test]
    fn idle_extras_fit_what_the_pet_is_doing() {
        assert_eq!(aside(Act::Sit, 0.1), Some("groom"));
        assert_eq!(aside(Act::Sit, 0.45), Some("look"));
        assert_eq!(aside(Act::Sit, 0.9), None);
        assert_eq!(aside(Act::Idle, 0.05), Some("chase"));
        assert_eq!(aside(Act::Walk, 0.05), Some("chase"));
        assert_eq!(aside(Act::Idle, 0.5), None);
        assert_eq!(aside(Act::Sleep, 0.0), None);
        assert_eq!(aside(Act::Nap, 0.0), None);
        // Both one-shots lead back to where they began.
        assert_eq!(anim(false, &first_of(false, "chase")).unwrap().next.as_deref(), Some("idle"));
        assert_eq!(anim(false, &first_of(false, "look")).unwrap().next.as_deref(), Some("sit"));
    }

    #[test]
    fn a_pet_does_what_its_bot_does() {
        assert_eq!(pose(Act::Walk, "idle", None), "walk");
        assert_eq!(pose(Act::Idle, "working", None), "working");
        assert_eq!(pose(Act::Chat, "waiting", None), "waiting");
        assert_eq!(pose(Act::Carried, "working", None), "dangle");
        let mut seed = 7;
        let rolls: Vec<f64> = (0..100).map(|_| chance(&mut seed)).collect();
        assert!(rolls.iter().all(|r| (0.0..1.0).contains(r)));
        assert!(rolls.iter().any(|r| *r < 0.2) && rolls.iter().any(|r| *r > 0.8), "spread out");
        assert_eq!(pose(Act::Leap, "idle", None), "jump");
        // A leap starts and ends where it should and rises in between.
        assert_eq!(arc((0, 500), (200, 300), 0.0, 70.0), (0, 500));
        assert_eq!(arc((0, 500), (200, 300), 1.0, 70.0), (200, 300));
        assert!(arc((0, 500), (200, 300), 0.5, 70.0).1 < 300, "over the top");
        let tops = vec![
            crate::pet_tops::Surface::of("a", 100, 600, 400, 800),
            crate::pet_tops::Surface::of("b", 300, 900, 200, 600),
        ];
        assert_eq!(below(&tops, 350, 100).unwrap().id, "b", "the first top under it");
        assert_eq!(below(&tops, 150, 300).unwrap().id, "a");
        assert_eq!(below(&tops, 950, 100), None);
        let (land, onto) = leap_to(&tops, 150, 700, 420, 50, 0.0).unwrap();
        assert_eq!((onto.id.as_str(), land), ("a", 150));
        assert_eq!(leap_to(&tops, 2000, 700, 420, 50, 0.0), None, "too far");
        assert_eq!(pose(Act::Fall, "idle", None), "air");
        // At work, at what its bot is doing; ready to pounce, crouched (stage 29.8).
        assert_eq!(pose(Act::Idle, "working", Some("coding")), "coding");
        assert_eq!(pose(Act::Chat, "working", Some("researching")), "researching");
        assert_eq!(pose(Act::Idle, "idle", Some("coding")), "idle");
        assert_eq!(pose(Act::Crouch, "idle", None), "crouch");
        // The robot cat's sheets: every pose has something to play, and one-shots lead on.
        for p in ["idle", "walk", "sit", "sleep", "working", "waiting", "jump", "air", "land", "drag",
                  "happy", "stretch", "groom", "yawn", "wave", "crouch", "coding", "designing", "researching",
                  "nap", "wake", "dangle", "chase", "look"] {
            assert!(anim(false, &first_of(false, p)).is_some(), "{p}");
        }
        assert_eq!(first_of(false, "sit"), "sit_down");
        assert_eq!(anim(false, "sit_down").unwrap().next.as_deref(), Some("sit"));
        assert!(anim(false, "walk").unwrap().looped && !anim(false, "land").unwrap().looped);
        // A one-shot that led back into the loop doesn't sit down (or lie down) all over again.
        assert_eq!(start_of(false, "sit", "sit"), "sit");
        assert_eq!(start_of(false, "sit", "idle"), "sit_down");
        assert_eq!(start_of(false, "look", "sit"), "look_around", "a look around still plays from sitting");
        assert_eq!(start_of(false, "idle", "idle"), "idle");
        assert_eq!(PetInfo::from_wire(&json!({ "botId": "b1", "name": "Kiwi", "color": "purple", "mark": "cat-visor" })).unwrap().mark, "cat-visor");
    }

    #[test]
    fn a_dog_bot_walks_the_desktop_as_the_dog() {
        // Its own sheets, in their own folder, listed by its own manifest.
        assert_eq!(manifest(true)["species"].as_str(), Some("dog"));
        assert!(sheets(true).ends_with("/dog") && !sheets(false).ends_with("/dog"));
        // Every pose the window can ask for has something to play, as the cat's do; one-shots lead on.
        for p in ["idle", "walk", "sit", "sleep", "working", "waiting", "jump", "air", "land", "drag",
                  "happy", "stretch", "groom", "yawn", "wave", "crouch", "coding", "designing", "researching",
                  "nap", "wake", "dangle", "chase", "look"] {
            let first = first_of(true, p);
            let a = anim(true, &first).unwrap_or_else(|| panic!("{p}"));
            if let Some(next) = &a.next {
                assert!(anim(true, next).is_some_and(|n| n.looped), "{p}: {first} leads to {next}");
            }
            assert!(play_seconds(true, p) > 0.0, "{p}");
        }
        // Where the cat chases its tail and washes, the dog bows to play and cocks its head.
        assert_eq!((first_of(true, "chase"), first_of(true, "groom")), ("play_bow".to_string(), "head_tilt".to_string()));
        assert_eq!((first_of(false, "chase"), first_of(false, "groom")), ("tail_chase".to_string(), "groom".to_string()));
        assert_eq!(anim(true, "head_tilt").unwrap().next.as_deref(), Some("sit"));
        // It trots at the speed the window moves, so its paws don't slide either.
        let stride = manifest(true)["walk"]["stride_css_px"].as_f64().unwrap();
        assert!((anim(true, "walk").unwrap().seconds - stride / WALK).abs() < 1e-9);
        // The two have the same frame and stand on the same ground.
        assert_eq!(manifest(true)["frame"], manifest(false)["frame"]);
        let ground = |dog: bool| manifest(dog)["ground_css_y"].as_f64().unwrap();
        assert!((ground(true) - ground(false)).abs() < 0.25, "within a quarter of a pixel");
    }
}
