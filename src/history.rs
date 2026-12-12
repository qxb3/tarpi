//! Histories of what was typed in a chat (Up walks through them, see
//! `App::history_key`): the `/commands` run (from a bare `/`) and the
//! ordinary messages sent (from a normal draft). The two are kept apart:
//! a command history never holds a message, nor the other way round.
//!
//! They are kept in `~/.config/tarpi/command_history` and
//! `~/.config/tarpi/message_history`, one entry per line (a backslash is
//! written `\\` and a line break `\n`, so an entry with a line break in it
//! still takes one line), oldest first. Every chat screen starts from
//! those files, so the histories survive quitting and carry over when you
//! switch chat or character. Adding an entry reads the file again first,
//! so several terminals do not wipe each other's entries.

use std::path::PathBuf;

/// How many entries are kept.
const MAX: usize = 200;

pub struct History {
    entries: Vec<String>,
    path: Option<PathBuf>,
    /// Commands only (`/` entries); otherwise ordinary messages only.
    commands_only: bool,
}

/// Whether `text` belongs in a history of this kind: trimmed, non-empty,
/// and a command exactly when `commands_only` says so.
fn keeps(commands_only: bool, text: &str) -> bool {
    let text = text.trim();
    if commands_only {
        text.starts_with('/') && text.len() > 1
    } else {
        !text.is_empty() && !text.starts_with('/')
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The entries in the file, `None` when it cannot be read (not there yet).
fn read(path: &Option<PathBuf>, commands_only: bool) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path.as_ref()?).ok()?;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let cmd = unescape(line);
        if keeps(commands_only, &cmd) {
            // An entry that is in the file twice counts once, at its newest place.
            out.retain(|e| e != &cmd);
            out.push(cmd);
        }
    }
    let extra = out.len().saturating_sub(MAX);
    out.drain(..extra);
    Some(out)
}

/// Where one Up / Down press takes a walk through `n` entries.
#[derive(Debug, PartialEq, Eq)]
pub enum Walk {
    /// Show this entry (0 = oldest).
    To(usize),
    /// Down past the newest entry: put back what was in the box before.
    Back,
}

/// The next step of a walk. `pos` is the entry being shown, `None` before
/// the walk started; only Up starts one. Up stops at the oldest entry.
pub fn walk(pos: Option<usize>, up: bool, n: usize) -> Option<Walk> {
    match pos {
        None if up && n > 0 => Some(Walk::To(n - 1)),
        None => None,
        Some(p) if up => Some(Walk::To(p.saturating_sub(1))),
        Some(p) if p + 1 < n => Some(Walk::To(p + 1)),
        Some(_) => Some(Walk::Back),
    }
}

impl History {
    /// The command history in the config directory.
    pub fn load() -> History {
        History::at(crate::config::history_path())
    }

    /// The message history in the config directory.
    pub fn load_messages() -> History {
        History::at_messages(crate::config::message_history_path())
    }

    /// The command history kept in `path` (`None`: only in memory).
    pub fn at(path: Option<PathBuf>) -> History {
        History::at_kind(path, true)
    }

    /// The message history kept in `path` (`None`: only in memory).
    pub fn at_messages(path: Option<PathBuf>) -> History {
        History::at_kind(path, false)
    }

    fn at_kind(path: Option<PathBuf>, commands_only: bool) -> History {
        let entries = read(&path, commands_only).unwrap_or_default();
        History {
            entries,
            path,
            commands_only,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entry `i`, oldest first.
    pub fn get(&self, i: usize) -> Option<&String> {
        self.entries.get(i)
    }

    /// Remember an entry that was used (a command run, or a message sent).
    /// Only entries of this history's kind are kept; using the same one again
    /// moves it to the newest place instead of adding a copy. Failing to
    /// write the file is not an error.
    pub fn add(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if !keeps(self.commands_only, cmd) {
            return;
        }
        if let Some(disk) = read(&self.path, self.commands_only) {
            self.entries = disk;
        }
        self.entries.retain(|e| e != cmd);
        self.entries.push(cmd.to_string());
        let extra = self.entries.len().saturating_sub(MAX);
        self.entries.drain(..extra);
        self.write();
    }

    fn write(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut text: String = self
            .entries
            .iter()
            .map(|e| escape(e))
            .collect::<Vec<_>>()
            .join("\n");
        text.push('\n');
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file() -> PathBuf {
        std::env::temp_dir().join(format!("tarpi-hist-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn walking() {
        // Only Up starts a walk, and only when there is something to show.
        assert_eq!(walk(None, true, 3), Some(Walk::To(2)));
        assert_eq!(walk(None, false, 3), None);
        assert_eq!(walk(None, true, 0), None);
        // Up goes back and stops at the oldest; Down comes forward.
        assert_eq!(walk(Some(2), true, 3), Some(Walk::To(1)));
        assert_eq!(walk(Some(0), true, 3), Some(Walk::To(0)));
        assert_eq!(walk(Some(0), false, 3), Some(Walk::To(1)));
        // Down past the newest goes back to the draft.
        assert_eq!(walk(Some(2), false, 3), Some(Walk::Back));
        assert_eq!(walk(Some(0), false, 1), Some(Walk::Back));
    }

    #[test]
    fn escaping_round_trips() {
        for s in ["/regen a", "/regen a\nb", "/regen back\\slash", "/x \\n literal", "/x\\"] {
            assert_eq!(unescape(&escape(s)), s);
        }
        assert!(!escape("/regen a\nb").contains('\n'));
    }

    #[test]
    fn only_commands_are_kept_and_repeats_move_to_the_end() {
        let mut h = History::at(None);
        h.add("hello there");
        h.add("/");
        h.add("  ");
        assert_eq!(h.len(), 0);
        h.add("/regen softer");
        h.add("/chats");
        h.add("/regen softer");
        assert_eq!(h.len(), 2);
        assert_eq!(h.get(0).unwrap(), "/chats");
        assert_eq!(h.get(1).unwrap(), "/regen softer");
    }

    #[test]
    fn keeps_the_newest_two_hundred() {
        let mut h = History::at(None);
        for i in 0..250 {
            h.add(&format!("/undo {}", i + 1));
        }
        assert_eq!(h.len(), MAX);
        assert_eq!(h.get(0).unwrap(), "/undo 51");
        assert_eq!(h.get(MAX - 1).unwrap(), "/undo 250");
    }

    #[test]
    fn messages_are_kept_apart_from_commands() {
        let mut h = History::at_messages(None);
        h.add("/regen softer");
        h.add("  ");
        assert_eq!(h.len(), 0);
        h.add("  hello there  ");
        h.add("second\nline");
        h.add("hello there"); // again: moves to the newest place
        assert_eq!(h.len(), 2);
        assert_eq!(h.get(0).unwrap(), "second\nline");
        assert_eq!(h.get(1).unwrap(), "hello there");
        // And a command history still refuses messages.
        let mut c = History::at(None);
        c.add("hello there");
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn messages_round_trip_through_a_file() {
        let p = temp_file();
        let mut h = History::at_messages(Some(p.clone()));
        h.add("one\ntwo  \nthree");
        h.add("/not a message");
        let back = History::at_messages(Some(p.clone()));
        assert_eq!(back.len(), 1);
        assert_eq!(back.get(0).unwrap(), "one\ntwo  \nthree");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn saved_to_a_file_and_shared() {
        let p = temp_file();
        let mut a = History::at(Some(p.clone()));
        a.add("/regen one\ntwo");
        a.add("/chats");
        // A second box (another terminal / the next chat screen) sees both.
        let mut b = History::at(Some(p.clone()));
        assert_eq!(b.len(), 2);
        assert_eq!(b.get(0).unwrap(), "/regen one\ntwo");
        // Its own command does not wipe what `a` wrote meanwhile.
        a.add("/persona");
        b.add("/api");
        let c = History::at(Some(p.clone()));
        let all: Vec<&str> = (0..c.len()).map(|i| c.get(i).unwrap().as_str()).collect();
        assert_eq!(all, ["/regen one\ntwo", "/chats", "/persona", "/api"]);
        let _ = std::fs::remove_file(p);
    }
}
