//! The text box as the UI sees it: hard-wrapping the input to the box width,
//! finding the cursor and the spot a click landed on, and drawing one display
//! row (selection, `:s` matches, misspelled words, card comments).
//!
//! The editing itself lives in `input`; the card form and the other text
//! windows use the same wrapping and row drawing from here.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::text::{char_width, text_styles};
use crate::theme;

/// Hard-wrap the input text to `width` columns and locate the cursor.
/// Returns the display lines, the cursor as (row, column), and the char index
/// at which each display row starts.
pub fn layout_input(
    text: &str,
    cursor: usize,
    width: usize,
) -> (Vec<String>, (usize, usize), Vec<usize>) {
    let width = width.max(1);
    let mut starts: Vec<usize> = vec![0];
    let mut lines: Vec<String> = vec![String::new()];
    let mut col = 0usize;
    let mut cur_pos = (0usize, 0usize);
    let mut total = 0usize;

    for (i, ch) in text.chars().enumerate() {
        total = i + 1;
        if ch == '\n' {
            if i == cursor {
                cur_pos = (lines.len() - 1, col);
            }
            lines.push(String::new());
            starts.push(i + 1);
            col = 0;
            continue;
        }
        let w = char_width(ch);
        if col + w > width && col > 0 {
            lines.push(String::new());
            starts.push(i);
            col = 0;
        }
        if i == cursor {
            cur_pos = (lines.len() - 1, col);
        }
        if let Some(last) = lines.last_mut() {
            last.push(ch);
        }
        col += w;
    }
    if cursor >= total {
        cur_pos = (lines.len() - 1, col);
    }
    // A cursor sitting exactly at the right edge would fall on the border.
    cur_pos.1 = cur_pos.1.min(width.saturating_sub(1));
    (lines, cur_pos, starts)
}

/// The widest logical line in `text`, in display columns: the layout width
/// no-wrap editors lay out with (one display row per logical line).
pub fn max_line_cols(text: &str) -> usize {
    text.split('\n')
        .map(|l| l.chars().map(char_width).sum())
        .max()
        .unwrap_or(0)
}

/// Lay `text` out with **no wrapping** (`editor.wrap: false`): one display
/// row per logical line, each row sliced to `width` columns starting at
/// `hscroll`, adjusted just enough to keep the cursor visible with
/// `side_off` columns of context left/right of it (capped at half the
/// width) and returned as the fourth value. Returns the sliced rows, the
/// cursor as (row, display column), and the char index at which each row's
/// slice starts — the same shape as [`layout_input`].
pub fn layout_input_nowrap(
    text: &str,
    cursor: usize,
    width: usize,
    hscroll: usize,
    side_off: usize,
) -> (Vec<String>, (usize, usize), Vec<usize>, usize) {
    let width = width.max(1);
    // The cursor's logical line and column, unclamped (layout_input clamps
    // its column to the width it was given).
    let (crow, ccol) = {
        let mut row = 0usize;
        let mut col = 0usize;
        for c in text.chars().take(cursor.min(text.chars().count())) {
            if c == '\n' {
                row += 1;
                col = 0;
            } else {
                col += char_width(c);
            }
        }
        (row, col)
    };
    let off = side_off.min(width.saturating_sub(1) / 2);
    let mut hs = hscroll;
    if ccol < hs + off {
        hs = ccol.saturating_sub(off);
    } else if ccol >= hs + width - off {
        hs = ccol + 1 + off - width;
    }
    let (lines, sliced_starts) = nowrap_rows(text, width, hs);
    (lines, (crow, ccol - hs), sliced_starts, hs)
}

/// The no-wrap display rows of `text` sliced at a fixed `hscroll`: one row
/// per logical line, each holding the characters in columns
/// `hscroll..hscroll+width`, plus the char index at which each row's slice
/// starts. For fields that are drawn but not being edited (the card form's
/// other fields), where the scroll offset comes from the focused field.
pub fn nowrap_rows(text: &str, width: usize, hscroll: usize) -> (Vec<String>, Vec<usize>) {
    let width = width.max(1);
    let big = max_line_cols(text).max(1);
    let (full, _, starts) = layout_input(text, 0, big);
    let mut lines: Vec<String> = Vec::with_capacity(full.len());
    let mut sliced_starts: Vec<usize> = Vec::with_capacity(full.len());
    for (l, line) in full.iter().enumerate() {
        let mut out = String::new();
        let mut col = 0usize;
        let mut first: Option<usize> = None;
        let mut skipped = 0usize;
        for (j, c) in line.chars().enumerate() {
            let w = char_width(c);
            // Only characters whose whole cell fits in the slice: a wide
            // character straddling the right edge must not overflow the row.
            if col >= hscroll && col + w <= hscroll + width {
                if first.is_none() {
                    first = Some(j);
                }
                out.push(c);
            } else if col < hscroll {
                skipped = j + 1;
            }
            col += w;
        }
        sliced_starts.push(starts[l] + first.unwrap_or(skipped));
        lines.push(out);
    }
    (lines, sliced_starts)
}

/// The 0-based logical line `cursor` (a char index) is on.
pub fn logical_line_of(chars: &[char], cursor: usize) -> usize {
    chars[..cursor.min(chars.len())]
        .iter()
        .filter(|c| **c == '\n')
        .count()
}

/// The number a gutter shows for logical line `logical` (0-based) when the
/// cursor is on `cursor_line`: absolute (`logical + 1`), or, with relative
/// numbers, the distance from the cursor line (the cursor line itself
/// keeps its absolute number).
pub fn line_number_display(logical: usize, cursor_line: usize, relative: bool) -> usize {
    if relative && logical != cursor_line {
        logical.abs_diff(cursor_line)
    } else {
        logical + 1
    }
}

/// The style of a gutter number: with relative numbers, the cursor line's
/// number stands out in the normal foreground and every distance number
/// is muted; with absolute numbers all of them are muted.
pub fn gutter_number_style(
    logical: usize,
    cursor_line: usize,
    relative: bool,
    fg: ratatui::style::Color,
    muted: ratatui::style::Color,
) -> Style {
    if relative && logical == cursor_line {
        Style::default().fg(fg)
    } else {
        Style::default().fg(muted)
    }
}

/// Display-row spans of the wrapped text without building the row strings:
/// each row's start char index and char length (the newline ending a row is
/// not counted), plus the cursor's (row, col) and the total char count.
/// Mouse drags land here per event, so this stays one allocation-light scan
/// instead of `layout_input`'s string-per-line build.
fn row_spans(
    text: &str,
    cursor: usize,
    width: usize,
) -> (Vec<usize>, Vec<usize>, (usize, usize), usize) {
    let width = width.max(1);
    let mut starts: Vec<usize> = vec![0];
    let mut lens: Vec<usize> = vec![0];
    let mut col = 0usize;
    let mut cur_pos = (0usize, 0usize);
    let mut total = 0usize;

    for (i, ch) in text.chars().enumerate() {
        total = i + 1;
        if ch == '\n' {
            if i == cursor {
                cur_pos = (starts.len() - 1, col);
            }
            starts.push(i + 1);
            lens.push(0);
            col = 0;
            continue;
        }
        let w = char_width(ch);
        if col + w > width && col > 0 {
            starts.push(i);
            lens.push(0);
            col = 0;
        }
        if i == cursor {
            cur_pos = (starts.len() - 1, col);
        }
        *lens.last_mut().unwrap() += 1;
        col += w;
    }
    if cursor >= total {
        cur_pos = (starts.len() - 1, col);
    }
    cur_pos.1 = cur_pos.1.min(width.saturating_sub(1));
    (starts, lens, cur_pos, total)
}

/// Char index inside display row `row` (starting at char `start`, `len`
/// chars) landing at or before column `col`: the shared tail of
/// [`index_at`] and [`vertical_target`]. `wrapped` rows have no spot past
/// their last char.
fn row_index_at(
    text: &str,
    start: usize,
    len: usize,
    col: usize,
    wrapped: bool,
    keep_column: bool,
) -> usize {
    let mut w = 0usize;
    let mut n = 0usize;
    for c in text.chars().skip(start).take(len) {
        let cw = char_width(c);
        // Stop before a char that would pass the target column; a wide
        // character covering that column is still that column's character
        // (vertical motion and clicks agree on wide chars).
        let _ = keep_column;
        if w + cw > col {
            break;
        }
        w += cw;
        n += 1;
    }
    if wrapped && n >= len && len > 0 {
        n = len - 1;
    }
    start + n
}

/// Whether display row `row` ended by wrapping rather than a newline:
/// the next row starts exactly where this row's chars end.
fn row_wrapped(starts: &[usize], lens: &[usize], row: usize) -> bool {
    row + 1 < starts.len() && starts[row + 1] == starts[row] + lens[row]
}

/// The cursor's column in the wrapped input box (display cells from row start).
pub fn cursor_col(text: &str, cursor: usize, width: usize) -> usize {
    row_spans(text, cursor, width).2 .1
}

/// New cursor (char index) after pressing Up (`dir < 0`) or Down in the
/// wrapped input box, aiming at `col` (the remembered horizontal goal) rather
/// than the cursor's current clamped column. At the first/last row the cursor
/// stays put, as in vim.
pub fn vertical_target_at(text: &str, cursor: usize, width: usize, dir: i32, col: usize) -> usize {
    let (starts, lens, (row, _), total) = row_spans(text, cursor, width);
    let col = col.min(width.max(1).saturating_sub(1));
    let target = if dir < 0 {
        if row == 0 {
            return cursor.min(total);
        }
        row - 1
    } else {
        if row + 1 >= starts.len() {
            return cursor.min(total);
        }
        row + 1
    };
    row_index_at(
        text,
        starts[target],
        lens[target],
        col,
        row_wrapped(&starts, &lens, target),
        true,
    )
}

/// New cursor (char index) after pressing Up (`dir < 0`) or Down in the
/// wrapped input box, keeping the on-screen column.
pub fn vertical_target(text: &str, cursor: usize, width: usize, dir: i32) -> usize {
    let col = cursor_col(text, cursor, width);
    vertical_target_at(text, cursor, width, dir, col)
}

/// Char index of the spot a mouse click landed on in the wrapped input box.
/// `row` is the display row (counted from the first row of the text, not of
/// the visible part) and `col` the column inside the box.
pub fn index_at(text: &str, width: usize, row: usize, col: usize) -> usize {
    let (starts, lens, _, _) = row_spans(text, 0, width);
    let row = row.min(starts.len() - 1);
    row_index_at(
        text,
        starts[row],
        lens[row],
        col,
        row_wrapped(&starts, &lens, row),
        false,
    )
}

/// One display row of the input box, with the VISUAL selection (if any)
/// drawn highlighted, and `{{macros}}` and prose (`*narration*`, `"speech"`,
/// `` `code` ``) coloured as in the chat. `start` is the char index the row
/// starts at.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn input_row(
    row: &str,
    start: usize,
    text: &[char],
    sel: Option<(usize, usize)>,
    found: &[(usize, usize)],
    replaced: bool,
    misspelled: &[(usize, usize)],
    comment: &[(usize, usize)],
) -> Line<'static> {
    let styles = text_styles(text);
    input_row_styled(
        row, start, text, &styles, sel, found, replaced, misspelled, comment,
    )
}

/// [`input_row`] with the text styles already computed by
/// [`text_styles`], so repeated rows of one editor do not rescan the whole
/// text for every row.
#[allow(clippy::too_many_arguments)]
pub fn input_row_styled(
    row: &str,
    start: usize,
    text: &[char],
    styles: &[Style],
    sel: Option<(usize, usize)>,
    found: &[(usize, usize)],
    replaced: bool,
    misspelled: &[(usize, usize)],
    comment: &[(usize, usize)],
) -> Line<'static> {
    if sel.is_none()
        && found.is_empty()
        && misspelled.is_empty()
        && comment.is_empty()
        && styles.iter().all(|s| *s == Style::default())
    {
        return Line::from(row.to_string());
    }
    let theme = theme::current();
    // VISUAL selection, and `:s` matches (yellow while the pattern is typed,
    // green once the replacement is).
    let sel_style = theme.highlight();
    let find_style = theme.button_style(if replaced {
        theme.success
    } else {
        theme.warning
    });
    // Misspelled words: underlined in the theme's red.
    let spell_style = Style::default()
        .add_modifier(Modifier::UNDERLINED)
        .underline_color(theme.spell_color());
    // `//` and `/* */` notes of a card (`/char`): muted, and no spell marks.
    let note_style = theme.muted_style();
    let style_at = |i: usize| -> Style {
        if sel.is_some_and(|(s, e)| i >= s && i < e) {
            sel_style
        } else if found.iter().any(|&(s, e)| i >= s && i < e) {
            find_style
        } else if comment.iter().any(|&(s, e)| i >= s && i < e) {
            note_style
        } else if misspelled.iter().any(|&(s, e)| i >= s && i < e) {
            spell_style
        } else {
            styles.get(i).copied().unwrap_or_default()
        }
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut buf_style = Style::default();
    let mut idx = start;
    for c in row.chars() {
        let st = style_at(idx);
        if !buf.is_empty() && st != buf_style {
            spans.push(Span::styled(std::mem::take(&mut buf), buf_style));
        }
        buf_style = st;
        buf.push(c);
        idx += 1;
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, buf_style));
    }
    // A highlighted line break (or an empty highlighted line) shows as a coloured blank.
    if text.get(idx) == Some(&'\n') {
        let st = style_at(idx);
        if st != Style::default() {
            spans.push(Span::styled(" ".to_string(), st));
        }
    }
    Line::from(spans)
}

/// Wrap `text` to `width` columns and style it like the modal text editor:
/// `base` for ordinary text, `comments` muted, and `{{macros}}` plus prose
/// colours from [`text_styles`]. The full-screen editors and lorebook detail
/// panes use this.
pub fn text_preview_rows(
    text: &str,
    width: usize,
    base: Style,
    comments: &[(usize, usize)],
) -> Vec<Line<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let styles = text_styles(&chars);
    let (rows, _, starts) = layout_input(text, 0, width.max(1));
    rows.iter()
        .enumerate()
        .map(|(r, row)| comment_row(row, starts[r], base, comments, &styles))
        .collect()
}

/// One display row of a card field that is not being edited, with `//` and
/// `/* */` notes drawn muted (`comment` holds their char ranges) and the
/// `{{macro}}` / prose styles from [`text_styles`] (`styles` has one per char
/// of the full field text).
pub fn comment_row(
    row: &str,
    start: usize,
    base: Style,
    comment: &[(usize, usize)],
    styles: &[Style],
) -> Line<'static> {
    if comment.is_empty() && styles.iter().all(|s| *s == Style::default()) {
        return Line::from(Span::styled(row.to_string(), base));
    }
    let theme = theme::current();
    let note = theme.muted_style();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut cur = base;
    for (offset, c) in row.chars().enumerate() {
        let idx = start + offset;
        let inside = comment.iter().any(|&(s, e)| idx >= s && idx < e);
        let styled = styles.get(idx).copied().unwrap_or_default();
        let st = if inside { note } else { base.patch(styled) };
        if !buf.is_empty() && st != cur {
            spans.push(Span::styled(std::mem::take(&mut buf), cur));
        }
        cur = st;
        buf.push(c);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gutter_number_style_highlights_only_the_relative_current_line() {
        use ratatui::style::Color;
        let fg = Color::White;
        let muted = Color::DarkGray;
        // Relative: the cursor line in normal fg, the distances muted.
        assert_eq!(
            gutter_number_style(2, 2, true, fg, muted),
            Style::default().fg(fg)
        );
        assert_eq!(
            gutter_number_style(1, 2, true, fg, muted),
            Style::default().fg(muted)
        );
        // Absolute: every number muted, the cursor line included.
        assert_eq!(
            gutter_number_style(2, 2, false, fg, muted),
            Style::default().fg(muted)
        );
    }

    #[test]
    fn nowrap_layout_keeps_side_scroll_off_context() {
        let text = "0123456789".repeat(10);
        // Cursor at the end, side_off 3, width 20: 3 columns stay right
        // of the cursor, so the slice starts 3 columns earlier than with
        // side_off 0 (81).
        let (rows, (crow, ccol), starts, hs) = layout_input_nowrap(&text, 100, 20, 0, 3);
        assert_eq!(hs, 84);
        assert_eq!((crow, ccol), (0, 16));
        assert_eq!(starts, vec![84]);
        assert_eq!(rows, vec![text[84..].to_string()]);
        let (_, _, _, hs0) = layout_input_nowrap(&text, 100, 20, 0, 0);
        assert_eq!(hs0, 81);
        // Cursor left of the slice: 3 columns stay left of it.
        let (_, (_, ccol), _, hs) = layout_input_nowrap(&text, 5, 20, 50, 3);
        assert_eq!(hs, 2);
        assert_eq!(ccol, 3);
        // Already inside the margins: no scrolling.
        let (_, _, _, hs) = layout_input_nowrap(&text, 50, 20, 40, 3);
        assert_eq!(hs, 40);
        // Per line: each logical line slices at the same offset (the
        // cursor is on line 0 here, so line 1 is sliced away entirely).
        let text2 = format!("{}\nsecond", "0123456789".repeat(6));
        let (rows, (crow, _), starts, hs) = layout_input_nowrap(&text2, 60, 20, 0, 2);
        assert_eq!(hs, 60 + 1 + 2 - 20);
        assert_eq!(crow, 0);
        assert_eq!(rows[0], text2[43..60].to_string());
        assert_eq!(rows[1], "");
        assert_eq!(starts[1], 67);
    }

    // The pre-optimization implementations, kept as the oracle: both new
    // span-based helpers must agree with them on every generated case.
    fn index_at_ref(text: &str, width: usize, row: usize, col: usize) -> usize {
        let (lines, _, starts) = layout_input(text, 0, width);
        let row = row.min(lines.len() - 1);
        let start = starts[row];
        let row_len = lines[row].chars().count();
        let mut w = 0usize;
        let mut n = 0usize;
        for c in lines[row].chars() {
            let cw = char_width(c);
            if w + cw > col {
                break;
            }
            w += cw;
            n += 1;
        }
        let wrapped = row + 1 < starts.len() && starts[row + 1] == start + row_len;
        if wrapped && n >= row_len && row_len > 0 {
            n = row_len - 1;
        }
        start + n
    }

    fn vertical_target_ref(text: &str, cursor: usize, width: usize, dir: i32) -> usize {
        let (lines, (row, col), starts) = layout_input(text, cursor, width);
        let total = text.chars().count();
        let target = if dir < 0 {
            if row == 0 {
                return cursor.min(total);
            }
            row - 1
        } else {
            if row + 1 >= lines.len() {
                return cursor.min(total);
            }
            row + 1
        };
        let start = starts[target];
        let row_len = lines[target].chars().count();
        let mut w = 0usize;
        let mut n = 0usize;
        for c in lines[target].chars() {
            let cw = char_width(c);
            if w + cw > col {
                break;
            }
            w += cw;
            n += 1;
        }
        let wrapped = target + 1 < starts.len() && starts[target + 1] == start + row_len;
        if wrapped && n >= row_len && row_len > 0 {
            n = row_len - 1;
        }
        start + n
    }

    fn gen_texts() -> Vec<String> {
        // Deterministic pseudo-random texts (LCG), mixing narrow, wide,
        // accented and newline chars so wrap/newline edges all occur.
        let alphabet = ['a', 'b', ' ', '\n', '\u{4e16}', '\u{e9}', 'x'];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        let mut out = Vec::new();
        for _ in 0..60 {
            let len = next() % 40;
            let mut t = String::new();
            for _ in 0..len {
                t.push(alphabet[next() % alphabet.len()]);
            }
            out.push(t);
        }
        out.push(String::new());
        out.push("\n".to_string());
        out.push("abc".to_string());
        out
    }

    #[test]
    fn no_wrap_rows_never_overflow_the_width_with_wide_chars() {
        let text = "abcde\u{4e16}f";
        // Cursor at column 5 scrolls the slice to columns 2..6, where the
        // wide glyph starts in the last column and cannot fit.
        let (rows, (_, ccol), _, hs) = layout_input_nowrap(text, 5, 4, 0, 0);
        assert_eq!(hs, 2);
        for row in &rows {
            assert!(
                super::super::text::cols_of(row) <= 4,
                "row overflows the width: {row:?}"
            );
        }
        assert!(ccol < 4);
        let (rows, starts) = nowrap_rows(text, 4, 2);
        assert_eq!(starts, vec![2]);
        assert_eq!(rows, vec!["cde"]);
    }

    #[test]
    fn vertical_motion_lands_on_the_wide_char_at_the_column() {
        let text = "a世\n世b";
        assert_eq!(vertical_target(text, 1, 40, 1), 3);
        assert_eq!(index_at(text, 40, 1, 1), 3);
    }

    #[test]
    fn spans_match_the_layout_based_oracle() {
        for text in gen_texts() {
            let total = text.chars().count();
            for width in 1..=8usize {
                for row in 0..8usize {
                    for col in 0..10usize {
                        assert_eq!(
                            index_at(&text, width, row, col),
                            index_at_ref(&text, width, row, col),
                            "index_at text={text:?} width={width} row={row} col={col}"
                        );
                    }
                }
                for cursor in 0..=(total + 1) {
                    for dir in [-1i32, 1i32] {
                        assert_eq!(
                            vertical_target(&text, cursor, width, dir),
                            vertical_target_ref(&text, cursor, width, dir),
                            "vertical text={text:?} width={width} cursor={cursor} dir={dir}"
                        );
                    }
                }
            }
        }
    }
}
