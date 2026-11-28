//! The app's own Catbot: `catbot-server(.exe)`, beside the app (the Windows app, and the Linux
//! packages since stage 29.2), started when the app opens (unless one is already answering) and
//! stopped when the app quits. Closing the window only hides it to the tray (`tray.rs`).
//!
//! The server is started with `--stop-with-input` and its input piped from here: when the app
//! ends, for any reason, the pipe closes and the server stops. Its messages go to
//! `server.log` in Catbot's data folder.

#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

use std::{
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Where this app's own Catbot listens.
pub const ADDRESS: &str = "127.0.0.1:8788";

/// The phone app's own Catbot (stage 26): the same server, run inside the app on its own thread,
/// keeping its data in the app's private storage. Only the chat APIs work there
/// (`CATBOT_PHONE`); the AIs that are programs, and the remote door, stay on the PC.
#[cfg(target_os = "android")]
pub fn start_on_phone() {
    if answering() {
        return;
    }
    let files = std::path::PathBuf::from("/data/data/com.moo.catbot/files");
    // SAFETY: set once, before the server thread starts and before anything reads them.
    unsafe {
        std::env::set_var("CATBOT_PHONE", "1");
        std::env::set_var("HOME", &files);
    }
    let options = catbot::server::Options {
        listen: ADDRESS.parse().expect("a fixed address"),
        upstream: "http://127.0.0.1:9".into(),
        home: files.join("catbot"),
        codex: files.join("VaultCodex"),
        memory: Some(files.join("CatbotMemory")),
        cli: vec!["claude".into()],
        record: None,
        ui: None,
        remote: None,
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
        match runtime {
            Ok(runtime) => {
                if let Err(err) = runtime.block_on(catbot::server::serve(options)) {
                    eprintln!("catbot: the phone's own Catbot stopped: {err}");
                }
            }
            Err(err) => eprintln!("catbot: couldn't start the phone's own Catbot: {err}"),
        }
    });
    let since = Instant::now();
    while !answering() && since.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Kept for the life of the app: holding it keeps the server's input open.
static SERVER: Mutex<Option<Child>> = Mutex::new(None);

/// Starts this PC's Catbot if the app runs one and none is answering yet, then waits (a few
/// seconds at most) until it answers, so the window opens onto a working Catbot.
pub fn start() {
    if !crate::link::has_own() || answering() {
        return;
    }
    let Some(program) = server_program() else {
        eprintln!("catbot: no catbot-server beside the app, so this PC's Catbot can't start");
        return;
    };
    match spawn(&program) {
        Ok(child) => {
            *SERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
            let since = Instant::now();
            while !answering() && since.elapsed() < Duration::from_secs(8) {
                std::thread::sleep(Duration::from_millis(150));
            }
        }
        Err(err) => eprintln!("catbot: couldn't start {}: {err}", program.display()),
    }
}

fn answering() -> bool {
    let addr: SocketAddr = ADDRESS.parse().expect("a fixed address");
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// `catbot-server(.exe)` in the app's own folder.
pub fn server_program() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let name = if cfg!(windows) { "catbot-server.exe" } else { "catbot-server" };
    let program = dir.join(name);
    program.is_file().then_some(program)
}

fn spawn(program: &PathBuf) -> std::io::Result<Child> {
    let dir = program.parent().map(PathBuf::from).unwrap_or_default();
    let log = log_file()?;
    let mut command = Command::new(program);
    command
        .args(["serve", "--listen", ADDRESS, "--remote", "off", "--stop-with-input", "--ui"])
        .arg(dir.join("ui"))
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log);
    // No console window for it.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.spawn()
}

/// Writes every panic (what, where, and the backtrace) to `app-panic.log` in Catbot's data
/// folder, newest last, as well as to the terminal as before.
pub fn keep_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".into());
        let place = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
        let trace = std::backtrace::Backtrace::force_capture();
        let Ok(dir) = data_dir() else { return };
        let path = dir.join("app-panic.log");
        // Kept small: the last ~200 KB.
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000) {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let when = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(file, "=== {when} Catbot {} panicked at {place}\n{what}\n{trace}\n", env!("CARGO_PKG_VERSION"));
        }
    }));
}

fn data_dir() -> std::io::Result<PathBuf> {
    // Catbot's data folder (the server's `store::default_home`).
    let dir = if let Some(home) = std::env::var_os("CATBOT_HOME") {
        PathBuf::from(home)
    } else if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()) {
        PathBuf::from(local).join("Catbot")
    } else {
        let data = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from);
        data.unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(".local").join("share")).join("catbot")
    };
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn log_file() -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).append(true).open(data_dir()?.join("server.log"))
}
