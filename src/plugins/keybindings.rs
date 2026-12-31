//! Plugin keybinding action overrides. Built-in actions win over plugin
//! defaults on conflict; explicit user overrides are stored under the local
//! plugin data directory and applied before dispatch.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tarpi_plugin_protocol::PluginError;

pub fn overrides_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("data").join("_host").join("action_overrides.json")
}

pub fn load(plugins_dir: &Path) -> HashMap<String, Vec<String>> {
    let Ok(text) = std::fs::read_to_string(overrides_path(plugins_dir)) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save(
    plugins_dir: &Path,
    overrides: &HashMap<String, Vec<String>>,
) -> Result<(), PluginError> {
    let value: serde_json::Value = serde_json::to_value(overrides).map_err(|e| {
        PluginError::new("plugin_error", format!("serialize key overrides: {e}"))
    })?;
    let mut text = serde_json::to_string_pretty(&value).map_err(|e| {
        PluginError::new("plugin_error", format!("serialize key overrides: {e}"))
    })?;
    text.push('\n');
    tarpi_plugin_host::atomic_write(&overrides_path(plugins_dir), text.as_bytes()).map_err(|e| {
        PluginError::new("plugin_error", format!("write key overrides: {e}"))
    })
}

pub fn set_override(plugins_dir: &Path, action_id: &str, keys: &[String]) -> Result<(), PluginError> {
    for k in keys {
        crate::keybinds::KeyChord::parse(k)
            .map_err(|e| PluginError::new("invalid_request", format!("invalid key `{k}`: {e}")))?;
    }
    let mut map = load(plugins_dir);
    if keys.is_empty() {
        map.insert(action_id.to_string(), Vec::new());
    } else {
        map.insert(action_id.to_string(), keys.to_vec());
    }
    save(plugins_dir, &map)
}

pub fn reset_override(plugins_dir: &Path, action_id: &str) -> Result<(), PluginError> {
    let mut map = load(plugins_dir);
    map.remove(action_id);
    save(plugins_dir, &map)
}

/// Format a crossterm key event as a chord string (`ctrl+p`, `alt+left`,
/// `space`, `plus`, `a`, ...).
pub fn key_event_to_chord(k: &KeyEvent) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("ctrl".into());
    }
    if k.modifiers.contains(KeyModifiers::ALT) {
        parts.push("alt".into());
    }
    if k.modifiers.contains(KeyModifiers::SHIFT) {
        // Shift is implied by shifted characters; keep it for special keys.
        if !matches!(k.code, KeyCode::Char(_)) || k.code == KeyCode::BackTab {
            parts.push("shift".into());
        }
    }
    let key = match k.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char('+') => "plus".to_string(),
        KeyCode::Char(c) => c.to_ascii_lowercase().to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "backtab".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pgup".into(),
        KeyCode::PageDown => "pgdn".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Insert => "insert".into(),
        KeyCode::F(n) => format!("f{n}"),
        _ => return None,
    };
    parts.push(key);
    let chord = parts.join("+");
    crate::keybinds::KeyChord::parse(&chord).ok().map(|_| chord)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_roundtrip_and_validation() {
        let dir = std::env::temp_dir().join(format!("tarpi-keybind-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        set_override(&dir, "org.example.x:ping", &["ctrl+p".into()]).unwrap();
        assert_eq!(
            load(&dir).get("org.example.x:ping"),
            Some(&vec!["ctrl+p".to_string()])
        );
        assert!(set_override(&dir, "org.example.x:ping", &["bogus+".into()]).is_err());
        reset_override(&dir, "org.example.x:ping").unwrap();
        assert!(load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_event_chords() {
        let k = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert_eq!(key_event_to_chord(&k).as_deref(), Some("ctrl+p"));
        let k = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(key_event_to_chord(&k).as_deref(), Some("space"));
    }
}
