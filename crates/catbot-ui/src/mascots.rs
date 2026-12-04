//! Catbot's bot pictures: three original cats, each filled with the bot's identity colour shaded
//! light to dark, and the letter circle. Moo kept all four as choices (the Codex note
//! "2026-11-14 Catbot bots choose their mascot").
//!
//! The cats were drawn for Catbot (viewBox 0 0 64 64, legible from 16px up). None of them uses
//! OpenMausBot's mascot shapes.
//!
//! They are alive: the body moves by state, the eyes blink, glance about and follow the pointer.
//! Since stage 31 the ears prick up while the bot works, a "?" shows (with one ear cocked) while
//! it waits on the person, a bot that has just finished gives one small hop, and the robot cat's
//! pictures blink and glance too (as rendered looks, see `RobotMark`).
//! All of that runs in the page (`assets/mascots.css` and `MASCOT_LIFE` below), never as a Rust
//! render per frame. The motion approach is after OpenMausBot's mascot-motion.ts, CursorAvatar.tsx
//! and Avatar.tsx (Apache-2.0, see NOTICE); the groups here (`cat-blink`, `cat-look`,
//! `cat-glance`) only give that motion something to hold.

use std::sync::atomic::{AtomicUsize, Ordering};

use dioxus::prelude::*;

/// The pictures, as stored on a bot: the cats, the letter, and the dogs (Dogbot, Moo's ask on
/// 2026-11-27: a bot is a cat or a dog by the picture it wears; cats stay the default).
pub const MARKS: [(&str, &str); 9] = [
    ("cat-head", "Cat head"), ("cat-sitting", "Sitting cat"), ("cat-visor", "Visor cat"), ("robot-head", "Robot cat head"), ("robot-full", "Robot cat"), ("letter", "Letter"),
    ("dog-head", "Dog head"), ("robot-dog-head", "Robot dog head"), ("robot-dog-full", "Robot dog"),
];

/// Whether a picture makes its bot a dog: its small animations in the window are the robot
/// dog's, and as a desktop pet it walks about as the dog.
pub fn is_dog(mark: &str) -> bool {
    mark == "dog-head" || mark.starts_with("robot-dog-")
}

/// Dogbot's icon: the robot dog's head in teal, as Catbot's own icon is the robot cat's (which
/// stays the app's icon). It heads the dogs among the pictures in a bot's Look tab.
pub const DOGBOT_ICON: Asset = asset!("/assets/icon/dogbot-64.png");

/// The colours a bot can wear, as the stylesheet names them.
pub const COLORS: [&str; 12] = ["green", "blue", "red", "orange", "purple", "cyan", "pink", "yellow", "teal", "coral", "silver", "chrome"];

/// Each picture on the page needs its own gradient id.
static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

const INK: &str = "#14171d";

/// The cats' eyes, run in the page: one small script for the whole document, so it holds for
/// cats added later and costs Rust nothing. Installed once by `App`. After OpenMausBot's
/// CursorAvatar.tsx (`BLINK`, the look-around) and Avatar.tsx (`onPointerMove`, `POINTER_GAZE`),
/// Apache-2.0, see NOTICE.
///
/// - Blinks and glances: four times a second it looks over the cats on the page and starts
///   whatever is due on each one's own random clock, by setting `data-blink` on the picture or
///   `--glance-x` / `--glance-y` (-1..1) on its `.cat-glance` groups (and `data-glance`, "near"
///   or "far", on a robot cat, whose looks are rendered pictures). Glances are for idle cats:
///   a working cat scans (CSS) and a waiting cat keeps its eyes on the person.
/// - Following the pointer: the cat under the pointer, or the one inside the `[data-cat-follow]`
///   area under it (a sidebar row, a picker tile), gets `data-look`, and `--look-x` / `--look-y`
///   (-1..1) on its `.cat-look` groups.
///
/// - Resting: while the window isn't the one in use, `data-cats-rest` on `<html>`; the cats hold
///   still (no breathing, blinks or glances) until it is again. Their eyes still turn to a
///   pointer passing over them, since that only moves when the person does.
///
/// `mascots.css` turns those into motion. With reduced motion asked for, the script does nothing.
pub const MASCOT_LIFE: &str = r#"
(() => {
    if (window.__catbotMascotLife) return;
    window.__catbotMascotLife = true;
    const still = matchMedia("(prefers-reduced-motion: reduce)");
    const between = (low, high) => low + Math.random() * (high - low);
    const set = (cat, part, values) => {
        for (const el of cat.querySelectorAll(part)) {
            for (const [name, value] of Object.entries(values)) {
                if (value === null) el.style.removeProperty(name); else el.style.setProperty(name, value);
            }
        }
    };

    // Blinks and glances. How often a cat blinks, by state, in ms (their BLINK table).
    const BLINK = { idle: [5000, 12000], working: [2800, 5500], waiting: [2000, 4000] };
    const BLINK_MS = 320;
    const cats = document.getElementsByClassName("catbot-mark");
    const clocks = new WeakMap();
    const centre = (cat, clock) => {
        if (!clock.glancing) return;
        clock.glancing = false;
        set(cat, ".cat-glance", { "--glance-x": null, "--glance-y": null });
        cat.removeAttribute("data-glance");
    };
    // Resting: while the window isn't the one in use (another window has focus, or it is
    // minimised or on another desktop) the cats hold still. `mascots.css` pauses the body under
    // data-cats-rest; here a blink in progress opens and a glance comes back to centre.
    const root = document.documentElement;
    const resting = () => root.hasAttribute("data-cats-rest");
    // The 250 ms tick runs only while the cats are awake: resting, nothing wakes the page for them.
    let ticking = 0;
    const startTicking = () => { if (!ticking) ticking = setInterval(tick, 250); };
    const stopTicking = () => { if (ticking) { clearInterval(ticking); ticking = 0; } };
    const rest = () => {
        stopTicking();
        if (resting()) return;
        root.setAttribute("data-cats-rest", "");
        for (const cat of cats) {
            cat.removeAttribute("data-blink");
            const clock = clocks.get(cat);
            if (clock) { clock.openAt = 0; centre(cat, clock); }
        }
    };
    const wake = () => {
        if (document.hidden || !document.hasFocus()) return;
        root.removeAttribute("data-cats-rest");
        startTicking();
        // A blink or a glance that came due while resting waits a moment rather than all at once.
        const now = performance.now();
        for (const cat of cats) {
            const clock = clocks.get(cat);
            if (!clock) continue;
            clock.blinkAt = Math.max(clock.blinkAt, now + between(400, 3000));
            clock.glanceAt = Math.max(clock.glanceAt, now + between(1000, 4000));
        }
    };
    window.addEventListener("blur", rest);
    window.addEventListener("focus", wake);
    document.addEventListener("visibilitychange", () => (document.hidden ? rest() : wake()));
    if (document.hidden || !document.hasFocus()) rest();

    const tick = () => {
        if (document.hidden || resting()) return;
        const now = performance.now();
        for (const cat of cats) {
            if (cat.dataset.mark === "letter") continue;
            let clock = clocks.get(cat);
            if (!clock) {
                clock = { blinkAt: now + between(500, 9000), openAt: 0, glanceAt: now + between(1500, 8000), backAt: 0, glancing: false };
                clocks.set(cat, clock);
            }
            if (still.matches) {
                cat.removeAttribute("data-blink");
                centre(cat, clock);
                continue;
            }
            const state = cat.dataset.state;
            if (clock.openAt && now >= clock.openAt) {
                clock.openAt = 0;
                cat.removeAttribute("data-blink");
            } else if (!clock.openAt && now >= clock.blinkAt) {
                cat.setAttribute("data-blink", "");
                clock.openAt = now + BLINK_MS + 40;
                const [low, high] = BLINK[state] || BLINK.idle;
                // Now and then, a double blink.
                clock.blinkAt = Math.random() < 0.15 ? clock.openAt + 150 : now + between(low, high);
            }
            if (state !== "idle" || cat.hasAttribute("data-look")) {
                centre(cat, clock);
                clock.glanceAt = Math.max(clock.glanceAt, now + 1500);
            } else if (clock.glancing && now >= clock.backAt) {
                centre(cat, clock);
            } else if (!clock.glancing && now >= clock.glanceAt) {
                const side = Math.random() < 0.5 ? -1 : 1;
                set(cat, ".cat-glance", { "--glance-x": (side * between(0.55, 1)).toFixed(2), "--glance-y": between(-0.8, 0.5).toFixed(2) });
                // The robot cat has no eyes to slide: its picture steps to a rendered glance.
                if (cat.classList.contains("catbot-robot")) cat.dataset.glance = side < 0 ? "near" : "far";
                clock.glancing = true;
                clock.backAt = now + between(700, 2200);
                // Often a second look elsewhere soon after, then a longer rest.
                clock.glanceAt = clock.backAt + (Math.random() < 0.3 ? between(300, 900) : between(3500, 9000));
            }
        }
    };
    if (!resting()) startTicking();

    // Following the pointer.
    let cat = null, frame = 0, x = 0, y = 0, under = null;
    const release = () => {
        if (!cat) return;
        set(cat, ".cat-look", { "--look-x": null, "--look-y": null });
        cat.removeAttribute("data-look");
        cat = null;
    };
    const find = () => {
        if (still.matches || !(under instanceof Element)) return null;
        const direct = under.closest("svg.catbot-mark");
        if (direct) return direct;
        const area = under.closest("[data-cat-follow]");
        return area ? area.querySelector("svg.catbot-mark") : null;
    };
    const update = () => {
        frame = 0;
        const next = find();
        if (next !== cat) release();
        if (!next) return;
        cat = next;
        const box = cat.getBoundingClientRect();
        const half = Math.max(box.width / 2, 1);
        const dx = x - (box.left + box.width / 2), dy = y - (box.top + box.height / 2);
        // Inside the picture the eyes turn in proportion; beyond it they look fully that way.
        const reach = Math.max(half, Math.hypot(dx, dy));
        set(cat, ".cat-look", { "--look-x": (dx / reach).toFixed(3), "--look-y": (dy / reach).toFixed(3) });
        cat.setAttribute("data-look", "");
    };
    const moved = (event) => {
        if (event.pointerType === "touch") return;
        x = event.clientX; y = event.clientY; under = event.target;
        if (!frame) frame = requestAnimationFrame(update);
    };
    const left = () => { under = null; if (!frame) frame = requestAnimationFrame(update); };
    document.addEventListener("pointermove", moved, { passive: true });
    document.documentElement.addEventListener("pointerleave", left);
    window.addEventListener("blur", left);
})();
"#;

/// The robot cat's colour, baked (stage 36.12). A robot cat is three renders: the cat with a grey
/// shell, the shell's mask (the bot's colour, multiplied in) and its gloss (screened on top). Drawn
/// as three layers with CSS blending, Windows' WebView left the colour layer out in the sidebar
/// and the chat's name pill (Moxie was silver there, teal in the right panel), and WebKit has
/// failed to repaint it before. So the page bakes the three into one picture per render and
/// colour with a canvas, once, and shows that; the layers stay underneath only until it's ready,
/// or for good if baking fails. A skin change bakes again in the skin's own colours.
///
/// It watches for robot cats (`data-robot-base`, `-mask`, `-gloss`, `-color` on the picture) as
/// they come and change, coalesced to one look per frame.
pub const ROBOT_TINT: &str = r#"
(() => {
    if (window.__catbotRobotTint) return;
    window.__catbotRobotTint = true;
    const images = new Map();
    const load = (url) => {
        if (!images.has(url)) images.set(url, new Promise((ok, no) => {
            const image = new Image();
            image.onload = () => ok(image);
            image.onerror = no;
            image.src = url;
        }));
        return images.get(url);
    };
    const baked = new Map();
    const bake = (base, mask, gloss, colour) => {
        const key = base + "|" + colour;
        if (!baked.has(key)) baked.set(key, Promise.all([load(base), load(mask), load(gloss)]).then(([b, m, g]) => {
            const w = b.naturalWidth, h = b.naturalHeight;
            if (!w || !h) return null;
            const tint = document.createElement("canvas");
            tint.width = w; tint.height = h;
            const t = tint.getContext("2d");
            t.fillStyle = colour;
            t.fillRect(0, 0, w, h);
            t.globalCompositeOperation = "destination-in";
            t.drawImage(m, 0, 0, w, h);
            const out = document.createElement("canvas");
            out.width = w; out.height = h;
            const o = out.getContext("2d");
            o.drawImage(b, 0, 0, w, h);
            o.globalCompositeOperation = "multiply";
            o.drawImage(tint, 0, 0);
            o.globalCompositeOperation = "screen";
            o.drawImage(g, 0, 0, w, h);
            o.globalCompositeOperation = "destination-in";
            o.drawImage(b, 0, 0, w, h);
            return out.toDataURL("image/png");
        }).catch(() => null));
        return baked.get(key);
    };
    const robots = document.getElementsByClassName("catbot-robot");
    let skin = 0, frame = 0;
    const look = () => {
        frame = 0;
        for (const cat of robots) {
            const { robotBase: base, robotMask: mask, robotGloss: gloss, robotColor: name } = cat.dataset;
            const strip = cat.querySelector(".robot-looks");
            if (!base || !mask || !gloss || !name || !strip) continue;
            const want = base + "|" + name + "|" + skin;
            if (cat.__tintFor === want) continue;
            cat.__tintFor = want;
            const colour = getComputedStyle(cat).getPropertyValue("--identity-" + name).trim();
            if (!colour) continue;
            bake(base, mask, gloss, colour).then((url) => {
                if (cat.__tintFor !== want) return;
                if (url) {
                    strip.style.setProperty("--robot-baked", `url("${url}")`);
                    strip.setAttribute("data-baked", "");
                } else {
                    strip.removeAttribute("data-baked");
                }
            });
        }
    };
    const soon = () => { if (!frame) frame = requestAnimationFrame(look); };
    new MutationObserver((changes) => {
        for (const change of changes) {
            if (change.type === "childList" ? change.addedNodes.length : change.attributeName === "data-robot-color" || change.attributeName === "data-robot-base") {
                soon();
                return;
            }
        }
    }).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-robot-color", "data-robot-base"] });
    // A skin changes the colours: bake again.
    new MutationObserver(() => { skin += 1; soon(); }).observe(document.documentElement, { attributes: true, attributeFilter: ["data-skin", "class", "style"] });
    soon();
})();
"#;

/// What makes one picture's body move unlike the next: a tempo and a starting point, as CSS
/// variables (read by `mascots.css`). Fixed for the picture's life, so the `style` they go in
/// never changes after the first render. (Blinks and glances keep their own random clocks.)
fn vary(n: usize) -> String {
    // Fractions of n times unrelated irrationals: well spread, and the same on every run.
    let part = |by: f64| (n as f64 * by).fract();
    format!("--cat-k:{:.3};--cat-phase:-{:.2}s", 0.85 + 0.35 * part(0.618_034), 4.0 * part(0.754_878))
}

/// A bot's picture. `mark` is one of `MARKS` (anything else draws the cat head); `state` is
/// "idle", "working" or "waiting": it sets how the picture moves, and the cat head's eyes.
#[component]
pub fn BotMark(
    color: String,
    initial: String,
    size: u32,
    #[props(default = "cat-head".to_string())] mark: String,
    #[props(default = "idle".to_string())] state: String,
    /// The bot's own picture (stage 23): shown instead of its mark.
    #[props(default)]
    picture: Option<Picture>,
    /// Give one small hop now (a reply of this bot's has just arrived). A picture also hops by
    /// itself when its `state` goes from "working" to "idle".
    #[props(default)]
    hop: bool,
) -> Element {
    // What the state was at the last draw, and whether the hop it earned is still showing.
    let seen = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new((state.clone(), false))));
    let hop = {
        let mut seen = seen.borrow_mut();
        if seen.0 != state {
            seen.1 = finished(&seen.0, &state);
            seen.0 = state.clone();
        }
        hop || seen.1
    };
    if let Some(picture) = picture {
        return rsx! { PictureMark { picture, size, color, hop } };
    }
    match mark.as_str() {
        "letter" => rsx! { LetterMark { color, initial, size, state, hop } },
        "cat-sitting" => rsx! { CatSitting { color, size, state, hop } },
        "cat-visor" => rsx! { CatVisor { color, size, state, hop } },
        "channel" => rsx! { ChannelMark { color, size, state } },
        "robot-head" | "robot-full" | "robot-dog-head" | "robot-dog-full" => rsx! { RobotMark { mark, color, size, state, hop } },
        "dog-head" => rsx! { DogHead { color, size, state, hop } },
        _ => rsx! { CatHead { color, size, state, hop } },
    }
}

/// Whether a picture going from one state to the next has just finished its work (and hops).
fn finished(before: &str, now: &str) -> bool {
    before == "working" && now == "idle"
}

/// How wide the "?" badge is drawn, in pixels, on a picture `size` pixels wide: about two
/// fifths of the picture, but never under 10 pixels (so it reads on the 16 to 20 pixel pictures
/// of a sidebar or a chat line, where it takes over half the width) nor over 22 (so it doesn't
/// crowd the large ones).
fn ask_width(size: u32) -> f64 {
    (size as f64 * 0.42).clamp(10.0, 22.0)
}

/// The "?" on a drawn cat that waits on the person: a dark "?" on an amber disc (one fixed
/// amber: a skin's own warning colour can be too dark to carry it) with a rim in the app's own
/// ground, so it stands out on light and dark skins and off the cat. It sits on the picture's top right corner, a quarter of it past the edge.
/// Always in the picture; `mascots.css` shows it in the waiting state only.
#[component]
fn Ask(size: u32) -> Element {
    // In the cats' 64-unit drawing.
    let d = ask_width(size) * 64.0 / size.max(1) as f64;
    let (cx, cy) = (64.0 - d * 0.25, d * 0.25);
    rsx! {
        g { class: "cat-ask", style: "transform-origin:{cx:.2}px {cy:.2}px",
            circle { class: "cat-ask-disc", cx: "{cx:.2}", cy: "{cy:.2}", r: "{d / 2.0:.2}", stroke_width: "{d * 0.1:.2}" }
            text { x: "{cx:.2}", y: "{cy + d * 0.29:.2}", font_size: "{d * 0.82:.2}", font_weight: "800", text_anchor: "middle", fill: INK, "?" }
        }
    }
}

/// A cat's ears again, behind its head and in its colour: at rest the head hides them; pricked
/// (`mascots.css` stretches them from their roots) they stand taller than the head's own.
#[component]
fn Ears(id: String, left: &'static str, right: &'static str) -> Element {
    rsx! {
        path { class: "cat-ear cat-ear-l", fill: "url(#{id})", d: left }
        path { class: "cat-ear cat-ear-r", fill: "url(#{id})", d: right }
    }
}

/// The robot cat's pictures (stage 25.3): Fable's Blender model, its head or the whole cat sitting,
/// rendered by `art/pet3d/build_pet.py` (marks mode) in three passes like the desktop pet: the
/// cat with a grey shell, the shell's mask (the bot's colour, multiplied in) and its gloss
/// (screened back on top). Small pictures use the 64-pixel renders, drawn simpler to read small.
const ROBOT_MARKS: Asset = asset!("/assets/marks", AssetOptions::folder());

/// The robot-cat picture for `mark` at `size`: which renders, by name. Each is a strip of
/// `ROBOT_LOOKS` looks side by side (`marklife` mode of the art script).
/// The robot dog's are in `dog/` inside the folder, under the same names.
fn robot_files(mark: &str, size: u32) -> (String, String, String) {
    let kind = if mark.ends_with("-full") { "full" } else { "head" };
    let px = if size <= 40 { 64 } else { 256 };
    let dog = if is_dog(mark) { "dog/" } else { "" };
    let at = |pass: &str| format!("{ROBOT_MARKS}/{dog}marklife_{kind}_{pass}_{px}.png");
    (at("base"), at("mask"), at("gloss"))
}

/// The robot cat's looks, in the order they stand in a strip: resting (eyes open, a blink, a
/// glance to each side), at work (ears pricked, eyes narrowed; and its blink), and waiting on
/// the person (head tipped, an ear cocked, wide amber eyes; and its blink). `mascots.css` slides
/// the strip to the look for the picture's state, and to the blink beside it for a moment.
pub const ROBOT_LOOKS: [&str; 8] = ["idle", "idle_blink", "glance_near", "glance_far", "working", "working_blink", "waiting", "waiting_blink"];

#[component]
fn RobotMark(mark: String, color: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let vary = use_hook(|| new_id("robot").1);
    let (base, mask, gloss) = robot_files(&mark, size);
    let layer = "position:absolute;inset:0;background-size:100% 100%";
    // Keyed by the renders, so another picture is a new element: a changed mask on a blended
    // layer isn't always repainted.
    let shown = base.clone();
    rsx! {
        for _ in [()] { div {
            key: "{shown}",
            "aria-hidden": "true",
            class: "catbot-mark catbot-robot relative shrink-0 select-none",
            "data-mark": "{mark}",
            "data-state": "{state}",
            "data-hop": hop.then_some("true"),
            "data-robot-base": "{base}",
            "data-robot-mask": "{mask}",
            "data-robot-gloss": "{gloss}",
            "data-robot-color": "{color}",
            style: "{vary};width:{size}px;height:{size}px",
            // The strip is clipped to one look here, not on the picture, so the "?" may sit
            // past its corner.
            div { style: "position:absolute;inset:0;overflow:hidden",
                div { class: "robot-looks", style: "width:{ROBOT_LOOKS.len() * 100}%;isolation:isolate;-webkit-mask:url({base}) 0 0/100% 100% no-repeat;mask:url({base}) 0 0/100% 100% no-repeat",
                    div { style: "{layer};background-image:url({base})" }
                    div { style: "{layer};background:var(--identity-{color});mix-blend-mode:multiply;-webkit-mask:url({mask}) 0 0/100% 100% no-repeat;mask:url({mask}) 0 0/100% 100% no-repeat" }
                    div { style: "{layer};background-image:url({gloss});mix-blend-mode:screen" }
                }
            }
            span { class: "cat-ask", style: "--ask:{ask_width(size):.1}px", "?" }
        } }
    }
}

/// The identity colour as three gradient stops, light to dark, as their room avatars shade it.
fn stops(color: &str) -> (String, String, String) {
    let fill = format!("var(--identity-{color})");
    (format!("color-mix(in srgb, {fill} 82%, #ffffff)"), fill.clone(), format!("color-mix(in srgb, {fill} 82%, #000000)"))
}

#[component]
fn Gradient(id: String, color: String) -> Element {
    let (light, fill, dark) = stops(&color);
    rsx! {
        defs {
            linearGradient { id: "{id}", gradient_units: "userSpaceOnUse", x1: "42", y1: "2", x2: "22", y2: "62",
                stop { offset: "0", stop_color: "{light}" }
                stop { offset: "0.55", stop_color: "{fill}" }
                stop { offset: "1", stop_color: "{dark}" }
            }
        }
    }
}

/// A picture's gradient id, and its own motion variables.
fn new_id(kind: &str) -> (String, String) {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    (format!("{kind}-{n}"), vary(n))
}

/// A channel's picture: a "#" on a rounded square in its colour.
#[component]
fn ChannelMark(color: String, size: u32, state: String) -> Element {
    let (light, fill, dark) = stops(&color);
    let background = format!("linear-gradient(160deg, {light}, {fill} 55%, {dark})");
    let font = size / 2;
    let corner = size / 4;
    rsx! {
        span {
            "aria-hidden": "true",
            class: "catbot-mark flex shrink-0 select-none items-center justify-center font-bold text-white",
            "data-mark": "channel",
            "data-state": "{state}",
            width: "{size}px",
            height: "{size}px",
            font_size: "{font}px",
            border_radius: "{corner}px",
            background: "{background}",
            "#"
        }
    }
}

/// The letter in a circle: the stand-in from before the cats, kept as a choice.
#[component]
fn LetterMark(color: String, initial: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let (light, fill, dark) = stops(&color);
    let background = format!("linear-gradient(160deg, {light}, {fill} 55%, {dark})");
    let font = size * 2 / 5;
    rsx! {
        span {
            "aria-hidden": "true",
            class: "catbot-mark flex shrink-0 select-none items-center justify-center rounded-full font-semibold text-white",
            "data-mark": "letter",
            "data-state": "{state}",
            "data-hop": hop.then_some("true"),
            // One property each: Dioxus updates a changed property in place, where a changed
            // `style` string left the old background cleared and no new one set.
            width: "{size}px",
            height: "{size}px",
            font_size: "{font}px",
            background: "{background}",
            "{initial}"
        }
    }
}

/// Concept A: a chunky cat head with slit-pupil eyes that look aside while working and go wide
/// while waiting for the person.
#[component]
fn CatHead(color: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let (id, vary) = use_hook(|| new_id("cathead"));
    const HEAD: &str = "M8 11Q8 6 12.5 8L25 15.5Q32 13.5 39 15.5L51.5 8Q56 6 56 11L57 30Q60 37 58 44Q54 59 32 59Q10 59 6 44Q4 37 7 30Z";
    const INNER_EARS: &str = "M12 13.5L20.5 18.5Q15.5 21 13 25.5ZM52 13.5L43.5 18.5Q48.5 21 51 25.5Z";
    const NOSE: &str = "M29.2 47.2Q32 46.2 34.8 47.2Q35.6 47.7 35 48.6L32.8 51Q32 51.7 31.2 51L29 48.6Q28.4 47.7 29.2 47.2Z";
    // (eye rx, eye ry, pupil dx, pupil dy, pupil rx, pupil ry)
    let (eye_rx, eye_ry, dx, dy, pupil_rx, pupil_ry) = match state.as_str() {
        "working" => (7.0, 8.0, 3.0, 1.5, 2.8, 5.6),
        "waiting" => (7.4, 8.8, 0.0, 0.0, 4.6, 5.8),
        _ => (7.0, 8.0, 0.0, 0.0, 2.8, 5.6),
    };
    let (left_x, right_x, eye_y) = (20.5, 43.5, 37.0);
    rsx! {
        svg { "aria-hidden": "true", class: "catbot-mark shrink-0 select-none", "data-mark": "cat-head", "data-state": "{state}", "data-hop": hop.then_some("true"), style: "{vary}", width: "{size}", height: "{size}", view_box: "0 0 64 64",
            Gradient { id: id.clone(), color: color.clone() }
            Ears { id: id.clone(), left: "M8 11Q8 6 12.5 8L25 15.5L7.4 26Z", right: "M56 11Q56 6 51.5 8L39 15.5L56.6 26Z" }
            path { fill: "url(#{id})", d: HEAD }
            path { fill: "#000000", fill_opacity: "0.2", d: INNER_EARS }
            // Whites and pupils blink together; only the pupils look about, within the whites.
            g { class: "cat-blink",
                ellipse { cx: "{left_x}", cy: "{eye_y}", rx: "{eye_rx}", ry: "{eye_ry}", fill: "#ffffff" }
                ellipse { cx: "{right_x}", cy: "{eye_y}", rx: "{eye_rx}", ry: "{eye_ry}", fill: "#ffffff" }
                g { class: "cat-look", g { class: "cat-glance",
                    ellipse { cx: "{left_x + dx}", cy: "{eye_y + dy}", rx: "{pupil_rx}", ry: "{pupil_ry}", fill: INK }
                    ellipse { cx: "{right_x + dx}", cy: "{eye_y + dy}", rx: "{pupil_rx}", ry: "{pupil_ry}", fill: INK }
                } }
            }
            path { fill: INK, d: NOSE }
            Ask { size }
        }
    }
}

/// The dog (Dogbot): a round head with hanging ears, a pale muzzle and a big nose, drawn flat
/// like the cat head and alive the same way: round pupils that look aside while working and go
/// wide while waiting, and ears that lift from their roots (both at work, one when it asks).
#[component]
fn DogHead(color: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let (id, vary) = use_hook(|| new_id("doghead"));
    const HEAD: &str = "M32 7Q49 7 52 24Q54.5 39 49 49Q43 60 32 60Q21 60 15 49Q9.5 39 12 24Q15 7 32 7Z";
    const EAR_L: &str = "M19 9.5Q8.5 6.5 5 18Q2 30 5.5 40Q8.5 46.5 12.5 41Q15.5 31 21.5 16Z";
    const EAR_R: &str = "M45 9.5Q55.5 6.5 59 18Q62 30 58.5 40Q55.5 46.5 51.5 41Q48.5 31 42.5 16Z";
    const NOSE: &str = "M27.2 41.6Q32 39.8 36.8 41.6Q38.4 42.5 37.2 44.3L33.7 47.6Q32 48.8 30.3 47.6L26.8 44.3Q25.6 42.5 27.2 41.6Z";
    const MOUTH: &str = "M32 48.5L32 51.2M32 51.2Q29.4 54.8 25.8 52.8M32 51.2Q34.6 54.8 38.2 52.8";
    // (eye rx, eye ry, pupil dx, pupil dy, pupil r)
    let (eye_rx, eye_ry, dx, dy, pupil) = match state.as_str() {
        "working" => (5.6, 6.4, 2.0, 1.0, 3.3),
        "waiting" => (6.0, 7.0, 0.0, 0.0, 4.4),
        _ => (5.6, 6.4, 0.0, 0.0, 3.3),
    };
    let (left_x, right_x, eye_y) = (23.5, 40.5, 30.0);
    rsx! {
        svg { "aria-hidden": "true", class: "catbot-mark shrink-0 select-none", "data-mark": "dog-head", "data-state": "{state}", "data-hop": hop.then_some("true"), style: "{vary}", width: "{size}", height: "{size}", view_box: "0 0 64 64",
            Gradient { id: id.clone(), color: color.clone() }
            path { fill: "url(#{id})", d: HEAD }
            ellipse { cx: "32", cy: "47.5", rx: "11.5", ry: "9.5", fill: "#ffffff", fill_opacity: "0.3" }
            // Whites and pupils blink together; only the pupils look about, within the whites.
            g { class: "cat-blink",
                ellipse { cx: "{left_x}", cy: "{eye_y}", rx: "{eye_rx}", ry: "{eye_ry}", fill: "#ffffff" }
                ellipse { cx: "{right_x}", cy: "{eye_y}", rx: "{eye_rx}", ry: "{eye_ry}", fill: "#ffffff" }
                g { class: "cat-look", g { class: "cat-glance",
                    circle { cx: "{left_x + dx}", cy: "{eye_y + dy}", r: "{pupil}", fill: INK }
                    circle { cx: "{right_x + dx}", cy: "{eye_y + dy}", r: "{pupil}", fill: INK }
                } }
            }
            path { fill: INK, d: NOSE }
            path { fill: "none", stroke: INK, stroke_width: "1.7", stroke_linecap: "round", d: MOUTH }
            // The ears hang over the sides of the head, a shade darker than it.
            g { class: "cat-ear cat-ear-l",
                path { fill: "url(#{id})", d: EAR_L }
                path { fill: "#000000", fill_opacity: "0.22", d: EAR_L }
            }
            g { class: "cat-ear cat-ear-r",
                path { fill: "url(#{id})", d: EAR_R }
                path { fill: "#000000", fill_opacity: "0.22", d: EAR_R }
            }
            Ask { size }
        }
    }
}

/// Concept B: a whole cat sitting, tail curled round.
#[component]
fn CatSitting(color: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let (id, vary) = use_hook(|| new_id("catsit"));
    rsx! {
        svg { "aria-hidden": "true", class: "catbot-mark shrink-0 select-none", "data-mark": "cat-sitting", "data-state": "{state}", "data-hop": hop.then_some("true"), style: "{vary}", width: "{size}", height: "{size}", view_box: "0 0 64 64",
            Gradient { id: id.clone(), color: color.clone() }
            Ears { id: id.clone(), left: "M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8L12.2 15Z", right: "M43.5 5.5Q43.8 2.5 40.8 3.5L31.5 8L43.8 15Z" }
            path { fill: "none", stroke: "url(#{id})", stroke_width: "7.5", stroke_linecap: "round", d: "M42 56Q57 58 57.5 46Q57.8 40 53 37" }
            ellipse { cx: "28", cy: "45", rx: "19", ry: "16.5", fill: "url(#{id})" }
            path { fill: "url(#{id})", d: "M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8Q28 7 31.5 8L40.8 3.5Q43.8 2.5 43.5 5.5L43.8 16Q45 19 45 22Q45 36 28 36Q11 36 11 22Q11 19 12.2 16Z" }
            ellipse { cx: "28", cy: "49", rx: "9.5", ry: "10.5", fill: "#ffffff", fill_opacity: "0.25" }
            // The dot eyes, glints and all, shift a little and blink.
            g { class: "cat-look", g { class: "cat-glance", g { class: "cat-blink",
                ellipse { cx: "20.5", cy: "22.5", rx: "3.6", ry: "4.6", fill: INK }
                ellipse { cx: "35.5", cy: "22.5", rx: "3.6", ry: "4.6", fill: INK }
                circle { cx: "21.7", cy: "20.7", r: "1.3", fill: "#ffffff" }
                circle { cx: "36.7", cy: "20.7", r: "1.3", fill: "#ffffff" }
            } } }
            Ask { size }
        }
    }
}

/// Concept C: a rounded-square head whose corners rise into ears, with a dark visor.
#[component]
fn CatVisor(color: String, size: u32, state: String, #[props(default)] hop: bool) -> Element {
    let (id, vary) = use_hook(|| new_id("catvisor"));
    rsx! {
        svg { "aria-hidden": "true", class: "catbot-mark shrink-0 select-none", "data-mark": "cat-visor", "data-state": "{state}", "data-hop": hop.then_some("true"), style: "{vary}", width: "{size}", height: "{size}", view_box: "0 0 64 64",
            Gradient { id: id.clone(), color: color.clone() }
            Ears { id: id.clone(), left: "M7 9Q7 4 11.5 6.2L24 13L7 21Z", right: "M57 9Q57 4 52.5 6.2L40 13L57 21Z" }
            path { fill: "url(#{id})", d: "M7 9Q7 4 11.5 6.2L24 13L40 13L52.5 6.2Q57 4 57 9L57 46Q57 60 43 60L21 60Q7 60 7 46Z" }
            rect { x: "13", y: "24", width: "38", height: "24", rx: "10", fill: INK }
            // The face on the visor shifts as one (so the eyes never run into the nose); only
            // the pill eyes blink.
            g { class: "cat-look", g { class: "cat-glance",
                g { class: "cat-blink",
                    rect { x: "20.5", y: "30", width: "6", height: "11", rx: "3", fill: "#ffffff" }
                    rect { x: "37.5", y: "30", width: "6", height: "11", rx: "3", fill: "#ffffff" }
                }
                path { fill: "#ffffff", d: "M30 40.5L34 40.5Q34.8 40.7 34.3 41.5L32.6 43.3Q32 43.8 31.4 43.3L29.7 41.5Q29.2 40.7 30 40.5Z" }
            } }
            Ask { size }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ask_width, finished, is_dog, robot_files, vary};

    #[test]
    fn the_question_mark_reads_small_and_stays_modest_large() {
        // On the small pictures it takes over half the width; on the large ones about a third.
        assert_eq!((ask_width(16), ask_width(18), ask_width(20)), (10.0, 10.0, 10.0));
        assert!((ask_width(28) - 11.76).abs() < 0.01);
        assert_eq!((ask_width(64), ask_width(256)), (22.0, 22.0));
        let mut last = 0.0;
        for size in 12..=256 {
            assert!(ask_width(size) >= last, "never smaller on a larger picture");
            last = ask_width(size);
        }
    }

    #[test]
    fn a_picture_hops_when_its_bot_finishes() {
        assert!(finished("working", "idle"));
        assert!(!finished("idle", "idle") && !finished("idle", "working"));
        assert!(!finished("working", "waiting"), "it still needs the person: no hop yet");
        assert!(!finished("waiting", "idle"));
    }

    #[test]
    fn the_robot_cats_looks_come_in_pairs_with_their_blinks() {
        // mascots.css slides the strip by eighths: a state's look, and its blink one further on.
        let at = |name: &str| super::ROBOT_LOOKS.iter().position(|l| *l == name).unwrap();
        for state in ["idle", "working", "waiting"] {
            assert_eq!(at(&format!("{state}_blink")), at(state) + 1, "{state}");
        }
        assert_eq!((at("idle"), at("working"), at("waiting")), (0, 4, 6));
        assert_eq!((at("glance_near"), at("glance_far")), (2, 3));
        let css = include_str!("../assets/mascots.css");
        for (state, slide) in [("working", "--look: -50%"), ("waiting", "--look: -75%")] {
            assert!(css.contains(&format!(".catbot-robot[data-state=\"{state}\"] .robot-looks {{ {slide}; }}")), "{state}");
        }
    }

    #[test]
    fn robot_cats_use_the_small_renders_when_small() {
        let (base, mask, gloss) = robot_files("robot-full", 28);
        assert!(base.ends_with("/marklife_full_base_64.png") && mask.ends_with("/marklife_full_mask_64.png") && gloss.ends_with("/marklife_full_gloss_64.png"));
        assert!(robot_files("robot-head", 64).0.ends_with("/marklife_head_base_256.png"));
        for (mark, _) in super::MARKS {
            assert!(!mark.is_empty());
        }
    }

    #[test]
    fn a_dog_picture_makes_a_dog_and_cats_stay_cats() {
        let dogs: Vec<&str> = super::MARKS.iter().map(|(mark, _)| *mark).filter(|m| is_dog(m)).collect();
        assert_eq!(dogs, ["dog-head", "robot-dog-head", "robot-dog-full"]);
        assert!(!is_dog("cat-head") && !is_dog("robot-head") && !is_dog("robot-full") && !is_dog("letter") && !is_dog(""));
        // The robot dog's renders are the robot cat's names, in their own folder.
        let (base, mask, gloss) = robot_files("robot-dog-full", 28);
        assert!(base.ends_with("/dog/marklife_full_base_64.png") && mask.ends_with("/dog/marklife_full_mask_64.png") && gloss.ends_with("/dog/marklife_full_gloss_64.png"));
        assert!(robot_files("robot-dog-head", 64).0.ends_with("/dog/marklife_head_base_256.png"));
        assert!(!robot_files("robot-full", 28).0.contains("/dog/") && !robot_files("robot-head", 64).0.contains("/dog/"));
        // The drawn dog has its eye line and ear roots in the stylesheet, as each cat has.
        let css = include_str!("../assets/mascots.css");
        assert!(css.contains(".catbot-mark[data-mark=\"dog-head\"] { --gx:") && css.contains(".catbot-mark[data-mark=\"dog-head\"] { --ear-y:"));
        // Every picture is listed once.
        for (i, (mark, label)) in super::MARKS.iter().enumerate() {
            assert!(!label.is_empty() && !super::MARKS[..i].iter().any(|(m, l)| m == mark || l == label), "{mark}");
        }
    }

    #[test]
    fn pictures_move_out_of_step() {
        let all: Vec<String> = (0..40).map(vary).collect();
        for (i, one) in all.iter().enumerate() {
            assert!(one.starts_with("--cat-k:") && !one.contains(' '), "{one}");
            let tempo: f64 = one["--cat-k:".len()..one.find(';').unwrap()].parse().unwrap();
            assert!((0.85..=1.2).contains(&tempo), "{one}");
            assert!(!all[..i].contains(one), "picture {i} moves exactly like an earlier one");
        }
    }
}

/// A bot's own picture and how it's framed in its circle (stage 23).
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub url: String,
    /// 1 to 3.
    pub zoom: f64,
    /// What's in the middle, 0 to 1 across and down.
    pub x: f64,
    pub y: f64,
}

impl Picture {
    /// How the image sits in its circle.
    pub fn style(&self) -> String {
        let (x, y) = (self.x * 100.0, self.y * 100.0);
        format!("width:100%;height:100%;object-fit:cover;object-position:{x:.1}% {y:.1}%;transform:scale({:.3});transform-origin:{x:.1}% {y:.1}%", self.zoom)
    }
}

/// Where the picture can be drawn from: its address in a browser; in the apps (which reach Catbot
/// on their own), its bytes, fetched once and kept.
pub async fn picture_source(url: &str) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(url.to_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use base64::Engine as _;
        use std::collections::HashMap;
        use std::sync::Mutex;
        static KEPT: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
        if let Some(found) = KEPT.lock().ok()?.as_ref().and_then(|k| k.get(url).cloned()) {
            return Some(found);
        }
        let bytes = crate::api::bytes(url).await.ok()?;
        let kind = if bytes.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else if bytes.starts_with(b"GIF8") { "image/gif" } else if bytes.starts_with(b"RIFF") { "image/webp" } else { "image/png" };
        let data = format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
        KEPT.lock().ok()?.get_or_insert_with(HashMap::new).insert(url.to_string(), data.clone());
        Some(data)
    }
}

/// The picture in its circle, on the bot's colour while it loads.
#[component]
fn PictureMark(picture: Picture, size: u32, color: String, #[props(default)] hop: bool) -> Element {
    let url = picture.url.clone();
    let source = use_resource(use_reactive!(|url| async move { picture_source(&url).await }));
    let style = picture.style();
    rsx! {
        span { "data-bot-picture": true, "data-hop": hop.then_some("true"), class: "inline-flex shrink-0 overflow-hidden rounded-full", style: "width:{size}px;height:{size}px;background:var(--identity-{color})",
            if let Some(Some(src)) = source() {
                img { src: "{src}", alt: "", draggable: "false", style: "{style}" }
            }
        }
    }
}
