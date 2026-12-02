//! Attachments in the chat: picking and uploading files for a message, and showing them.
//!
//! A file is uploaded as soon as it's picked (`POST /api/bots/:id/attachments`, the bytes as
//! the body), so sending is quick; the message then names it. Pictures show as thumbnails,
//! anything else as a chip that opens the file. In the browser a picture is shown from its
//! address; in the apps (which reach Catbot with a key, or from another origin) it is fetched
//! and shown from its bytes.

use dioxus::prelude::*;
use serde_json::Value;

/// A file on a message.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Attached {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// `/api/attachments/<id>`.
    pub url: String,
}

impl Attached {
    pub fn from_wire(wire: &Value) -> Option<Attached> {
        Some(Attached {
            id: wire["id"].as_str()?.to_string(),
            name: wire["name"].as_str().unwrap_or("file").to_string(),
            mime: wire["mime"].as_str().unwrap_or("application/octet-stream").to_string(),
            size: wire["size"].as_u64().unwrap_or(0),
            url: wire["url"].as_str().unwrap_or_default().to_string(),
        })
    }

    pub fn list(wire: &Value) -> Vec<Attached> {
        wire.as_array().map(|list| list.iter().filter_map(Attached::from_wire).collect()).unwrap_or_default()
    }

    pub fn is_picture(&self) -> bool {
        ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&self.mime.as_str())
    }

    /// A bot's published page, to open beside the chat as a file is (stage 34.8).
    pub fn page(url: &str, title: &str) -> Attached {
        Attached { id: format!("page:{url}"), name: title.to_string(), mime: PAGE.into(), size: 0, url: url.to_string() }
    }

    /// Whether it opens beside the chat (stage 34.6), and how.
    pub fn preview(&self) -> Option<Preview> {
        if self.mime == PAGE {
            return Some(Preview::Page);
        }
        let ext = self.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        if self.mime == "application/pdf" || ext == "pdf" {
            return (self.size <= PREVIEW_PDF_MOST).then_some(Preview::Pdf);
        }
        const TEXT: &[&str] = &[
            "txt", "md", "markdown", "log", "csv", "tsv", "json", "jsonl", "yaml", "yml", "toml", "ini", "cfg", "conf", "xml", "html", "htm", "css", "js", "ts",
            "tsx", "jsx", "rs", "py", "sh", "bash", "rb", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "sql", "lua", "php", "swift", "r", "tex", "srt", "vtt",
        ];
        let text = self.mime.starts_with("text/") || matches!(self.mime.as_str(), "application/json" | "application/xml" | "application/x-yaml") || TEXT.contains(&ext.as_str());
        (text && self.size <= PREVIEW_TEXT_MOST).then_some(Preview::Text)
    }
}

/// How a file shows beside the chat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preview {
    Pdf,
    Text,
    /// A page a bot published (stage 34.8), at its address.
    Page,
}

/// What a published page is marked as, beside the chat.
const PAGE: &str = "text/html; catbot-page";

/// The biggest files shown beside the chat; bigger ones open as before.
const PREVIEW_PDF_MOST: u64 = 25 * 1024 * 1024;
const PREVIEW_TEXT_MOST: u64 = 2 * 1024 * 1024;

/// The file open beside each chat (stage 34.6, after MausBot 0.1.187), so it's there again on
/// coming back to that chat (0.1.186): chat → file.
#[derive(Clone, Copy)]
pub struct Previews(pub Signal<std::collections::HashMap<String, Attached>>);

/// The chat a message's files are in, for opening one beside it.
#[derive(Clone, PartialEq)]
pub struct InChat(pub String);

/// "1.2 MB", "340 KB", "12 bytes".
pub fn size_words(size: u64) -> String {
    match size {
        s if s >= 1024 * 1024 => format!("{:.1} MB", s as f64 / 1024.0 / 1024.0),
        s if s >= 1024 => format!("{} KB", s / 1024),
        s => format!("{s} bytes"),
    }
}

/// A picture on the system clipboard, as PNG: for a paste the page couldn't see (the Linux app's
/// web view doesn't pass a copied screenshot on to the page). Elsewhere the page sees them itself.
/// GTK answers through a callback, so the app's own loop keeps running while it reads.
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub async fn clipboard_picture() -> Option<Vec<u8>> {
    let (tx, rx) = futures_channel::oneshot::channel();
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_image(move |_, picture| {
        let _ = tx.send(picture.and_then(|p| p.save_to_bufferv("png", &[]).ok()));
    });
    rx.await.ok().flatten()
}

#[cfg(not(all(feature = "desktop", target_os = "linux")))]
pub async fn clipboard_picture() -> Option<Vec<u8>> {
    None
}

/// Uploads a picked file for a bot; the attachment the server made of it.
pub async fn upload(bot_id: &str, name: &str, mime: &str, bytes: Vec<u8>) -> Result<Attached, String> {
    let answer = crate::api::upload(&format!("/api/bots/{bot_id}/attachments"), name, mime, bytes).await?;
    Attached::from_wire(&answer["attachment"]).ok_or_else(|| "the upload came back without its file".to_string())
}

/// A message's attachments: pictures as thumbnails, other files as chips. `end` lines them up
/// on the right (the person's messages).
#[component]
pub fn Attachments(files: Vec<Attached>, end: bool) -> Element {
    if files.is_empty() {
        return rsx! {};
    }
    let side = if end { "justify-end" } else { "justify-start" };
    rsx! {
        div { class: "flex w-full flex-wrap gap-2 {side}", "data-attachments": true,
            for file in files {
                if file.is_picture() {
                    Picture { key: "{file.id}", file: file.clone() }
                } else {
                    FileChip { key: "{file.id}", file: file.clone() }
                }
            }
        }
    }
}

#[component]
fn Picture(file: Attached) -> Element {
    let source = use_resource({
        let file = file.clone();
        move || {
            let file = file.clone();
            async move { picture_source(&file).await }
        }
    });
    let alt = file.name.clone();
    let viewing = try_use_context::<Viewing>();
    rsx! {
        match source() {
            Some(Some(src)) => rsx! {
                button {
                    r#type: "button",
                    title: "{alt}",
                    "aria-label": "See {alt} bigger",
                    class: "cursor-zoom-in rounded-xl focus-visible:outline-2 focus-visible:outline-accent",
                    onclick: {
                        let (src, file) = (src.clone(), file.clone());
                        move |_| if let Some(Viewing(mut viewing)) = viewing { viewing.set(Some((src.clone(), file.clone()))) }
                    },
                    img { src: "{src}", alt: "{alt}", "data-attachment-picture": true, class: "max-h-[220px] max-w-[min(320px,70vw)] rounded-xl border border-hairline/40 object-cover" }
                }
            },
            Some(None) => rsx! { FileChip { file: file.clone() } },
            None => rsx! { div { class: "h-[120px] w-[160px] animate-pulse rounded-xl bg-raised" } },
        }
    }
}

/// The picture shown big over everything (stage 32.19), with what it was drawn from.
#[derive(Clone, Copy)]
pub struct Viewing(pub Signal<Option<(String, Attached)>>);

/// A picture clicked in a chat, big over the app as in the Claude app (Moo, 2026-11-27): click
/// outside it, the X or Escape closes it; Download saves it. It zooms around the pointer (stage
/// 34.7, after MausBot 0.1.187): the wheel zooms, a zoomed picture drags, a double-click zooms
/// in or back, and + − 0 do the same from the keys.
#[component]
pub fn PictureViewer() -> Element {
    let Viewing(mut viewing) = use_context::<Viewing>();
    let Some((src, file)) = viewing() else { return rsx! {} };
    let name = file.name.clone();
    rsx! {
        div {
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{name}",
            tabindex: "-1",
            "data-picture-viewer": true,
            class: "fixed inset-0 z-[60] flex cursor-zoom-out items-center justify-center bg-black/80 p-6 focus:outline-none",
            onclick: move |_| viewing.set(None),
            onkeydown: move |e| match e.key() {
                Key::Escape => viewing.set(None),
                Key::Character(c) if matches!(c.as_str(), "+" | "=" | "-" | "0") => {
                    document::eval(&format!("window.__catbotZoom && window.__catbotZoom({});", serde_json::json!(c)));
                }
                _ => {}
            },
            onmounted: move |e| async move { let _ = e.set_focus(true).await; },
            div { class: "absolute end-4 top-4 flex items-center gap-2",
                span { class: "max-w-[40vw] truncate text-[13px] text-white/80", "{name}" }
                button {
                    r#type: "button",
                    "aria-label": "Download {name}",
                    title: "Download",
                    class: "flex size-8 items-center justify-center rounded-full bg-white/10 text-white hover:bg-white/20",
                    onclick: move |e| {
                        e.stop_propagation();
                        let file = file.clone();
                        spawn(async move { open_file(&file).await });
                    },
                    // Lucide `Download` (ISC).
                    svg { "aria-hidden": "true", width: "16", height: "16", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "2", stroke_linecap: "round", stroke_linejoin: "round",
                        path { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" }
                        path { d: "m7 10 5 5 5-5" }
                        path { d: "M12 15V3" }
                    }
                }
                button {
                    r#type: "button",
                    "aria-label": "Close",
                    title: "Close (Esc)",
                    class: "flex size-8 items-center justify-center rounded-full bg-white/10 text-white hover:bg-white/20",
                    onclick: move |e| {
                        e.stop_propagation();
                        viewing.set(None);
                    },
                    crate::sidebar::Icon { name: "x", size: 16 }
                }
            }
            img {
                key: "{src}",
                src: "{src}",
                alt: "{name}",
                "data-picture-big": true,
                class: "max-h-[calc(100vh-6rem)] max-w-full cursor-zoom-in select-none rounded-lg object-contain shadow-2xl",
                draggable: "false",
                onclick: move |e| e.stop_propagation(),
                onmounted: move |_| { document::eval(ZOOM_SCRIPT); },
            }
            p { class: "pointer-events-none absolute bottom-3 start-1/2 -translate-x-1/2 text-[12px] text-white/60", "Scroll to zoom · drag to move · double-click to reset" }
        }
    }
}

/// The big picture's zoom: the wheel scales it about the pointer (the point under it stays put),
/// between 1× and 8×; dragging moves it once zoomed; a double-click goes to 2.5× there, or back.
const ZOOM_SCRIPT: &str = r#"(() => {
  const img = document.querySelector("[data-picture-big]");
  if (!img || img.dataset.zoomReady) return;
  img.dataset.zoomReady = "1";
  let s = 1, tx = 0, ty = 0, drag = null;
  img.style.transformOrigin = "0 0";
  const show = () => {
    img.style.transform = `translate(${tx}px, ${ty}px) scale(${s})`;
    img.style.cursor = s > 1 ? (drag ? "grabbing" : "grab") : "zoom-in";
    img.dataset.zoom = s.toFixed(2);
  };
  // Scales to `to`, keeping the point at (x, y) on the screen where it is.
  const zoomAt = (to, x, y) => {
    const r = img.getBoundingClientRect();
    const left = r.left - tx, top = r.top - ty;
    const px = (x - left - tx) / s, py = (y - top - ty) / s;
    to = Math.min(8, Math.max(1, to));
    if (to === 1) { tx = 0; ty = 0; } else { tx = x - left - px * to; ty = y - top - py * to; }
    s = to;
    show();
  };
  img.addEventListener("wheel", (e) => { e.preventDefault(); zoomAt(s * Math.exp(-e.deltaY * 0.0025), e.clientX, e.clientY); }, { passive: false });
  img.addEventListener("dblclick", (e) => { e.preventDefault(); zoomAt(s > 1 ? 1 : 2.5, e.clientX, e.clientY); });
  img.addEventListener("pointerdown", (e) => {
    if (s <= 1 || e.button !== 0) return;
    drag = { x: e.clientX - tx, y: e.clientY - ty };
    img.setPointerCapture(e.pointerId);
    show();
  });
  img.addEventListener("pointermove", (e) => { if (drag) { tx = e.clientX - drag.x; ty = e.clientY - drag.y; show(); } });
  const end = () => { drag = null; show(); };
  img.addEventListener("pointerup", end);
  img.addEventListener("pointercancel", end);
  window.__catbotZoom = (key) => {
    const r = img.getBoundingClientRect();
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    zoomAt(key === "0" ? 1 : key === "-" ? s / 1.25 : s * 1.25, x, y);
  };
  show();
})();"#;

#[component]
fn FileChip(file: Attached) -> Element {
    let size = size_words(file.size);
    let open = file.clone();
    // A PDF or a text file opens beside the chat (stage 34.6); anything else as before.
    let previews = try_use_context::<Previews>();
    let chat = try_use_context::<InChat>();
    rsx! {
        button {
            r#type: "button",
            "data-attachment-file": true,
            title: "Open {file.name}",
            class: "flex max-w-[280px] items-center gap-2 rounded-xl border border-hairline/40 bg-card px-3 py-2 text-start hover:bg-raised",
            onclick: move |_| {
                let file = open.clone();
                if let (Some(_), Some(Previews(mut previews)), Some(InChat(chat))) = (file.preview(), previews, chat.clone()) {
                    previews.write().insert(chat, file);
                    return;
                }
                spawn(async move { open_file(&file).await });
            },
            // Lucide `File` (ISC).
            svg { "aria-hidden": "true", class: "shrink-0 text-ink-secondary", width: "18", height: "18", view_box: "0 0 24 24", fill: "none", stroke: "currentColor", stroke_width: "1.75", stroke_linecap: "round", stroke_linejoin: "round",
                path { d: "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" }
                path { d: "M14 2v4a2 2 0 0 0 2 2h4" }
            }
            span { class: "min-w-0",
                span { class: "block truncate text-[13px] text-ink", "{file.name}" }
                span { class: "block text-[11px] text-ink-tertiary", "{size}" }
            }
        }
    }
}

/// The file open beside a chat (stage 34.6, after MausBot 0.1.187): a PDF in the app's own PDF
/// viewer, a text file as text; Download and ✕ at the top. Its left edge drags it wider; the
/// width is kept for next time.
#[component]
pub fn FilePreview(thread: String) -> Element {
    let Some(Previews(previews)) = try_use_context::<Previews>() else { return rsx! {} };
    let Some(file) = previews.read().get(&thread).cloned() else { return rsx! {} };
    // A one-item list, so another file starts a fresh pane (a key alone doesn't outside a list).
    rsx! {
        for file in std::iter::once(file) {
            PreviewPane { key: "{file.id}", thread: thread.clone(), file }
        }
    }
}

#[component]
fn PreviewPane(thread: String, file: Attached) -> Element {
    let Previews(mut previews) = use_context::<Previews>();
    let kind = file.preview();
    let loaded = use_resource({
        let file = file.clone();
        move || {
            let file = file.clone();
            async move { load_preview(&file).await }
        }
    });
    // The width the person dragged it to, kept in this device's storage.
    use_effect(|| {
        document::eval(PREVIEW_WIDTH_SCRIPT);
    });
    let name = file.name.clone();
    let close_thread = thread.clone();
    let download = file.clone();
    rsx! {
        aside {
            "aria-label": "{name}",
            "data-file-preview": "{name}",
            id: "file-preview",
            class: "animate-panel-in absolute inset-0 z-40 flex h-full min-w-0 flex-col border-l border-hairline/40 bg-app md:relative md:z-20 md:w-[var(--preview-width,480px)] md:shrink-0",
            onkeydown: move |e| if e.key() == Key::Escape { previews.write().remove(&close_thread); },
            // The edge to drag.
            div {
                "aria-hidden": "true",
                "data-preview-edge": true,
                title: "Drag to widen",
                class: "absolute inset-y-0 -start-1 z-10 hidden w-2 cursor-col-resize hover:bg-accent/30 md:block",
            }
            div { class: "flex items-center gap-2 border-b border-hairline/40 px-3 py-2",
                span { class: "min-w-0 flex-1 truncate text-[13px] font-medium text-ink", title: "{name}", "{name}" }
                if kind == Some(Preview::Page) {
                    a { href: "{download.url}", target: "_blank", rel: "noopener", "data-preview-browser": true,
                        class: "rounded-md px-2 py-1 text-[12px] text-ink-secondary hover:bg-control hover:text-ink", "Open in browser" }
                } else {
                    button {
                        r#type: "button",
                        "data-preview-download": true,
                        class: "rounded-md px-2 py-1 text-[12px] text-ink-secondary hover:bg-control hover:text-ink",
                        onclick: move |_| {
                            let file = download.clone();
                            spawn(async move { open_file(&file).await });
                        },
                        "Download"
                    }
                }
                button {
                    r#type: "button",
                    "aria-label": "Close",
                    title: "Close (Esc)",
                    "data-preview-close": true,
                    class: "flex size-7 items-center justify-center rounded-md text-ink-secondary hover:bg-control",
                    onclick: move |_| { previews.write().remove(&thread); },
                    crate::sidebar::Icon { name: "x", size: 15 }
                }
            }
            div { class: "relative min-h-0 flex-1 overflow-auto",
                match (kind, loaded()) {
                    (_, None) => rsx! { p { class: "p-4 text-[13px] text-ink-tertiary", "Opening…" } },
                    (_, Some(Err(err))) => rsx! { p { role: "alert", class: "p-4 text-[13px] text-danger", "Couldn't open it: {err}" } },
                    (Some(Preview::Pdf), Some(Ok(Loaded::Pdf(source)))) => rsx! {
                        iframe {
                            id: "file-preview-pdf",
                            title: "{name}",
                            "data-preview-pdf": true,
                            class: "h-full w-full border-0 bg-white",
                            src: source.clone().unwrap_or_default(),
                            onmounted: move |_| {
                                if let Some(data) = PDF_BYTES.with(|b| b.borrow_mut().take()) {
                                    document::eval(&format!("{SHOW_PDF}({});", serde_json::json!(data)));
                                }
                            },
                        }
                        p { class: "absolute bottom-2 start-1/2 -translate-x-1/2 rounded bg-app/90 px-2 py-0.5 text-[11px] text-ink-tertiary", "Doesn't show? Download opens it." }
                    },
                    (_, Some(Ok(Loaded::Page(url)))) => rsx! {
                        PageFrame { url, title: name.clone(), class: "h-full w-full border-0 bg-white" }
                    },
                    (_, Some(Ok(Loaded::Text(text)))) => rsx! {
                        pre { "data-preview-text": true, class: "whitespace-pre-wrap break-words p-4 font-mono text-[12.5px] leading-[1.55] text-ink [overflow-wrap:anywhere]", "{text}" }
                    },
                    _ => rsx! {},
                }
            }
        }
    }
}

/// A page a bot published, live in the chat (stage 34.8, after MausBot 0.1.187): it takes clicks
/// and typing where it is (sandboxed: it can't reach Catbot), and its footer opens it beside the
/// chat (or closes it there) or in the browser.
#[component]
pub fn PageCard(url: String, title: String) -> Element {
    let previews = try_use_context::<Previews>();
    let chat = try_use_context::<InChat>();
    let page = Attached::page(&url, &title);
    let beside = match (previews, chat.clone()) {
        (Some(Previews(p)), Some(InChat(chat))) => Some(p.read().get(&chat).is_some_and(|f| f.id == page.id)),
        _ => None,
    };
    rsx! {
        div { class: "mt-1 w-full overflow-hidden rounded-lg border border-hairline/50", "data-page-card": "{url}",
            PageFrame { url: url.clone(), title: title.clone(), class: "block h-[360px] w-full border-0 bg-white" }
            div { class: "flex items-center gap-1 border-t border-hairline/40 bg-card px-2 py-1.5",
                span { class: "min-w-0 flex-1 truncate text-[12px] text-ink-tertiary", title: "{url}", "{url}" }
                if let Some(open) = beside {
                    button {
                        r#type: "button",
                        "data-page-beside": true,
                        class: "shrink-0 rounded-md px-2 py-1 text-[12px] text-ink-secondary hover:bg-control hover:text-ink",
                        onclick: move |_| {
                            if let (Some(Previews(mut previews)), Some(InChat(chat))) = (previews, chat.clone()) {
                                if open { previews.write().remove(&chat); } else { previews.write().insert(chat, page.clone()); }
                            }
                        },
                        if open { "Close beside the chat" } else { "Open beside the chat" }
                    }
                }
                a { href: "{url}", target: "_blank", rel: "noopener", "data-page-browser": true,
                    class: "shrink-0 rounded-md px-2 py-1 text-[12px] text-ink-secondary hover:bg-control hover:text-ink", "Open in browser" }
            }
        }
    }
}

/// A published page in a sandboxed frame: nothing on it can reach Catbot. In a browser, at its
/// address; in the apps, whose web view won't frame Catbot's own `http://` address, its HTML is
/// fetched here and put in the frame (with its address as the base, for its pictures and scripts).
#[component]
fn PageFrame(url: String, title: String, class: &'static str) -> Element {
    const SANDBOX: &str = "allow-scripts allow-forms allow-popups allow-modals allow-downloads";
    #[cfg(target_arch = "wasm32")]
    {
        rsx! { iframe { title: "{title}", "data-page-frame": true, src: "{url}", "sandbox": SANDBOX, class: "{class}" } }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // A page Catbot serves (`…/p/<id>/`) is fetched from home; one on Netlify or Cloudflare
        // is framed at its own address.
        let Some(at) = url.find("/p/").map(|i| url[i..].to_string()) else {
            return rsx! { iframe { title: "{title}", "data-page-frame": true, src: "{url}", "sandbox": SANDBOX, class: "{class}" } };
        };
        let base = url.clone();
        let html = use_resource(move || {
            let (at, base) = (at.clone(), base.clone());
            async move {
                let bytes = crate::api::bytes(&at).await?;
                Ok::<String, String>(with_base(&String::from_utf8_lossy(&bytes), &base))
            }
        });
        match html() {
            Some(Ok(html)) => rsx! { iframe { title: "{title}", "data-page-frame": true, "srcdoc": "{html}", "sandbox": SANDBOX, class: "{class}" } },
            Some(Err(err)) => rsx! { p { role: "alert", class: "p-3 text-[12px] text-danger", "Couldn't open the page: {err}" } },
            None => rsx! { div { class: "{class} animate-pulse bg-raised" } },
        }
    }
}

/// A page's HTML with a `<base>` at its address, so its own files load from there.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn with_base(html: &str, base: &str) -> String {
    let tag = format!("<base href=\"{}\">", base.replace('"', "%22"));
    let lower = html.to_ascii_lowercase();
    match lower.find("<head").and_then(|at| lower[at..].find('>').map(|end| at + end + 1)) {
        Some(after) => format!("{}{tag}{}", &html[..after], &html[after..]),
        None => format!("{tag}{html}"),
    }
}

/// What the preview shows: a PDF (its address, or none when its bytes go in from here), or text.
#[derive(Clone, PartialEq)]
enum Loaded {
    Pdf(Option<String>),
    Text(String),
    Page(String),
}

thread_local! {
    /// A PDF's bytes (base64) on their way into the preview's frame.
    static PDF_BYTES: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

async fn load_preview(file: &Attached) -> Result<Loaded, String> {
    match file.preview() {
        // The browser reaches the file at its own address.
        #[cfg(target_arch = "wasm32")]
        Some(Preview::Pdf) => Ok(Loaded::Pdf(Some(file.url.clone()))),
        #[cfg(not(target_arch = "wasm32"))]
        Some(Preview::Pdf) => {
            use base64::Engine as _;
            let bytes = crate::api::bytes(&file.url).await?;
            PDF_BYTES.with(|b| *b.borrow_mut() = Some(base64::engine::general_purpose::STANDARD.encode(bytes)));
            Ok(Loaded::Pdf(None))
        }
        #[cfg(target_arch = "wasm32")]
        Some(Preview::Text) => {
            let url = serde_json::to_string(&file.url).unwrap_or_default();
            let fetched = document::eval(&format!("const r = await fetch({url}); if (!r.ok) throw new Error('it answered ' + r.status); return await r.text();"));
            fetched.join::<String>().await.map(|t| Loaded::Text(text_shown(t))).map_err(|e| e.to_string())
        }
        #[cfg(not(target_arch = "wasm32"))]
        Some(Preview::Text) => {
            let bytes = crate::api::bytes(&file.url).await?;
            Ok(Loaded::Text(text_shown(String::from_utf8_lossy(&bytes).into_owned())))
        }
        Some(Preview::Page) => Ok(Loaded::Page(file.url.clone())),
        None => Err("it can't be shown here".into()),
    }
}

/// At most 400,000 characters of a text file, saying so when there's more.
fn text_shown(text: String) -> String {
    const MOST: usize = 400_000;
    if text.chars().count() > MOST {
        format!("{}\n\n… (the rest is in the file: Download)", text.chars().take(MOST).collect::<String>())
    } else {
        text
    }
}

/// Puts a PDF's bytes into the preview's frame as a file of its own (`blob:`), for the app's PDF
/// viewer.
const SHOW_PDF: &str = r#"((data) => {
  const frame = document.getElementById("file-preview-pdf");
  if (!frame) return;
  const raw = atob(data), bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  if (frame.dataset.blob) URL.revokeObjectURL(frame.dataset.blob);
  const url = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
  frame.dataset.blob = url;
  frame.src = url;
})"#;

/// The preview's width: what was kept, and dragging its left edge (320px to 80% of the window),
/// kept again when let go.
const PREVIEW_WIDTH_SCRIPT: &str = r#"(() => {
  const pane = document.getElementById("file-preview");
  const edge = pane && pane.querySelector("[data-preview-edge]");
  if (!pane || !edge || edge.dataset.ready) return;
  edge.dataset.ready = "1";
  const fit = (w) => Math.round(Math.min(window.innerWidth * 0.8, Math.max(320, w)));
  try { const kept = parseInt(localStorage.getItem("catbot.previewWidth") || "", 10); if (kept) pane.style.setProperty("--preview-width", fit(kept) + "px"); } catch (_) {}
  edge.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    const start = e.clientX, from = pane.getBoundingClientRect().width;
    edge.setPointerCapture(e.pointerId);
    document.body.style.userSelect = "none";
    const move = (m) => pane.style.setProperty("--preview-width", fit(from + (start - m.clientX)) + "px");
    const up = () => {
      edge.removeEventListener("pointermove", move);
      edge.removeEventListener("pointerup", up);
      document.body.style.userSelect = "";
      try { localStorage.setItem("catbot.previewWidth", String(Math.round(pane.getBoundingClientRect().width))); } catch (_) {}
    };
    edge.addEventListener("pointermove", move);
    edge.addEventListener("pointerup", up);
  });
})();"#;

/// Where a picture can be drawn from.
async fn picture_source(file: &Attached) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(file.url.clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use base64::Engine as _;
        let bytes = crate::api::bytes(&file.url).await.ok()?;
        Some(format!("data:{};base64,{}", file.mime, base64::engine::general_purpose::STANDARD.encode(bytes)))
    }
}

/// Opens a file: in the browser, its address in a new tab; in the apps, saved to Downloads
/// and opened there.
async fn open_file(file: &Attached) {
    #[cfg(target_arch = "wasm32")]
    {
        let url = serde_json::to_string(&file.url).unwrap_or_default();
        document::eval(&format!("window.open({url}, '_blank')"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Ok(bytes) = crate::api::bytes(&file.url).await else { return };
        let dir = downloads();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(safe_download_name(&file.name));
        if std::fs::write(&path, bytes).is_ok() {
            open_path(&path);
        }
    }
}

/// Strips directory segments and control characters so a wire attachment name cannot escape
/// Downloads or overwrite arbitrary paths.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn safe_download_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "attachment".to_string() } else { trimmed.to_string() }
}

#[cfg(not(target_arch = "wasm32"))]
fn downloads() -> std::path::PathBuf {
    #[cfg(target_os = "android")]
    return std::path::PathBuf::from("/storage/emulated/0/Download");
    #[cfg(not(target_os = "android"))]
    {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from).unwrap_or_default();
        home.join("Downloads")
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_path(path: &std::path::Path) {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "android")]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pdfs_text_and_pages_open_beside_the_chat() {
        let file = |name: &str, mime: &str, size: u64| Attached { id: "a".into(), name: name.into(), mime: mime.into(), size, url: "/api/attachments/a".into() };
        assert_eq!(file("plan.pdf", "application/pdf", 1000).preview(), Some(Preview::Pdf));
        assert_eq!(file("notes.md", "application/octet-stream", 1000).preview(), Some(Preview::Text));
        assert_eq!(file("run.log", "text/plain", 1000).preview(), Some(Preview::Text));
        assert_eq!(file("huge.log", "text/plain", 50 * 1024 * 1024).preview(), None, "too big: opens as before");
        assert_eq!(file("song.mp3", "audio/mpeg", 1000).preview(), None);
        assert_eq!(with_base("<html><head><title>x</title></head></html>", "http://h/p/a/"), "<html><head><base href=\"http://h/p/a/\"><title>x</title></head></html>");
        assert_eq!(with_base("<h1>Hi</h1>", "http://h/p/a/"), "<base href=\"http://h/p/a/\"><h1>Hi</h1>");
        let page = Attached::page("http://127.0.0.1:8788/p/abc/", "Garden plan");
        assert_eq!((page.preview(), page.name.as_str(), page.id.as_str()), (Some(Preview::Page), "Garden plan", "page:http://127.0.0.1:8788/p/abc/"));
    }

    #[test]
    fn attachments_read_from_the_wire() {
        let list = Attached::list(&json!([{ "id": "a1", "name": "leaf.png", "mime": "image/png", "size": 2048, "url": "/api/attachments/a1" }, { "name": "no id" }]));
        assert_eq!(list.len(), 1);
        assert!(list[0].is_picture());
        assert_eq!(size_words(2048), "2 KB");
        assert_eq!(size_words(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(safe_download_name("../../.bashrc"), "bashrc");
        assert_eq!(safe_download_name("C:\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_download_name(".."), "attachment");
        assert_eq!(safe_download_name("report.pdf"), "report.pdf");
    }
}
