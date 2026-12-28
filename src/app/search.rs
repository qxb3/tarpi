//! The `/search` window: finding text in the current chat and jumping to a
//! matching message.

use super::App;
use super::KeyCode;
use super::KeyEvent;
use super::KeyModifiers;
use crate::keybinds::Action;
use crate::search::ChatSearch;

impl App {
    /// Open the search window with `query` already typed (it may be empty),
    /// showing the matches in this chat.
    pub(super) fn open_search(&mut self, query: String) {
        let mut search = ChatSearch::new(query);
        search.refresh(
            &self.chat_session.chat,
            self.runtime.config.user_name(),
            &self.chat_session.character.name,
        );
        self.ui.windows.set_search(Some(search));
    }

    /// Close the search window and bring `message` into view in the chat.
    pub(super) fn search_jump_to(&mut self, message: usize) {
        self.ui.windows.set_search(None);
        self.ui.reveal = Some(message);
    }

    /// Keys in the search window: typing edits the query live, the configured
    /// list keys choose a result, Send jumps to it and closes, Stop closes.
    pub(super) fn search_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let Some(mut search) = self.ui.windows.take_search() else {
            return;
        };
        let mut close = false;
        let mut jump = None;
        let mut edited = false;
        let page = search.page.max(1) as isize;
        if self.is_key(Action::Stop, &k) || self.is_key(Action::QuitOrClear, &k) {
            close = true;
        } else if self.is_key(Action::Send, &k) {
            if let Some(hit) = search.hits.get(search.sel) {
                jump = Some(hit.message);
                close = true;
            }
        } else if self.is_key(Action::CursorUp, &k) || self.is_key(Action::MenuPrev, &k) {
            search.move_by(-1);
        } else if self.is_key(Action::CursorDown, &k) || self.is_key(Action::MenuNext, &k) {
            search.move_by(1);
        } else if self.is_key(Action::PageUp, &k) {
            search.move_by(-page);
        } else if self.is_key(Action::PageDown, &k) {
            search.move_by(page);
        } else if self.is_key(Action::LineStart, &k) {
            search.home();
        } else if self.is_key(Action::LineEnd, &k) {
            search.end();
        } else if self.is_key(Action::Backspace, &k) {
            if search.query.pop().is_some() {
                edited = true;
            }
        } else if self.is_key(Action::ClearLine, &k) {
            if !search.query.is_empty() {
                search.query.clear();
                edited = true;
            }
        } else if self.is_key(Action::DeleteWord, &k) {
            // Delete back to the previous word like the input box does:
            // trailing whitespace, then the word before it. Work in chars so
            // non-ASCII whitespace cuts on a character boundary.
            let chars: Vec<char> = search.query.chars().collect();
            let mut i = chars.len();
            while i > 0 && chars[i - 1].is_whitespace() {
                i -= 1;
            }
            while i > 0 && !chars[i - 1].is_whitespace() {
                i -= 1;
            }
            if i < chars.len() {
                let cut = search
                    .query
                    .char_indices()
                    .nth(i)
                    .map(|(b, _)| b)
                    .unwrap_or(search.query.len());
                search.query.truncate(cut);
                edited = true;
            }
        } else if let KeyCode::Char(c) = k.code {
            if !ctrl && !alt {
                search.query.push(c);
                edited = true;
            }
        }
        if edited {
            search.refresh(
                &self.chat_session.chat,
                self.runtime.config.user_name(),
                &self.chat_session.character.name,
            );
        }
        if let Some(message) = jump {
            self.search_jump_to(message);
            return;
        }
        if !close {
            self.ui.windows.set_search(Some(search));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::{self, ChatState};
    use serde_json::json;

    fn app_with_messages() -> App {
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        state.push_message(chat::greeting_message(
            "Tarpi",
            &["*waves.* The rain is loud tonight.".to_string()],
        ));
        state.push_message(chat::user_message("User", "I like the rain"));
        for i in 0..20 {
            state.push_message(chat::assistant_message(
                "Tarpi",
                &format!("filler reply number {i}"),
                "m",
                "t",
                "t",
            ));
        }
        state.push_message(chat::user_message("User", "One more rainy memory"));
        let character = Character {
            name: "Tarpi".to_string(),
            avatar: "Tarpi.png".to_string(),
            ..Character::default()
        };
        App::for_test(json!({}), character, state)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn typing_filters_and_enter_jumps_to_the_message() {
        let mut app = app_with_messages();
        app.open_search(String::new());
        assert_eq!(app.ui.windows.search().unwrap().hits.len(), 0);
        for c in "rain".chars() {
            app.search_key(key(KeyCode::Char(c)));
        }
        let s = app.ui.windows.search().unwrap();
        assert_eq!(s.hits.len(), 3);
        assert_eq!(s.hits[0].message, 0);
        app.search_key(key(KeyCode::Down));
        app.search_key(key(KeyCode::Down));
        assert_eq!(app.ui.windows.search().unwrap().sel, 2);
        app.search_key(key(KeyCode::Enter));
        assert!(app.ui.windows.search().is_none());
        assert_eq!(app.ui.reveal, Some(22));
    }

    #[test]
    fn esc_closes_and_editing_recomputes_hits() {
        let mut app = app_with_messages();
        app.open_search("rains".to_string());
        app.search_key(key(KeyCode::Backspace));
        let s = app.ui.windows.search().unwrap();
        assert_eq!(s.query, "rain");
        assert_eq!(s.hits.len(), 3);
        app.search_key(key(KeyCode::Esc));
        assert!(app.ui.windows.search().is_none());
    }

    #[test]
    fn ctrl_u_clears_and_home_end_move_the_selection() {
        let mut app = app_with_messages();
        app.open_search("filler".to_string());
        assert_eq!(app.ui.windows.search().unwrap().hits.len(), 20);
        app.search_key(key(KeyCode::End));
        assert_eq!(app.ui.windows.search().unwrap().sel, 19);
        app.search_key(key(KeyCode::Home));
        assert_eq!(app.ui.windows.search().unwrap().sel, 0);
        app.search_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        let s = app.ui.windows.search().unwrap();
        assert!(s.query.is_empty());
        assert!(s.hits.is_empty());
    }

    #[test]
    fn delete_word_handles_unicode_whitespace_and_trailing_spaces() {
        let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        // Multi-byte whitespace must not be split at a byte offset.
        for sep in ['\u{00a0}', '\u{3000}'] {
            let mut app = app_with_messages();
            app.open_search(format!("rain{sep}memory"));
            app.search_key(ctrl_w);
            let s = app.ui.windows.search().unwrap();
            assert_eq!(s.query, format!("rain{sep}"));
        }
        // Trailing spaces and the word before them go, like the input box.
        let mut app = app_with_messages();
        app.open_search("rain   ".to_string());
        app.search_key(ctrl_w);
        assert_eq!(app.ui.windows.search().unwrap().query, "");
        let mut app = app_with_messages();
        app.open_search("rain".to_string());
        app.search_key(ctrl_w);
        assert_eq!(app.ui.windows.search().unwrap().query, "");
    }
}
