//! The question that `/del-greeting` asks before it deletes the greeting that
//! is showing: *Yes* deletes it (from the chat and from the card), *No* keeps
//! it. State lives in `App::greet_ask`, drawing in `ui::draw_greet_ask`.
//!
//! Same keys as the lorebook question: Enter / `y` answer yes, Esc / `n` / `q`
//! answer no, the arrows (or Tab, `h` / `l`) move between the buttons.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    None,
    Yes,
    No,
}

pub struct GreetAsk {
    /// What to call the greeting in the window, e.g. "the first message".
    pub what: String,
    /// The button that is lit: `true` is *Yes*.
    pub yes: bool,
    /// Why the last *Yes* failed, for the bottom edge (the window stays open).
    pub note: Option<String>,
    /// The window and its two buttons at the last draw, for the mouse.
    pub window: Rect,
    pub yes_area: Rect,
    pub no_area: Rect,
}

impl GreetAsk {
    pub fn new(what: String) -> GreetAsk {
        GreetAsk {
            what,
            yes: false,
            note: None,
            window: Rect::default(),
            yes_area: Rect::default(),
            no_area: Rect::default(),
        }
    }

    pub fn handle_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => Action::No,
            KeyCode::Char('c') if ctrl => Action::No,
            KeyCode::Char('y') | KeyCode::Char('Y') if !ctrl && !alt => Action::Yes,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') if !ctrl && !alt => {
                Action::No
            }
            KeyCode::Enter => {
                if self.yes {
                    Action::Yes
                } else {
                    Action::No
                }
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('h')
            | KeyCode::Char('l') => {
                self.yes = !self.yes;
                self.note = None;
                Action::None
            }
            _ => Action::None,
        }
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Action {
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let pos = Position::new(m.column, m.row);
            if self.yes_area.contains(pos) {
                return Action::Yes;
            }
            if self.no_area.contains(pos) {
                return Action::No;
            }
        }
        Action::None
    }
}
