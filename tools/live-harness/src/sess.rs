//! One tarpi process on a pty, with its own screen emulator and a
//! timestamped frame history for interaction timings. Ported from
//! `full_harness.Sess`, with much smaller default settles: waits poll
//! the screen every few ms instead of sleeping fixed intervals.

use crate::ctx::{check_extra, record_timing};
use crate::screen::{Screen, Snapshot};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::os::unix::io::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Sess {
    screen: Arc<Mutex<Screen>>,
    history: Arc<Mutex<VecDeque<(Instant, String)>>>,
    master: i32,
    proc: Mutex<Option<Child>>,
    pending_t0: Mutex<Option<Instant>>,
}

fn key_bytes(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("Ctrl+") {
        if rest.chars().count() == 1 {
            let c = rest.chars().next().unwrap().to_ascii_uppercase();
            return ((c as u32 & 0x1f) as u8 as char).to_string();
        }
        if rest == "Space" {
            return "\0".to_string();
        }
    }
    if let Some(rest) = name.strip_prefix("Alt+") {
        if rest.chars().count() == 1 {
            let cp = rest.chars().next().unwrap() as u32;
            // CSI-u with ALTERED_KEY: modifiers = 1 + alt bit (2).
            return format!("\x1b[{cp};3u");
        }
    }
    match name {
        "Enter" => "\r",
        "Shift+Enter" => "\x1b[13;2u",
        // CSI-u Esc avoids the lone-ESC escape-sequence ambiguity in crossterm.
        "Esc" | "Escape" => "\x1b[27u",
        "Tab" => "\t",
        "BackTab" => "\x1b[Z",
        "Backspace" => "\x7f",
        "Space" => " ",
        "Delete" => "\x1b[3~",
        "Insert" => "\x1b[2~",
        "Up" => "\x1b[A",
        "Down" => "\x1b[B",
        "Right" => "\x1b[C",
        "Left" => "\x1b[D",
        "Ctrl+Left" => "\x1b[1;5D",
        "Ctrl+Right" => "\x1b[1;5C",
        "Alt+Left" => "\x1b[1;3D",
        "Alt+Right" => "\x1b[1;3C",
        "Home" => "\x1b[H",
        "End" => "\x1b[F",
        "PageUp" => "\x1b[5~",
        "PageDown" => "\x1b[6~",
        "F1" => "\x1bOP",
        "F2" => "\x1bOQ",
        "F3" => "\x1bOR",
        "F4" => "\x1bOS",
        "F5" => "\x1b[15~",
        "F6" => "\x1b[17~",
        "F7" => "\x1b[18~",
        "F8" => "\x1b[19~",
        "F9" => "\x1b[20~",
        "F10" => "\x1b[21~",
        "F11" => "\x1b[23~",
        "F12" => "\x1b[24~",
        // A single character is typed literally (`q`, `V`, ...).
        other if other.chars().count() == 1 => other,
        other => panic!("unknown key name {other:?}"),
    }
    .to_string()
}

impl Sess {
    pub fn start(xdg: &Path, args: &[&str], size: (usize, usize)) -> Sess {
        Self::start_with_palette(xdg, args, size, crate::screenshot::DARK)
    }

    pub fn start_with_palette(
        xdg: &Path,
        args: &[&str],
        size: (usize, usize),
        palette: crate::screenshot::TerminalPalette,
    ) -> Sess {
        let (cols, rows) = size;
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let mut ws = libc::winsize {
            ws_row: rows as u16,
            ws_col: cols as u16,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut ws as *mut libc::winsize,
            )
        };
        assert_eq!(rc, 0, "openpty failed: {}", std::io::Error::last_os_error());
        let screen = Arc::new(Mutex::new(Screen::new(cols, rows)));
        let history: Arc<Mutex<VecDeque<(Instant, String)>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(6000)));
        let mut cmd = Command::new(crate::fixture::binary());
        cmd.args(args)
            .current_dir(crate::fixture::root())
            .env("XDG_CONFIG_HOME", xdg)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("NO_COLOR")
            .env("LANG", "C.UTF-8")
            .env("TARPI_IMAGE", "blocks")
            .env_remove("KITTY_WINDOW_ID")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(unsafe { Stdio::from_raw_fd(libc::dup(slave)) })
            .stdout(unsafe { Stdio::from_raw_fd(libc::dup(slave)) })
            .stderr(unsafe { Stdio::from_raw_fd(libc::dup(slave)) });
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                // Make the pty our controlling terminal so keys that the
                // termios layer handles (and job control) behave like a real
                // terminal, not a bare pipe.
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let proc = cmd.spawn().expect("spawn tarpi on pty");
        unsafe { libc::close(slave) };
        let reader_screen = screen.clone();
        let reader_history = history.clone();
        std::thread::spawn(move || {
            // The master fd is shared with the Sess (writes); dup it for reads.
            let read_fd = unsafe { libc::dup(master) };
            let mut file = unsafe { File::from_raw_fd(read_fd) };
            let mut buf = [0u8; 65536];
            let mut carry: Vec<u8> = Vec::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => return,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return,
                    Ok(n) => {
                        carry.extend_from_slice(&buf[..n]);
                        let text = decode_incremental(&mut carry);
                        if text.is_empty() {
                            continue;
                        }
                        let replies = crate::screenshot::terminal_replies_for(&text, &palette);
                        if !replies.is_empty() {
                            let bytes = replies.as_bytes();
                            let mut off = 0;
                            while off < bytes.len() {
                                let n = unsafe {
                                    libc::write(
                                        master,
                                        bytes[off..].as_ptr() as *const libc::c_void,
                                        bytes.len() - off,
                                    )
                                };
                                if n <= 0 {
                                    break;
                                }
                                off += n as usize;
                            }
                        }
                        let mut scr = reader_screen.lock().unwrap();
                        scr.feed(&text);
                        let snap = scr.text();
                        drop(scr);
                        let mut hist = reader_history.lock().unwrap();
                        if hist.len() >= 6000 {
                            hist.pop_front();
                        }
                        hist.push_back((Instant::now(), snap));
                    }
                }
            }
        });
        Sess {
            screen,
            history,
            master,
            proc: Mutex::new(Some(proc)),
            pending_t0: Mutex::new(None),
        }
    }

    pub fn text(&self) -> String {
        self.screen.lock().unwrap().text()
    }

    pub fn styled_cells(&self) -> Vec<(String, String)> {
        self.screen.lock().unwrap().styled_cells()
    }

    pub fn styled_rows(&self) -> Vec<Vec<(String, String)>> {
        self.screen.lock().unwrap().styled_rows()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.screen.lock().unwrap().snapshot()
    }

    /// Foreground process group of our pty, if any (the child's pid when the
    /// child made the pty its controlling terminal).
    pub fn foreground_pgrp(&self) -> Option<i32> {
        if self.master < 0 {
            return None;
        }
        let pgrp = unsafe { libc::tcgetpgrp(self.master) };
        (pgrp >= 0).then_some(pgrp)
    }

    pub fn pid(&self) -> Option<u32> {
        self.proc.lock().unwrap().as_ref().map(|p| p.id())
    }

    /// Screen rows that contain reverse-video cells (selected list rows,
    /// highlighted controls): `(row index, reversed-run text)`. Only the
    /// reversed cells' text is returned, not the whole screen line: with
    /// side-by-side layouts the other column's text on the same line must
    /// not leak into selection matching.
    pub fn reversed_rows(&self) -> Vec<(usize, String)> {
        let snap = self.screen.lock().unwrap().snapshot();
        snap.cells
            .iter()
            .enumerate()
            .filter_map(|(y, row)| {
                let mut text = String::new();
                let mut in_run = false;
                for c in row {
                    if c.style.reverse {
                        if !in_run && !text.is_empty() && !text.ends_with(' ') {
                            text.push(' ');
                        }
                        text.push_str(&c.text);
                        in_run = true;
                    } else {
                        in_run = false;
                    }
                }
                let text = text.trim_end().to_string();
                (!text.trim().is_empty()).then_some((y, text))
            })
            .collect()
    }

    /// Save the current terminal screen when `--screenshots DIR` is active.
    pub fn capture(&self, name: &str) {
        if !crate::screenshot::enabled() {
            return;
        }
        let snap = self.screen.lock().unwrap().snapshot();
        let scenario = crate::ctx::current_name();
        crate::screenshot::capture(&scenario, name, &snap);
    }

    pub fn send(&self, data: &str) {
        self.send_settle(data, Duration::from_millis(15));
    }

    pub fn send_settle(&self, data: &str, settle: Duration) {
        *self.pending_t0.lock().unwrap() = Some(Instant::now());
        if self.master >= 0 {
            let bytes = data.as_bytes();
            let mut off = 0;
            while off < bytes.len() {
                let n = unsafe {
                    libc::write(
                        self.master,
                        bytes[off..].as_ptr() as *const libc::c_void,
                        bytes.len() - off,
                    )
                };
                if n <= 0 {
                    break;
                }
                off += n as usize;
            }
        }
        if settle > Duration::ZERO {
            std::thread::sleep(settle);
        }
    }

    fn record_wait(&self, needle: &str, label: &str) {
        let t0 = self.pending_t0.lock().unwrap().take();
        let Some(t0) = t0 else { return };
        let hist = self.history.lock().unwrap();
        for (ts, text) in hist.iter() {
            if *ts >= t0 && text.contains(needle) {
                let owned_label;
                let label = if label.is_empty() {
                    owned_label = format!("screen shows {needle:?}");
                    &owned_label
                } else {
                    label
                };
                record_timing(label, ts.duration_since(t0).as_secs_f64(), "interaction");
                return;
            }
        }
    }

    pub fn key(&self, name: &str) {
        self.send(&key_bytes(name));
    }

    pub fn paste(&self, text: &str) {
        self.send_settle(
            &format!("\x1b[200~{text}\x1b[201~"),
            Duration::from_millis(80),
        );
    }

    pub fn wheel(&self, down: bool, col: u16, row: u16, times: usize) {
        let btn = if down { 65 } else { 64 };
        for _ in 0..times {
            self.send_settle(
                &format!("\x1b[<{btn};{col};{row}M"),
                Duration::from_millis(30),
            );
        }
    }

    /// Left click at a 1-based terminal cell (SGR mouse coordinates).
    pub fn click(&self, col: u16, row: u16) {
        self.mouse_down(col, row);
        self.mouse_up(col, row);
    }

    pub fn mouse_down(&self, col: u16, row: u16) {
        self.send_settle(&format!("\x1b[<0;{col};{row}M"), Duration::from_millis(25));
    }

    /// Pointer motion without a button (SGR any-event tracking, 1-based cell).
    pub fn mouse_move(&self, col: u16, row: u16) {
        self.send_settle(&format!("\x1b[<35;{col};{row}M"), Duration::from_millis(25));
    }

    pub fn mouse_drag_step(&self, col: u16, row: u16) {
        self.send_settle(&format!("\x1b[<32;{col};{row}M"), Duration::from_millis(15));
    }

    pub fn mouse_up(&self, col: u16, row: u16) {
        self.send_settle(&format!("\x1b[<0;{col};{row}m"), Duration::from_millis(35));
    }

    /// Drag horizontally on one row (1-based terminal cells), stepping
    /// through intermediate columns like a real pointer.
    pub fn drag(&self, from_col: u16, row: u16, to_col: u16) {
        self.mouse_down(from_col, row);
        let step: i32 = if to_col >= from_col { 2 } else { -2 };
        let mut c = from_col as i32 + step;
        loop {
            if (step > 0 && c >= to_col as i32) || (step < 0 && c <= to_col as i32) {
                break;
            }
            self.mouse_drag_step(c.max(1) as u16, row);
            c += step;
        }
        self.mouse_drag_step(to_col, row);
        self.mouse_up(to_col, row);
    }

    pub fn resize(&self, cols: usize, rows: usize) {
        *self.pending_t0.lock().unwrap() = Some(Instant::now());
        let ws = libc::winsize {
            ws_row: rows as u16,
            ws_col: cols as u16,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(self.master, libc::TIOCSWINSZ, &ws as *const libc::winsize);
        }
        *self.screen.lock().unwrap() = Screen::new(cols, rows);
        if let Some(pid) = self.proc.lock().unwrap().as_ref().map(|p| p.id()) {
            unsafe {
                libc::killpg(pid as i32, libc::SIGWINCH);
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }

    pub fn alive(&self) -> bool {
        let mut slot = self.proc.lock().unwrap();
        match slot.as_mut() {
            Some(p) => matches!(p.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn wait_exit(&self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            {
                let mut slot = self.proc.lock().unwrap();
                match slot.as_mut()?.try_wait() {
                    Ok(Some(status)) => return status.code(),
                    Ok(None) => {}
                    Err(_) => return None,
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_for(&self, needle: &str, label: &str) -> bool {
        self.wait_for_timeout(needle, Duration::from_secs(15), label, true)
    }

    pub fn wait_for_timeout(
        &self,
        needle: &str,
        timeout: Duration,
        label: &str,
        record: bool,
    ) -> bool {
        let needles: Vec<&str> = if needle == "SEND" {
            vec!["SEND", "INSERT", "NORMAL"]
        } else {
            vec![needle]
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let t = self.text();
            if let Some(hit) = needles.iter().find(|n| t.contains(**n)) {
                self.record_wait(hit, label);
                return true;
            }
            if !self.alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if record {
            let text = self.text();
            let mut tail: Vec<&str> = text.lines().rev().take(20).collect();
            tail.reverse();
            tail.insert(0, "");
            check_extra(
                false,
                &format!("wait for {}", if label.is_empty() { needle } else { label }),
                &tail.join("\n"),
            );
        }
        false
    }

    pub fn wait_for_any(&self, needles: &[&str], label: &str) -> Option<String> {
        self.wait_for_any_timeout(needles, Duration::from_secs(15), label)
    }

    pub fn wait_for_any_timeout(
        &self,
        needles: &[&str],
        timeout: Duration,
        label: &str,
    ) -> Option<String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let t = self.text();
            for n in needles {
                if t.contains(n) {
                    self.record_wait(n, label);
                    return Some(n.to_string());
                }
            }
            if !self.alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = self.text();
        let mut tail: Vec<&str> = text.lines().rev().take(20).collect();
        tail.reverse();
        tail.insert(0, "");
        check_extra(false, &format!("wait for {label}"), &tail.join("\n"));
        None
    }

    pub fn wait_splash_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let t = self.text();
            for n in ["INSERT", "SEND", "NORMAL"] {
                if t.contains(n) {
                    self.record_wait(n, "launch -> first frame");
                    return true;
                }
            }
            if !self.alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    pub fn wait_splash(&self) -> bool {
        // Poll the three mode markers without recording a timing of
        // their own (launch timing is recorded by the caller path in
        // Python via wait_for_any's label; keep the same label).
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let t = self.text();
            for n in ["INSERT", "SEND", "NORMAL"] {
                if t.contains(n) {
                    self.record_wait(n, "launch -> first frame");
                    return true;
                }
            }
            if !self.alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    pub fn stop(&self) {
        let mut slot = self.proc.lock().unwrap();
        let Some(proc) = slot.as_mut() else { return };
        if matches!(proc.try_wait(), Ok(Some(_))) {
            return;
        }
        let pid = proc.id() as i32;
        unsafe {
            libc::killpg(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match proc.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = proc.kill();
                        let _ = proc.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    }
}

/// Decode as much valid UTF-8 as possible, carrying an incomplete
/// trailing sequence over to the next chunk.
fn decode_incremental(carry: &mut Vec<u8>) -> String {
    match std::str::from_utf8(carry) {
        Ok(s) => {
            let out = s.to_string();
            carry.clear();
            out
        }
        Err(e) => {
            let valid = e.valid_up_to();
            let out = String::from_utf8_lossy(&carry[..valid]).into_owned();
            match e.error_len() {
                Some(len) => {
                    // Replace the invalid sequence, keep the rest to reprocess.
                    let rest: Vec<u8> = carry[valid + len..].to_vec();
                    *carry = rest;
                    format!("{out}\u{fffd}")
                }
                None => {
                    // Incomplete at end: keep the tail for next time.
                    let rest: Vec<u8> = carry[valid..].to_vec();
                    *carry = rest;
                    out
                }
            }
        }
    }
}

impl Drop for Sess {
    fn drop(&mut self) {
        self.stop();
        if self.master >= 0 {
            unsafe {
                libc::close(self.master);
            }
            self.master = -1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_bytes_maps_named_keys_and_rejects_unknown_names() {
        assert_eq!(key_bytes("Enter"), "\r");
        assert_eq!(key_bytes("Ctrl+U"), "\x15");
        assert_eq!(key_bytes("Alt+t"), "\x1b[116;3u");
        assert_eq!(key_bytes("Alt+Left"), "\x1b[1;3D");
        assert_eq!(key_bytes("Delete"), "\x1b[3~");
        assert_eq!(key_bytes("q"), "q");
    }

    #[test]
    #[should_panic(expected = "unknown key name")]
    fn key_bytes_rejects_unknown_names() {
        let _ = key_bytes("BogusKey");
    }
}
