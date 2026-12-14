//! The history of what was typed in a chat (Up walks through it, see
//! `App::history_key`): one list, in the order things were sent or run —
//! ordinary messages and `/commands` together, so Up from any draft (an
//! empty box, a normal one, or a bare `/`) brings back the newest input,
//! whatever kind it was.
//!
//! It is kept in `~/.config/tarpi/command_history`, one entry per line (a
//! backslash is written `\\` and a line break `\n`, so an entry with a line
//! break in it still takes one line), oldest first. Every chat screen
//! starts from that file, so it survives quitting and carries over when
//! you switch chat or character. Adding an entry reads the file again
//! first, so several terminals do not wipe each other's entries.
//!
//! Older versions kept messages in a separate `message_history` file; on
//! load those entries are merged in (after the commands) and that file is
//! removed, once.

use std::path::{Path, PathBuf};

/// How many entries are kept.
const MAX: usize = 200;

pub struct History {
    entries: Vec<String>,
    path: Option<PathBuf>,
}

/// Whether `text` belongs in the history: trimmed, non-empty, and more
/// than a bare `/`.
fn keeps(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && text != "/"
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
fn read(path: &Option<PathBuf>) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path.as_ref()?).ok()?;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let cmd = unescape(line);
        if keeps(&cmd) {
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
    /// The history in the config directory, merging in the old separate
    /// message history (`message_history`) the first time it is seen.
    pub fn load() -> History {
        History::load_from(
            crate::config::history_path(),
            crate::config::message_history_path(),
        )
    }

    fn load_from(path: Option<PathBuf>, legacy_messages: Option<PathBuf>) -> History {
        let mut h = History::at(path);
        if let Some(old) = &legacy_messages {
            if old.exists() {
                if let Some(msgs) = read(&Some(old.clone())) {
                    for m in msgs {
                        h.entries.retain(|e| e != &m);
                        h.entries.push(m);
                    }
                    let extra = h.entries.len().saturating_sub(MAX);
                    h.entries.drain(..extra);
                    h.write();
                }
                let _ = std::fs::remove_file(old);
            }
        }
        h
    }

    /// The history kept in `path` (`None`: only in memory).
    pub fn at(path: Option<PathBuf>) -> History {
        let entries = read(&path).unwrap_or_default();
        History { entries, path }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entry `i`, oldest first.
    pub fn get(&self, i: usize) -> Option<&String> {
        self.entries.get(i)
    }

    /// Remember an entry that was used (a command run, or a message sent).
    /// Using the same one again moves it to the newest place instead of
    /// adding a copy. Failing to write the file is not an error.
    pub fn add(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if !keeps(cmd) {
            return;
        }
        if let Some(disk) = read(&self.path) {
            self.entries = disk;
        }
        self.entries.retain(|e| e != cmd);
        self.entries.push(cmd.to_string());
        let extra = self.entries.len().saturating_sub(MAX);
        self.entries.drain(..extra);
        self.write();
    }

    fn write(&self) {
        write_entries(self.path.as_deref(), &self.entries);
    }

    /// Async facade over `load`, on the Parse lane (§4.3).
    pub async fn load_async(services: &crate::services::Services) -> History {
        services
            .block_on_lane(crate::services::Lane::Parse, || Ok(History::load()))
            .await
            .unwrap_or_else(|_| History::at(None))
    }

    /// Async facade over the file write, on the Save lane (§4.3).
    /// (The per-command `add` path stays sync by design: tiny file,
    /// failures ignored — see `add`.)
    pub async fn save_async(&self, services: &crate::services::Services) {
        let path = self.path.clone();
        let entries = self.entries.clone();
        let _ = services
            .block_on_lane(crate::services::Lane::Save, move || {
                write_entries(path.as_deref(), &entries);
                Ok(())
            })
            .await;
    }
}

fn write_entries(path: Option<&Path>, entries: &[String]) {
    let Some(path) = path else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut text: String = entries.iter().map(|e| escape(e)).collect::<Vec<_>>().join("\n");
    text.push('\n');
    let _ = std::fs::write(path, text);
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
    fn commands_and_messages_share_one_history_and_repeats_move_to_the_end() {
        let mut h = History::at(None);
        h.add("/");
        h.add("  ");
        assert_eq!(h.len(), 0);
        h.add("hello there");
        h.add("/regen softer");
        h.add("/chats");
        h.add("hello there"); // again: moves to the newest place
        assert_eq!(h.len(), 3);
        assert_eq!(h.get(0).unwrap(), "/regen softer");
        assert_eq!(h.get(1).unwrap(), "/chats");
        assert_eq!(h.get(2).unwrap(), "hello there");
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
    fn entries_round_trip_through_a_file() {
        let p = temp_file();
        let mut h = History::at(Some(p.clone()));
        h.add("one\ntwo  \nthree");
        h.add("/not a command, a message");
        let back = History::at(Some(p.clone()));
        assert_eq!(back.len(), 2);
        assert_eq!(back.get(0).unwrap(), "one\ntwo  \nthree");
        assert_eq!(back.get(1).unwrap(), "/not a command, a message");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn the_old_message_history_is_merged_in_once() {
        let main = temp_file();
        let legacy = temp_file();
        std::fs::write(&legacy, "first message\nsecond message\n").unwrap();
        let mut h = History::at(Some(main.clone()));
        h.add("/chats");
        h.add("a newer message");
        drop(h);
        // Loading merges the legacy messages after the commands, writes the
        // unified file and removes the legacy one.
        let merged = History::load_from(Some(main.clone()), Some(legacy.clone()));
        assert!(!legacy.exists(), "legacy file removed after merging");
        let all: Vec<&str> = (0..merged.len()).map(|i| merged.get(i).unwrap().as_str()).collect();
        assert_eq!(all, ["/chats", "a newer message", "first message", "second message"]);
        let back = History::at(Some(main.clone()));
        assert_eq!(back.len(), 4);
        let _ = std::fs::remove_file(&main);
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
