//! Small text helpers shared by the components: terminal widths, cutting and
//! wrapping to fit, newline normalisation and centring a box.

use ratatui::layout::Rect;
use ratatui::style::Style;
use unicode_width::UnicodeWidthChar;

use crate::theme;

/// `‹ value ›`, the Left / Right selector used by form screens.
pub fn arrows(v: &str) -> String {
    format!("\u{2039} {} \u{203a}", v)
}

/// Normalise CRLF and lone CR line endings to LF.
pub fn norm_text(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// One-line preview of editable text: newlines shown as `\n`, blank as
/// `(empty)`.
pub fn inline_preview(s: &str) -> String {
    let t = norm_text(s);
    if t.trim().is_empty() {
        "(empty)".to_string()
    } else {
        t.replace('\n', "\\n")
    }
}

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

/// The longest suffix of `s` that fits in `w` columns, for one-line tails that
/// keep the end (and cursor) visible.
pub fn tail_cols(s: &str, w: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut start = chars.len();
    let mut used = 0usize;
    while start > 0 {
        let cw = char_width(chars[start - 1]);
        if used + cw > w {
            break;
        }
        used += cw;
        start -= 1;
    }
    chars[start..].iter().collect()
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
        // A space that arrived at a full line must not start the next one.
        if cur.is_empty() && !out.is_empty() && c.is_whitespace() {
            continue;
        }
        cur.push(c);
        w += cw;
    }
    // Trailing spaces dropped at a wrap point must not leave an empty row.
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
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

/// Styles for every character of editable raw text (the composer, card
/// fields, lorebook text and the other text windows): `{{macros}}` get the
/// theme's primary colour, and prose keeps its chat colours — `*narration*`
/// bold in the narration colour, `"speech"` in the speech colour (with the
/// nested narration-inside-speech shade), and `` `code` `` on the code
/// background. Every markup character stays visible, unlike chat rendering.
/// Being an editor, this is forgiving where Markdown is not: a space just
/// inside the markers (`* narration *`), a still-unclosed opener while
/// typing, and narration spanning lines of one paragraph all keep their
/// colour (a lone `*` with the spaces of maths or a bullet stays plain).
pub fn text_styles(text: &[char]) -> Vec<Style> {
    let theme = theme::current();
    let mut out = vec![Style::default(); text.len()];
    if text.is_empty() {
        return out;
    }
    let mut is_macro = vec![false; text.len()];
    for (s, e) in macro_ranges(text) {
        let s = s.min(text.len());
        let e = e.min(text.len());
        for slot in &mut is_macro[s..e] {
            *slot = true;
        }
    }
    let macro_style = theme.macro_style();
    let mut in_quote = false;
    let mut quote_outer = false;
    let mut code: Option<usize> = None;
    let mut emph: Vec<(char, usize)> = Vec::new();
    let mut i = 0usize;
    while i < text.len() {
        let c = text[i];
        if let Some(run) = code {
            let st = styled(&theme, &emph, in_quote, quote_outer, true);
            if c == '`' {
                let r = marker_run(text, i, '`');
                for k in 0..r.min(text.len() - i) {
                    out[i + k] = st;
                }
                if r == run {
                    code = None;
                }
                i += r;
                continue;
            }
            out[i] = st;
            i += 1;
            continue;
        }
        if is_macro[i] {
            out[i] = macro_style;
            i += 1;
            continue;
        }
        if c == '`' {
            let run = marker_run(text, i, '`');
            let st = styled(
                &theme,
                &emph,
                in_quote,
                quote_outer,
                backtick_close(text, i + run, run, &is_macro).is_some(),
            );
            for k in 0..run.min(text.len() - i) {
                out[i + k] = st;
            }
            if backtick_close(text, i + run, run, &is_macro).is_some() {
                code = Some(run);
            }
            i += run;
            continue;
        }
        if c == '\n' {
            out[i] = styled(&theme, &emph, in_quote, quote_outer, false);
            // A blank line ends the paragraph: emphasis and quotes never cross it.
            let mut j = i + 1;
            while j < text.len() && (text[j] == ' ' || text[j] == '\t' || text[j] == '\r') {
                j += 1;
            }
            if j < text.len() && text[j] == '\n' {
                emph.clear();
                in_quote = false;
                quote_outer = false;
            }
            i += 1;
            continue;
        }
        if c == '*' || c == '_' {
            let run = marker_run(text, i, c);
            let can_open = can_open_marker(text, i, run, c);
            let can_close = can_close_marker(text, i, run, c);
            if let Some(&(top_c, top_run)) = emph.last() {
                if top_c == c && top_run == run && can_close {
                    let st = styled(&theme, &emph, in_quote, quote_outer, false);
                    for k in 0..run.min(text.len() - i) {
                        out[i + k] = st;
                    }
                    emph.pop();
                    i += run;
                    continue;
                }
            }
            // A space right after the opener (`* narration`) counts only
            // when a matching closer with content follows in this
            // paragraph; glued to a word, the opener colours even before
            // its closer is typed (autopair usually supplies it anyway).
            // The closing half of an empty pair (`** **`) never reopens:
            // only spaces separate it from its opener.
            let next_is_space = text
                .get(i + run)
                .is_some_and(|n| *n != '\n' && n.is_whitespace());
            let after_empty_pair = next_is_space && preceded_by_marker(text, i, c);
            if can_open
                && !after_empty_pair
                && (!next_is_space || emphasis_close(text, i + run, c, run, &is_macro))
            {
                emph.push((c, run));
                let st = styled(&theme, &emph, in_quote, quote_outer, false);
                for k in 0..run.min(text.len() - i) {
                    out[i + k] = st;
                }
                i += run;
                continue;
            }
            // An empty pair (`**` from autopairing one `*`, `****`, or
            // `** **` with only a space typed inside) opens nothing, but
            // its markers still take the narration colour, like the
            // markers of filled narration — not plain white.
            let st = if emph.is_empty() && is_empty_pair(text, i, run, c) {
                styled(&theme, &[(c, 1)], in_quote, quote_outer, false)
            } else {
                styled(&theme, &emph, in_quote, quote_outer, false)
            };
            for k in 0..run.min(text.len() - i) {
                out[i + k] = st;
            }
            i += run;
            continue;
        }
        if c == '"' || c == '\u{201C}' || c == '\u{201D}' {
            let mut closes = false;
            if c == '"' {
                if in_quote {
                    closes = true;
                } else {
                    in_quote = true;
                    quote_outer = !is_narration(&emph);
                }
            } else if c == '\u{201C}' {
                in_quote = true;
                quote_outer = !is_narration(&emph);
            } else {
                closes = true;
            }
            out[i] = styled(&theme, &emph, in_quote, quote_outer, false);
            if closes {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        out[i] = styled(&theme, &emph, in_quote, quote_outer, false);
        i += 1;
    }
    out
}

fn is_narration(emph: &[(char, usize)]) -> bool {
    emph.iter().any(|&(_, run)| run % 2 == 1)
}

fn styled(
    theme: &theme::Theme,
    emph: &[(char, usize)],
    quote: bool,
    quote_outer: bool,
    code: bool,
) -> Style {
    let mut italic = false;
    let mut bold = false;
    for &(_, run) in emph {
        if run % 2 == 1 {
            italic = true;
        }
        if run >= 2 {
            bold = true;
        }
    }
    crate::markup::mk_style(theme, italic, bold, quote, quote_outer, code)
}

fn marker_run(text: &[char], i: usize, marker: char) -> usize {
    let mut n = 0;
    while i + n < text.len() && text[i + n] == marker {
        n += 1;
    }
    n
}

fn can_open_marker(text: &[char], i: usize, run: usize, marker: char) -> bool {
    let Some(&next) = text.get(i + run) else {
        return false;
    };
    if next == '\n' {
        return false;
    }
    if marker == '_' && i > 0 && text[i - 1].is_alphanumeric() {
        return false;
    }
    true
}

fn can_close_marker(text: &[char], i: usize, run: usize, marker: char) -> bool {
    let Some(prev) = i.checked_sub(1).and_then(|p| text.get(p)).copied() else {
        return false;
    };
    if prev == '\n' {
        return false;
    }
    // A closer after a space (`narration *`) counts, unless it runs
    // straight into a word, where it reads as the next opener instead
    // (`*one *two*`).
    if prev.is_whitespace() {
        if let Some(&next) = text.get(i + run) {
            if next.is_alphanumeric() {
                return false;
            }
        }
    }
    if marker == '_' {
        if let Some(&next) = text.get(i + run) {
            if next.is_alphanumeric() {
                return false;
            }
        }
    }
    true
}

/// Whether only spaces separate the run at `i` from the nearest marker
/// before it on its line — the closing half of an empty pair (`** **`).
fn preceded_by_marker(text: &[char], i: usize, marker: char) -> bool {
    let mut j = i;
    while j > 0 {
        j -= 1;
        if text[j] == marker {
            return true;
        }
        if text[j] != ' ' && text[j] != '\t' {
            return false;
        }
    }
    false
}

/// Whether the `*` run at `i` is one half (or the whole) of an empty
/// pair: a same-length run separated only by spaces, or a run of 2+
/// stars with nothing glued to either side (`**`, `****` — what
/// autopairing leaves while the cursor sits inside).
fn is_empty_pair(text: &[char], i: usize, run: usize, marker: char) -> bool {
    if marker != '*' {
        return false;
    }
    // Spaced neighbour: `* *`, `** **`.
    let mut j = i;
    while j > 0 && (text[j - 1] == ' ' || text[j - 1] == '\t') {
        j -= 1;
    }
    if j < i && j > 0 && text[j - 1] == marker {
        let mut k = j;
        while k > 0 && text[k - 1] == marker {
            k -= 1;
        }
        if j - k == run {
            return true;
        }
    }
    let mut j = i + run;
    while j < text.len() && (text[j] == ' ' || text[j] == '\t') {
        j += 1;
    }
    if j > i + run && j < text.len() && text[j] == marker {
        let mut k = j;
        while k < text.len() && text[k] == marker {
            k += 1;
        }
        if k - j == run {
            return true;
        }
    }
    // Contiguous: `**`, `****` with no word glued to either side.
    if run < 2 {
        return false;
    }
    let prev_ok = i == 0 || text[i - 1].is_whitespace() || "\"'([{".contains(text[i - 1]);
    let next_ok = i + run >= text.len()
        || text[i + run].is_whitespace()
        || "\"')]}.,;:!?".contains(text[i + run]);
    prev_ok && next_ok
}

/// Whether a run of `marker` at `from` is closed later in the same
/// paragraph (a blank line ends it), with something other than whitespace
/// between — an empty `* *` is not narration. The first closer candidate
/// decides: an empty pair must not steal a later pair's closer, and a
/// glued opener of the same run (`** **bold**`) is not this one's content.
fn emphasis_close(text: &[char], from: usize, marker: char, run: usize, is_macro: &[bool]) -> bool {
    let mut j = from;
    let mut content = false;
    while j < text.len() {
        if text[j] == '\n' {
            // A blank line (only spaces to the next newline) ends the paragraph.
            let mut k = j + 1;
            while k < text.len() && (text[k] == ' ' || text[k] == '\t' || text[k] == '\r') {
                k += 1;
            }
            if k < text.len() && text[k] == '\n' {
                return false;
            }
            j += 1;
            continue;
        }
        if is_macro[j] {
            content = true;
            j += 1;
            continue;
        }
        if text[j] == '`' {
            let run = marker_run(text, j, '`');
            if let Some(close) = backtick_close(text, j + run, run, is_macro) {
                content = true;
                j = close + run;
                continue;
            }
        }
        if text[j] == marker {
            let r = marker_run(text, j, marker);
            if r == run && can_close_marker(text, j, r, marker) {
                return content;
            }
            if r == run
                && can_open_marker(text, j, r, marker)
                && text
                    .get(j + r)
                    .is_some_and(|n| *n != '\n' && !n.is_whitespace())
            {
                return false;
            }
            j += r;
            continue;
        }
        if !text[j].is_whitespace() {
            content = true;
        }
        j += 1;
    }
    false
}

fn backtick_close(text: &[char], from: usize, run: usize, is_macro: &[bool]) -> Option<usize> {
    let mut j = from;
    while j < text.len() && text[j] != '\n' {
        if !is_macro[j] && text[j] == '`' {
            let r = marker_run(text, j, '`');
            if r == run {
                return Some(j);
            }
            j += r;
            continue;
        }
        j += 1;
    }
    None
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

/// The visible page counter for a scrolling view, or `None` when everything
/// fits (so no counter is shown). `scroll` is zero-based.
pub fn scroll_indicator(scroll: usize, rows: usize, total: usize) -> Option<String> {
    let max = total.saturating_sub(rows);
    if max == 0 {
        return None;
    }
    Some(format!("{}/{}", scroll.min(max) + 1, max + 1))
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
    fn raw_text_styles_colour_macros_prose_and_code() {
        let t = theme::current();
        let chars = |s: &str| s.chars().collect::<Vec<char>>();
        let styles = text_styles(&chars("plain *soft* \"talk\" {{char}}"));
        // Plain text stays uncoloured.
        assert_eq!(styles[0], Style::default());
        // `*narration*` is bold in the narration colour; the markers too.
        let soft = "plain *".chars().count();
        assert_eq!(styles[soft].fg, t.prose_color(true, false, false));
        assert!(styles[soft]
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD));
        assert_eq!(styles[soft], styles[soft + 3]);
        // Speech is yellow; its quotes are included.
        let talk = "plain *soft* \"".chars().count();
        assert_eq!(styles[talk].fg, t.prose_color(false, true, false));
        assert_eq!(styles[talk], styles[talk + 2]);
        // Macros win over prose and are one token.
        let macro_start = "plain *soft* \"talk\" ".chars().count();
        for st in &styles[macro_start..] {
            assert_eq!(*st, t.macro_style());
        }
        // A lone asterisk (maths, bullets) does not start narration.
        for s in ["2 * 3 = 6", "* bullet", "snake_case_name"] {
            assert!(
                text_styles(&chars(s))
                    .iter()
                    .all(|st| *st == Style::default()),
                "{s:?} should stay plain"
            );
        }
        // Narration inside speech is the lifted speech shade and bold.
        let nested = text_styles(&chars("\"well *sigh* ok\""));
        let sigh = "\"well *".chars().count();
        assert_eq!(nested[sigh].fg, t.prose_color(true, true, true));
        assert!(nested[sigh]
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD));
        // Backtick code uses the code background and keeps `*` literal.
        let code = text_styles(&chars("`*x*`"));
        assert_eq!(code[1].bg, Some(t.code_bg()));
        assert_eq!(code[1].fg, None);
        assert_eq!(code[1], code[2]);
    }

    #[test]
    fn narration_survives_spaces_inside_its_markers() {
        // Typing `*` auto-pairs the closer, so these are what the composer
        // shows mid-sentence: every character (spaces included) is dark
        // grey, whether the spaces sit between the words or just inside
        // the markers, still unclosed, or across lines of one paragraph.
        let t = theme::current();
        let narr = t.prose_color(true, false, false);
        let all_narration = |s: &str| {
            let styles = text_styles(&s.chars().collect::<Vec<char>>());
            assert!(
                styles.iter().all(|st| st.fg == narr),
                "{s:?} should be all narration: {styles:?}"
            );
        };
        all_narration("*soft words*");
        all_narration("* soft words*");
        all_narration("*soft words *");
        all_narration("* soft words *");
        all_narration("*soft words");
        all_narration("*walks\nto the door*");
        // Plain text around the narration stays plain.
        let around = text_styles(&"hi * soft words * ok".chars().collect::<Vec<char>>());
        assert_eq!(around[0].fg, None);
        assert_eq!(around[around.len() - 1].fg, None);
        // Emphasis does not cross a blank line.
        let s = "*never closed\n\nplain words";
        let styles = text_styles(&s.chars().collect::<Vec<char>>());
        let plain = "plain".chars().count();
        assert!(styles[styles.len() - plain..]
            .iter()
            .all(|st| *st == Style::default()));
        // Lone asterisks stay plain (an empty pair is grey: see below).
        for s in ["2 * 3 = 6", "* bullet", "snake_case_name"] {
            assert!(
                text_styles(&s.chars().collect::<Vec<char>>())
                    .iter()
                    .all(|st| *st == Style::default()),
                "{s:?} should stay plain"
            );
        }
    }

    #[test]
    fn empty_emphasis_pair_is_grey_not_white() {
        // `**|` (autopairing one `*`), `****`, and `** **` with only a
        // space typed inside open nothing, but the markers take the
        // narration colour like filled narration's — and must not steal
        // a later pair's closer or colour the text after them.
        let t = theme::current();
        let narr = t.prose_color(true, false, false);
        let grey_stars = |s: &str| {
            let styles = text_styles(&s.chars().collect::<Vec<char>>());
            for (idx, ch) in s.chars().enumerate() {
                let st = styles[idx];
                if ch == '*' {
                    assert_eq!(st.fg, narr, "{s:?} star at {idx} should be grey: {st:?}");
                    assert!(
                        st.add_modifier.contains(ratatui::style::Modifier::BOLD),
                        "{s:?} star at {idx} should be bold: {st:?}"
                    );
                } else if ch != ' ' {
                    assert_eq!(st, Style::default(), "{s:?} char {ch:?} should stay plain");
                }
            }
        };
        for s in ["**", "****", "** **", "* *", "hi **** there"] {
            grey_stars(s);
        }
        // A real pair after an empty one keeps its own colour, and the
        // words after the empty pair stay plain.
        let s = "** ** and **bold** words";
        let styles = text_styles(&s.chars().collect::<Vec<char>>());
        assert_eq!(styles[0].fg, narr);
        let and_at = s.find("and").unwrap();
        assert!(styles[and_at..and_at + 3]
            .iter()
            .all(|st| *st == Style::default()));
        let bold_at = s.find("**bold**").unwrap();
        assert!(styles[bold_at..bold_at + 8].iter().all(|st| st
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)
            && st.fg == t.prose_color(false, false, false)));
        let s = "* * and *soft* words";
        let styles = text_styles(&s.chars().collect::<Vec<char>>());
        assert_eq!(styles[0].fg, narr);
        let soft_at = s.find("*soft*").unwrap();
        assert!(styles[soft_at..soft_at + 6].iter().all(|st| st.fg == narr));
        // A pair with content keeps its colour, spaces inside included.
        let s = "** bold **";
        assert!(text_styles(&s.chars().collect::<Vec<char>>())
            .iter()
            .all(
                |st| st.add_modifier.contains(ratatui::style::Modifier::BOLD)
                    && st.fg == t.prose_color(false, false, false)
            ));
    }

    #[test]
    fn wrapping_keeps_every_word() {
        let rows = wrap_rows("one two three", 8);
        assert_eq!(rows, vec!["one two", "three"]);
        assert_eq!(wrap_rows("", 5), vec![""]);
        // A space at the wrap boundary does not start the next row or
        // split the following word.
        assert_eq!(wrap_rows("hello world", 5), vec!["hello", "world"]);
        assert_eq!(wrap_rows("ab cd", 2), vec!["ab", "cd"]);
        // Trailing spaces dropped at a wrap point leave no blank final row.
        assert_eq!(wrap_rows("hello     ", 8), vec!["hello  "]);
        assert_eq!(wrap_rows("hi   ", 4), vec!["hi "]);
        assert_eq!(wrap_rows("   ", 2), vec!["  "]);
    }

    #[test]
    fn tail_cols_keeps_the_suffix_that_fits_in_columns() {
        assert_eq!(tail_cols("abcdef", 3), "def");
        assert_eq!(tail_cols("abc", 10), "abc");
        assert_eq!(tail_cols("abc", 0), "");
        // Wide characters are measured in display columns, not chars.
        assert_eq!(tail_cols("a\u{4e16}\u{754c}", 4), "\u{4e16}\u{754c}");
        assert_eq!(tail_cols("a\u{4e16}\u{754c}", 3), "\u{754c}");
        assert_eq!(tail_cols("a\u{4e16}b", 2), "b");
    }

    #[test]
    fn an_unclosed_quote_does_not_leak_across_a_blank_line() {
        let t = theme::current();
        let s = "\"unclosed\n\nplain words";
        let styles = text_styles(&s.chars().collect::<Vec<_>>());
        let plain = s.find("plain").unwrap(); // ASCII prefix, byte == char index
        for st in &styles[plain..] {
            assert_eq!(*st, Style::default(), "plain text after blank line");
        }
        assert_eq!(
            styles[0].fg,
            t.prose_color(false, true, false),
            "the opener keeps its speech colour"
        );
    }

    #[test]
    fn multi_backtick_code_spans_require_matching_fences() {
        let t = theme::current();
        let text = "``a`b``";
        let styles = text_styles(&text.chars().collect::<Vec<char>>());
        let code = t.code_bg();
        // All content of the double-backtick span (including the inner
        // single backtick) has the code background.
        for i in 2..7 {
            assert_eq!(styles[i].bg, Some(code), "char {i}: {:?}", styles[i]);
        }
    }
}
