//! Shared primitives for the full-screen manager TUIs (`/api`, `/formatting`,
//! `/lore`): yes/no confirmation keys, list/picker navigation, and the shared
//! form-list scroll rule.

use crossterm::event::{KeyCode, KeyEvent};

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
        assert_eq!(confirm_choice(&key(KeyCode::Char('s'))), ConfirmChoice::Cancel);
    }

    #[test]
    fn list_navigation_clamps_and_pages() {
        let mut sel = 0;
        assert!(nav_selection(&key(KeyCode::Down), &mut sel, 5, 2, true));
        assert_eq!(sel, 1);
        assert!(nav_selection(&key(KeyCode::Char('j')), &mut sel, 5, 2, true));
        assert_eq!(sel, 2);
        assert!(nav_selection(&key(KeyCode::PageDown), &mut sel, 5, 2, true));
        assert_eq!(sel, 4);
        assert!(nav_selection(&key(KeyCode::Down), &mut sel, 5, 2, true));
        assert_eq!(sel, 4);
        assert!(nav_selection(&key(KeyCode::Home), &mut sel, 5, 2, true));
        assert_eq!(sel, 0);
        assert!(!nav_selection(&key(KeyCode::Char('j')), &mut sel, 5, 2, false));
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
