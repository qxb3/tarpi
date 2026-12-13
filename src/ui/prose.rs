//! How a chat message looks: markdown-ish styling of the prose, word
//! wrapping that keeps the styles, the name header, and the row between
//! messages. The colocations of the counters (for the mouse) are here too,
//! since they have to match what is drawn.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::text::{char_width, cols_of};
use crate::theme::{self, Theme};

/// A character with the style it is drawn in.
pub type StyledChar = (char, Style);

/// Style of one char given the markdown state it sits in. The colours come
/// from the theme (derived from the terminal). `quote_outer` says which one was opened first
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

/// Columns the name badge (` {name} `) takes in a header row.
fn name_span_width(name: &str) -> usize {
    cols_of(name) + 2
}

/// Columns (relative to the message area) that count as a tap on the
/// branch counter in the first message's header row, with two columns each
/// side like `swipe_zone`. The counter sits right after the name badge.
pub fn branch_zone(name: &str, cur: usize, total: usize) -> (usize, usize) {
    let start: usize = name_span_width(name);
    let counter = branch_text(cur, total).chars().count();
    (start.saturating_sub(2), start + counter + 2)
}

/// Columns (relative to the message area) that count as a tap on the
/// `‹n/m›` swipe counter in a message header: the counter itself plus two
/// columns each side, so a fingertip can hit it. `branch` is the branch
/// counter that sits before it, if any.
pub fn swipe_zone(
    name: &str,
    cur: usize,
    total: usize,
    branch: Option<(usize, usize)>,
) -> (usize, usize) {
    let counter = format!("\u{2039}{}/{}\u{203A}", cur + 1, total)
        .chars()
        .count();
    let mut start = name_span_width(name);
    if let Some((bc, bt)) = branch {
        start += branch_text(bc, bt).chars().count() + 2;
    }
    (start.saturating_sub(2), start + counter + 2)
}

/// Render one chat message: the wrapped body, and the row that separates
/// it from the next message: a faint line of `sep` (config
/// `msg_seperator`), or an empty row when that is `None`. Every message
/// heads with its speaker's name badge (branch/swipe counters beside
/// the character's when it has any), a blank line under the header.
/// Nothing marks a stream in progress: the reply grows.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn message_lines(
    is_user: bool,
    name: &str,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    _highlight: bool,
    sep: Option<char>,
) -> Vec<Line<'static>> {
    message_lines_inner(is_user, name, text, width, swipe, branch, streaming, _highlight, sep, &[], &[]).0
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
    name: &str,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    _highlight: bool,
    sep: Option<char>,
    colors: &[crate::regexscript::TextRange],
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize) {
    message_lines_inner(is_user, name, text, width, swipe, branch, streaming, _highlight, sep, colors, mid)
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

/// Strip HTML tags and Markdown markup from `text`, keeping the words:
/// display-only (`hide_markup` in `/formatting`). The stored message is
/// untouched — editing it still shows the raw markup. Markup blocks
/// (HTML comments, `<style>`/`<script>`, `<details>`/tracker panels) are
/// hidden whole, contents included; fences keep their code lines;
/// unmatched delimiters stay literal.
pub fn strip_markup(text: &str) -> String {
    strip_markdown(&strip_html_tags(text))
}

/// Index just past the matching `</name>` for an element whose contents
/// start at `from` (nested same-name elements counted), else `None`.
fn skip_element(chars: &[char], from: usize, name: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = from;
    while i < chars.len() {
        if chars[i] == '<' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next.is_ascii_alphabetic() || next == '/' {
                let closing = next == '/';
                let name_start = i + if closing { 2 } else { 1 };
                let mut j = name_start;
                while j < chars.len() && chars[j].is_ascii_alphanumeric() {
                    j += 1;
                }
                let tag_name: String =
                    chars[name_start..j].iter().collect::<String>().to_lowercase();
                if let Some(rel) = chars[i..].iter().position(|&x| x == '>') {
                    let after = i + rel + 1;
                    if tag_name == name {
                        let self_closing = after >= i + 2 && chars[after - 2] == '/';
                        if closing {
                            depth -= 1;
                            if depth == 0 {
                                return Some(after);
                            }
                        } else if !self_closing {
                            depth += 1;
                        }
                    }
                    i = after;
                    continue;
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

/// Drop HTML tags (keeping their text), drop whole markup blocks —
/// comments, `<style>`/`<script>`, `<details>` panels and elements
/// classed/id'd as a tracker, contents included — and decode the common
/// entities. A `<` that does not start a tag name stays literal.
fn strip_html_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' && i + 1 < chars.len() {
            if chars[i..].starts_with(&['<', '!', '-', '-']) {
                match crate::regexscript::find_seq(&chars, i + 4, &['-', '-', '>']) {
                    Some(end) => {
                        i = end + 3;
                        continue;
                    }
                    None => break,
                }
            }
            let next = chars[i + 1];
            if next.is_ascii_alphabetic() || next == '/' || next == '?' {
                let closing = next == '/';
                let name_start = i + if closing { 2 } else { 1 };
                let mut j = name_start;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric()) {
                    j += 1;
                }
                let name: String = chars[name_start..j].iter().collect::<String>().to_lowercase();
                match chars[i..].iter().position(|&x| x == '>') {
                    Some(rel) => {
                        let after = i + rel + 1;
                        let tag_text: String =
                            chars[i..after].iter().collect::<String>().to_lowercase();
                        let self_closing = after >= i + 2 && chars[after - 2] == '/';
                        // Markup blocks are hidden whole, contents and
                        // all; inline tags only lose the tag itself.
                        let drop_contents = !closing
                            && !self_closing
                            && (name == "style"
                                || name == "script"
                                || name == "details"
                                || (tag_text.contains("tracker")
                                    && (tag_text.contains("class=")
                                        || tag_text.contains("id="))));
                        if drop_contents {
                            match skip_element(&chars, after, &name) {
                                Some(end) => i = end,
                                None => break,
                            }
                        } else {
                            i = after;
                        }
                        continue;
                    }
                    None => break,
                }
            }
        }
        if c == '&' {
            if let Some((decoded, used)) = crate::regexscript::decode_entity(&chars[i..]) {
                out.push_str(&decoded);
                i += used;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Strip Markdown line markers (headings, quotes, lists, rules, fences)
/// and then inline markup (emphasis, code, links) from each line. Blank
/// lines left behind by removed markup blocks (a tracker comment at the
/// top of a reply, say) are tidied away: no leading/trailing blank lines,
/// and a run of blanks collapses to one — genuine paragraph breaks and
/// blank lines inside a code fence are kept.
fn strip_markdown(text: &str) -> String {
    // (line, inside a code fence)
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            out.push((line.to_string(), true));
            continue;
        }
        let mut l: &str = line;
        // Blockquote(s).
        loop {
            let t = l.trim_start();
            if let Some(rest) = t.strip_prefix('>') {
                l = rest.strip_prefix(' ').unwrap_or(rest);
            } else {
                break;
            }
        }
        // Heading.
        let hashes = l.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && l.chars().nth(hashes) == Some(' ') {
            l = &l[hashes + 1..];
        }
        // Horizontal rule: a line of only -, * or _ (3+).
        let compact: String = l.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() >= 3
            && (compact.chars().all(|c| c == '-')
                || compact.chars().all(|c| c == '*')
                || compact.chars().all(|c| c == '_'))
        {
            out.push((String::new(), false));
            continue;
        }
        // List marker (bullet or numbered), keeping any indent's text.
        let lead_end = l.len() - l.trim_start().len();
        let rest = &l[lead_end..];
        let after_marker: Option<&str> = if rest.starts_with("- ")
            || rest.starts_with("* ")
            || rest.starts_with("+ ")
        {
            Some(&rest[2..])
        } else {
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
                Some(&rest[digits + 2..])
            } else {
                None
            }
        };
        let l = after_marker.unwrap_or(l);
        out.push((strip_inline(l), false));
    }
    // Tidy the blank lines removed markup left behind.
    let mut tidied: Vec<String> = Vec::new();
    for (line, in_code) in out {
        if !in_code && line.trim().is_empty() {
            // Leading blanks, and a second blank in a run, leave nothing.
            if tidied.is_empty() || tidied.last().is_some_and(|l| l.trim().is_empty()) {
                continue;
            }
            tidied.push(String::new());
        } else {
            tidied.push(line);
        }
    }
    while tidied.last().is_some_and(|l| l.trim().is_empty()) {
        tidied.pop();
    }
    tidied.join("\n")
}

/// Remove inline Markdown from one line: emphasis/strikethrough/code
/// delimiters and link destinations go, their text stays. Unmatched
/// delimiters and intraword `_` stay literal.
fn strip_inline(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    // Find the next occurrence of `delim` at or after `from`.
    let find_delim = |chars: &[char], from: usize, delim: &[char]| -> Option<usize> {
        if delim.is_empty() || chars.len() < delim.len() {
            return None;
        }
        (from..=chars.len() - delim.len()).find(|&k| &chars[k..k + delim.len()] == delim)
    };
    while i < chars.len() {
        let c = chars[i];
        // Escaped punctuation: `\*` shows as `*`.
        if c == '\\'
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_punctuation()
        {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        // Image / link: [text](url) -> text, ![alt](url) -> alt.
        let bracket = if c == '[' {
            Some(i)
        } else if c == '!' && chars.get(i + 1) == Some(&'[') {
            Some(i + 1)
        } else {
            None
        };
        if let Some(open) = bracket {
            let close = find_delim(&chars, open + 1, &[']']);
            let linked = close.and_then(|cl| {
                if chars.get(cl + 1) == Some(&'(') {
                    find_delim(&chars, cl + 2, &[')']).map(|end| (cl, end))
                } else {
                    None
                }
            });
            if let Some((cl, end)) = linked {
                let inner: String = chars[open + 1..cl].iter().collect();
                out.push_str(&strip_inline(&inner));
                i = end + 1;
                continue;
            }
        }
        // Code span: a run of backticks closes only on the same-length run.
        if c == '`' {
            let mut run = 1usize;
            while i + run < chars.len() && chars[i + run] == '`' {
                run += 1;
            }
            let delim: Vec<char> = vec!['`'; run];
            match find_delim(&chars, i + run, &delim) {
                Some(end) => {
                    out.extend(&chars[i + run..end]);
                    i = end + run;
                }
                None => {
                    out.extend(&chars[i + run..]);
                    i = chars.len();
                }
            }
            continue;
        }
        // Emphasis / strikethrough delimiters.
        let (delim, dlen): (Vec<char>, usize) = if chars[i..].starts_with(&['*', '*']) {
            (vec!['*', '*'], 2)
        } else if chars[i..].starts_with(&['_', '_']) {
            (vec!['_', '_'], 2)
        } else if chars[i..].starts_with(&['~', '~']) {
            (vec!['~', '~'], 2)
        } else if c == '*' {
            (vec!['*'], 1)
        } else if c == '_' {
            // Intraword underscores (snake_case) are literal, not markup.
            let prev_ok = i == 0 || !chars[i - 1].is_alphanumeric();
            if !prev_ok {
                out.push(c);
                i += 1;
                continue;
            }
            (vec!['_'], 1)
        } else {
            out.push(c);
            i += 1;
            continue;
        };
        match find_delim(&chars, i + dlen, &delim) {
            Some(end) => {
                // For single `_`, the closer must not be intraword either.
                let after = chars.get(end + dlen);
                if dlen == 1 && delim[0] == '_' && after.is_some_and(|c| c.is_alphanumeric()) {
                    out.push(c);
                    i += 1;
                    continue;
                }
                let inner: String = chars[i + dlen..end].iter().collect();
                out.push_str(&strip_inline(&inner));
                i = end + dlen;
            }
            None => {
                out.extend(&delim);
                i += dlen;
            }
        }
    }
    out
}

/// The body of [`message_lines`], with optional colour ranges (see
/// [`message_lines_colored`]).
#[allow(clippy::too_many_arguments)]
fn message_lines_inner(
    is_user: bool,
    name: &str,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    _highlight: bool,
    sep: Option<char>,
    colors: &[crate::regexscript::TextRange],
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize) {
    let theme = theme::current();
    let dim = theme.muted_style();
    // The name header: every message carries its speaker's badge — the
    // persona's on yours, the character's on a reply, with its swipe /
    // branch counters beside it when it has any. A blank line under the
    // header sets it off from what follows (thinking or body). Nothing
    // marks a stream in progress: the reply just grows.
    let mut out: Vec<Line<'static>> = Vec::new();
    {
        let mut header: Vec<Span<'static>> = vec![Span::styled(
            format!(" {name} "),
            Style::default()
                .fg(theme.badge_fg)
                .bg(theme.badge_bg)
                .add_modifier(Modifier::BOLD),
        )];
        if !is_user {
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
        }
        if !header.is_empty() {
            out.push(Line::from(header));
            // A blank line under the name/counters, so the block below it
            // (thinking or body) does not crowd the header.
            out.push(Line::from(""));
        }
    }
    let header_len = out.len();
    let body_w = width;
    let mut body: Vec<Line<'static>> = mid.to_vec();
    if !mid.is_empty() {
        // A blank line under the thinking block, before the body.
        body.push(Line::from(""));
    }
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
    out.extend(body);
    // The row under this message: the configured separator line when the
    // caller passed one (every message), else a blank row.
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
        let lines = message_lines(false, "Tarpi", "hi", width, None, None, false, false, sep);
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
        let a = message_lines(false, "Tarpi", "hi", 5, None, None, false, false, Some('-'));
        let b = message_lines(false, "Tarpi", "hi", 5, None, None, false, false, None);
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn a_wide_character_fills_the_row_without_overflowing() {
        // two columns each: five fit in ten, and four in nine
        assert_eq!(last(Some('\u{ff5c}'), 10).chars().count(), 5);
        assert_eq!(last(Some('\u{ff5c}'), 9).chars().count(), 4);
    }

    #[test]
    fn the_swipe_counter_sits_after_the_name_badge() {
        // The name badge (" Tarpi ", 7 columns) comes first, then the
        // counter's two-space prefix, then the glyphs — with two columns
        // of tap room either side.
        let (s, e) = swipe_zone("Tarpi", 0, 3, None);
        assert_eq!((s, e), (5, 14));
        // With a branch counter between the name and the swipe counter,
        // both shift right by its width ("summary branch 1/2" plus its
        // two-space prefix).
        let (s, e) = swipe_zone("Tarpi", 0, 3, Some((0, 2)));
        assert_eq!(s, 25);
        assert_eq!(e, s + 2 + 5 + 2);
        // The branch counter itself sits right after the badge.
        let (s, e) = branch_zone("Tarpi", 0, 2);
        assert_eq!((s, e), (5, 7 + 18 + 2));
    }

    #[test]
    fn the_name_badge_shows_always_and_beside_the_swipe_counter() {
        let lines = message_lines(false, "Mirei", "hello there", 40, Some((0, 2)), None, false, false, None);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(" Mirei "), "name badge beside the counter: {text:?}");
        assert!(text.contains("\u{2039}1/2\u{203a}"), "counter present: {text:?}");
        assert!(text.find("Mirei").unwrap() < text.find("\u{2039}").unwrap(), "name before counter: {text:?}");
        // No counter (a plain reply, the second and later ones included):
        // the badge still heads the message, with its blank line.
        let lines = message_lines(false, "Mirei", "hello there", 40, None, None, false, false, None);
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], " Mirei ", "badge without a counter: {rows:?}");
        assert_eq!(rows[1], "", "blank line below the badge: {rows:?}");
        assert_eq!(rows[2], "hello there");
        assert_eq!(lines.len(), 4, "header + blank + body + separator: {rows:?}");
    }

    #[test]
    fn a_streaming_message_has_no_ellipsis_row() {
        // Nothing marks a stream in progress: the reply just grows.
        let lines = message_lines(false, "Tarpi", "hi there", 40, None, None, true, false, None);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains('\u{2026}'), "ellipsis shown: {text:?}");
        assert_eq!(lines.len(), 4, "badge + blank + body + separator: {text:?}");
    }

    #[test]
    fn every_message_heads_with_its_speakers_badge() {
        // Both sides: a plain message heads with its speaker's badge and
        // the blank line under it — not only the first (greeting) card,
        // whose swipe counter used to be the only way a badge showed.
        let lines = message_lines(false, "Tarpi", "hello there", 40, None, None, false, false, None);
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], " Tarpi ", "character badge header: {rows:?}");
        assert_eq!(rows[1], "", "blank line below the character badge: {rows:?}");
        assert_eq!(rows[2], "hello there");
        assert_eq!(lines.len(), 4, "header + blank + body + separator: {rows:?}");

        let lines = message_lines(true, "Boo", "hello there", 40, None, None, false, false, None);
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], " Boo ", "persona badge header: {rows:?}");
        assert_eq!(rows[1], "", "blank line below the persona badge: {rows:?}");
        assert_eq!(rows[2], "hello there", "body under the blank: {rows:?}");
        assert_eq!(lines.len(), 4, "header + blank + body + separator: {rows:?}");
    }

    fn row_text(l: &Line<'static>) -> String {
        l.spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn a_blank_line_sits_below_the_name_header_and_below_thinking() {
        // Name badge + counter, a blank line, the thinking block, a blank
        // line, then the body — so neither crowds the rows above it.
        let mid = vec![Line::from("thinking\u{2026}"), Line::from("  a thought")];
        let (lines, header_len) = message_lines_colored(
            false,
            "Mirei",
            "hello there",
            40,
            Some((0, 2)),
            None,
            false,
            false,
            None,
            &[],
            &mid,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert!(rows[0].contains(" Mirei "), "header row first: {rows:?}");
        assert_eq!(rows[1], "", "blank line below the header: {rows:?}");
        assert_eq!(rows[2], "thinking\u{2026}", "thinking after the blank: {rows:?}");
        assert_eq!(rows[3], "  a thought");
        assert_eq!(rows[4], "", "blank line below the thinking: {rows:?}");
        assert_eq!(rows[5], "hello there", "body last: {rows:?}");
        // header_len still points at the first thinking row, which is
        // where clicks on the thinking block are matched.
        assert_eq!(header_len, 2);
        // No counter: the badge alone still heads the message (header +
        // blank), and thinking still gets its blank line below it.
        let (lines, header_len) = message_lines_colored(
            false,
            "Mirei",
            "hello there",
            40,
            None,
            None,
            false,
            false,
            None,
            &[],
            &mid,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(header_len, 2);
        assert_eq!(rows[0], " Mirei ", "badge first: {rows:?}");
        assert_eq!(rows[1], "", "blank line below the badge: {rows:?}");
        assert_eq!(rows[2], "thinking\u{2026}", "thinking after the blank: {rows:?}");
        assert_eq!(rows[4], "", "blank line below the thinking: {rows:?}");
        assert_eq!(rows[5], "hello there");
    }

    #[test]
    fn strip_markup_keeps_the_words_and_drops_the_markup() {
        // HTML: tags go (text stays), comments and style/script contents
        // go whole, entities decode.
        assert_eq!(strip_markup("<b>Hello</b> <i>world</i>"), "Hello world");
        assert_eq!(strip_markup("a<!-- hidden -->b"), "ab");
        assert_eq!(strip_markup("a<style>.x{color:red}</style>b"), "ab");
        assert_eq!(strip_markup("a<script>var x=1;</script>b"), "ab");
        assert_eq!(strip_markup("fish &amp; chips &lt;3"), "fish & chips <3");
        assert_eq!(strip_markup("1 < 2 and 3 > 2"), "1 < 2 and 3 > 2");
        assert_eq!(strip_markup("<div>line<br>next</div>"), "linenext");
        // Markdown: block markers and inline delimiters go, words stay.
        assert_eq!(strip_markup("# Title\n\nSome **bold** and *italic* text."), "Title\n\nSome bold and italic text.");
        assert_eq!(strip_markup("- one\n- two"), "one\ntwo");
        assert_eq!(strip_markup("1. one\n2. two"), "one\ntwo");
        assert_eq!(strip_markup("> quoted words"), "quoted words");
        assert_eq!(strip_markup("---"), "");
        assert_eq!(strip_markup("see [the docs](https://example.com) now"), "see the docs now");
        assert_eq!(strip_markup("run `make test` now"), "run make test now");
        assert_eq!(strip_markup("```rust\nlet x = 1;\n```"), "let x = 1;");
        assert_eq!(strip_markup("**unclosed"), "**unclosed");
        assert_eq!(strip_markup("snake_case stays"), "snake_case stays");
        assert_eq!(strip_markup("plain words only"), "plain words only");
        assert_eq!(strip_markup(""), "");
        // Markup blocks hide whole, contents included — a tracker panel
        // is gone, not stripped to its text.
        assert_eq!(
            strip_markup("before<details><summary>Scene</summary><div>Region: Vale</div></details>after"),
            "beforeafter"
        );
        assert_eq!(
            strip_markup("a<details>outer<details>inner</details>still</details>b"),
            "ab",
            "nested details hide with the outer panel"
        );
        assert_eq!(strip_markup("a<details>unclosed"), "a");
        assert_eq!(
            strip_markup("a<div class=\"tracker-panel\">hidden</div>b"),
            "ab"
        );
        assert_eq!(
            strip_markup("a<div class=\"prose\">kept</div>b"),
            "akeptb",
            "only tracker-classed blocks hide whole"
        );
        assert_eq!(
            strip_markup("<!--\n**scene**:\n* region: Vale\n-->\nReal prose."),
            "Real prose."
        );
        // Blank lines left by removed blocks leave no empty space: a run
        // of them at the top/middle/end is gone or collapses to the one
        // blank line of a genuine paragraph break.
        assert_eq!(
            strip_markup("<!-- one -->\n\n<!-- two -->\n\nActual words."),
            "Actual words."
        );
        assert_eq!(
            strip_markup("First para.\n\n<!-- tracker -->\n\nSecond para."),
            "First para.\n\nSecond para."
        );
        assert_eq!(strip_markup("Words.\n\n<!-- footer -->\n\n"), "Words.");
        assert_eq!(
            strip_markup("First para.\n\n\n\nSecond para."),
            "First para.\n\nSecond para."
        );
        assert_eq!(
            strip_markup("```\ncode\n\n\nmore code\n```"),
            "code\n\n\nmore code",
            "blank lines inside a fence are code, kept as-is"
        );
    }
}
