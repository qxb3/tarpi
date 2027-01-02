//! The interactive `ask` tool prompt: a question with choices shown in place
//! of the chat input box, with an optional custom-answer entry.
//!
//! The model's `ask` call pauses the tool round until the user answers here.
//! Up / Down (or j / k) move through the choices, Enter picks one, and when
//! `allow_custom` is on the last row opens a text field for a typed answer.
//! Esc / Ctrl+C stops the tool round. A click on a choice answers it; a click
//! on the custom row opens the field.

use crate::input::Input;
use crate::tui::{list_jump, ListJump};
use crate::tools::{AskRequest, ToolCall};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

/// What the ask prompt asks the app to do after a key or click.
pub enum Action {
    None,
    Submit { answer: String, custom: bool },
    Cancel,
}

pub struct PendingAsk {
    /// The model's call, so its id and name go on the eventual tool result.
    pub call: ToolCall,
    pub request: AskRequest,
    /// Calls after this `ask` in the same batch, run once it is answered.
    pub remaining: Vec<ToolCall>,
    /// Plugin worker invocation token for generic interactive tools.
    pub plugin_id: Option<String>,
    pub invocation_token: Option<String>,
    /// Selected item: `0..choices.len()` is a choice; `choices.len()` is the
    /// custom-answer row when `allow_custom` is on.
    pub selected: usize,
    /// A first `g` was typed on the list, waiting for `gg`.
    pending_g: bool,
    /// Text typed for the custom answer.
    pub custom: Input,
    pub custom_active: bool,
    /// Click targets from the last draw `(screen rect, item index)`; the
    /// custom row uses `choices.len()`.
    pub rows: Vec<(Rect, usize)>,
}

impl PendingAsk {
    pub fn new(call: ToolCall, request: AskRequest, remaining: Vec<ToolCall>) -> PendingAsk {
        let mut custom = Input::default();
        custom.configure(false, Vec::new());
        custom.set_autopair(false);
        PendingAsk {
            call,
            request,
            remaining,
            plugin_id: None,
            invocation_token: None,
            selected: 0,
            pending_g: false,
            custom,
            custom_active: false,
            rows: Vec::new(),
        }
    }

    pub fn new_plugin(
        call: ToolCall,
        request: AskRequest,
        plugin_id: String,
        token: String,
        remaining: Vec<ToolCall>,
    ) -> PendingAsk {
        let mut ask = PendingAsk::new(call, request, remaining);
        ask.plugin_id = Some(plugin_id);
        ask.invocation_token = Some(token);
        ask
    }

    pub fn item_count(&self) -> usize {
        self.request.choices.len() + usize::from(self.request.allow_custom)
    }

    fn custom_index(&self) -> Option<usize> {
        self.request
            .allow_custom
            .then_some(self.request.choices.len())
    }

    fn move_selection(&mut self, delta: i32) {
        let n = self.item_count();
        if n == 0 {
            return;
        }
        self.custom_active = false;
        self.selected = (self.selected as i32 + delta).rem_euclid(n as i32) as usize;
    }

    fn activate_custom(&mut self) {
        self.custom_active = true;
        self.custom.cursor = self.custom.len_chars();
    }

    #[cfg(test)]
    pub fn handle_key(&mut self, k: KeyEvent) -> Action {
        self.handle_key_vim(k, false)
    }

    /// [`handle_key`], with vim `G` / `gg` (last / first choice) when
    /// `vim_motions` is on (`editor.vim.enabled`).
    pub fn handle_key_vim(&mut self, k: KeyEvent, vim_motions: bool) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if matches!(k.code, KeyCode::Esc) || (ctrl && matches!(k.code, KeyCode::Char('c'))) {
            return Action::Cancel;
        }
        if self.custom_active {
            match k.code {
                KeyCode::Enter if !ctrl && !alt => {
                    let answer = self.custom.text.trim().to_string();
                    if !answer.is_empty() {
                        return Action::Submit {
                            answer,
                            custom: true,
                        };
                    }
                }
                KeyCode::Backspace => self.custom.backspace(),
                KeyCode::Delete => self.custom.delete(),
                KeyCode::Left => self.custom.left(),
                KeyCode::Right => self.custom.right(),
                KeyCode::Home => self.custom.home(),
                KeyCode::End => self.custom.end(),
                KeyCode::Char('u') if ctrl => self.custom.clear(),
                KeyCode::Char('w') if ctrl => self.custom.delete_word_back(),
                KeyCode::Char('a') if ctrl => self.custom.home(),
                KeyCode::Char('e') if ctrl => self.custom.end(),
                KeyCode::Char(c) if !ctrl && !alt => self.custom.type_char(c),
                _ => {}
            }
            return Action::None;
        }
        let on_custom = self.custom_index() == Some(self.selected);
        match list_jump(&mut self.pending_g, &k, vim_motions) {
            ListJump::Pending => return Action::None,
            ListJump::First => {
                self.custom_active = false;
                self.selected = 0;
                return Action::None;
            }
            ListJump::Last => {
                self.custom_active = false;
                self.selected = self.item_count().saturating_sub(1);
                return Action::None;
            }
            ListJump::None => {}
        }
        match k.code {
            KeyCode::Up => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Down => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::Char('k') if !ctrl && !alt && !on_custom => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Char('j') if !ctrl && !alt && !on_custom => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::Tab => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::BackTab => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Home => {
                self.custom_active = false;
                self.selected = 0;
                Action::None
            }
            KeyCode::End => {
                self.custom_active = false;
                self.selected = self.item_count().saturating_sub(1);
                Action::None
            }
            KeyCode::Enter if !ctrl && !alt => {
                if let Some(choice) = self.request.choices.get(self.selected) {
                    return Action::Submit {
                        answer: choice.clone(),
                        custom: false,
                    };
                }
                if self.custom_index() == Some(self.selected) {
                    self.activate_custom();
                }
                Action::None
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if self.custom_index() == Some(self.selected) {
                    self.activate_custom();
                    self.custom.type_char(c);
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Action {
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let pos = Position::new(m.column, m.row);
            for &(rect, idx) in &self.rows {
                if !rect.contains(pos) {
                    continue;
                }
                self.selected = idx;
                if let Some(choice) = self.request.choices.get(idx) {
                    return Action::Submit {
                        answer: choice.clone(),
                        custom: false,
                    };
                }
                if self.custom_index() == Some(idx) {
                    self.activate_custom();
                }
                return Action::None;
            }
        }
        Action::None
    }

    /// Whether a press lands on the custom-answer text row (visible rows
    /// only). Used for the phone keyboard handoff.
    pub fn tap_custom_text(&self, m: &MouseEvent) -> bool {
        if !matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
            return false;
        }
        let Some(idx) = self.custom_index() else {
            return false;
        };
        let pos = Position::new(m.column, m.row);
        self.rows
            .iter()
            .any(|(rect, item)| *item == idx && rect.contains(pos))
    }

    pub fn paste(&mut self, text: &str) {
        if !self.custom_active {
            return;
        }
        let flat: String = text
            .chars()
            .map(|c| match c {
                '\n' | '\r' | '\t' => ' ',
                c => c,
            })
            .filter(|c| !c.is_control())
            .collect();
        self.custom.paste_text(&flat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{AskRequest, ToolCall};

    fn ask(allow_custom: bool) -> PendingAsk {
        PendingAsk::new(
            ToolCall::new("c1", crate::tools::ASK, "{}"),
            AskRequest {
                title: "Pick".into(),
                question: "Which way?".into(),
                choices: vec!["Left".into(), "Right".into()],
                allow_custom,
            },
            Vec::new(),
        )
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn arrows_and_enter_choose_a_choice() {
        let mut a = ask(false);
        assert!(matches!(a.handle_key(key(KeyCode::Down)), Action::None));
        match a.handle_key(key(KeyCode::Enter)) {
            Action::Submit { answer, custom } => {
                assert_eq!(answer, "Right");
                assert!(!custom);
            }
            _ => panic!("expected a choice"),
        }
        assert!(matches!(a.handle_key(key(KeyCode::Esc)), Action::Cancel));
    }

    #[test]
    fn custom_answer_is_optional_and_submitted_when_typed() {
        let mut a = ask(false);
        assert_eq!(a.item_count(), 2);
        assert!(matches!(
            a.handle_key(key(KeyCode::Char('x'))),
            Action::None
        ));
        let mut a = ask(true);
        assert_eq!(a.item_count(), 3);
        a.handle_key(key(KeyCode::Up));
        assert_eq!(a.selected, 2);
        // Typing on the custom row opens it, even with j / k.
        a.handle_key(key(KeyCode::Char('j')));
        assert!(a.custom_active);
        a.handle_key(key(KeyCode::Char('k')));
        assert_eq!(a.custom.text, "jk");
        for c in "uice".chars() {
            a.handle_key(key(KeyCode::Char(c)));
        }
        match a.handle_key(key(KeyCode::Enter)) {
            Action::Submit { answer, custom } => {
                assert_eq!(answer, "jkuice");
                assert!(custom);
            }
            _ => panic!("expected a custom answer"),
        }
    }

    #[test]
    fn an_empty_custom_answer_does_not_submit() {
        let mut a = ask(true);
        a.handle_key(key(KeyCode::End));
        a.handle_key(key(KeyCode::Enter));
        assert!(a.custom_active);
        assert!(matches!(a.handle_key(key(KeyCode::Enter)), Action::None));
        assert!(matches!(
            a.handle_key(key(KeyCode::Char(' '))),
            Action::None
        ));
        assert!(matches!(a.handle_key(key(KeyCode::Enter)), Action::None));
    }
    #[test]
    fn tap_custom_text_checks_the_visible_custom_row() {
        let mut a = ask(true);
        a.rows = vec![(Rect::new(0, 5, 30, 1), 0), (Rect::new(0, 6, 30, 1), 2)];
        let down = |x, y| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(a.tap_custom_text(&down(2, 6)));
        assert!(!a.tap_custom_text(&down(2, 5)));
        assert!(!a.tap_custom_text(&MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 2,
            row: 6,
            modifiers: KeyModifiers::NONE,
        }));
    }
    #[test]
    fn vim_motions_jump_choices_and_wait_for_gg() {
        let mut a = ask(false);
        a.handle_key_vim(key(KeyCode::Char('G')), true);
        assert_eq!(a.selected, 1);
        a.handle_key_vim(key(KeyCode::Char('g')), true);
        assert_eq!(a.selected, 1);
        a.handle_key_vim(key(KeyCode::Char('g')), true);
        assert_eq!(a.selected, 0);
        a.handle_key_vim(key(KeyCode::Char('G')), false);
        assert_eq!(a.selected, 0);
    }

}
