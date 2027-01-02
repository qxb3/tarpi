//! How a chat message looks: markdown-ish styling of the prose, word
//! wrapping that keeps the styles, the name header, and the row between
//! messages. The colocations of the counters (for the mouse) are here too,
//! since they have to match what is drawn.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::text::{char_width, cols_of};
use crate::theme;

/// A character with the style it is drawn in.
pub use crate::markup::StyledChar;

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
                // Spaces at a wrap point are dropped; never emit an empty row.
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                cur_w = 0;
            }
        } else if cur_w + tw <= width {
            cur.extend_from_slice(token);
            cur_w += tw;
        } else if tw <= width {
            trim_trailing_spaces(&mut cur);
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur.extend_from_slice(token);
            cur_w = tw;
        } else {
            // A single word wider than the screen: break it by character.
            if !cur.is_empty() {
                trim_trailing_spaces(&mut cur);
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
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
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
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

/// Columns the coloured name takes in a header row.
fn name_span_width(name: &str) -> usize {
    cols_of(name)
}

/// Columns (relative to the message area) that count as a tap on the
/// branch counter in the first message's header row, with two columns each
/// side like `swipe_zone`. The counter sits right after the name badge.
pub fn branch_zone(name: &str, cur: usize, total: usize) -> (usize, usize) {
    let start: usize = name_span_width(name) + 2;
    let counter = branch_text(cur, total).chars().count();
    (start, start + counter + 2)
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
    let mut start = name_span_width(name) + 2;
    if let Some((bc, bt)) = branch {
        start += branch_text(bc, bt).chars().count() + 2;
    }
    (start, start + counter + 2)
}

/// Render one chat message: the wrapped body, and the row that separates
/// it from the next message: a faint line of `sep` (config
/// `msg_separator`), or an empty row when that is `None`. Every message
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
    message_lines_inner(
        is_user,
        name,
        text,
        width,
        swipe,
        branch,
        streaming,
        _highlight,
        sep,
        crate::markup::MarkupMode::Render,
        crate::markup::ImageRenderMode::Render,
        &[],
        true,
        100,
    )
    .0
}

/// [`message_lines`] plus the reserved placements for images drawn by a
/// terminal graphics protocol. `mid` lines (a thinking block) sit between
/// the header and the body.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub fn message_lines_with_images(
    is_user: bool,
    name: &str,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    highlight: bool,
    sep: Option<char>,
    mode: crate::markup::MarkupMode,
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize, Vec<crate::inlineimg::ImageSlot>) {
    message_lines_with_image_mode(
        is_user,
        name,
        text,
        width,
        swipe,
        branch,
        streaming,
        highlight,
        sep,
        mode,
        crate::markup::ImageRenderMode::Render,
        mid,
        100,
    )
}

/// [`message_lines_with_images`] with an explicit image display mode.
#[allow(clippy::too_many_arguments)]
pub fn message_lines_with_image_mode(
    is_user: bool,
    name: &str,
    text: &str,
    width: usize,
    swipe: Option<(usize, usize)>,
    branch: Option<(usize, usize)>,
    streaming: bool,
    highlight: bool,
    sep: Option<char>,
    mode: crate::markup::MarkupMode,
    image_mode: crate::markup::ImageRenderMode,
    mid: &[Line<'static>],
    img_res: u8,
) -> (Vec<Line<'static>>, usize, Vec<crate::inlineimg::ImageSlot>) {
    message_lines_inner(
        is_user, name, text, width, swipe, branch, streaming, highlight, sep, mode, image_mode,
        mid, true, img_res,
    )
}

/// A continuation of the same assistant turn after tool results: no repeated
/// speaker header, just the thinking block and prose (aligned like a normal
/// message body).
#[allow(dead_code)]
pub fn continuation_lines_with_images(
    text: &str,
    width: usize,
    streaming: bool,
    sep: Option<char>,
    mode: crate::markup::MarkupMode,
    mid: &[Line<'static>],
) -> (Vec<Line<'static>>, usize, Vec<crate::inlineimg::ImageSlot>) {
    continuation_lines_with_image_mode(
        text,
        width,
        streaming,
        sep,
        mode,
        crate::markup::ImageRenderMode::Render,
        mid,
        100,
    )
}

/// [`continuation_lines_with_images`] with an explicit image display mode.
pub fn continuation_lines_with_image_mode(
    text: &str,
    width: usize,
    streaming: bool,
    sep: Option<char>,
    mode: crate::markup::MarkupMode,
    image_mode: crate::markup::ImageRenderMode,
    mid: &[Line<'static>],
    img_res: u8,
) -> (Vec<Line<'static>>, usize, Vec<crate::inlineimg::ImageSlot>) {
    message_lines_inner(
        false, "", text, width, None, None, streaming, false, sep, mode, image_mode, mid, false,
        img_res,
    )
}

/// Strip HTML tags and Markdown markup from `text`, keeping the words:
/// display-only (`markup_render: strip` in `/formatting`). The stored message is
/// untouched — editing it still shows the raw markup. Markup blocks
/// (HTML comments, `<style>`/`<script>`, `<details>`/tracker panels) are
/// hidden whole, contents included; fences keep their code lines;
/// unmatched delimiters stay literal.
pub fn strip_markup(text: &str) -> String {
    strip_markdown(&strip_html_tags(text))
}

/// Byte-independent scan for the `>` ending an HTML tag at `start`,
/// ignoring `>` inside single/double quoted attribute values.
fn tag_close(chars: &[char], start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (j, &c) in chars.iter().enumerate().skip(start) {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '>' => return Some(j),
            _ => {}
        }
    }
    None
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
                let tag_name: String = chars[name_start..j]
                    .iter()
                    .collect::<String>()
                    .to_lowercase();
                if let Some(close) = tag_close(chars, i) {
                    let after = close + 1;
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
                let name: String = chars[name_start..j]
                    .iter()
                    .collect::<String>()
                    .to_lowercase();
                match tag_close(&chars, i) {
                    Some(close) => {
                        let after = close + 1;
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
                                    && (tag_text.contains("class=") || tag_text.contains("id="))));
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
        // Heading (up to three leading spaces, like Markdown).
        let lead_spaces = l.len() - l.trim_start_matches(' ').len();
        let heading = l.trim_start_matches(' ');
        let hashes = heading.chars().take_while(|&c| c == '#').count();
        if lead_spaces <= 3 && (1..=6).contains(&hashes) && heading.chars().nth(hashes) == Some(' ')
        {
            l = &heading[hashes + 1..];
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
        let after_marker: Option<&str> =
            if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
                Some(&rest[2..])
            } else {
                let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
                if digits > 0
                    && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") "))
                {
                    Some(&rest[digits + 2..])
                } else {
                    None
                }
            };
        let l = after_marker.unwrap_or(l);
        out.push((strip_inline(l), false));
    }
    // Tidy the blank lines removed markup left behind. Blank lines inside
    // a code fence are kept, trailing ones included.
    let mut tidied: Vec<(String, bool)> = Vec::new();
    for (line, in_code) in out {
        if !in_code && line.trim().is_empty() {
            // Leading blanks, and a second blank in a run, leave nothing.
            if tidied.is_empty()
                || tidied
                    .last()
                    .is_some_and(|(l, code)| !*code && l.trim().is_empty())
            {
                continue;
            }
            tidied.push((String::new(), false));
        } else {
            tidied.push((line, in_code));
        }
    }
    while tidied
        .last()
        .is_some_and(|(l, code)| !*code && l.trim().is_empty())
    {
        tidied.pop();
    }
    tidied
        .into_iter()
        .map(|(l, _)| l)
        .collect::<Vec<_>>()
        .join("\n")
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
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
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
                    out.extend(&chars[i..]);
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

/// The body of [`message_lines`]: header, optional thinking block, prose
/// and the trailing blank row.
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
    _sep: Option<char>,
    mode: crate::markup::MarkupMode,
    image_mode: crate::markup::ImageRenderMode,
    mid: &[Line<'static>],
    show_header: bool,
    img_res: u8,
) -> (Vec<Line<'static>>, usize, Vec<crate::inlineimg::ImageSlot>) {
    let theme = theme::current();
    let dim = theme.muted_style();
    // Quiet role language: the speaker's name in the terminal's role colour
    // (blue for the user, green for the character), bold; no badge blocks.
    let mut out: Vec<Line<'static>> = Vec::new();
    if show_header {
        let role = if is_user { theme.user } else { theme.character };
        let mut header: Vec<Span<'static>> = vec![Span::styled(
            name.to_string(),
            Style::default().fg(role).add_modifier(Modifier::BOLD),
        )];
        if !is_user {
            if let Some((cur, total)) = branch {
                header.push(Span::styled(
                    format!("  {}", branch_text(cur, total)),
                    Style::default().fg(theme.muted),
                ));
            }
            if let Some((cur, total)) = swipe {
                if total > 1 {
                    header.push(Span::styled(
                        format!("  \u{2039}{}/{}\u{203a}", cur + 1, total),
                        Style::default().fg(theme.muted),
                    ));
                }
            }
        }
        out.push(Line::from(header));
    }
    let header_len = out.len();
    let body_w = width.saturating_sub(2).max(1);
    let mut body: Vec<Line<'static>> = Vec::new();
    let mut slots: Vec<crate::inlineimg::ImageSlot> = Vec::new();
    body.extend(mid.iter().cloned());
    if text.is_empty() && !streaming {
        body.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("(empty message)".to_string(), dim),
        ]));
    } else {
        let doc = crate::markup::render_document_with_image_mode(text, mode, image_mode);
        let paras = doc.lines;
        let mut images = doc.images.into_iter();
        let empty = paras.len() == 1 && paras[0].is_empty();
        if empty && !streaming && !text.is_empty() {
            body.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("(empty message)".to_string(), dim),
            ]));
        } else {
            for para in &paras {
                if let Some(marker) = crate::inlineimg::marker_index(para) {
                    let prefix = &para[..marker];
                    let prefix_cols: usize = prefix.iter().map(|(c, _)| char_width(*c)).sum();
                    let avail = body_w.saturating_sub(prefix_cols).max(1);
                    let spec = images.next().unwrap_or_default();
                    let marker_style = para[marker].1;
                    match crate::inlineimg::render_block_at(
                        &spec,
                        avail,
                        crate::inlineimg::MAX_IMAGE_ROWS as usize,
                        img_res,
                    ) {
                        crate::inlineimg::BlockRender::Pixels { cells } => {
                            let start_idx = body.len();
                            let rows = cells.len() as u16;
                            let cols = cells.first().map(|r| r.len() as u16).unwrap_or(0);
                            for row in cells.iter() {
                                let mut spans = vec![Span::raw("  ")];
                                spans.extend(
                                    prefix
                                        .iter()
                                        .map(|(c, st)| Span::styled(c.to_string(), *st)),
                                );
                                spans.extend(row.iter().map(|(top, bottom)| {
                                    Span::styled("\u{2580}", Style::default().fg(*top).bg(*bottom))
                                }));
                                body.push(Line::from(spans));
                            }
                            if cols > 0 && rows > 0 {
                                slots.push(crate::inlineimg::ImageSlot {
                                    line: header_len + start_idx,
                                    key: spec.src.trim().to_string(),
                                    title: spec.label().to_string(),
                                    cols,
                                    rows,
                                    indent: prefix_cols as u16,
                                    graphic: false,
                                });
                            }
                        }
                        crate::inlineimg::BlockRender::Graphic { cols, rows, key } => {
                            let blank = " ".repeat(width.max(2));
                            let start_idx = body.len();
                            for _ in 0..rows {
                                body.push(Line::from(blank.clone()));
                            }
                            slots.push(crate::inlineimg::ImageSlot {
                                line: header_len + start_idx,
                                key,
                                title: spec.label().to_string(),
                                cols,
                                rows,
                                indent: prefix_cols as u16,
                                graphic: true,
                            });
                        }
                        crate::inlineimg::BlockRender::Text(t) => {
                            let mut chars: Vec<StyledChar> = prefix.to_vec();
                            chars.extend(t.chars().map(|c| (c, marker_style)));
                            for wrapped in wrap_styled(&chars, body_w) {
                                let mut line = chars_to_line(&wrapped);
                                line.spans.insert(0, Span::raw("  "));
                                body.push(line);
                            }
                        }
                    }
                    continue;
                }
                for wrapped in wrap_styled(para, body_w) {
                    let mut line = chars_to_line(&wrapped);
                    line.spans.insert(0, Span::raw("  "));
                    body.push(line);
                }
            }
        }
    }
    out.extend(body);
    // One blank row between messages (never a drawn separator rule).
    out.push(Line::from(""));
    (out, header_len, slots)
}

#[cfg(test)]
mod separator_tests {
    use super::*;

    fn row_text(l: &Line<'static>) -> String {
        l.spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn messages_end_with_a_quiet_blank_row_not_a_rule() {
        // The configured message separator is no longer drawn: blank rows
        // carry the spacing in the quiet transcript.
        for sep in [Some('\u{254c}'), Some('='), None] {
            let lines = message_lines(false, "Tarpi", "hi", 20, None, None, false, false, sep);
            let rows: Vec<String> = lines.iter().map(row_text).collect();
            assert_eq!(rows[0], "Tarpi", "header: {rows:?}");
            assert_eq!(
                rows[1], "  hi",
                "body aligned under a two-cell gutter: {rows:?}"
            );
            assert_eq!(rows.last().unwrap(), "", "trailing blank row: {rows:?}");
            assert!(!rows
                .iter()
                .any(|r| r.contains('\u{254c}') || r.contains('=')));
        }
    }

    #[test]
    fn wrapping_does_not_emit_blank_rows_for_indentation_or_trailing_spaces() {
        let styled =
            |s: &str| -> Vec<StyledChar> { s.chars().map(|c| (c, Style::default())).collect() };
        let rows: Vec<String> = wrap_styled(&styled("    hello"), 8)
            .iter()
            .map(|r| r.iter().map(|(c, _)| *c).collect())
            .collect();
        assert_eq!(rows, vec!["hello"]);
        let rows: Vec<String> = wrap_styled(&styled("    hello world"), 12)
            .iter()
            .map(|r| r.iter().map(|(c, _)| *c).collect())
            .collect();
        assert_eq!(rows, vec!["    hello", "world"]);
        let rows: Vec<String> = wrap_styled(&styled("hello    "), 8)
            .iter()
            .map(|r| r.iter().map(|(c, _)| *c).collect())
            .collect();
        assert_eq!(rows, vec!["hello"]);
        assert_eq!(wrap_styled(&[], 8), vec![Vec::<StyledChar>::new()]);
    }

    #[test]
    fn a_wide_character_stays_inside_the_measure() {
        let lines = message_lines(
            false,
            "Tarpi",
            "\u{ff5c}\u{ff5c}hi",
            8,
            None,
            None,
            false,
            false,
            None,
        );
        for line in &lines {
            let text = row_text(line);
            assert!(cols_of(&text) <= 8, "row overflows the measure: {text:?}");
        }
    }

    #[test]
    fn the_swipe_counter_sits_after_the_coloured_name() {
        // The name comes first (no badge padding), then the counter with a
        // two-space prefix and two columns of tap room either side.
        let (s, e) = swipe_zone("Tarpi", 0, 3, None);
        assert_eq!((s, e), (7, 14));
        let (s, e) = swipe_zone("Tarpi", 0, 3, Some((0, 2)));
        assert_eq!((s, e), (27, 34));
        let (s, e) = branch_zone("Tarpi", 0, 2);
        assert_eq!((s, e), (7, 7 + 18 + 2));
    }

    #[test]
    fn the_name_is_plain_coloured_text_and_stays_beside_the_swipe_counter() {
        let lines = message_lines(
            false,
            "Tarpi",
            "hello there",
            40,
            Some((0, 2)),
            None,
            false,
            false,
            None,
        );
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Tarpi"), "name present: {text:?}");
        assert!(!text.contains(" Tarpi "), "no badge padding: {text:?}");
        assert!(
            text.contains("\u{2039}1/2\u{203a}"),
            "counter present: {text:?}"
        );
        assert!(
            text.find("Tarpi").unwrap() < text.find("\u{2039}").unwrap(),
            "name before counter: {text:?}"
        );
        let lines = message_lines(
            false,
            "Tarpi",
            "hello there",
            40,
            None,
            None,
            false,
            false,
            None,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], "Tarpi", "header without a counter: {rows:?}");
        assert_eq!(
            rows[1], "  hello there",
            "body follows the header directly: {rows:?}"
        );
        assert_eq!(lines.len(), 3, "header + body + blank row: {rows:?}");
    }

    #[test]
    fn a_streaming_message_has_no_ellipsis_row() {
        let lines = message_lines(
            false, "Tarpi", "hi there", 40, None, None, true, false, None,
        );
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains('\u{2026}'), "ellipsis shown: {text:?}");
        assert_eq!(lines.len(), 3, "header + body + blank row: {text:?}");
    }

    #[test]
    fn every_message_heads_with_its_speakers_coloured_name() {
        let theme = theme::current();
        let lines = message_lines(
            false,
            "Tarpi",
            "hello there",
            40,
            None,
            None,
            false,
            false,
            None,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], "Tarpi", "character name header: {rows:?}");
        assert_eq!(rows[1], "  hello there");
        assert_eq!(lines.len(), 3, "header + body + blank: {rows:?}");
        let head = &lines[0].spans[0];
        assert_eq!(head.style.fg, Some(theme.character));
        assert!(head.style.add_modifier.contains(Modifier::BOLD));

        let lines = message_lines(
            true,
            "User",
            "hello there",
            40,
            None,
            None,
            false,
            false,
            None,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[0], "User", "persona name header: {rows:?}");
        assert_eq!(rows[1], "  hello there");
        assert_eq!(lines.len(), 3, "header + body + blank: {rows:?}");
        assert_eq!(lines[0].spans[0].style.fg, Some(theme.user));
    }

    #[test]
    fn thinking_sits_between_the_name_and_the_body_without_extra_blank_rows() {
        let mid = vec![
            Line::from("  \u{25b8} thinking"),
            Line::from("  \u{2502} a thought"),
        ];
        let (lines, header_len, _) = message_lines_with_images(
            false,
            "Tarpi",
            "hello there",
            40,
            Some((0, 2)),
            None,
            false,
            false,
            None,
            crate::markup::MarkupMode::Render,
            &mid,
        );
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(
            rows[0], "Tarpi  \u{2039}1/2\u{203a}",
            "header first: {rows:?}"
        );
        assert_eq!(rows[1], "  \u{25b8} thinking", "thinking follows: {rows:?}");
        assert_eq!(rows[2], "  \u{2502} a thought");
        assert_eq!(rows[3], "  hello there", "body last: {rows:?}");
        assert_eq!(
            rows.last().unwrap(),
            "",
            "blank row between messages: {rows:?}"
        );
        assert_eq!(header_len, 1, "header_len points at the thinking rows");
    }

    #[test]
    fn strip_markup_keeps_literal_edge_cases() {
        assert_eq!(strip_markup("run `ls"), "run `ls");
        assert_eq!(strip_markup("`"), "`");
        assert_eq!(strip_markup("  # Title"), "Title");
        assert_eq!(strip_markup("```\ncode\n\n```"), "code\n");
        assert_eq!(strip_markup("<span title=\"a > b\">hi</span>"), "hi");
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
        assert_eq!(
            strip_markup("# Title\n\nSome **bold** and *italic* text."),
            "Title\n\nSome bold and italic text."
        );
        assert_eq!(strip_markup("- one\n- two"), "one\ntwo");
        assert_eq!(strip_markup("1. one\n2. two"), "one\ntwo");
        assert_eq!(strip_markup("> quoted words"), "quoted words");
        assert_eq!(strip_markup("---"), "");
        assert_eq!(
            strip_markup("see [the docs](https://example.com) now"),
            "see the docs now"
        );
        assert_eq!(strip_markup("run `make test` now"), "run make test now");
        assert_eq!(strip_markup("```rust\nlet x = 1;\n```"), "let x = 1;");
        assert_eq!(strip_markup("**unclosed"), "**unclosed");
        assert_eq!(strip_markup("snake_case stays"), "snake_case stays");
        assert_eq!(strip_markup("plain words only"), "plain words only");
        assert_eq!(strip_markup(""), "");
        // Markup blocks hide whole, contents included — a tracker panel
        // is gone, not stripped to its text.
        assert_eq!(
            strip_markup(
                "before<details><summary>Scene</summary><div>Region: Vale</div></details>after"
            ),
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
