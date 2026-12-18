//! The question that `/del-greeting` asks before it deletes the greeting that
//! is showing: *Yes* deletes it (from the chat and from the card), *No* keeps
//! it. State lives in `App::greet_ask`, drawing in `ui::draw_greet_ask`.
//!
//! Same keys as the lorebook question: Enter / `y` answer yes, Esc / `n` / `q`
//! answer no, the arrows (or Tab, `h` / `l`) move between the buttons.

use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::Rect;

pub use crate::tui::AskAction as Action;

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
        crate::tui::yes_no_key(&k, &mut self.yes, &mut self.note)
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Action {
        crate::tui::yes_no_mouse(m, self.yes_area, self.no_area)
    }
}
