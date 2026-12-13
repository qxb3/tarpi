//! How a chat message looks: markdown-ish styling of the prose, word
//! wrapping that keeps the styles, the name header, and the row between
//! messages. The colocations of the counters (for the mouse) are here too,
//! since they have to match what is drawn.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::text::{char_width, cols_of};
use crate::theme::{self, Header, Theme};

/// A character with the style it is drawn in.
pub type StyledChar = (char, Style);

/// Style of one char given the markdown state it sits in. The colours come
/// from the theme (the Default theme derives them from the terminal, the
/// Modern theme has its own). `quote_outer` says which one was opened first
/// when both are active.
fn mk_style(
    theme: &Theme,
    italic: bool,
    bold: bool,
    quote: bool,
    quote_outer: bool,
    code: bool,
) -> Style {
    let mut style = Style::default();
    // Narration is always bold, also when it sits inside speech. Speech is
    // not bold, also when it sits inside narration.
    if italic && !(quote && !quote_outer) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if let Some(c) = theme.prose_color(italic, quote, quote_outer) {
        style = style.fg(c);
    }
    if quote && (!italic || !quote_outer) {
        style = style.remove_modifier(Modifier::BOLD);
    }
    // Narration nested in speech (`"hello *you*"`) is always bold.
    if italic && quote && quote_outer {
        style = style.add_modifier(Modifier::BOLD);
    }
    if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if code {
        style = style.bg(theme.code_bg());
    }
    style
}

/// Length of the run of backticks starting at `from`.
fn tick_run(chars: &[char], from: usize) -> usize {
    chars[from..].iter().take_while(|&&c| c == '`').count()
}

/// Is there a closing run of exactly `n` backticks at or after `(li, from)`,
/// before the paragraph ends (a blank line)?
fn code_closer_ahead(lines: &[Vec<char>], li: usize, from: usize, n: usize) -> bool {
    for (k, line) in lines.iter().enumerate().skip(li) {
        if k > li && line.iter().all(|c| c.is_whitespace()) {
            return false;
        }
        let mut j = if k == li { from } else { 0 };
        while j < line.len() {
            if line[j] == '`' {
                let run = tick_run(line, j);
                if run == n {
                    return true;
                }
                j += run;
            } else {
                j += 1;
            }
        }
    }
    false
}

/// Is there a closing `*` (or `**` when `double`) at or after `(li, from)`,
/// before the paragraph ends (a blank line)?
fn closer_ahead(lines: &[Vec<char>], li: usize, from: usize, double: bool) -> bool {
    for (k, line) in lines.iter().enumerate().skip(li) {
        if k > li && line.iter().all(|c| c.is_whitespace()) {
            return false;
        }
        let mut j = if k == li { from } else { 0 };
        while j < line.len() {
            if line[j] == '*' {
                let dbl = j + 1 < line.len() && line[j + 1] == '*';
                if !double || dbl {
                    return true;
                }
                j += if dbl { 2 } else { 1 };
            } else {
                j += 1;
            }
        }
    }
    false
}

/// Split text into lines of styled chars. `*italic*` and `**bold**` markers
/// are consumed; "quoted speech" is highlighted, similar to the web UI.
///
/// Like markdown, styles never leak past the end of a paragraph, and a `*`
/// that cannot open or close anything (`2 * 3`, a `* ` bullet, an unclosed
/// `*`) is shown as a plain asterisk instead of colouring the rest of the
/// message. Control characters (a stray `\r`, escape sequences) are dropped
/// because they would corrupt the terminal.
pub fn style_text(text: &str) -> Vec<Vec<StyledChar>> {
    let theme = theme::current();
    let mut in_italic = false;
    let mut in_bold = false;
    let mut in_quote = false;
    // Inside `code` (the number of backticks that closes it, 0 = not in code):
    // everything is literal, on a lighter background.
    let mut code_ticks = 0usize;
    // Which of quote / italic was opened first (only read while both are on).
    let mut quote_outer = false;
    let mut lines: Vec<Vec<StyledChar>> = Vec::new();

    let raw_lines: Vec<Vec<char>> = text
        .split('\n')
        .map(|l| {
            l.replace('\t', "    ")
                .chars()
                .filter(|c| !c.is_control())
                .collect::<Vec<char>>()
        })
        .collect();

    for (li, chars) in raw_lines.iter().enumerate() {
        if chars.iter().all(|c| c.is_whitespace()) {
            in_italic = false;
            in_bold = false;
            in_quote = false;
            code_ticks = 0;
        }
        let mut line: Vec<StyledChar> = Vec::new();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if c == '`' {
                let n = tick_run(chars, i);
                let is_marker = if code_ticks > 0 {
                    n == code_ticks
                } else {
                    code_closer_ahead(&raw_lines, li, i + n, n)
                };
                if is_marker {
                    code_ticks = if code_ticks > 0 { 0 } else { n };
                } else {
                    let st = mk_style(
                        &theme,
                        in_italic,
                        in_bold,
                        in_quote,
                        quote_outer,
                        code_ticks > 0,
                    );
                    for _ in 0..n {
                        line.push(('`', st));
                    }
                }
                i += n;
                continue;
            }
            if code_ticks > 0 {
                line.push((
                    c,
                    mk_style(&theme, in_italic, in_bold, in_quote, quote_outer, true),
                ));
                i += 1;
                continue;
            }
            // A `{{macro}}` is one token: the braces and what is between them
            // are drawn in the primary colour, and a `*` or `"` inside one
            // never changes the prose's styles.
            if c == '{' && i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(rel) = chars[i + 2..].windows(2).position(|w| w == ['}', '}']) {
                    let end = i + 2 + rel + 2;
                    let st = theme.macro_style();
                    for &mc in &chars[i..end] {
                        line.push((mc, st));
                    }
                    i = end;
                    continue;
                }
            }
            if c == '*' {
                let double = i + 1 < chars.len() && chars[i + 1] == '*';
                let w = if double { 2 } else { 1 };
                let prev_ws = i == 0 || chars[i - 1].is_whitespace();
                let next_ws = i + w >= chars.len() || chars[i + w].is_whitespace();
                let active = if double { in_bold } else { in_italic };
                let is_marker = if active {
                    !prev_ws
                } else {
                    !next_ws && closer_ahead(&raw_lines, li, i + w, double)
                };
                if is_marker {
                    if double {
                        in_bold = !in_bold;
                    } else {
                        if !in_italic {
                            quote_outer = in_quote;
                        }
                        in_italic = !in_italic;
                    }
                } else {
                    let st = mk_style(&theme, in_italic, in_bold, in_quote, quote_outer, false);
                    for _ in 0..w {
                        line.push(('*', st));
                    }
                }
                i += w;
                continue;
            }

            let is_quote_char = c == '"' || c == '\u{201C}' || c == '\u{201D}';
            let mut closes_quote = false;
            if is_quote_char {
                if c == '"' {
                    if in_quote {
                        closes_quote = true;
                    } else {
                        in_quote = true;
                        quote_outer = !in_italic;
                    }
                } else if c == '\u{201C}' {
                    in_quote = true;
                    quote_outer = !in_italic;
                } else {
                    closes_quote = true;
                }
            }

            line.push((
                c,
                mk_style(&theme, in_italic, in_bold, in_quote, quote_outer, false),
            ));
            if closes_quote {
                in_quote = false;
            }
            i += 1;
        }
        lines.push(line);
    }
    lines
}

fn trim_trailing_spaces(line: &mut Vec<StyledChar>) {
    while let Some((c, _)) = line.last() {
        if *c == ' ' {
            line.pop();
        } else {
            break;
        }
    }
}

/// Greedy word wrap that keeps per-character styles.
fn wrap_styled(chars: &[StyledChar], width: usize) -> Vec<Vec<StyledChar>> {
    let width = width.max(1);
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut cur: Vec<StyledChar> = Vec::new();
    let mut cur_w = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        let is_space = chars[i].0 == ' ';
        let mut j = i;
        while j < chars.len() && (chars[j].0 == ' ') == is_space {
            j += 1;
        }
        let token = &chars[i..j];
        let tw: usize = token.iter().map(|(c, _)| char_width(*c)).sum();

        if is_space {
            if cur_w + tw <= width {
                cur.extend_from_slice(token);
                cur_w += tw;
            } else {
                // Spaces at a wrap point are dropped.
                out.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
        } else if cur_w + tw <= width {
            cur.extend_from_slice(token);
            cur_w += tw;
        } else if tw <= width {
            trim_trailing_spaces(&mut cur);
            out.push(std::mem::take(&mut cur));
            cur.extend_from_slice(token);
            cur_w = tw;
        } else {
            // A single word wider than the screen: break it by character.
            if !cur.is_empty() {
                trim_trailing_spaces(&mut cur);
                out.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            for &(c, s) in token {
                let cw = char_width(c);
                if cur_w + cw > width && !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                cur.push((c, s));
                cur_w += cw;
            }
        }
        i = j;
    }
    out.push(cur);
    out
}

fn chars_to_line(chars: &[StyledChar]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut cur_style = Style::default();
    let mut started = false;
    for &(c, s) in chars {
        if started && s != cur_style {
            spans.push(Span::styled(std::mem::take(&mut buf), cur_style));
        }
        cur_style = s;
        started = true;
        buf.push(c);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur_style));
    }
    Line::from(spans)
}

/// Text of the branch counter in the first message's header, `summary branch 1/2`.
/// (Not a swipe: `‹n/m›` is for swipes and greetings.)
fn branch_text(cur: usize, total: usize) -> String {
    format!("summary branch {}/{total}", cur + 1)
}

/// Columns (relative to the message area) that count as a tap on the
/// branch counter in the first message's header row, with two columns each
/// side like `swipe_zone`. Counters start at column 2 (their two-space
/// prefix; no name is shown any more).
pub fn branch_zone(cur: usize, total: usize) -> (usize, usize) {
    let start: usize = 2;
    let counter = branch_text(cur, total).chars().count();
    (start.saturating_sub(2), start + counter + 2)
}

/// Columns (relative to the message area) that count as a tap on the
/// `‹n/m›` swipe counter in a message header: the counter itself plus two
/// columns each side, so a fingertip can hit it. `branch` is the branch
/// counter that sits before it, if any.
pub fn swipe_zone(cur: usize, total: usize, branch: Option<(usize, usize)>) -> (usize, usize) {
    let counter = format!("\u{2039}{}/{}\u{203A}", cur + 1, total)
        .chars()
        .count();
    let mut start = 2;
    if let Some((bc, bt)) = branch {
        start += branch_text(bc, bt).chars().count() + 2;
    }
    (start.saturating_sub(2), start + counter + 2)
}

/// Shade `lines` as a panel like the composer: `bg` across the full width
/// (a span's own background, e.g. inline code, is kept), a blank row above
/// and below inside it, and trailing padding out to `width` so the fill
/// reaches both edges. The caller has already left the side padding in the
/// lines themselves. With `rail`, the first span of each line is the rail
/// in its own column (the composer's `┃`, on the terminal's background):
/// it is left unshaded, and the blank rows carry it too, so the rail runs
/// the panel's full height.
fn panel_block(
    lines: Vec<Line<'static>>,
    width: usize,
    bg: Color,
    rail: Option<Style>,
) -> Vec<Line<'static>> {
    let blank = || match rail {
        Some(style) => Line::from(vec![
            Span::styled("\u{2503}", style),
            Span::styled(
                " ".repeat(width.saturating_sub(1)),
                Style::default().bg(bg),
            ),
        ]),
        None => Line::from(Span::styled(
            " ".repeat(width),
            Style::default().bg(bg),
        )),
    };
    let mut out = vec![blank()];
    for line in lines {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cols = 0usize;
        for (i, mut span) in line.spans.into_iter().enumerate() {
            if !(rail.is_some() && i == 0) && span.style.bg.is_none() {
                span.style.bg = Some(bg);
            }
            cols += cols_of(&span.content);
            spans.push(span);
        }
        if cols < width {
            spans.push(Span::styled(
                " ".repeat(width - cols),
                Style::default().bg(bg),
            ));
        }
        let mut l = Line::from(spans);
        if rail.is_none() {
            l.style = Style::default().bg(bg);
        }
        out.push(l);
    }
    out.push(blank());
    out
}

/// Render one chat message: the wrapped body, and the row that separates
/// it from the next message: a faint line of `sep` (config
/// `msg_seperator`), or an empty row when that is `None`. No message shows
/// a name (neither yours nor the character's); the character's messages
/// keep a header row only for their counters (swipe, branch), when there
/// are any. The Modern theme has no rules: a
/// blank row separates messages (except between two of the character's
/// messages in a row, where the caller passes the configured separator),
/// and both sides share one two-column
/// gutter — the character's lines are indented by two columns, and yours
/// sit in a shaded panel like the composer (a `┃` rail in its own column
/// outside the panel, the panel colour across the rest of the width, a
/// blank row above and below the text inside it, and two columns of
/// padding at both sides inside it).
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn message_lines(
    is_user: bool,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    highlight: bool,
    sep: Option<char>,
) -> Vec<Line<'static>> {
    message_lines_inner(is_user, text, width, swipe, branch, streaming, highlight, sep, &[], &[]).0
}

/// [`message_lines`] with extra colour/dim ranges over the text's
/// characters (counting every char except `\n` as one position and `\t`
/// as four), as produced by `regexscript::html_to_text` for RP-preset
/// display transforms (dialogue colour, dimmed tracker cards), and
/// `mid` lines (a thinking block) drawn between the counter header and
/// the body. Returns the lines and how many of them precede the body
/// (the header row, for locating the mid lines).
#[allow(clippy::too_many_arguments)]
pub fn message_lines_colored(
    is_user: bool,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    highlight: bool,
    sep: Option<char>,
    colors: &[crate::regexscript::TextRange],
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize) {
    message_lines_inner(is_user, text, width, swipe, branch, streaming, highlight, sep, colors, mid)
}

/// Recolour styled chars whose plain-text position falls in a range.
/// The walk is parallel: styled chars are the plain chars minus consumed
/// markdown markers, so a plain char with no styled counterpart prints
/// nothing (its position simply passes).
fn apply_colors(
    text: &str,
    paras: &mut [Vec<StyledChar>],
    colors: &[crate::regexscript::TextRange],
) {
    use crate::regexscript::TextRangeKind;
    let theme = theme::current();
    let mut styled: Vec<&mut StyledChar> = paras.iter_mut().flat_map(|l| l.iter_mut()).collect();
    let mut si = 0usize;
    let mut pos = 0usize;
    let paint = |sc: &mut StyledChar, pos: usize| {
        for (s, e, kind) in colors {
            if pos >= *s && pos < *e {
                match kind {
                    TextRangeKind::Fg(c) => sc.1 = sc.1.fg(*c),
                    TextRangeKind::Dim => {
                        sc.1 = sc.1.fg(theme.muted).add_modifier(Modifier::DIM)
                    }
                }
            }
        }
    };
    for c in text.chars() {
        if c == '\n' {
            continue;
        }
        if c == '\t' {
            for _ in 0..4 {
                if si < styled.len() && styled[si].0 == ' ' {
                    paint(styled[si], pos);
                    si += 1;
                }
                pos += 1;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        if si < styled.len() && styled[si].0 == c {
            paint(styled[si], pos);
            si += 1;
        }
        pos += 1;
    }
}

/// The body of [`message_lines`], with optional colour ranges (see
/// [`message_lines_colored`]).
#[allow(clippy::too_many_arguments)]
fn message_lines_inner(
    is_user: bool,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    highlight: bool,
    sep: Option<char>,
    colors: &[crate::regexscript::TextRange],
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize) {
    let theme = theme::current();
    let dim = theme.muted_style();
    let modern = theme.header == Header::Plain;
    // Your messages in the Modern theme sit in a shaded panel (see below),
    // with the rail in its own column outside it like the composer's; the
    // character's lines are indented by two columns.
    let panel_user = modern && is_user;
    let rail_style = Style::default().fg(if highlight {
        theme.success
    } else {
        theme.accent
    });
    // No name header on any message (neither yours nor the character's):
    // the character's keep a header row only when a counter has something
    // to say. Nothing marks a stream in progress: the reply just grows.
    let mut out: Vec<Line<'static>> = Vec::new();
    if !is_user {
        let mut header: Vec<Span<'static>> = Vec::new();
        if let Some((cur, total)) = branch {
            // Quiet metadata, like the swipe counter beside it.
            header.push(Span::styled(
                format!("  {}", branch_text(cur, total)),
                Style::default().fg(theme.muted),
            ));
        }
        if let Some((cur, total)) = swipe {
            if total > 1 {
                header.push(Span::styled(
                    format!("  \u{2039}{}/{}\u{203A}", cur + 1, total),
                    dim,
                ));
            }
        }
        if !header.is_empty() {
            out.push(Line::from(header));
        }
    }
    let header_len = out.len();
    // The character's lines give up two columns on the left; yours give up
    // the rail's column plus two inside the panel (and two on the right).
    let indent = modern;
    let body_w = if panel_user {
        width.saturating_sub(5)
    } else if indent {
        width.saturating_sub(2)
    } else {
        width
    };
    let mut body: Vec<Line<'static>> = mid.to_vec();
    if text.is_empty() && !streaming {
        body.push(Line::from(Span::styled("(empty message)".to_string(), dim)));
    } else {
        let mut paras = style_text(text);
        if !colors.is_empty() {
            apply_colors(text, &mut paras, colors);
        }
        for para in &paras {
            for wrapped in wrap_styled(para, body_w) {
                body.push(chars_to_line(&wrapped));
            }
        }
    }
    if indent {
        for line in body {
            let mut spans = if panel_user {
                vec![Span::styled("\u{2503}", rail_style), Span::raw("  ")]
            } else {
                vec![Span::raw("  ")]
            };
            spans.extend(line.spans);
            out.push(Line::from(spans));
        }
    } else {
        out.extend(body);
    }
    if panel_user {
        out = panel_block(out, width, theme.panel_bg, Some(rail_style));
    }
    // The row under this message: the configured separator line when the
    // caller passed one (every message in the Default theme; in the Modern
    // one only between two LLM messages in a row), else a blank row.
    out.push(match sep {
        Some(c) => {
            // A wide character takes two columns: fewer of them fill the row.
            let cols = c.width().unwrap_or(1).max(1);
            Line::from(Span::styled(
                c.to_string().repeat((width.max(1) / cols).max(1)),
                Style::default().fg(theme.faint),
            ))
        }
        _ => Line::from(""),
    });
    (out, header_len)
}

#[cfg(test)]
mod separator_tests {
    use super::*;

    fn last(sep: Option<char>, width: usize) -> String {
        let lines = message_lines(false, "hi", width, None, None, false, false, sep);
        lines
            .last()
            .unwrap()
            .spans
            .iter()
            .map(|s| s.content.to_string())
            .collect()
    }

    #[test]
    fn the_row_under_a_message_is_the_chosen_character_or_empty() {
        assert_eq!(last(Some('\u{254C}'), 5), "\u{254C}".repeat(5));
        assert_eq!(last(Some('='), 3), "===");
        assert_eq!(last(None, 5), "");
        // A message is the same height either way.
        let a = message_lines(false, "hi", 5, None, None, false, false, Some('-'));
        let b = message_lines(false, "hi", 5, None, None, false, false, None);
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn a_wide_character_fills_the_row_without_overflowing() {
        // two columns each: five fit in ten, and four in nine
        assert_eq!(last(Some('\u{ff5c}'), 10).chars().count(), 5);
        assert_eq!(last(Some('\u{ff5c}'), 9).chars().count(), 4);
    }

    #[test]
    fn the_swipe_counter_sits_at_the_indent() {
        // No name any more: the counter's two-space prefix puts its glyphs
        // at column 2, with two columns of tap room either side.
        let (s, e) = swipe_zone(0, 3, None);
        assert_eq!((s, e), (0, 9));
        // With a branch counter before it, both shift right by its width
        // ("summary branch 1/2" plus its two-space prefix).
        let (s, e) = swipe_zone(0, 3, Some((0, 2)));
        assert_eq!(s, 20);
        assert_eq!(e, s + 2 + 5 + 2);
    }

    #[test]
    fn a_streaming_message_has_no_ellipsis_row() {
        // Nothing marks a stream in progress: the reply just grows.
        let lines = message_lines(false, "hi there", 40, None, None, true, false, None);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains('\u{2026}'), "ellipsis shown: {text:?}");
        assert_eq!(lines.len(), 2, "body + separator only: {text:?}");
    }

    #[test]
    fn no_message_shows_a_name() {
        // Neither side: a plain message is just its body (and the separator
        // row), no name header above it.
        for is_user in [false, true] {
            let lines = message_lines(is_user, "hello there", 40, None, None, false, false, None);
            let text: String = lines
                .iter()
                .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!text.contains("Tarpi"), "name shown for is_user={is_user}: {text:?}");
            assert!(text.contains("hello there"), "{text:?}");
            if !is_user {
                assert_eq!(lines.len(), 2, "body + separator, no header: {text:?}");
            }
        }
    }
}
