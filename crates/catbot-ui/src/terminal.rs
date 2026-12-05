//! "Open in Konsole" (stage 36.13): a shell command a bot wrote in a code block opens in a Konsole
//! window on this computer, typed in and waiting. Nothing runs by itself: each line is put on
//! the prompt for Moo to read, change if he likes, and run with Enter, or stop with Ctrl+C.
//!
//! Only in the desktop app on Linux, and only when Konsole is installed; elsewhere the button
//! isn't drawn. The command opens on the computer the app runs on, whichever Catbot it's
//! looking at. Keys Catbot's own environment may hold (`*_API_KEY`, `*_TOKEN`, `CATBOT_*`)
//! aren't passed to the terminal.

/// The languages a code block is a shell command in.
const SHELLS: [&str; 9] = ["bash", "sh", "shell", "zsh", "console", "terminal", "shellsession", "sh-session", "fish"];

/// What a command line without a language label can start with, to count as a shell command.
const COMMANDS: [&str; 34] = [
    "sudo", "apt", "apt-get", "dnf", "pacman", "flatpak", "snap", "cd", "ls", "mkdir", "cp", "mv", "rm", "chmod", "chown", "cat", "echo", "export",
    "git", "cargo", "rustup", "npm", "npx", "pip", "pip3", "python3", "docker", "podman", "systemctl", "journalctl", "curl", "wget", "tailscale", "bash",
];

/// Whether a code block of this language (empty when unlabelled) with this text gets the button.
pub fn is_shell(language: &str, text: &str) -> bool {
    let language = language.to_lowercase();
    if SHELLS.contains(&language.as_str()) {
        return true;
    }
    if !language.is_empty() {
        return false;
    }
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let first = first.strip_prefix("$ ").unwrap_or(first);
    let word = first.split_whitespace().next().unwrap_or_default();
    COMMANDS.contains(&word)
}

/// The block cut into the steps Konsole puts on the prompt one at a time. A line continued with
/// `\` joins the next; in a terminal-session block (`console`) only the `$ ` lines are commands
/// (the rest is their output); a `$ ` prompt is taken off. A block that only makes sense whole
/// (a heredoc, a loop or `if`, a function, an open quote) is one step, shown in full.
#[cfg_attr(not(all(feature = "desktop", target_os = "linux")), allow(dead_code))]
pub fn steps(language: &str, text: &str) -> Vec<String> {
    let session = matches!(language.to_lowercase().as_str(), "console" | "shellsession" | "sh-session" | "terminal");
    let mut lines: Vec<String> = Vec::new();
    let mut carry: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        let line = match carry.take() {
            Some(before) => format!("{before} {}", line.trim_start()),
            None => {
                let trimmed = line.trim_start();
                match trimmed.strip_prefix("$ ") {
                    Some(command) => command.to_string(),
                    None if session => continue,
                    None => line.to_string(),
                }
            }
        };
        match line.strip_suffix('\\') {
            Some(start) => carry = Some(start.trim_end().to_string()),
            None => lines.push(line),
        }
    }
    if let Some(rest) = carry {
        lines.push(rest);
    }
    let lines: Vec<String> = lines.into_iter().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return Vec::new();
    }
    if whole(&lines) {
        return vec![lines.join("\n")];
    }
    lines
}

/// A block whose lines can't be run one by one.
#[cfg_attr(not(all(feature = "desktop", target_os = "linux")), allow(dead_code))]
fn whole(lines: &[String]) -> bool {
    // A quote left open on a line goes on to the next.
    if lines.iter().any(|l| l.contains("<<") || l.matches('\'').count() % 2 == 1 || l.matches('"').count() % 2 == 1) {
        return true;
    }
    lines.iter().any(|l| {
        let l = l.trim_end();
        let first = l.split_whitespace().next().unwrap_or_default();
        ["do", "then", "else", "{", "(", "|", "&&", "||"].iter().any(|end| l.ends_with(end))
            || ["for", "while", "until", "if", "case", "function", "}", "done", "fi", "esac"].contains(&first)
    })
}

/// Runs in Konsole: the steps, each typed in on the prompt, then an ordinary shell.
#[cfg(all(feature = "desktop", target_os = "linux"))]
const RUNNER: &str = r#"#!/usr/bin/env bash
# Catbot's "Open in Konsole" (stage 36.13): the commands from a chat, typed in for you, one at a
# time. Nothing runs by itself: Enter runs what's on the prompt (change it first if you like),
# Ctrl+C stops. Then this is an ordinary shell.
#
# Two layers: this file runs itself for the steps, so Ctrl+C ends only the steps (Bash's line
# editor won't give up a prompt to a trap) and the window stays, with its shell.
if [[ -z ${CATBOT_TERMINAL_STEPS:-} ]]; then
  trap ':' INT
  CATBOT_TERMINAL_STEPS=1 bash "$0" "$1"
  [[ $? -ge 128 ]] && printf '\nStopped.\n'
  trap - INT
  exec bash -i
fi
file="$1"
mapfile -d '' steps < "$file"
rm -f "$file"
printf '\e[1;36mFrom Catbot.\e[0m Each command is typed in for you: Enter runs it (change it first if you like), Ctrl+C stops.\n\n'
for step in "${steps[@]}"; do
  if [[ $step == *$'\n'* ]]; then
    printf '\e[2m%s\e[0m\n' "$step"
    IFS= read -r -p $'\e[1mThese lines run together. Enter runs them, Ctrl+C stops.\e[0m ' _ || exit 0
    eval "$step"
  else
    IFS= read -e -r -p '$ ' -i "$step" typed || exit 0
    [[ -n ${typed//[[:space:]]/} ]] && eval "$typed"
  fi
done
"#;

/// Konsole, if it's installed.
#[cfg(all(feature = "desktop", target_os = "linux"))]
fn konsole() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|dir| dir.join("konsole")).find(|p| p.is_file()))
}

/// Whether the button is offered: the desktop app on Linux, with Konsole installed. Looked up once.
pub fn available() -> bool {
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    {
        static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *FOUND.get_or_init(|| konsole().is_some())
    }
    #[cfg(not(all(feature = "desktop", target_os = "linux")))]
    {
        false
    }
}

/// Opens Konsole with the block's commands typed in and waiting.
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub fn open(language: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let steps = steps(language, text);
    if steps.is_empty() {
        return Err("there's no command in that block".into());
    }
    let konsole = konsole().ok_or("Konsole isn't installed")?;
    // A folder only Moo can read: the steps file is gone as soon as the runner has read it.
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("catbot-terminal");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| e.to_string())?;
    let runner = dir.join("run.sh");
    std::fs::write(&runner, RUNNER).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let file = dir.join(format!("steps-{stamp}"));
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).map_err(|e| e.to_string())?;
    for step in &steps {
        out.write_all(step.as_bytes()).and_then(|_| out.write_all(&[0])).map_err(|e| e.to_string())?;
    }
    drop(out);
    let home = std::env::var_os("HOME").unwrap_or_default();
    let mut command = std::process::Command::new(konsole);
    command.arg("--workdir").arg(&home).arg("-e").arg("bash").arg(&runner).arg(&file);
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().to_string();
        if key.ends_with("_API_KEY") || key.ends_with("_TOKEN") || (key.starts_with("CATBOT_") && key != "CATBOT_TERMINAL_STEPS") {
            command.env_remove(&key);
        }
    }
    let mut child = command.spawn().map_err(|e| format!("couldn't start Konsole: {e}"))?;
    // Reaped when it closes, so no finished Konsole lingers.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Catches "Open in Konsole" clicks in the chat and hands the block to Rust.
#[cfg_attr(not(all(feature = "desktop", target_os = "linux")), allow(dead_code))]
pub const CLICKS: &str = r#"
if (window.__catbotTerminalClicks) document.removeEventListener("click", window.__catbotTerminalClicks);
window.__catbotTerminalClicks = (e) => {
    const button = e.target.closest && e.target.closest("[data-run-in-terminal]");
    if (!button) return;
    e.preventDefault();
    const code = button.closest(".chat-code-block")?.querySelector("pre code");
    if (code) dioxus.send({ language: button.dataset.runInTerminal || "", text: code.textContent });
};
document.addEventListener("click", window.__catbotTerminalClicks);
await new Promise(() => {});
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_blocks_are_known_by_label_or_first_word() {
        assert!(is_shell("bash", "anything"));
        assert!(is_shell("Console", "$ ls"));
        assert!(!is_shell("rust", "fn main() {}"));
        assert!(is_shell("", "sudo usermod -aG docker moo"));
        assert!(is_shell("", "$ cargo build"));
        assert!(!is_shell("", "Dear Moo,"));
    }

    #[test]
    fn a_block_becomes_steps_one_line_each() {
        assert_eq!(steps("bash", "sudo usermod -aG docker moo\nsudo apt install -y docker-buildx\n"), ["sudo usermod -aG docker moo", "sudo apt install -y docker-buildx"]);
        // Continued lines join; prompts come off; blank lines go.
        assert_eq!(steps("bash", "$ docker run \\\n    --rm hello\n\n$ echo done"), ["docker run --rm hello", "echo done"]);
        // A session keeps only its commands, not their output.
        assert_eq!(steps("console", "$ uname -r\n6.8.0-generic\n$ whoami\nmoo"), ["uname -r", "whoami"]);
    }

    #[test]
    fn a_block_that_only_works_whole_is_one_step() {
        assert_eq!(steps("bash", "for f in *.png; do\n  echo $f\ndone").len(), 1);
        assert_eq!(steps("bash", "cat <<EOF > a.txt\nhi\nEOF").len(), 1);
        assert_eq!(steps("bash", "echo 'one\ntwo'").len(), 1);
        assert_eq!(steps("bash", "ls\n\n").len(), 1);
        assert!(steps("bash", "\n  \n").is_empty());
    }
}
