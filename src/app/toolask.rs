//! Input routing for the inline `ask` tool prompt while it replaces the
//! input box.

use super::{App, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use crate::toolask::Action;

impl App {
    pub(super) async fn on_ask_key(&mut self, k: KeyEvent) {
        let vim = self.chat_session.input.vim_enabled();
        let action = match self.chat_session.pending_ask.as_mut() {
            Some(ask) => ask.handle_key_vim(k, vim),
            None => Action::None,
        };
        self.ask_action(action).await;
    }

    pub(super) fn on_ask_paste(&mut self, text: &str) {
        if let Some(ask) = self.chat_session.pending_ask.as_mut() {
            ask.paste(text);
        }
    }

    pub(super) async fn on_ask_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.chat_session.scroll = self.chat_session.scroll.saturating_add(3);
            }
            MouseEventKind::ScrollDown => {
                self.chat_session.scroll = self.chat_session.scroll.saturating_sub(3);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let tap_text = self
                    .chat_session
                    .pending_ask
                    .as_ref()
                    .is_some_and(|ask| ask.tap_custom_text(&m));
                let action = match self.chat_session.pending_ask.as_mut() {
                    Some(ask) => ask.on_mouse(m),
                    None => Action::None,
                };
                self.ask_action(action).await;
                if tap_text {
                    self.open_keyboard_on_tap();
                }
            }
            _ => {}
        }
    }

    async fn ask_action(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Cancel => self.cancel_ask(),
            Action::Submit { answer, custom } => self.answer_ask(answer, custom).await,
        }
    }
}
