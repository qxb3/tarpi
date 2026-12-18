//! Shared primitives for the full-screen manager TUIs (`/api`, `/formatting`,
//! `/lore`): yes/no confirmation keys, list/picker navigation, and the shared
//! form-list scroll rule.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

/// The answer to a yes/no question window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AskAction {
    None,
    Yes,
    No,
}

/// Read a key for a two-button Yes/No ask window: Enter acts on the lit
/// button, `y`/`n`/`q`/Esc answer at once, arrows/Tab/`h`/`l` move the
/// highlight.
pub fn yes_no_key(k: &KeyEvent, yes: &mut bool, note: &mut Option<String>) -> AskAction {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    match k.code {
        KeyCode::Esc => AskAction::No,
        KeyCode::Char('c') if ctrl => AskAction::No,
        KeyCode::Char('y') | KeyCode::Char('Y') if !ctrl && !alt => AskAction::Yes,
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') if !ctrl && !alt => {
            AskAction::No
        }
        KeyCode::Enter => {
            if *yes {
                AskAction::Yes
            } else {
                AskAction::No
            }
        }
        KeyCode::Left
        | KeyCode::Right
        | KeyCode::Tab
        | KeyCode::BackTab
        | KeyCode::Char('h')
        | KeyCode::Char('l') => {
            *yes = !*yes;
            *note = None;
            AskAction::None
        }
        _ => AskAction::None,
    }
}

/// Click handling for a Yes/No ask window: only the two button rectangles
/// answer, so a stray tap elsewhere cannot decide.
pub fn yes_no_mouse(m: MouseEvent, yes_area: Rect, no_area: Rect) -> AskAction {
    if let MouseEventKind::Down(MouseButton::Left) = m.kind {
        let pos = Position::new(m.column, m.row);
        if yes_area.contains(pos) {
            return AskAction::Yes;
        }
        if no_area.contains(pos) {
            return AskAction::No;
        }
    }
    AskAction::None
}

/// Select the current item in a list, or clamp the old selection if there is
/// no current one (or it moved off the end).
pub fn select_current_index(len: usize, sel: &mut usize, current: Option<usize>) {
    if let Some(i) = current {
        *sel = i;
    } else if len <= *sel {
        *sel = len.saturating_sub(1);
    }
}

/// Move a list selection by `d` rows, clamping at both ends.
pub fn move_selection(len: usize, sel: &mut usize, d: isize) {
    if len == 0 {
        *sel = 0;
        return;
    }
    *sel = (*sel as isize + d).clamp(0, len as isize - 1) as usize;
}

/// The answer to a `[y/N]` confirmation question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmChoice {
    Yes,
    No,
    Cancel,
}

/// Read a confirmation key: `y`/`Y` yes, `n`/`N`/`Esc`/`q` no, anything else
/// leaves the question open (Cancel). Callers that accept `s` for "save and
/// leave" handle it on `Cancel`.
pub fn confirm_choice(k: &KeyEvent) -> ConfirmChoice {
    match k.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => ConfirmChoice::Yes,
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
            ConfirmChoice::No
        }
        _ => ConfirmChoice::Cancel,
    }
}

/// Move a selection through a list of `len` items. Arrow keys always work and
/// wrap-safely clamp to the list; `vim_keys` also maps `j`/`k`. Returns
/// whether the key was a navigation key.
pub fn nav_selection(
    k: &KeyEvent,
    sel: &mut usize,
    len: usize,
    page: usize,
    vim_keys: bool,
) -> bool {
    let last = len.saturating_sub(1);
    match k.code {
        KeyCode::Up => *sel = sel.saturating_sub(1),
        KeyCode::Down => *sel = (*sel + 1).min(last),
        KeyCode::PageUp => *sel = sel.saturating_sub(page.max(1)),
        KeyCode::PageDown => *sel = (*sel + page.max(1)).min(last),
        KeyCode::Home => *sel = 0,
        KeyCode::End => *sel = last,
        KeyCode::Char('k') if vim_keys => *sel = sel.saturating_sub(1),
        KeyCode::Char('j') if vim_keys => *sel = (*sel + 1).min(last),
        _ => return false,
    }
    *sel = (*sel).min(last);
    true
}

/// Keep a selected row visible in a scrolling list of `rows` visible lines,
/// optionally pulling `first` (the selected row's heading) into view too. When
/// `follow` is off the manual wheel scroll position is left alone, and the
/// scroll is always clamped inside the list.
pub fn keep_row_visible(
    follow: bool,
    scroll: &mut usize,
    selected: usize,
    first: usize,
    total: usize,
    rows: usize,
) {
    if follow && rows > 0 {
        if first < *scroll {
            *scroll = first;
        } else if selected >= *scroll + rows {
            *scroll = selected + 1 - rows;
        }
    }
    *scroll = (*scroll).min(total.saturating_sub(rows));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn confirmation_keys_classify_yes_no_and_cancel() {
        assert_eq!(confirm_choice(&key(KeyCode::Char('y'))), ConfirmChoice::Yes);
        assert_eq!(confirm_choice(&key(KeyCode::Char('Y'))), ConfirmChoice::Yes);
        assert_eq!(confirm_choice(&key(KeyCode::Char('n'))), ConfirmChoice::No);
        assert_eq!(confirm_choice(&key(KeyCode::Esc)), ConfirmChoice::No);
        assert_eq!(
            confirm_choice(&key(KeyCode::Char('s'))),
            ConfirmChoice::Cancel
        );
    }

    #[test]
    fn list_navigation_clamps_and_pages() {
        let mut sel = 0;
        assert!(nav_selection(&key(KeyCode::Down), &mut sel, 5, 2, true));
        assert_eq!(sel, 1);
        assert!(nav_selection(
            &key(KeyCode::Char('j')),
            &mut sel,
            5,
            2,
            true
        ));
        assert_eq!(sel, 2);
        assert!(nav_selection(&key(KeyCode::PageDown), &mut sel, 5, 2, true));
        assert_eq!(sel, 4);
        assert!(nav_selection(&key(KeyCode::Down), &mut sel, 5, 2, true));
        assert_eq!(sel, 4);
        assert!(nav_selection(&key(KeyCode::Home), &mut sel, 5, 2, true));
        assert_eq!(sel, 0);
        assert!(!nav_selection(
            &key(KeyCode::Char('j')),
            &mut sel,
            5,
            2,
            false
        ));
    }

    #[test]
    fn row_scroll_keeps_selection_and_heading_in_view() {
        let mut scroll = 0;
        keep_row_visible(true, &mut scroll, 4, 4, 10, 3);
        assert_eq!(scroll, 2);
        keep_row_visible(true, &mut scroll, 6, 5, 10, 3);
        assert_eq!(scroll, 4);
        keep_row_visible(true, &mut scroll, 1, 0, 10, 3);
        assert_eq!(scroll, 0);
        // follow off keeps the wheel position, but still clamps it.
        let mut scroll = 7;
        keep_row_visible(false, &mut scroll, 0, 0, 10, 3);
        assert_eq!(scroll, 7);
        keep_row_visible(false, &mut scroll, 0, 0, 3, 3);
        assert_eq!(scroll, 0);
    }
}
