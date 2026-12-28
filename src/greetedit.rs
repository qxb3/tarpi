//! The full-screen editor `/new-greeting` opens: write a new alternate
//! greeting there and save it to the card, or cancel. State lives in
//! `App::greet_edit`, drawing in `ui::draw_greet_edit` (full-screen like
//! `/config`, with *Cancel* and *Save card* buttons at the footer's right).
//!
//! Enter saves (or cancels, when *Cancel* is the lit button; Tab moves the
//! light), Shift+Enter is a new line, Esc cancels. Ctrl+S also saves, like
//! everywhere else a text window accepts.

use crate::fmttui::{multi_edit_key, EditEnd, MultiEdit};
use crate::input::Input;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

/// Width of the line-number gutter for a multi-line text of `width`
/// columns: room for the largest line number plus a space, or 0 when the
/// window is too narrow for numbers (the same ruling `/config` uses).
pub(crate) fn line_gutter(text: &str, width: usize) -> usize {
    let n = text.split('\n').count().max(1);
    let g = n.to_string().len().max(2) + 1;
    if width >= g + 12 {
        g
    } else {
        0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    None,
    Save,
    Cancel,
}

pub struct GreetEdit {
    /// The greeting being written, in the chat box's editor (vim modes and
    /// all, when they are on).
    pub edit: MultiEdit,
    /// The button that is lit: `true` is *Save card* (the default, so Enter
    /// saves), `false` is *Cancel*.
    pub save_lit: bool,
    /// First visible text row (`draw_greet_edit` keeps the cursor in view
    /// while `follow`; the wheel turns it off to scroll away).
    pub scroll: usize,
    /// First visible column when wrapping is off, and the layout width at
    /// the last draw (the full logical width then, the visible width when
    /// wrapping): `draw_greet_edit` keeps both in view of the cursor.
    pub hscroll: usize,
    pub text_w: usize,
    pub follow: bool,
    /// The text window and its two buttons at the last draw, for the mouse.
    pub window: Rect,
    pub save_area: Rect,
    pub cancel_area: Rect,
}

impl GreetEdit {
    pub fn new(cfg: &Input) -> GreetEdit {
        let mut edit = MultiEdit::open(cfg, String::new(), false);
        edit.hint = Some(
            "Enter save \u{b7} Shift+Enter new line \u{b7} Esc cancel \u{b7} Tab choose button",
        );
        GreetEdit {
            edit,
            save_lit: true,
            scroll: 0,
            hscroll: 0,
            text_w: 0,
            follow: true,
            window: Rect::default(),
            save_area: Rect::default(),
            cancel_area: Rect::default(),
        }
    }

    /// The greeting as typed.
    pub fn text(&self) -> &str {
        &self.edit.input.text
    }

    /// Whether a click at `(x, y)` lands inside the editable text area (used
    /// for the phone keyboard handoff; command mode leaves the text alone).
    pub fn click_opens_keyboard(&self, x: u16, y: u16) -> bool {
        self.edit.input.mode != crate::input::Mode::Command
            && self.text_area().contains(Position::new(x, y))
    }

    pub fn handle_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        self.follow = true;
        // The motions in `multi_edit_key` layout with the width from the
        // last draw (the full logical width when wrapping is off).
        if self.text_w > 0 {
            self.edit.w = self.text_w;
        }
        // A `:` command line owns Enter and Esc; otherwise Enter would save
        // and Esc would cancel the whole greeting before the command ran.
        if self.edit.input.mode == crate::input::Mode::Command {
            return match multi_edit_key(&mut self.edit, k) {
                EditEnd::Keep => Action::None,
                EditEnd::Accept(_) => Action::Save,
                EditEnd::Cancel => Action::Cancel,
            };
        }
        match k.code {
            KeyCode::Esc => Action::Cancel,
            KeyCode::Char('c') if ctrl => Action::Cancel,
            // Enter acts on the lit button (Save card by default). Shift+Enter
            // falls through to the editor, where it is a new line.
            KeyCode::Enter if !shift => {
                if self.save_lit {
                    Action::Save
                } else {
                    Action::Cancel
                }
            }
            KeyCode::Tab | KeyCode::BackTab if !ctrl && !alt => {
                self.save_lit = !self.save_lit;
                self.edit.note = None;
                Action::None
            }
            _ => match multi_edit_key(&mut self.edit, k) {
                EditEnd::Keep => Action::None,
                // Ctrl+S / `:w` in the editor also save.
                EditEnd::Accept(_) => Action::Save,
                EditEnd::Cancel => Action::Cancel,
            },
        }
    }

    pub fn on_mouse(&mut self, m: MouseEvent) -> Action {
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll = self.scroll.saturating_add(3);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.save_area.contains(pos) {
                    return Action::Save;
                }
                if self.cancel_area.contains(pos) {
                    return Action::Cancel;
                }
                let text_area = self.text_area();
                if text_area.contains(pos) && self.edit.input.mode != crate::input::Mode::Command {
                    let idx = self.index_at(pos.x, pos.y, text_area);
                    self.edit.input.mouse_press(idx, pos.x, pos.y);
                    if self.edit.input.tap_move_cursor() {
                        self.edit.input.cursor = idx;
                        self.edit.input.cancel_pending();
                        self.edit.input.clamp_normal();
                    }
                    self.follow = true;
                } else {
                    // Pressing outside the text ends a released selection.
                    self.edit.input.clear_mouse_selection();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let text_area = self.text_area();
                if text_area.width > 0 && text_area.height > 0 {
                    let cx = m
                        .column
                        .clamp(text_area.x, text_area.x + text_area.width - 1);
                    let cy = m.row.clamp(text_area.y, text_area.y + text_area.height - 1);
                    let idx = self.index_at(cx, cy, text_area);
                    if self.edit.input.mouse_drag(idx, m.column, m.row) {
                        self.follow = true;
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // Releasing a drag selection copies it; the app drains
                // `edit.clipboard`/`input` clipboard after `on_mouse`.
                if self.edit.input.mouse_release().is_some() {
                    self.edit.clipboard = self.edit.input.take_clipboard();
                }
            }
            _ => {}
        }
        Action::None
    }

    fn text_area(&self) -> Rect {
        // The full-screen layout (`draw_greet_edit`): header and a blank
        // row above the text, a blank row and the footer below it; the
        // line-number gutter (see `line_gutter`) to the text's left.
        let inner = Rect::new(
            self.window.x.saturating_add(1),
            self.window.y.saturating_add(2),
            self.window.width.saturating_sub(2),
            self.window.height.saturating_sub(4),
        );
        let g = line_gutter(&self.edit.input.text, inner.width as usize) as u16;
        Rect::new(
            inner.x + g,
            inner.y,
            inner.width.saturating_sub(g),
            inner.height,
        )
    }

    fn index_at(&self, x: u16, y: u16, text_area: Rect) -> usize {
        let row = self.scroll + (y - text_area.y) as usize;
        // With wrapping off the visible columns start at `hscroll` and
        // `text_w` is the full logical width (`row` is a logical line).
        let col = (x - text_area.x) as usize + self.hscroll;
        let width = if self.text_w > 0 {
            self.text_w
        } else {
            text_area.width.max(1) as usize
        };
        crate::ui::index_at(&self.edit.input.text, width.max(1), row, col)
            .min(self.edit.input.len_chars())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;

    fn edit() -> GreetEdit {
        // Vim modes off, so typing goes straight into the text.
        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        GreetEdit::new(&cfg)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn enter_saves_until_cancel_is_lit() {
        let mut e = edit();
        assert_eq!(e.handle_key(key(KeyCode::Enter)), Action::Save);
        assert_eq!(e.handle_key(key(KeyCode::Tab)), Action::None);
        assert_eq!(e.handle_key(key(KeyCode::Enter)), Action::Cancel);
        assert_eq!(e.handle_key(key(KeyCode::BackTab)), Action::None);
        assert_eq!(e.handle_key(key(KeyCode::Enter)), Action::Save);
    }

    #[test]
    fn esc_cancels_and_typing_reaches_the_text() {
        let mut e = edit();
        assert_eq!(e.handle_key(key(KeyCode::Esc)), Action::Cancel);
        for c in "hi".chars() {
            assert_eq!(e.handle_key(key(KeyCode::Char(c))), Action::None);
        }
        assert_eq!(e.text(), "hi");
        // Shift+Enter is a new line, not a save.
        assert_eq!(
            e.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            Action::None
        );
        assert_eq!(e.text(), "hi\n");
    }

    #[test]
    fn ctrl_s_also_saves() {
        let mut e = edit();
        assert_eq!(
            e.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            Action::Save
        );
    }

    #[test]
    fn command_mode_gets_enter_and_esc_before_the_buttons() {
        let mut cfg = Input::default();
        cfg.configure(true, vec!['q', 'q']);
        let mut e = GreetEdit::new(&cfg);
        e.edit.input.text = "hi".into();
        e.edit.input.cursor = 0;
        e.edit.input.enter_normal();
        assert_eq!(e.handle_key(key(KeyCode::Char(':'))), Action::None);
        assert_eq!(e.edit.input.mode, crate::input::Mode::Command);
        assert_eq!(e.handle_key(key(KeyCode::Esc)), Action::None);
        assert_eq!(e.edit.input.mode, crate::input::Mode::Normal);

        assert_eq!(e.handle_key(key(KeyCode::Char(':'))), Action::None);
        for c in "s/hi/bye/".chars() {
            assert_eq!(e.handle_key(key(KeyCode::Char(c))), Action::None);
        }
        assert_eq!(e.handle_key(key(KeyCode::Enter)), Action::None);
        assert_eq!(e.text(), "bye");
        assert_eq!(e.edit.input.mode, crate::input::Mode::Normal);
    }

    #[test]
    fn the_text_area_reserves_the_line_number_gutter() {
        let mut e = edit();
        e.window = Rect::new(10, 5, 60, 12);
        e.edit.input.text = "one\ntwo\nthree".to_string();
        let area = e.text_area();
        // Inner starts at window.x+1; the gutter (3: " 1 ") comes first.
        assert_eq!(line_gutter(&e.edit.input.text, 58), 3);
        assert_eq!(area.x, 10 + 1 + 3);
        assert_eq!(area.width, 58 - 3);
        // Clicking just right of the gutter lands on the first character.
        assert_eq!(e.index_at(area.x, area.y, area), 0);
        assert_eq!(e.index_at(area.x, area.y + 1, area), 4);
        // Too narrow for numbers: no gutter at all.
        assert_eq!(line_gutter("one\ntwo", 10), 0);
    }

    #[test]
    fn a_click_answers_only_on_a_button() {
        let mut e = edit();
        e.window = Rect::new(0, 0, 40, 8);
        e.cancel_area = Rect::new(2, 9, 9, 1);
        e.save_area = Rect::new(30, 9, 11, 1);
        let click = |x, y| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(e.on_mouse(click(3, 9)), Action::Cancel);
        assert_eq!(e.on_mouse(click(31, 9)), Action::Save);
        assert_eq!(e.on_mouse(click(20, 4)), Action::None);
    }
    #[test]
    fn click_opens_keyboard_only_inside_the_text_area() {
        let mut e = edit();
        e.window = Rect::new(10, 5, 60, 12);
        e.edit.input.text = "one\ntwo".to_string();
        let area = e.text_area();
        assert!(e.click_opens_keyboard(area.x, area.y));
        assert!(e.click_opens_keyboard(area.x + 1, area.y + 1));
        assert!(!e.click_opens_keyboard(area.x.saturating_sub(1), area.y));
        e.edit.input.mode = crate::input::Mode::Command;
        assert!(!e.click_opens_keyboard(area.x, area.y));
    }
}
