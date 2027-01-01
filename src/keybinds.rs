//! Customizable keyboard shortcuts for the chat screen.
//!
//! `config.yaml` has an optional `keybinds:` map from action name to a key
//! (or list of keys):
//!
//! ```yaml
//! keybinds:
//!   send: ctrl+enter
//!   stop: esc
//!   edit_last: [ctrl+p, alt+p]
//!   help: none
//! ```
//!
//! Any action left out keeps its built-in default (the keys the app has
//! always used). Chords are written plainly (`ctrl+r`, `alt+left`,
//! `shift+enter`, `pgup`, `f1`, `plus`, or a single character).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use std::collections::BTreeMap;

/// A normalized key (case of letters does not matter for configured chords).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Backspace,
    Delete,
    Insert,
    F(u8),
}

impl Key {
    fn from_code(code: KeyCode) -> Option<Key> {
        let key = match code {
            KeyCode::Char(c) => {
                let c = if c.is_ascii_alphabetic() {
                    c.to_ascii_lowercase()
                } else {
                    c
                };
                Key::Char(c)
            }
            KeyCode::Enter => Key::Enter,
            KeyCode::Esc => Key::Esc,
            KeyCode::Tab => Key::Tab,
            KeyCode::BackTab => Key::BackTab,
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::Left => Key::Left,
            KeyCode::Right => Key::Right,
            KeyCode::Home => Key::Home,
            KeyCode::End => Key::End,
            KeyCode::PageUp => Key::PageUp,
            KeyCode::PageDown => Key::PageDown,
            KeyCode::Backspace => Key::Backspace,
            KeyCode::Delete => Key::Delete,
            KeyCode::Insert => Key::Insert,
            KeyCode::F(n) => Key::F(n),
            _ => return None,
        };
        Some(key)
    }

    fn name(self) -> String {
        match self {
            Key::Char(' ') => "Space".to_string(),
            Key::Char('+') => "Plus".to_string(),
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
            Key::Enter => "Enter".to_string(),
            Key::Esc => "Esc".to_string(),
            Key::Tab => "Tab".to_string(),
            Key::BackTab => "Tab".to_string(),
            Key::Up => "Up".to_string(),
            Key::Down => "Down".to_string(),
            Key::Left => "Left".to_string(),
            Key::Right => "Right".to_string(),
            Key::Home => "Home".to_string(),
            Key::End => "End".to_string(),
            Key::PageUp => "PgUp".to_string(),
            Key::PageDown => "PgDn".to_string(),
            Key::Backspace => "Backspace".to_string(),
            Key::Delete => "Delete".to_string(),
            Key::Insert => "Insert".to_string(),
            Key::F(n) => format!("F{n}"),
        }
    }
}

/// One key combination: a key plus held modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub key: Key,
    pub mods: KeyModifiers,
}

impl KeyChord {
    /// Parse `ctrl+shift+p`, `alt+left`, `shift+enter`, `pgup`, `f1`,
    /// `space`, `plus` or a single character.
    pub fn parse(raw: &str) -> Result<KeyChord, String> {
        let text = raw.trim();
        if text.is_empty() {
            return Err("empty key (use `none` to disable the action)".to_string());
        }
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err("empty part around `+` (write `plus` for the + key)".to_string());
        }
        let key_part = *parts.last().unwrap_or(&"");
        let mut mods = KeyModifiers::NONE;
        for part in &parts[..parts.len().saturating_sub(1)] {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
                "alt" | "option" => mods |= KeyModifiers::ALT,
                "shift" => mods |= KeyModifiers::SHIFT,
                other => {
                    return Err(format!(
                        "unknown modifier `{other}` (modifiers: ctrl, alt, shift)"
                    ))
                }
            }
        }
        let mut key = parse_key(key_part)?;
        // Shift+Tab arrives as BackTab; keep one canonical representation.
        if key == Key::Tab && mods.contains(KeyModifiers::SHIFT) {
            key = Key::BackTab;
            mods.remove(KeyModifiers::SHIFT);
        }
        if key == Key::BackTab {
            mods.remove(KeyModifiers::SHIFT);
        }
        if let Key::Char(c) = key {
            if c.is_ascii_alphabetic() {
                key = Key::Char(c.to_ascii_lowercase());
            }
        }
        Ok(KeyChord { key, mods })
    }

    /// Does this chord match a terminal key event?
    pub fn matches(&self, event: &KeyEvent) -> bool {
        let Some(key) = Key::from_code(event.code) else {
            return false;
        };
        let mut mods =
            event.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let mut key = key;
        if key == Key::BackTab {
            mods.remove(KeyModifiers::SHIFT);
        }
        if let Key::Char(c) = key {
            if c.is_ascii_alphabetic() {
                key = Key::Char(c.to_ascii_lowercase());
            }
        }
        self.key == key && self.mods == mods
    }

    /// Human-readable label (`Ctrl+R`, `Shift+Enter`, `PgUp`, ...).
    pub fn label(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            parts.push("Ctrl".to_string());
        }
        if self.mods.contains(KeyModifiers::ALT) {
            parts.push("Alt".to_string());
        }
        if self.key == Key::BackTab {
            parts.push("Shift".to_string());
            parts.push("Tab".to_string());
        } else {
            if self.mods.contains(KeyModifiers::SHIFT) {
                parts.push("Shift".to_string());
            }
            parts.push(self.key.name());
        }
        parts.join("+")
    }
}

fn parse_key(token: &str) -> Result<Key, String> {
    let lower = token.to_ascii_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Enter,
        "esc" | "escape" => Key::Esc,
        "tab" => Key::Tab,
        "backtab" => Key::BackTab,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" | "pagedn" => Key::PageDown,
        "backspace" | "bs" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "space" => Key::Char(' '),
        "plus" => Key::Char('+'),
        "minus" | "dash" => Key::Char('-'),
        "comma" => Key::Char(','),
        "slash" => Key::Char('/'),
        "colon" => Key::Char(':'),
        "question" => Key::Char('?'),
        _ => {
            if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                if (1..=24).contains(&n) {
                    Key::F(n)
                } else {
                    return Err(format!("unknown key `{token}` (function keys are f1..f24)"));
                }
            } else {
                let mut chars = token.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() && !c.is_whitespace() => Key::Char(c),
                    _ => {
                        return Err(format!(
                            "unknown key `{token}` (try enter, esc, tab, up, down, left, right, \
                             home, end, pgup, pgdn, f1..f12, space, plus, or one character)"
                        ))
                    }
                }
            }
        }
    };
    Ok(key)
}

/// One action's config value: a single key or a list of keys.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum KeybindSpec {
    One(String),
    Many(Vec<String>),
}

impl KeybindSpec {
    fn values(&self) -> Vec<String> {
        match self {
            KeybindSpec::One(s) => vec![s.clone()],
            KeybindSpec::Many(v) => v.clone(),
        }
    }
}

/// Every configurable action of the chat screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    Send,
    Newline,
    Stop,
    QuitOrClear,
    DeleteOrQuit,
    Continue,
    Regenerate,
    CycleReplyMode,
    EditLast,
    EditUser,
    SaveCard,
    PasteClipboard,
    Help,
    SwipePrev,
    SwipeNext,
    BranchPrev,
    BranchNext,
    PageUp,
    PageDown,
    HistoryPrev,
    HistoryNext,
    Complete,
    MenuNext,
    MenuPrev,
    LineStart,
    LineEnd,
    WordLeft,
    WordRight,
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    Backspace,
    Delete,
    ClearLine,
    DeleteWord,
    HalfPageUp,
    HalfPageDown,
}

/// Description of one action for validation, docs and the help overlay.
pub struct ActionDef {
    pub action: Action,
    pub name: &'static str,
    pub desc: &'static str,
    pub defaults: &'static [&'static str],
}

pub const ACTIONS: &[ActionDef] = &[
    ActionDef {
        action: Action::Send,
        name: "send",
        desc: "send the message / save an edit / accept a menu item",
        defaults: &["enter"],
    },
    ActionDef {
        action: Action::Newline,
        name: "newline",
        desc: "insert a new line in the composer",
        defaults: &["shift+enter"],
    },
    ActionDef {
        action: Action::Stop,
        name: "stop",
        desc: "stop generating / cancel an edit / close a menu",
        defaults: &["esc"],
    },
    ActionDef {
        action: Action::QuitOrClear,
        name: "quit_or_clear",
        desc: "clear a non-empty box; quit when it is empty",
        defaults: &["ctrl+c"],
    },
    ActionDef {
        action: Action::DeleteOrQuit,
        name: "delete_or_quit",
        desc: "delete at the cursor; quit when the box is empty",
        defaults: &["ctrl+d"],
    },
    ActionDef {
        action: Action::Continue,
        name: "continue",
        desc: "continue the last reply",
        defaults: &["ctrl+k"],
    },
    ActionDef {
        action: Action::Regenerate,
        name: "regenerate",
        desc: "regenerate the last reply",
        defaults: &["ctrl+r"],
    },
    ActionDef {
        action: Action::CycleReplyMode,
        name: "cycle_reply_mode",
        desc: "cycle /regen, /swipe and /next in the composer",
        defaults: &["ctrl+t"],
    },
    ActionDef {
        action: Action::EditLast,
        name: "edit_last",
        desc: "edit the character's last reply",
        defaults: &["ctrl+p"],
    },
    ActionDef {
        action: Action::EditUser,
        name: "edit_user",
        desc: "edit your own last message",
        defaults: &["ctrl+o"],
    },
    ActionDef {
        action: Action::SaveCard,
        name: "save_card",
        desc: "save an edited greeting to the card",
        defaults: &["ctrl+s"],
    },
    ActionDef {
        action: Action::PasteClipboard,
        name: "paste_clipboard",
        desc: "paste clipboard text, file paths or an image",
        defaults: &["ctrl+v"],
    },
    ActionDef {
        action: Action::Help,
        name: "help",
        desc: "open the help reference",
        defaults: &["f1"],
    },
    ActionDef {
        action: Action::SwipePrev,
        name: "swipe_prev",
        desc: "previous swipe or greeting with an empty box",
        defaults: &["left"],
    },
    ActionDef {
        action: Action::SwipeNext,
        name: "swipe_next",
        desc: "next swipe or greeting with an empty box",
        defaults: &["right"],
    },
    ActionDef {
        action: Action::BranchPrev,
        name: "branch_prev",
        desc: "previous summary branch with an empty box",
        defaults: &["ctrl+left"],
    },
    ActionDef {
        action: Action::BranchNext,
        name: "branch_next",
        desc: "next summary branch with an empty box",
        defaults: &["ctrl+right"],
    },
    ActionDef {
        action: Action::PageUp,
        name: "page_up",
        desc: "scroll the chat up",
        defaults: &["pageup"],
    },
    ActionDef {
        action: Action::PageDown,
        name: "page_down",
        desc: "scroll the chat down",
        defaults: &["pagedown"],
    },
    ActionDef {
        action: Action::HistoryPrev,
        name: "history_prev",
        desc: "older message/command in history",
        defaults: &["up"],
    },
    ActionDef {
        action: Action::HistoryNext,
        name: "history_next",
        desc: "newer message/command in history",
        defaults: &["down"],
    },
    ActionDef {
        action: Action::Complete,
        name: "complete",
        desc: "open or advance completion / spelling suggestions",
        defaults: &["tab"],
    },
    ActionDef {
        action: Action::MenuNext,
        name: "menu_next",
        desc: "next completion or suggestion entry",
        defaults: &["down"],
    },
    ActionDef {
        action: Action::MenuPrev,
        name: "menu_prev",
        desc: "previous completion or suggestion entry",
        defaults: &["up", "backtab"],
    },
    ActionDef {
        action: Action::LineStart,
        name: "line_start",
        desc: "move to the start of the line",
        defaults: &["home", "ctrl+a"],
    },
    ActionDef {
        action: Action::LineEnd,
        name: "line_end",
        desc: "move to the end of the line",
        defaults: &["end", "ctrl+e"],
    },
    ActionDef {
        action: Action::WordLeft,
        name: "word_left",
        desc: "move one word left",
        defaults: &["alt+left"],
    },
    ActionDef {
        action: Action::WordRight,
        name: "word_right",
        desc: "move one word right",
        defaults: &["alt+right"],
    },
    ActionDef {
        action: Action::CursorLeft,
        name: "cursor_left",
        desc: "move the cursor left",
        defaults: &["left"],
    },
    ActionDef {
        action: Action::CursorRight,
        name: "cursor_right",
        desc: "move the cursor right",
        defaults: &["right"],
    },
    ActionDef {
        action: Action::CursorUp,
        name: "cursor_up",
        desc: "move the cursor up in a multi-line draft",
        defaults: &["up"],
    },
    ActionDef {
        action: Action::CursorDown,
        name: "cursor_down",
        desc: "move the cursor down in a multi-line draft",
        defaults: &["down"],
    },
    ActionDef {
        action: Action::Backspace,
        name: "backspace",
        desc: "delete before the cursor",
        defaults: &["backspace"],
    },
    ActionDef {
        action: Action::Delete,
        name: "delete",
        desc: "delete at the cursor",
        defaults: &["delete"],
    },
    ActionDef {
        action: Action::ClearLine,
        name: "clear_line",
        desc: "clear the line",
        defaults: &["ctrl+u"],
    },
    ActionDef {
        action: Action::DeleteWord,
        name: "delete_word",
        desc: "delete the word before the cursor",
        defaults: &["ctrl+w"],
    },
    ActionDef {
        action: Action::HalfPageUp,
        name: "half_page_up",
        desc: "move half a box up in NORMAL/VISUAL",
        defaults: &["ctrl+u"],
    },
    ActionDef {
        action: Action::HalfPageDown,
        name: "half_page_down",
        desc: "move half a box down in NORMAL/VISUAL",
        defaults: &["ctrl+d"],
    },
];

fn action_def(action: Action) -> &'static ActionDef {
    ACTIONS
        .iter()
        .find(|d| d.action == action)
        .expect("every action has a definition")
}

/// The candidate closest to `name` by edit distance (at most 3), for
/// "did you mean …?" hints (keybind actions, config option names).
pub(crate) fn closest_name<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
    fn distance(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let mut prev: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut cur = vec![i + 1];
            for (j, cb) in b.iter().enumerate() {
                let cost = usize::from(ca != cb);
                let delete = prev[j + 1] + 1;
                let insert = cur[j] + 1;
                let substitute = prev[j] + cost;
                cur.push(delete.min(insert).min(substitute));
            }
            prev = cur;
        }
        prev[b.len()]
    }
    candidates
        .iter()
        .map(|c| (distance(name, c), *c))
        .filter(|(d, _)| *d <= 3)
        .min_by_key(|(d, _)| *d)
        .map(|(_, name)| name)
}

fn closest_action(name: &str) -> Option<&'static str> {
    let names: Vec<&'static str> = ACTIONS.iter().map(|d| d.name).collect();
    closest_name(name, &names)
}

/// Prefix used in validation errors so `/config` can show conflicts distinctly
/// from YAML syntax errors.
pub const CONFLICT_PREFIX: &str = "keybind conflict:";

/// Actions that deliberately share a key because their contexts never overlap
/// (for example swiping with an empty box versus moving the cursor).
fn actions_can_share(a: Action, b: Action) -> bool {
    if a == b {
        return true;
    }
    use Action::*;
    let group = |actions: &[Action]| actions.contains(&a) && actions.contains(&b);
    if group(&[SwipePrev, CursorLeft])
        || group(&[SwipeNext, CursorRight])
        || group(&[HistoryPrev, MenuPrev, CursorUp])
        || group(&[HistoryNext, MenuNext, CursorDown])
        || group(&[Complete, MenuNext])
    {
        return true;
    }
    // Line editing is INSERT/COMMAND; half-page movement is NORMAL/VISUAL.
    let insert_edit = |x| matches!(x, ClearLine | DeleteOrQuit);
    let normal_half = |x| matches!(x, HalfPageUp | HalfPageDown);
    (insert_edit(a) && normal_half(b)) || (normal_half(a) && insert_edit(b))
}

/// Resolved bindings for every action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keybinds {
    bindings: BTreeMap<Action, Vec<KeyChord>>,
}

impl Default for Keybinds {
    fn default() -> Self {
        let mut bindings = BTreeMap::new();
        for def in ACTIONS {
            let chords = def
                .defaults
                .iter()
                .map(|s| KeyChord::parse(s).expect("built-in keybind is valid"))
                .collect();
            bindings.insert(def.action, chords);
        }
        Keybinds { bindings }
    }
}

impl Keybinds {
    /// Build from the `keybinds:` map in `config.yaml`, applying overrides
    /// over the defaults. Unknown action names and invalid chords are errors.
    pub fn from_config(map: Option<&BTreeMap<String, KeybindSpec>>) -> Result<Keybinds, String> {
        let mut binds = Keybinds::default();
        let Some(map) = map else {
            return Ok(binds);
        };
        for (raw_name, spec) in map {
            let name = raw_name.trim().to_ascii_lowercase().replace('-', "_");
            let Some(def) = ACTIONS.iter().find(|d| d.name == name) else {
                let hint = closest_action(&name)
                    .map(|s| format!(" (did you mean `{s}`?)"))
                    .unwrap_or_default();
                return Err(format!(
                    "unknown keybind `{raw_name}`{hint}; known actions: {}",
                    ACTIONS
                        .iter()
                        .map(|d| d.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            };
            let values = spec.values();
            let chords = if values.iter().any(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "none" | "off" | "disabled" | "unbound"
                )
            }) {
                if values.len() > 1 {
                    return Err(format!(
                        "keybinds.{name}: use either `none` alone or a list of keys"
                    ));
                }
                Vec::new()
            } else {
                let mut out: Vec<KeyChord> = Vec::new();
                for value in values {
                    let chord = KeyChord::parse(&value)
                        .map_err(|e| format!("keybinds.{name}: {e} (got `{value}`)"))?;
                    if !out.contains(&chord) {
                        out.push(chord);
                    }
                }
                out
            };
            binds.bindings.insert(def.action, chords);
        }
        if let Some((a, b, chord)) = binds.conflict() {
            let da = action_def(a);
            let db = action_def(b);
            return Err(format!(
                "{CONFLICT_PREFIX} `{}` -> `{}` / `{}`. \
                 Both actions can fire in the same context, so one would make the other unreachable. \
                 `{}` ({}) vs `{}` ({}). \
                 Change one of the keys or set one action to `none`.",
                chord.label(),
                da.name,
                db.name,
                da.name,
                da.desc,
                db.name,
                db.desc
            ));
        }
        Ok(binds)
    }

    /// The first pair of actions whose shared key would be ambiguous in the
    /// same context, if any. Context-exclusive overlaps (the built-in
    /// defaults for swipe/cursor, history/menu/cursor, etc.) are allowed.
    pub fn conflict(&self) -> Option<(Action, Action, KeyChord)> {
        for (i, a) in ACTIONS.iter().enumerate() {
            for chord in self.chords(a.action) {
                for b in &ACTIONS[i + 1..] {
                    if actions_can_share(a.action, b.action) {
                        continue;
                    }
                    if self.chords(b.action).contains(chord) {
                        return Some((a.action, b.action, *chord));
                    }
                }
            }
        }
        None
    }

    pub fn chords(&self, action: Action) -> &[KeyChord] {
        self.bindings.get(&action).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn matches(&self, action: Action, event: &KeyEvent) -> bool {
        self.chords(action).iter().any(|c| c.matches(event))
    }

    /// Readable label for messages and help (`Ctrl+R`, `Up / Shift+Tab`).
    pub fn label(&self, action: Action) -> String {
        let chords = self.chords(action);
        if chords.is_empty() {
            "unbound".to_string()
        } else {
            chords
                .iter()
                .map(|c| c.label())
                .collect::<Vec<_>>()
                .join(" / ")
        }
    }

    /// A comma-free compact label for key columns.
    pub fn compact(&self, action: Action) -> String {
        let chords = self.chords(action);
        if chords.is_empty() {
            "unbound".to_string()
        } else {
            chords
                .iter()
                .map(|c| c.label())
                .collect::<Vec<_>>()
                .join("/")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn parse(s: &str) -> KeyChord {
        KeyChord::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn parses_and_formats_readable_chords() {
        assert_eq!(parse("ctrl+r").label(), "Ctrl+R");
        assert_eq!(parse("Control + R").label(), "Ctrl+R");
        assert_eq!(parse("shift+enter").label(), "Shift+Enter");
        assert_eq!(parse("alt+left").label(), "Alt+Left");
        assert_eq!(parse("shift+tab").label(), "Shift+Tab");
        assert_eq!(parse("backtab").label(), "Shift+Tab");
        assert_eq!(parse("ctrl+shift+tab").label(), "Ctrl+Shift+Tab");
        assert_eq!(parse("pgup").label(), "PgUp");
        assert_eq!(parse("pagedown").label(), "PgDn");
        assert_eq!(parse("f12").label(), "F12");
        assert_eq!(parse("space").label(), "Space");
        assert_eq!(parse("plus").label(), "Plus");
        assert_eq!(parse("?").label(), "?");
        assert_eq!(parse("shift+a").label(), "Shift+A");
    }

    #[test]
    fn rejects_bad_chords_clearly() {
        for bad in [
            "",
            "ctrl",
            "ctrl+",
            "ctrl++",
            "ctrl+wat",
            "ctrl+notakey",
            "f99",
            "f0",
        ] {
            assert!(KeyChord::parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn matches_events_case_insensitively_for_letters() {
        let upper = KeyEvent::new(KeyCode::Char('R'), KeyModifiers::CONTROL);
        let lower = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert!(parse("ctrl+r").matches(&upper));
        assert!(parse("ctrl+r").matches(&lower));
        assert!(!parse("ctrl+shift+r").matches(&lower));
        assert!(parse("shift+enter").matches(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)));
        assert!(!parse("enter").matches(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)));
        assert!(parse("shift+tab").matches(&KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)));
        assert!(parse("backtab").matches(&KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)));
    }

    #[test]
    fn every_action_has_unique_name_and_valid_default_keys() {
        let mut names = std::collections::HashSet::new();
        for def in ACTIONS {
            assert!(names.insert(def.name), "duplicate action {}", def.name);
            assert!(!def.defaults.is_empty(), "{} has no default", def.name);
            for raw in def.defaults {
                assert!(
                    KeyChord::parse(raw).is_ok(),
                    "{}.{} bad default {raw}",
                    def.name,
                    def.name
                );
            }
        }
    }

    #[test]
    fn defaults_hold_the_current_shortcuts() {
        let kb = Keybinds::default();
        assert_eq!(kb.compact(Action::Send), "Enter");
        assert_eq!(kb.compact(Action::Newline), "Shift+Enter");
        assert_eq!(kb.compact(Action::Continue), "Ctrl+K");
        assert_eq!(kb.compact(Action::Regenerate), "Ctrl+R");
        assert_eq!(kb.compact(Action::CycleReplyMode), "Ctrl+T");
        assert_eq!(kb.compact(Action::EditLast), "Ctrl+P");
        assert_eq!(kb.compact(Action::EditUser), "Ctrl+O");
        assert_eq!(kb.compact(Action::SaveCard), "Ctrl+S");
        assert_eq!(kb.compact(Action::PasteClipboard), "Ctrl+V");
        assert_eq!(kb.compact(Action::Stop), "Esc");
        assert_eq!(kb.compact(Action::QuitOrClear), "Ctrl+C");
        assert_eq!(kb.compact(Action::Help), "F1");
        assert_eq!(kb.compact(Action::SwipePrev), "Left");
        assert_eq!(kb.compact(Action::BranchPrev), "Ctrl+Left");
        assert_eq!(kb.compact(Action::PageUp), "PgUp");
        assert_eq!(kb.compact(Action::MenuPrev), "Up/Shift+Tab");
        assert_eq!(kb.compact(Action::LineStart), "Home/Ctrl+A");
        assert_eq!(kb.compact(Action::LineEnd), "End/Ctrl+E");
        assert_eq!(kb.compact(Action::DeleteWord), "Ctrl+W");
        assert_eq!(kb.compact(Action::HalfPageUp), "Ctrl+U");
    }

    #[test]
    fn config_overrides_actions_and_keeps_defaults_for_omitted_ones() {
        let yaml = "keybinds:\n  send: ctrl+enter\n  edit_last: [alt+p, f6]\n  help: none\n";
        // Use serde_yaml through a small wrapper mirroring FileConfig's map.
        #[derive(Deserialize)]
        struct Wrapper {
            keybinds: Option<BTreeMap<String, KeybindSpec>>,
        }
        let wrapper: Wrapper = serde_yaml::from_str(yaml).unwrap();
        let kb = Keybinds::from_config(wrapper.keybinds.as_ref()).unwrap();
        assert_eq!(kb.compact(Action::Send), "Ctrl+Enter");
        assert_eq!(kb.compact(Action::EditLast), "Alt+P/F6");
        assert_eq!(kb.compact(Action::Help), "unbound");
        assert!(kb.chords(Action::Help).is_empty());
        assert_eq!(
            kb.compact(Action::Regenerate),
            "Ctrl+R",
            "omitted keeps default"
        );
    }

    #[test]
    fn defaults_have_no_keybind_conflicts() {
        assert_eq!(Keybinds::default().conflict(), None);
    }

    #[test]
    fn conflicting_overrides_are_rejected_with_both_actions() {
        #[derive(Deserialize)]
        struct Wrapper {
            keybinds: Option<BTreeMap<String, KeybindSpec>>,
        }
        let resolve = |yaml: &str| {
            let w: Wrapper = serde_yaml::from_str(yaml).unwrap();
            Keybinds::from_config(w.keybinds.as_ref())
        };
        // Direct clashes, and clashes with an unchanged default.
        let e = resolve("keybinds:\n  stop: ctrl+c\n").unwrap_err();
        assert!(e.starts_with(CONFLICT_PREFIX), "{e}");
        assert!(e.contains("Ctrl+C"), "{e}");
        assert!(e.contains("quit_or_clear") && e.contains("stop"), "{e}");
        assert!(
            e.contains("clear a non-empty box; quit when it is empty"),
            "{e}"
        );
        assert!(
            e.contains("stop generating / cancel an edit / close a menu"),
            "{e}"
        );
        assert!(e.contains("one would make the other unreachable"), "{e}");
        assert!(e.contains("set one action to `none`"), "{e}");
        let e = resolve("keybinds:\n  regenerate: ctrl+k\n").unwrap_err();
        assert!(e.contains("continue") && e.contains("regenerate"), "{e}");
        let e = resolve("keybinds:\n  send: left\n").unwrap_err();
        assert!(e.contains("send") && e.contains("swipe_prev"), "{e}");
        // Context-exclusive actions may still share a key (defaults do:
        // swipe/cursor, history/menu/cursor, INSERT editing/NORMAL half-page).
        assert!(resolve(
            "keybinds:\n  swipe_prev: f2\n  cursor_left: f2\n  history_prev: f3\n  menu_prev: f3\n  cursor_up: f3\n  clear_line: f4\n  half_page_up: f4\n  delete_or_quit: f5\n  half_page_down: f5\n"
        )
        .is_ok());
        // Two actions active in the same context still conflict.
        let e = resolve("keybinds:\n  clear_line: ctrl+d\n").unwrap_err();
        assert!(
            e.contains("clear_line") && e.contains("delete_or_quit"),
            "{e}"
        );
        // Once the default conflict is removed, the same key is free.
        assert!(resolve("keybinds:\n  quit_or_clear: none\n  stop: ctrl+c\n").is_ok());
        // Repeats inside one action are deduplicated, not conflicts.
        let kb = resolve("keybinds:\n  send: [f2, F2]\n").unwrap();
        assert_eq!(kb.chords(Action::Send).len(), 1);
    }

    #[test]
    fn config_accepts_hyphenated_action_names_and_empty_lists() {
        #[derive(Deserialize)]
        struct Wrapper {
            keybinds: Option<BTreeMap<String, KeybindSpec>>,
        }
        let wrapper: Wrapper =
            serde_yaml::from_str("keybinds:\n  edit-last: []\n  swipe_prev: none\n").unwrap();
        let kb = Keybinds::from_config(wrapper.keybinds.as_ref()).unwrap();
        assert!(kb.chords(Action::EditLast).is_empty());
        assert!(kb.chords(Action::SwipePrev).is_empty());
    }

    #[test]
    fn config_errors_name_the_action_and_suggestion() {
        #[derive(Deserialize)]
        struct Wrapper {
            keybinds: Option<BTreeMap<String, KeybindSpec>>,
        }
        let bad = |yaml: &str| {
            let w: Wrapper = serde_yaml::from_str(yaml).unwrap();
            Keybinds::from_config(w.keybinds.as_ref()).unwrap_err()
        };
        let e = bad("keybinds:\n  sendd: ctrl+s\n");
        assert!(e.contains("unknown keybind `sendd`"), "{e}");
        assert!(e.contains("did you mean `send`?"), "{e}");
        assert!(e.contains("known actions:"), "{e}");
        let e = bad("keybinds:\n  send: ctrl+wat\n");
        assert!(e.contains("keybinds.send"), "{e}");
        assert!(e.contains("unknown key `wat`"), "{e}");
        let e = bad("keybinds:\n  send: [none, enter]\n");
        assert!(e.contains("use either `none` alone"), "{e}");
    }
}
