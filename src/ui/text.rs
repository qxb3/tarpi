//! Small text helpers shared by the components: terminal widths, cutting and
//! wrapping to fit, digit grouping and centring a box.

use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

/// Display width of one character in terminal columns.
pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Display width of a string in terminal columns.
pub fn cols_of(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// `s` cut to at most `w` columns, with an ellipsis when something was left out.
pub fn fit_cols(s: &str, w: usize) -> String {
    if cols_of(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('\u{2026}');
    }
    out
}

/// Cut `line` into rows of at most `width` columns, at a space when there is
/// one in the row, anywhere otherwise. An empty line stays one empty row.
pub fn wrap_rows(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut w: usize = 0;
    for c in line.chars() {
        let cw = char_width(c);
        while w + cw > width && !cur.is_empty() {
            let cut = cur.rfind(' ').filter(|&p| !cur[..p].trim().is_empty());
            match cut {
                Some(p) => {
                    let rest = cur[p + 1..].to_string();
                    cur.truncate(p);
                    out.push(std::mem::take(&mut cur));
                    w = cols_of(&rest);
                    cur = rest;
                }
                None => {
                    out.push(std::mem::take(&mut cur));
                    w = 0;
                }
            }
        }
        cur.push(c);
        w += cw;
    }
    out.push(cur);
    out
}

/// Word-wrap one help line to `w` columns; continuation rows are indented.
pub fn wrap_help(line: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    if cols_of(line) <= w {
        return vec![line.to_string()];
    }
    let base: usize = if w >= 40 { 17 } else { 2 };
    let indent = base.min(w / 2);
    let pad = " ".repeat(indent);
    let mut rows: Vec<String> = Vec::new();
    // Keep the line's own leading spaces on its first row.
    let lead = line.len() - line.trim_start().len();
    let mut cur = " ".repeat(lead.min(w / 2));
    for tok in line.trim_start().split(' ') {
        if tok.is_empty() && cur.is_empty() {
            continue;
        }
        let mut tok: String = tok.to_string();
        loop {
            let used = cols_of(&cur);
            let tl = cols_of(&tok);
            let sep = if cur.is_empty() || cur.trim().is_empty() {
                0
            } else {
                1
            };
            if used + sep + tl <= w {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.push_str(&tok);
                break;
            }
            if !cur.trim().is_empty() {
                rows.push(cur.clone());
                cur = pad.clone();
                continue;
            }
            // A single word longer than the row: cut it.
            let room = w.saturating_sub(used).max(1);
            let head: String = tok.chars().take(room).collect();
            let rest: String = tok.chars().skip(room).collect();
            cur.push_str(&head);
            rows.push(cur.clone());
            cur = pad.clone();
            tok = rest;
            if tok.is_empty() {
                break;
            }
        }
    }
    if !cur.trim().is_empty() || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

/// Char ranges of `{{...}}` template macros (`{{char}}`, `{{user}}`,
/// `{{roll:1d6}}`, ...), the braces included. A macro ends at its `}}` or at
/// the end of its line; an unclosed `{{` is left as plain text.
pub fn macro_ranges(text: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < text.len() {
        if text[i] != '{' || text[i + 1] != '{' {
            i += 1;
            continue;
        }
        let mut j = i + 2;
        loop {
            if j + 1 >= text.len() || text[j] == '\n' {
                i += 2;
                break;
            }
            if text[j] == '}' && text[j + 1] == '}' {
                out.push((i, j + 2));
                i = j + 2;
                break;
            }
            j += 1;
        }
    }
    out
}

/// 1234567 -> "1,234,567".
pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A `w` by `h` box in the middle of `area` (never larger than it).
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Columns of the terminal (80 when it cannot be read), for the plain-text menus.
pub fn term_cols() -> usize {
    crossterm::terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(80)
        .max(20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digital_grouping() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1234567), "1,234,567");
    }

    #[test]
    fn fitting_cuts_with_an_ellipsis() {
        assert_eq!(fit_cols("hello", 5), "hello");
        assert_eq!(fit_cols("hello", 4), "hel\u{2026}");
        assert_eq!(fit_cols("hello", 0), "");
    }

    #[test]
    fn macro_ranges_cover_the_braces() {
        let chars = |s: &str| s.chars().collect::<Vec<char>>();
        assert_eq!(
            macro_ranges(&chars("a {{char}} b {{roll:1d6}}")),
            vec![(2, 10), (13, 25)]
        );
        // An unclosed or multi-line opener is plain text.
        assert!(macro_ranges(&chars("a {{char")).is_empty());
        assert!(macro_ranges(&chars("a {{\nchar}}")).is_empty());
        assert!(macro_ranges(&chars("no macros")).is_empty());
    }

    #[test]
    fn wrapping_keeps_every_word() {
        let rows = wrap_rows("one two three", 8);
        assert_eq!(rows, vec!["one two", "three"]);
        assert_eq!(wrap_rows("", 5), vec![""]);
    }
}
