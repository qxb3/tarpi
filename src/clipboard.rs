//! Copy text to the system clipboard (`<leader>y`).
//!
//! No extra crates: the text goes to whatever clipboard tool the machine has
//! (wl-copy, xclip, xsel, pbcopy, termux-clipboard-set, clip.exe) and, as a
//! fallback that also works over SSH, to the terminal itself with the OSC 52
//! escape sequence (most modern terminals accept it; tmux needs
//! `set -g set-clipboard on`).

use std::io::Write;
use std::process::{Command, Stdio};

/// Copy `text`; returns a short description of where it went.
pub fn copy(text: &str) -> Result<&'static str, String> {
    for (prog, args) in tools() {
        if pipe_to(prog, args, text) {
            return Ok(prog);
        }
    }
    osc52(text)
}

/// Clipboard programs worth trying on this machine, best guess first.
fn tools() -> Vec<(&'static str, &'static [&'static str])> {
    let mut v: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if std::env::var_os("TERMUX_VERSION").is_some() {
        v.push(("termux-clipboard-set", &[]));
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        v.push(("wl-copy", &[]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        v.push(("xclip", &["-selection", "clipboard"]));
        v.push(("xsel", &["--clipboard", "--input"]));
    }
    if cfg!(target_os = "macos") {
        v.push(("pbcopy", &[]));
    }
    if cfg!(windows) || std::env::var_os("WSL_DISTRO_NAME").is_some() {
        v.push(("clip.exe", &[]));
    }
    v
}

/// Run `prog` with `text` on its stdin. False when it is missing or fails.
fn pipe_to(prog: &str, args: &[&str], text: &str) -> bool {
    let child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            // Drop the pipe before reaping so the child sees EOF, and stop a
            // tool that ignored its input instead of waiting on it forever.
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        // Dropping stdin closes it so the tool sees the end of the text.
    }
    matches!(child.wait(), Ok(st) if st.success())
}

/// Ask the terminal to set the clipboard (OSC 52).
fn osc52(text: &str) -> Result<&'static str, String> {
    // Terminals cap the payload (xterm: about 100 kB).
    if text.len() > 74_000 {
        return Err("text too long for the terminal clipboard".to_string());
    }
    let seq = format!("\x1b]52;c;{}\x07", crate::base64::encode(text.as_bytes()));
    let mut out = std::io::stdout();
    out.write_all(seq.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|e| format!("clipboard: {}", e))?;
    Ok("terminal (OSC 52)")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn failed_pipe_write_does_not_wait_for_a_hung_child() {
        // The child closes stdin and then sleeps. A payload larger than the
        // pipe buffer makes write_all fail with EPIPE while it is still alive;
        // pipe_to must not wait for the sleeping process after that.
        let text = "x".repeat(2 * 1024 * 1024);
        let start = Instant::now();
        let ok = pipe_to("sh", &["-c", "exec 0<&-; exec sleep 5"], &text);
        assert!(!ok);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "pipe_to waited on a hung child"
        );
    }
}
