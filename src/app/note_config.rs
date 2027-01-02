//! The `/note` (Author's Note) and `/config` forms.

use super::config;
use super::note;
use super::App;
use super::Comp;
use super::Note;

impl App {
    /// Ctrl+S in the vector memory form: write the settings to
    /// `vector-memory.yaml`. The next reply's prompt uses them.
    pub(super) async fn save_vector_form(&mut self, close: bool) {
        let v = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                config::VectorMemoryConfig {
                    enabled: m.value("enabled") == "on",
                    results: note::parse_number(
                        &m.value("results"),
                        crate::cardedit::VECTOR_MAX_RESULTS,
                    )
                    .unwrap_or(3),
                    recent: note::parse_number(
                        &m.value("recent"),
                        crate::cardedit::VECTOR_MAX_RECENT,
                    )
                    .unwrap_or(12),
                    min_score: note::parse_number(&m.value("min_score"), 100).unwrap_or(15),
                    depth: note::parse_number(&m.value("depth"), note::MAX_DEPTH).unwrap_or(4),
                    role: m.value("role"),
                    template: m.value("template"),
                }
            }
            None => return,
        };
        if let Err(e) = config::save_vector_memory_in(&self.runtime.services.root(), &v) {
            self.card_note(format!("not saved: {:#}", e), true);
            return;
        }
        // The prompt (and its token count) now holds the memories, or not.
        self.runtime.config.bump_version();
        let msg = if v.enabled {
            "vector memory saved (on)"
        } else {
            "vector memory saved (off)"
        };
        if close {
            self.ui.windows.set_card_modal(None);
            self.ui.windows.set_vector_edit(false);
        } else {
            if let Some(m) = self.ui.windows.card_modal_mut() {
                for k in [
                    "enabled",
                    "results",
                    "recent",
                    "min_score",
                    "depth",
                    "role",
                    "template",
                ] {
                    m.mark_saved(k);
                }
            }
            self.card_note(msg, false);
        }
        self.set_status(msg, false);
    }

    /// Ctrl+S in the `/config` window: check the YAML, write it to
    /// `config.yaml` and use it right away. On a mistake nothing is written
    /// and the window stays open, saying what is wrong.
    pub(super) async fn save_config_form(&mut self, close: bool) {
        let text = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                m.fields.first().map(|f| f.text.clone()).unwrap_or_default()
            }
            None => return,
        };
        let cfg = match config::parse_text(&text) {
            Ok(c) => c,
            Err(e) => {
                self.card_note(format!("not saved: {:#}", e), true);
                return;
            }
        };
        if let Err(e) = config::write_text_async(&self.runtime.services, &text).await {
            self.card_note(format!("{:#}", e), true);
            return;
        }
        self.apply_config(&cfg);
        if close {
            self.ui.windows.set_card_modal(None);
            self.ui.windows.set_config_edit(false);
        } else if let Some(m) = self.ui.windows.card_modal_mut() {
            m.mark_saved("config");
            // The window itself follows the new vim settings at once.
            m.input.configure(cfg.vim().enabled, cfg.vim().keys());
            if let Some(l) = cfg.vim().leader_char() {
                m.input.set_leader(l);
            }
            m.note = "config.yaml saved and applied".to_string();
            m.note_err = false;
        }
        self.set_status("config.yaml saved and applied", false);
    }

    /// Use these settings in the running screen (start-up and `/config` both
    /// come here). `sync.server.serve_url` / `serve_trust_all` are only read
    /// when `tarpi serve` / `tarpi connect` start, so they need a restart.
    pub fn apply_config(&mut self, cfg: &config::FileConfig) {
        self.runtime.revisions.bump_settings();
        self.chat_session.vim = cfg.vim().enabled;
        self.chat_session.keybinds = cfg.keybinds();
        self.chat_session
            .input
            .configure(cfg.vim().enabled, cfg.vim().keys());
        // Carried on the input so the text windows (which copy this box's
        // config) pick them up. Of these the chat box itself uses only
        // `scroll_off` (its input follow and reveals): it always wraps —
        // so it never scrolls sideways — and never draws a gutter.
        self.chat_session.input.set_wrap(cfg.editor().wrap);
        self.chat_session
            .input
            .set_relative_line_numbers(cfg.editor().relative_line_numbers);
        self.chat_session
            .input
            .set_scroll_off(cfg.editor().scroll_off);
        self.chat_session
            .input
            .set_side_scroll_off(cfg.editor().side_scroll_off);
        self.chat_session.input.set_autopair(cfg.editor().autopair);
        self.ui.command_menu = cfg.command_menu.unwrap_or(true);
        self.chat_session.comp = Comp::default();
        // The word list is only loaded when spell checking is switched on.
        self.ui.spell.set_enabled(cfg.editor().spellcheck);
        if let Some(l) = cfg.vim().leader_char() {
            self.chat_session.input.set_leader(l);
        }
        self.chat_session.tap_move_cursor = cfg.mouse().tap_to_move_cursor;
        self.chat_session.tap_open_keyboard = cfg.mouse().open_keyboard_on_tap;
        self.chat_session.tools = cfg.tools();
        self.chat_session.tool_rounds = 0;
        self.chat_session
            .input
            .set_tap_move_cursor(self.chat_session.tap_move_cursor);
        let sep = cfg.msg_separator();
        self.chat_session.msg_sep = if sep.enabled { sep.glyph() } else { None };
        self.runtime.chars_per_token = cfg.chars_per_token.unwrap_or(3.2);
        self.runtime.chat_img_res = cfg.chat_img_res();
        // The token estimate (and so the status row) depends on it.
        self.runtime.config.bump_version();
    }

    /// Ctrl+S in the Author's Note form: keep the note in the chat file and
    /// use it from the next reply on.
    pub(super) async fn save_note_form(&mut self, close: bool) {
        let (text, position, depth, role, interval) = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                (
                    m.value("note"),
                    m.value("position"),
                    m.value("depth"),
                    m.value("role"),
                    m.value("interval"),
                )
            }
            None => return,
        };
        // The rows only hold values they can step to, so these always parse;
        // the defaults are for a field that somehow does not.
        let d = Note::default();
        let position = note::parse_position(&position).unwrap_or(d.position);
        let depth = note::parse_number(&depth, note::MAX_DEPTH).unwrap_or(d.depth);
        let role = note::parse_role(&role).unwrap_or(d.role);
        let interval = note::parse_number(&interval, note::MAX_INTERVAL).unwrap_or(d.interval);
        let n = Note {
            text,
            position,
            depth,
            role,
            interval,
        };
        n.store(&mut self.chat_session.chat);
        self.save().await;
        // The prompt (and its token count) is built from the note too.
        self.runtime.config.bump_version();
        let msg = if n.text.trim().is_empty() {
            "author's note saved (no text: nothing is sent)"
        } else if n.interval == 0 {
            "author's note saved (interval: never)"
        } else {
            "author's note saved"
        };
        if close {
            self.ui.windows.set_card_modal(None);
            self.ui.windows.set_note_edit(false);
        } else {
            if let Some(m) = self.ui.windows.card_modal_mut() {
                for k in ["note", "position", "depth", "role", "interval"] {
                    m.mark_saved(k);
                }
            }
            self.card_note(msg, false);
        }
        self.set_status(msg, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cardedit::CardModal;
    use crate::input::Input;
    use serde_json::json;

    #[tokio::test]
    async fn vector_memory_saves_under_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-vector-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = App::for_test(
            json!({}),
            crate::character::Character::default(),
            crate::chat::ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        let want = config::VectorMemoryConfig {
            enabled: true,
            results: 5,
            recent: 7,
            min_score: 25,
            depth: 2,
            role: "user".into(),
            template: "Memory: {{result}}".into(),
        };
        let modal = CardModal::vector(&want, &Input::default());
        app.ui.windows.set_card_modal(Some(modal));
        app.ui.windows.set_vector_edit(true);
        app.save_vector_form(true).await;
        let saved = crate::config::load_vector_memory_in(&root);
        assert!(saved.enabled);
        assert_eq!(saved.results, 5);
        assert_eq!(saved.recent, 7);
        assert_eq!(saved.min_score, 25);
        assert_eq!(saved.depth, 2);
        assert_eq!(saved.role, "user");
        assert_eq!(saved.template, "Memory: {{result}}");
        let status = app.ui.status.as_ref().unwrap();
        assert!(
            !status.1 && status.0.contains("vector memory saved"),
            "{status:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
