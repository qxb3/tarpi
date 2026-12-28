//! Terminal rendering of chat markup.
//!
//! Markdown is parsed by `pulldown-cmark` and converted to HTML, which is
//! then parsed as a real HTML5 document by `scraper`/`html5ever`. The DOM is
//! walked once to produce terminal-friendly styled text: headings are bold,
//! emphasis is narration / strong is bold, lists get markers, blockquotes
//! and `<details>` panels get quiet rails / dim text, `<font color>` and
//! tables are kept readable, and styles/scripts/comments are dropped.
//!
//! The prose colours (`*narration*`, `"speech"`, `{{macros}}`) are applied
//! while walking text nodes, so the chat's existing look survives parsing.

use ego_tree::NodeRef;
use pulldown_cmark::{Options, Parser};
use ratatui::style::{Color, Modifier, Style};
use scraper::{Html, Node};

use crate::inlineimg::{self, ImageSpec};
use crate::theme::{self, Theme};

/// A character with the style it is drawn in.
pub type StyledChar = (char, Style);

/// How HTML/Markdown markup in chat messages is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MarkupMode {
    /// Parse and render HTML/Markdown into terminal styling.
    #[default]
    Render,
    /// Drop markup, keeping the words (old "Hide HTML/Markdown").
    Strip,
    /// Show the stored text as written, markup included.
    Raw,
}

impl MarkupMode {
    pub fn as_str(self) -> &'static str {
        match self {
            MarkupMode::Render => "render",
            MarkupMode::Strip => "strip",
            MarkupMode::Raw => "raw",
        }
    }

    /// Read a stored value generously; unknown values mean `render`.
    pub fn from_setting(s: &str) -> MarkupMode {
        match s.trim().to_ascii_lowercase().as_str() {
            "strip" | "stripped" | "hide" | "hidden" => MarkupMode::Strip,
            "raw" | "source" => MarkupMode::Raw,
            _ => MarkupMode::Render,
        }
    }

    pub fn options() -> &'static [&'static str] {
        &["render", "strip", "raw"]
    }
}

/// How embedded images are shown in chat messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ImageRenderMode {
    /// Load and draw the image.
    #[default]
    Render,
    /// Show `[Image]` without loading the image.
    Text,
    /// Show nothing and do not load the image.
    Hide,
}

impl ImageRenderMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageRenderMode::Render => "render",
            ImageRenderMode::Text => "text",
            ImageRenderMode::Hide => "hide",
        }
    }

    /// Read a stored value generously; unknown values mean `render`.
    pub fn from_setting(s: &str) -> ImageRenderMode {
        match s.trim().to_ascii_lowercase().as_str() {
            "text" => ImageRenderMode::Text,
            "hide" | "hidden" => ImageRenderMode::Hide,
            _ => ImageRenderMode::Render,
        }
    }

    pub fn options() -> &'static [&'static str] {
        &["render", "text", "hide"]
    }
}

/// A rendered message: styled lines plus the image elements that appeared in
/// them in document order (each replaced by an [`inlineimg::IMAGE_MARKER`]
/// line in `lines`).
#[derive(Clone, Debug, Default)]
pub struct RenderDoc {
    pub lines: Vec<Vec<StyledChar>>,
    pub images: Vec<ImageSpec>,
}

impl RenderDoc {
    /// Replace image markers with their `[alt]` labels: the text-only view
    /// used for tests, reasoning blocks and callers without image support.
    pub fn text_only(self) -> Vec<Vec<StyledChar>> {
        let mut images = self.images.into_iter();
        self.lines
            .into_iter()
            .map(|line| {
                if let Some(i) = inlineimg::marker_index(&line) {
                    let style = line[i].1;
                    let alt = images
                        .next()
                        .map(|spec| format!("[{}]", spec.label()))
                        .unwrap_or_else(|| "[image]".to_string());
                    let mut out = line[..i].to_vec();
                    out.extend(alt.chars().map(|c| (c, style)));
                    out.extend_from_slice(&line[i + 1..]);
                    out
                } else {
                    line
                }
            })
            .collect()
    }
}

/// Render one message's text into styled lines according to `mode`.
pub fn render(text: &str, mode: MarkupMode) -> Vec<Vec<StyledChar>> {
    render_document(text, mode).text_only()
}

/// Render one message's text into styled lines and image specs.
pub fn render_document(text: &str, mode: MarkupMode) -> RenderDoc {
    render_document_with_image_mode(text, mode, ImageRenderMode::Render)
}

/// Render one message with an explicit image display mode. `text` and `hide`
/// never emit image specs or markers, so the image is never loaded.
pub fn render_document_with_image_mode(
    text: &str,
    mode: MarkupMode,
    image_mode: ImageRenderMode,
) -> RenderDoc {
    match mode {
        MarkupMode::Render => render_rich_doc(text, image_mode),
        MarkupMode::Strip => RenderDoc {
            lines: render_raw(&crate::ui::strip_markup(text)),
            images: Vec::new(),
        },
        MarkupMode::Raw => RenderDoc {
            lines: render_raw(text),
            images: Vec::new(),
        },
    }
}

/// Render `text` as plain terminal text without interpreting markup, while
/// keeping the prose colours (`*narration*`, `"speech"`, `{{macros}}`,
/// `` `code` ``) that are independent of HTML/Markdown rendering.
pub fn render_raw(text: &str) -> Vec<Vec<StyledChar>> {
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            line.replace('\t', "    ")
                .chars()
                .filter(|c| !c.is_control())
                .collect()
        })
        .collect();
    let joined = lines.join("\n");
    let chars: Vec<char> = joined.chars().collect();
    let styles = crate::ui::text_styles(&chars);
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut cur: Vec<StyledChar> = Vec::new();
    for (c, style) in chars.into_iter().zip(styles) {
        if c == '\n' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push((c, style));
        }
    }
    out.push(cur);
    out
}

/// Plain text of rendered markup (for contexts that draw only text, such as
/// reasoning blocks).
pub fn render_plain(text: &str, mode: MarkupMode) -> String {
    render(text, mode)
        .iter()
        .map(|line| line.iter().map(|(c, _)| *c).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parser/writer state shared through one render pass: the image specs
/// collected in document order, and whether images may be emitted (false
/// inside table cells, where only the alt text fits).
struct RenderCtx {
    images: Vec<ImageSpec>,
    allow_images: bool,
    image_mode: ImageRenderMode,
}

impl RenderCtx {
    fn new(image_mode: ImageRenderMode) -> RenderCtx {
        RenderCtx {
            images: Vec::new(),
            allow_images: true,
            image_mode,
        }
    }

    fn emit_image(&mut self, el: &scraper::node::Element) -> Option<ImageSpec> {
        if !self.allow_images || self.image_mode != ImageRenderMode::Render {
            return None;
        }
        let src = el.attr("src").map(str::trim).filter(|s| !s.is_empty())?;
        let spec = ImageSpec {
            src: src.to_string(),
            alt: el.attr("alt").unwrap_or("image").to_string(),
            width: el.attr("width").and_then(parse_dimension),
            height: el.attr("height").and_then(parse_dimension),
        };
        self.images.push(spec.clone());
        Some(spec)
    }
}

fn parse_dimension(raw: &str) -> Option<u32> {
    let digits: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let n = digits.parse::<u32>().ok()?;
    (n > 0).then_some(n)
}

/// CommonMark refuses emphasis whose content starts or ends with whitespace
/// (`*hi *`, `* hi*`, `* hi *`), so a hand-typed message — or an auto-paired
/// `*` left with a stray space — shows the asterisks literally. Move that
/// interior whitespace just outside the markers before parsing, adding a
/// space only when the words would otherwise glue to the marker.
///
/// Code spans, fenced blocks, HTML tags and bullets are left alone, and
/// numeric-only content (`2 * 3 * 4`) is not mistaken for emphasis.
fn forgive_emphasis_spacing(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n == 0 {
        return String::new();
    }
    let prot = protected_mask(&chars);
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        if !prot[i] && (c == '*' || c == '_') {
            let run = marker_run(&chars, i, c);
            if run <= 3 && can_open_marker(&chars, i, run, c) {
                if let Some(pair) = find_emphasis_close(&chars, i + run, c, run, &prot) {
                    let content = &chars[pair.lead_end..pair.trail_start];
                    if content.iter().any(|ch| ch.is_alphabetic()) {
                        let lead_ws = pair.lead_end > i + run;
                        let trail_ws = pair.trail_start < pair.closer;
                        if lead_ws && i > 0 && chars[i - 1].is_alphanumeric() {
                            out.push(' ');
                        }
                        for _ in 0..run {
                            out.push(c);
                        }
                        out.extend(content);
                        for _ in 0..run {
                            out.push(c);
                        }
                        if trail_ws
                            && chars
                                .get(pair.closer + run)
                                .is_some_and(|next| next.is_alphanumeric())
                        {
                            out.push(' ');
                        }
                        i = pair.closer + run;
                        continue;
                    }
                }
            }
            for _ in 0..run {
                out.push(c);
            }
            i += run;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// A closing marker found for an emphasis opener, with the whitespace-free
/// bounds of its content.
struct EmphasisPair {
    closer: usize,
    lead_end: usize,
    trail_start: usize,
}

fn marker_run(chars: &[char], i: usize, marker: char) -> usize {
    let mut n = 0;
    while i + n < chars.len() && chars[i + n] == marker {
        n += 1;
    }
    n
}

fn can_open_marker(chars: &[char], i: usize, run: usize, marker: char) -> bool {
    let Some(&next) = chars.get(i + run) else {
        return false;
    };
    if next == '\n' {
        return false;
    }
    if marker == '_' && i > 0 && chars[i - 1].is_alphanumeric() {
        return false;
    }
    // `* ` at the start of a line (or after `>`) is a bullet, not emphasis.
    if marker == '*' && next.is_whitespace() && at_line_start(chars, i) {
        return false;
    }
    true
}

fn can_close_marker(chars: &[char], i: usize, run: usize, marker: char) -> bool {
    let Some(prev) = i.checked_sub(1).and_then(|p| chars.get(p)).copied() else {
        return false;
    };
    if prev == '\n' {
        return false;
    }
    // A closer after a space counts unless it runs straight into a word,
    // where it reads as the next opener instead (`*one *two*`).
    if prev.is_whitespace() && chars.get(i + run).is_some_and(|n| n.is_alphanumeric()) {
        return false;
    }
    if marker == '_' && chars.get(i + run).is_some_and(|n| n.is_alphanumeric()) {
        return false;
    }
    true
}

/// Whether only spaces/tabs (and an optional `>` blockquote marker) sit
/// before `i` on its line.
fn at_line_start(chars: &[char], i: usize) -> bool {
    let mut j = i;
    while j > 0 {
        j -= 1;
        match chars[j] {
            ' ' | '\t' => continue,
            '>' | '\n' => return true,
            _ => return false,
        }
    }
    true
}

/// Find the closer for an emphasis opener, staying in the same paragraph.
/// Whitespace just inside the pair is allowed; an empty pair is not.
fn find_emphasis_close(
    chars: &[char],
    from: usize,
    marker: char,
    run: usize,
    prot: &[bool],
) -> Option<EmphasisPair> {
    let n = chars.len();
    let mut j = from;
    let mut content = false;
    while j < n {
        let c = chars[j];
        if c == '\n' {
            // A blank line (only spaces to the next newline) ends the paragraph.
            let mut k = j + 1;
            while k < n && matches!(chars[k], ' ' | '\t' | '\r') {
                k += 1;
            }
            if k < n && chars[k] == '\n' {
                return None;
            }
            j += 1;
            continue;
        }
        if prot[j] {
            content = true;
            j += 1;
            continue;
        }
        if c == marker {
            let r = marker_run(chars, j, marker);
            if r == run && can_close_marker(chars, j, r, marker) {
                if !content {
                    return None;
                }
                let mut trail_start = j;
                while trail_start > from && matches!(chars[trail_start - 1], ' ' | '\t') {
                    trail_start -= 1;
                }
                let mut lead_end = from;
                while lead_end < j && matches!(chars[lead_end], ' ' | '\t') {
                    lead_end += 1;
                }
                if lead_end >= trail_start {
                    return None;
                }
                return Some(EmphasisPair {
                    closer: j,
                    lead_end,
                    trail_start,
                });
            }
            // A glued opener of the same run belongs to a later pair
            // (`*one *two*`): this opener is not emphasis after all.
            if r == run
                && can_open_marker(chars, j, r, marker)
                && chars
                    .get(j + r)
                    .is_some_and(|next| *next != '\n' && !next.is_whitespace())
            {
                return None;
            }
            j += r;
            continue;
        }
        if !c.is_whitespace() {
            content = true;
        }
        j += 1;
    }
    None
}

/// Characters that Markdown treats literally: fenced code blocks, inline
/// code spans and HTML tags/comments. Emphasis repair must not touch them.
fn protected_mask(chars: &[char]) -> Vec<bool> {
    let n = chars.len();
    let mut prot = vec![false; n];

    // Fenced code blocks, line by line.
    let mut line_start = 0usize;
    let mut fence: Option<(char, usize)> = None;
    while line_start < n {
        let line_end = chars[line_start..]
            .iter()
            .position(|&c| c == '\n')
            .map(|p| line_start + p)
            .unwrap_or(n);
        let mut j = line_start;
        while j < line_end && chars[j] == ' ' {
            j += 1;
        }
        let fence_run = if j < line_end && (chars[j] == '`' || chars[j] == '~') {
            let m = chars[j];
            let mut k = j;
            while k < line_end && chars[k] == m {
                k += 1;
            }
            (k - j >= 3).then_some((m, k - j))
        } else {
            None
        };
        if let Some((fc, flen)) = fence {
            for slot in &mut prot[line_start..line_end] {
                *slot = true;
            }
            if let Some((mc, mlen)) = fence_run {
                if mc == fc && mlen >= flen {
                    fence = None;
                }
            }
        } else if let Some((mc, mlen)) = fence_run {
            fence = Some((mc, mlen));
            for slot in &mut prot[line_start..line_end] {
                *slot = true;
            }
        }
        line_start = line_end + 1;
    }

    // Inline code spans and HTML tags/comments outside the fences.
    let mut i = 0usize;
    while i < n {
        if prot[i] {
            i += 1;
            continue;
        }
        match chars[i] {
            '`' => {
                let run = marker_run(chars, i, '`');
                let mut j = i + run;
                let mut close = None;
                while j < n && chars[j] != '\n' {
                    if chars[j] == '`' {
                        let r = marker_run(chars, j, '`');
                        if r == run {
                            close = Some(j + r);
                            break;
                        }
                        j += r;
                    } else {
                        j += 1;
                    }
                }
                match close {
                    Some(end) => {
                        for slot in &mut prot[i..end] {
                            *slot = true;
                        }
                        i = end;
                    }
                    None => i += run,
                }
            }
            '<' => match html_tag_end(chars, i) {
                Some(end) => {
                    for slot in &mut prot[i..end] {
                        *slot = true;
                    }
                    i = end;
                }
                None => i += 1,
            },
            _ => i += 1,
        }
    }
    prot
}

/// End (exclusive) of an HTML tag or comment starting at `start`.
fn html_tag_end(chars: &[char], start: usize) -> Option<usize> {
    let next = chars.get(start + 1).copied()?;
    if !(next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?')) {
        return None;
    }
    if chars[start..].starts_with(&['<', '!', '-', '-']) {
        let mut j = start + 4;
        while j + 2 < chars.len() {
            if chars[j] == '-' && chars[j + 1] == '-' && chars[j + 2] == '>' {
                return Some(j + 3);
            }
            j += 1;
        }
        return Some(chars.len());
    }
    let mut j = start + 1;
    let mut quote: Option<char> = None;
    while j < chars.len() {
        let c = chars[j];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            j += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                j += 1;
            }
            '>' => return Some(j + 1),
            '\n' => return None,
            _ => j += 1,
        }
    }
    None
}

fn render_rich_doc(text: &str, image_mode: ImageRenderMode) -> RenderDoc {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_GFM);
    let repaired = forgive_emphasis_spacing(text);
    let parser = Parser::new_ext(&repaired, options);
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, parser);

    let document = Html::parse_fragment(&html);
    let theme = theme::current();
    let mut ctx = RenderCtx::new(image_mode);
    let mut lines = render_blocks(
        document.tree.root(),
        InlineStyle::default(),
        theme,
        &mut ctx,
    );
    normalize_lines(&mut lines);
    RenderDoc {
        lines,
        images: ctx.images,
    }
}

/// Inline style flags collected while walking the DOM.
#[derive(Clone, Copy, Default)]
struct InlineStyle {
    narration: bool,
    bold: bool,
    underline: bool,
    strike: bool,
    code: bool,
    dim: bool,
    fg: Option<Color>,
}

impl InlineStyle {
    fn of_element(mut self, el: &scraper::node::Element) -> InlineStyle {
        match el.name() {
            "b" | "strong" => self.bold = true,
            "i" | "em" | "cite" | "var" => self.narration = true,
            "u" | "ins" | "a" => self.underline = true,
            "s" | "strike" | "del" => self.strike = true,
            "code" | "kbd" | "samp" | "tt" => self.code = true,
            "font" => {
                if let Some(c) = el.attr("color").and_then(parse_color) {
                    self.fg = Some(c);
                }
            }
            _ => {}
        }
        if let Some(c) = style_attr_color(el) {
            self.fg = Some(c);
        }
        self
    }
}

/// Parse a CSS hex colour (`#rgb` / `#rrggbb`) or a few common names.
fn parse_color(raw: &str) -> Option<Color> {
    let s = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(Color::Rgb(r, g, b));
        }
        if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let d = |c: char| c.to_digit(16).map(|v| (v * 17) as u8);
            let mut it = hex.chars();
            return Some(Color::Rgb(d(it.next()?)?, d(it.next()?)?, d(it.next()?)?));
        }
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "black" => Some(Color::Black),
        "red" => Some(Color::Red),
        "green" => Some(Color::Green),
        "yellow" => Some(Color::Yellow),
        "blue" => Some(Color::Blue),
        "magenta" | "purple" => Some(Color::Magenta),
        "cyan" | "aqua" => Some(Color::Cyan),
        "white" => Some(Color::White),
        "gray" | "grey" => Some(Color::Gray),
        "darkgray" | "darkgrey" => Some(Color::DarkGray),
        _ => None,
    }
}

fn style_attr_color(el: &scraper::node::Element) -> Option<Color> {
    let style = el.attr("style")?;
    for decl in style.split(';') {
        let Some((name, value)) = decl.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("color") {
            if let Some(c) = parse_color(value) {
                return Some(c);
            }
        }
    }
    None
}

fn ignored_tag(name: &str) -> bool {
    matches!(
        name,
        "style"
            | "script"
            | "head"
            | "title"
            | "meta"
            | "link"
            | "base"
            | "template"
            | "noscript"
            | "svg"
            | "canvas"
    )
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "body"
            | "address"
            | "article"
            | "aside"
            | "blockquote"
            | "caption"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "tfoot"
            | "thead"
            | "tr"
            | "td"
            | "th"
            | "ul"
    )
}

fn is_spacious_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "ul" | "ol" | "blockquote" | "pre" | "table" | "hr"
    )
}

/// Style of one prose character, matching the original prose renderer's
/// narration/speech/bold/code combination, plus inline HTML modifiers.
fn char_style(theme: &Theme, style: InlineStyle, quote: bool, quote_outer: bool) -> Style {
    let mut s = mk_style(
        theme,
        style.narration,
        style.bold,
        quote,
        quote_outer,
        style.code,
    );
    if style.underline {
        s = s.add_modifier(Modifier::UNDERLINED);
    }
    if style.strike {
        s = s.add_modifier(Modifier::CROSSED_OUT);
    }
    if style.dim {
        s = s.fg(theme.muted).add_modifier(Modifier::DIM);
    }
    if let Some(c) = style.fg {
        s = s.fg(c);
    }
    s
}

/// Narration is always bold, also when it sits inside speech; speech is not
/// bold, also when it sits inside narration. Colours come from the theme.
pub(crate) fn mk_style(
    theme: &Theme,
    italic: bool,
    bold: bool,
    quote: bool,
    quote_outer: bool,
    code: bool,
) -> Style {
    let mut style = Style::default();
    if italic && (!quote || quote_outer) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if let Some(c) = theme.prose_color(italic, quote, quote_outer) {
        style = style.fg(c);
    }
    if quote && (!italic || !quote_outer) {
        style = style.remove_modifier(Modifier::BOLD);
    }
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

#[derive(Clone, Copy, Default)]
struct ProseState {
    in_quote: bool,
    quote_outer: bool,
}

struct InlineWriter<'a> {
    theme: Theme,
    ctx: &'a mut RenderCtx,
    lines: Vec<Vec<StyledChar>>,
    cur: Vec<StyledChar>,
    prose: ProseState,
    /// A tag boundary was just crossed: adjacent words from separate inline
    /// elements get one space instead of gluing together (`TitleDay`).
    after_tag: bool,
}

impl<'a> InlineWriter<'a> {
    fn new(theme: Theme, ctx: &'a mut RenderCtx) -> InlineWriter<'a> {
        InlineWriter {
            theme,
            ctx,
            lines: Vec::new(),
            cur: Vec::new(),
            prose: ProseState::default(),
            after_tag: false,
        }
    }

    fn flush_before_block(&mut self) {
        self.trim_line();
        if !self.cur.is_empty() {
            self.lines.push(std::mem::take(&mut self.cur));
        }
        self.after_tag = false;
    }

    fn trim_line(&mut self) {
        while let Some((c, _)) = self.cur.last() {
            if *c == ' ' {
                self.cur.pop();
            } else {
                break;
            }
        }
    }

    fn finish_line(&mut self) {
        self.trim_line();
        self.lines.push(std::mem::take(&mut self.cur));
        self.after_tag = false;
    }

    fn soft_break(&mut self) {
        self.trim_line();
        if !self.cur.is_empty() {
            self.lines.push(std::mem::take(&mut self.cur));
        }
        self.after_tag = false;
    }

    fn finish(mut self) -> Vec<Vec<StyledChar>> {
        self.trim_line();
        if !self.cur.is_empty() || self.lines.is_empty() {
            self.lines.push(self.cur);
        }
        self.lines
    }

    fn prose_style(&self, style: InlineStyle) -> Style {
        char_style(
            &self.theme,
            style,
            self.prose.in_quote,
            self.prose.quote_outer,
        )
    }

    fn boundary_space(&mut self, c: char, style: InlineStyle) {
        if self.after_tag
            && c.is_alphanumeric()
            && self
                .cur
                .last()
                .is_some_and(|(last, _)| last.is_alphanumeric())
        {
            let st = self.prose_style(style);
            self.cur.push((' ', st));
        }
    }

    fn push_plain(&mut self, c: char, style: InlineStyle) {
        let st = self.prose_style(style);
        self.cur.push((c, st));
    }

    fn text_space(&mut self, style: InlineStyle) {
        if self.cur.is_empty() {
            return;
        }
        self.boundary_space(' ', style);
        self.after_tag = false;
        self.push_plain(' ', style);
    }

    fn code_char(&mut self, c: char, style: InlineStyle) {
        match c {
            '\r' => {}
            '\n' => self.soft_break(),
            '\t' => {
                for _ in 0..4 {
                    self.push_plain(' ', style);
                }
                self.after_tag = false;
            }
            c if c.is_control() => {}
            c => {
                self.push_plain(c, style);
                self.after_tag = false;
            }
        }
    }

    fn push_macro(&mut self, chars: &[char], style: InlineStyle) {
        let _ = style;
        let st = self.theme.macro_style();
        for &mc in chars {
            self.cur.push((mc, st));
        }
        self.after_tag = false;
    }

    fn text(&mut self, raw: &str, style: InlineStyle) {
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if style.code {
                self.code_char(c, style);
                i += 1;
                continue;
            }
            if c == '\r' {
                i += 1;
                continue;
            }
            if c == '\n' {
                self.soft_break();
                i += 1;
                continue;
            }
            if c == '\t' {
                for _ in 0..4 {
                    self.text_space(style);
                }
                i += 1;
                continue;
            }
            if c.is_control() {
                i += 1;
                continue;
            }
            if c == ' ' {
                self.text_space(style);
                i += 1;
                continue;
            }
            // `{{macro}}` is one token: the braces and what is between them
            // use the macro colour, and a `*` or `"` inside never changes
            // the prose's styles.
            if c == '{' && i + 1 < chars.len() && chars[i + 1] == '{' {
                let mut end = None;
                let mut k = i + 2;
                while k + 1 < chars.len() {
                    if chars[k] == '\n' {
                        break;
                    }
                    if chars[k] == '}' && chars[k + 1] == '}' {
                        end = Some(k + 2);
                        break;
                    }
                    k += 1;
                }
                if let Some(end) = end {
                    self.push_macro(&chars[i..end], style);
                    i = end;
                    continue;
                }
            }
            let is_quote_char = c == '"' || c == '\u{201C}' || c == '\u{201D}';
            let mut closes_quote = false;
            if is_quote_char {
                if c == '"' {
                    if self.prose.in_quote {
                        closes_quote = true;
                    } else {
                        self.prose.in_quote = true;
                        self.prose.quote_outer = !style.narration;
                    }
                } else if c == '\u{201C}' {
                    self.prose.in_quote = true;
                    self.prose.quote_outer = !style.narration;
                } else {
                    closes_quote = true;
                }
            }
            self.boundary_space(c, style);
            self.after_tag = false;
            self.push_plain(c, style);
            if closes_quote {
                self.prose.in_quote = false;
            }
            i += 1;
        }
    }

    fn append_block(&mut self, mut lines: Vec<Vec<StyledChar>>) {
        if lines.is_empty() {
            return;
        }
        self.trim_line();
        if !self.cur.is_empty() {
            self.lines.push(std::mem::take(&mut self.cur));
        }
        self.lines.append(&mut lines);
        self.after_tag = false;
    }

    fn walk(&mut self, node: NodeRef<'_, Node>, style: InlineStyle) {
        match node.value() {
            Node::Text(t) => self.text(t, style),
            Node::Element(el) => {
                let name = el.name();
                if ignored_tag(name) {
                    return;
                }
                match name {
                    "br" => {
                        self.finish_line();
                        self.after_tag = true;
                    }
                    "img" => {
                        let image_mode = self.ctx.image_mode;
                        match image_mode {
                            ImageRenderMode::Hide => {}
                            ImageRenderMode::Text => {
                                self.after_tag = true;
                                self.text("[Image]", style);
                            }
                            ImageRenderMode::Render => {
                                if let Some(_spec) = self.ctx.emit_image(el) {
                                    self.flush_before_block();
                                    let marker_style = self.prose_style(style);
                                    self.lines
                                        .push(vec![(inlineimg::IMAGE_MARKER, marker_style)]);
                                    self.after_tag = true;
                                } else {
                                    let alt = el
                                        .attr("alt")
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("image");
                                    self.after_tag = true;
                                    self.text(&format!("[{alt}]"), style);
                                }
                            }
                        }
                    }
                    "input" => {
                        if el
                            .attr("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                        {
                            let checked = el.attr("checked").is_some();
                            let mark = if checked { "\u{2611} " } else { "\u{2610} " };
                            self.after_tag = true;
                            self.text(mark, style);
                        }
                    }
                    "hr" => {
                        self.finish_line();
                        self.lines.push(rule_line(self.theme));
                    }
                    _ if is_block_tag(name) => {
                        let lines = render_block_element(node, style, self.theme, self.ctx);
                        self.append_block(lines);
                    }
                    _ => {
                        let child_style = style.of_element(el);
                        self.after_tag = true;
                        for child in node.children() {
                            self.walk(child, child_style);
                        }
                        self.after_tag = true;
                    }
                }
            }
            _ => {}
        }
    }
}

fn render_inline_nodes(
    nodes: &[NodeRef<'_, Node>],
    style: InlineStyle,
    theme: Theme,
    ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let mut w = InlineWriter::new(theme, ctx);
    for &node in nodes {
        w.walk(node, style);
    }
    w.finish()
}

fn trim_blank_edges(lines: &mut Vec<Vec<StyledChar>>) {
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
}

fn normalize_lines(lines: &mut Vec<Vec<StyledChar>>) {
    trim_blank_edges(lines);
    if lines.is_empty() {
        lines.push(Vec::new());
    }
}

fn append_lines(out: &mut Vec<Vec<StyledChar>>, lines: Vec<Vec<StyledChar>>) {
    if lines.is_empty() {
        return;
    }
    out.extend(lines);
}

fn render_blocks(
    parent: NodeRef<'_, Node>,
    base_style: InlineStyle,
    theme: Theme,
    ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut inline_nodes: Vec<NodeRef<'_, Node>> = Vec::new();
    for child in parent.children() {
        match child.value() {
            Node::Text(t) if t.trim().is_empty() && inline_nodes.is_empty() => {}
            Node::Element(el) if is_block_tag(el.name()) => {
                if !inline_nodes.is_empty() {
                    let lines = render_inline_nodes(&inline_nodes, base_style, theme, ctx);
                    append_lines(&mut out, lines);
                    inline_nodes.clear();
                }
                let name = el.name();
                let lines = render_block_element(child, base_style, theme, ctx);
                if lines.is_empty() {
                    continue;
                }
                if is_spacious_block(name)
                    && !out.is_empty()
                    && !out.last().is_some_and(|l| l.is_empty())
                {
                    out.push(Vec::new());
                }
                out.extend(lines);
            }
            Node::Comment(_)
            | Node::Doctype(_)
            | Node::ProcessingInstruction(_)
            | Node::Document
            | Node::Fragment => {}
            _ => inline_nodes.push(child),
        }
    }
    if !inline_nodes.is_empty() {
        let lines = render_inline_nodes(&inline_nodes, base_style, theme, ctx);
        append_lines(&mut out, lines);
    }
    trim_blank_edges(&mut out);
    out
}

fn rule_line(theme: Theme) -> Vec<StyledChar> {
    let st = Style::default().fg(theme.muted);
    "\u{2500}".repeat(20).chars().map(|c| (c, st)).collect()
}

fn prefix_lines(
    mut lines: Vec<Vec<StyledChar>>,
    first_prefix: &str,
    cont_prefix: &str,
    prefix_style: Style,
) -> Vec<Vec<StyledChar>> {
    for (i, line) in lines.iter_mut().enumerate() {
        if line.is_empty() {
            continue;
        }
        let prefix = if i == 0 { first_prefix } else { cont_prefix };
        let mut p: Vec<StyledChar> = prefix.chars().map(|c| (c, prefix_style)).collect();
        p.append(line);
        *line = p;
    }
    lines
}

fn render_block_element(
    node: NodeRef<'_, Node>,
    base_style: InlineStyle,
    theme: Theme,
    ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let Some(el) = node.value().as_element() else {
        return Vec::new();
    };
    let name = el.name();
    match name {
        "p" => render_blocks(node, base_style, theme, ctx),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let style = InlineStyle {
                bold: true,
                ..base_style
            };
            render_blocks(node, style, theme, ctx)
        }
        "summary" => {
            let style = InlineStyle {
                bold: true,
                ..base_style
            };
            render_blocks(node, style, theme, ctx)
        }
        "details" => {
            let style = InlineStyle {
                dim: true,
                ..base_style
            };
            render_blocks(node, style, theme, ctx)
        }
        "blockquote" => {
            let lines = render_blocks(node, base_style, theme, ctx);
            let st = Style::default().fg(theme.muted);
            prefix_lines(lines, "\u{2502} ", "\u{2502} ", st)
        }
        "ul" | "ol" => render_list(node, base_style, theme, ctx),
        "pre" => render_pre(node, base_style, theme, ctx),
        "table" => render_table(node, base_style, theme, ctx),
        "hr" => vec![rule_line(theme)],
        "br" => vec![Vec::new()],
        "img" => {
            let style = InlineStyle {
                bold: false,
                ..base_style
            };
            match ctx.image_mode {
                ImageRenderMode::Hide => Vec::new(),
                ImageRenderMode::Text => {
                    let mut w = InlineWriter::new(theme, ctx);
                    w.text("[Image]", style);
                    w.finish()
                }
                ImageRenderMode::Render => {
                    if ctx.emit_image(el).is_some() {
                        return vec![inlineimg::marker_line(char_style(
                            &theme, style, false, false,
                        ))];
                    }
                    let alt = el
                        .attr("alt")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("image");
                    let mut w = InlineWriter::new(theme, ctx);
                    w.text(&format!("[{alt}]"), style);
                    w.finish()
                }
            }
        }
        "input" => {
            if el
                .attr("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
            {
                let checked = el.attr("checked").is_some();
                let mark = if checked { "\u{2611}" } else { "\u{2610}" };
                let mut w = InlineWriter::new(theme, ctx);
                w.text(mark, base_style);
                w.finish()
            } else {
                Vec::new()
            }
        }
        _ if ignored_tag(name) => Vec::new(),
        _ => render_blocks(node, base_style, theme, ctx),
    }
}

fn render_list(
    node: NodeRef<'_, Node>,
    base_style: InlineStyle,
    theme: Theme,
    ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let Some(el) = node.value().as_element() else {
        return Vec::new();
    };
    let ordered = el.name() == "ol";
    let mut idx: u64 = if ordered {
        el.attr("start")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(1)
    } else {
        0
    };
    let marker_style = Style::default().fg(theme.muted);
    let mut out = Vec::new();
    for child in node.children() {
        let Some(cel) = child.value().as_element() else {
            continue;
        };
        if cel.name() != "li" {
            continue;
        }
        let mut content = render_blocks(child, base_style, theme, ctx);
        if content.is_empty() {
            content.push(Vec::new());
        }
        let marker = if ordered {
            let m = format!("{idx}. ");
            idx = idx.saturating_add(1);
            m
        } else {
            "\u{2022} ".to_string()
        };
        let indent = " ".repeat(marker.chars().count());
        let lines = prefix_lines(content, &marker, &indent, marker_style);
        out.extend(lines);
    }
    out
}

fn render_pre(
    node: NodeRef<'_, Node>,
    base_style: InlineStyle,
    theme: Theme,
    _ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let style = InlineStyle {
        code: true,
        bold: false,
        narration: false,
        underline: false,
        strike: false,
        ..base_style
    };
    let mut lines: Vec<Vec<StyledChar>> = Vec::new();
    let mut cur: Vec<StyledChar> = Vec::new();
    fn collect(
        node: NodeRef<'_, Node>,
        style: InlineStyle,
        theme: Theme,
        lines: &mut Vec<Vec<StyledChar>>,
        cur: &mut Vec<StyledChar>,
    ) {
        match node.value() {
            Node::Text(t) => {
                for c in t.chars() {
                    match c {
                        '\r' => {}
                        '\n' => {
                            lines.push(std::mem::take(cur));
                        }
                        '\t' => {
                            let st = char_style(&theme, style, false, false);
                            for _ in 0..4 {
                                cur.push((' ', st));
                            }
                        }
                        c if c.is_control() => {}
                        c => {
                            let st = char_style(&theme, style, false, false);
                            cur.push((c, st));
                        }
                    }
                }
            }
            Node::Element(el) => {
                let name = el.name();
                if ignored_tag(name) {
                    return;
                }
                if name == "br" {
                    lines.push(std::mem::take(cur));
                    return;
                }
                for child in node.children() {
                    collect(child, style, theme, lines, cur);
                }
            }
            _ => {}
        }
    }
    collect(node, style, theme, &mut lines, &mut cur);
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn render_table(
    node: NodeRef<'_, Node>,
    base_style: InlineStyle,
    theme: Theme,
    ctx: &mut RenderCtx,
) -> Vec<Vec<StyledChar>> {
    let sep_style = Style::default().fg(theme.muted);
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    fn collect_rows<'a>(node: NodeRef<'a, Node>, rows: &mut Vec<NodeRef<'a, Node>>) {
        for child in node.children() {
            if let Node::Element(el) = child.value() {
                if el.name() == "tr" {
                    rows.push(child);
                } else if matches!(el.name(), "thead" | "tbody" | "tfoot") {
                    collect_rows(child, rows);
                }
            }
        }
    }
    let mut rows = Vec::new();
    collect_rows(node, &mut rows);
    for row in rows {
        let mut cells: Vec<Vec<StyledChar>> = Vec::new();
        for child in row.children() {
            let Some(cel) = child.value().as_element() else {
                continue;
            };
            let is_header = cel.name() == "th";
            if !is_header && cel.name() != "td" {
                continue;
            }
            let cell_style = if is_header {
                InlineStyle {
                    bold: true,
                    ..base_style
                }
            } else {
                base_style
            };
            let prev_allow = ctx.allow_images;
            ctx.allow_images = false;
            let cell_lines = render_blocks(child, cell_style, theme, ctx);
            ctx.allow_images = prev_allow;
            let mut flat: Vec<StyledChar> = Vec::new();
            for (i, part) in cell_lines.iter().enumerate() {
                if i > 0 {
                    flat.push((' ', Style::default()));
                }
                flat.extend(part.iter().copied());
            }
            cells.push(flat);
        }
        if cells.is_empty() {
            continue;
        }
        let mut line = Vec::new();
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                for c in " \u{2502} ".chars() {
                    line.push((c, sep_style));
                }
            }
            line.extend(cell.iter().copied());
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn rows(text: &str, mode: MarkupMode) -> Vec<String> {
        render(text, mode)
            .iter()
            .map(|line| line.iter().map(|(c, _)| *c).collect())
            .collect()
    }

    fn style_at(text: &str, needle: &str) -> Style {
        let lines = render(text, MarkupMode::Render);
        for line in &lines {
            let s: String = line.iter().map(|(c, _)| *c).collect();
            if let Some(byte_idx) = s.find(needle) {
                let char_idx = s[..byte_idx].chars().count();
                return line[char_idx].1;
            }
        }
        panic!(
            "{needle:?} not found in {:?}",
            rows(text, MarkupMode::Render)
        );
    }

    #[test]
    fn headings_are_all_the_same_bold_style() {
        let text = "# One\n\n## Two\n\n### Three\n\n#### Four";
        assert_eq!(
            rows(text, MarkupMode::Render),
            vec!["One", "Two", "Three", "Four"]
        );
        let one = style_at(text, "One");
        let two = style_at(text, "Two");
        let three = style_at(text, "Three");
        let four = style_at(text, "Four");
        assert!(one.add_modifier.contains(Modifier::BOLD));
        assert_eq!(one, two);
        assert_eq!(one, three);
        assert_eq!(one, four);
        assert!(!rows(text, MarkupMode::Render).join("\n").contains('#'));
        let html = "<h1>One</h1><h2>Two</h2><h3>Three</h3>";
        assert_eq!(rows(html, MarkupMode::Render), vec!["One", "Two", "Three"]);
        assert_eq!(style_at(html, "One"), style_at(html, "Two"));
        assert_eq!(style_at(html, "One"), one);
    }

    #[test]
    fn html_tags_become_terminal_styles_not_literal_text() {
        let text = "<b>bold</b> <i>soft</i> <u>under</u> <s>gone</s> <code>code</code>";
        assert_eq!(
            rows(text, MarkupMode::Render),
            vec!["bold soft under gone code"]
        );
        assert!(style_at(text, "bold").add_modifier.contains(Modifier::BOLD));
        let soft = style_at(text, "soft");
        assert!(soft.add_modifier.contains(Modifier::BOLD));
        assert_eq!(soft.fg, theme::current().prose_color(true, false, false));
        assert!(style_at(text, "under")
            .add_modifier
            .contains(Modifier::UNDERLINED));
        assert!(style_at(text, "gone")
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
        assert_eq!(style_at(text, "code").bg, Some(theme::current().code_bg()));
    }

    #[test]
    fn html_font_colors_and_details_cards_render() {
        let red = "<font color=\"#ff0000\">red</font>";
        assert_eq!(style_at(red, "red").fg, Some(Color::Rgb(255, 0, 0)));
        // A malformed declaration or an unparseable colour earlier in the
        // style attribute must not stop the scan for a later valid colour.
        let style = "<span style=\"color red; color: nope; color: #00ff00\">green</span>";
        assert_eq!(style_at(style, "green").fg, Some(Color::Rgb(0, 255, 0)));
        let card = "<details><summary>Scene</summary><div>Region: Vale</div></details>";
        let out = rows(card, MarkupMode::Render);
        assert!(out.iter().any(|l| l.contains("Scene")), "{out:?}");
        assert!(out.iter().any(|l| l.contains("Region: Vale")), "{out:?}");
        assert!(style_at(card, "Region")
            .add_modifier
            .contains(Modifier::DIM));
        assert!(!out.join("\n").contains('<'));
        // Style/script/comments vanish whole.
        let hidden = "a<style>.x{color:red}</style><script>bad()</script><!-- note -->b";
        assert_eq!(rows(hidden, MarkupMode::Render), vec!["ab"]);
        assert_eq!(
            rows("fish &amp; chips &lt;3", MarkupMode::Render),
            vec!["fish & chips <3"]
        );
        assert_eq!(
            rows("1 < 2 and 3 > 2", MarkupMode::Render),
            vec!["1 < 2 and 3 > 2"]
        );
    }

    #[test]
    fn tracker_html_renders_as_a_compact_dim_card() {
        let html = "<details class=\"voyage-main-header\">\n\
            <summary><div><strong>The Inn, Vale</strong><span>Day 1 | Morning</span></div></summary>\n\
            <div>\n\
            <details><summary>Scene Details</summary><div>\n\
            <details><summary>NPCs:</summary><div>Tarpi</div></details>\n\
            <details><summary>Tasks:</summary><div>Do the thing</div></details>\n\
            </div></details>\n\
            </div></details>\n\
            <div><font color=\"#ff0000\">\"Evening.\"</font> she said.\n\n\
            Second paragraph stays.</div>";
        let out = rows(html, MarkupMode::Render);
        let joined = out.join("\n");
        assert!(joined.contains("The Inn, Vale Day 1 | Morning"), "{out:?}");
        for needle in [
            "Scene Details",
            "NPCs:",
            "Tarpi",
            "Tasks:",
            "Do the thing",
            "Second paragraph stays.",
        ] {
            assert!(joined.contains(needle), "{needle} missing in {out:?}");
        }
        let before_evening: Vec<&String> =
            out.iter().take_while(|l| !l.contains("Evening.")).collect();
        assert!(
            !before_evening.iter().any(|l| l.trim().is_empty()),
            "compact card: {out:?}"
        );
        assert!(style_at(html, "NPCs").add_modifier.contains(Modifier::DIM));
        assert_eq!(
            style_at(html, "\"Evening.\"").fg,
            Some(Color::Rgb(255, 0, 0)),
            "font colour still wins inside a dim card"
        );
    }

    #[test]
    fn markdown_blocks_render_as_terminal_layout() {
        assert_eq!(
            rows("- one\n- two\n\n1. first\n2. second", MarkupMode::Render),
            vec!["\u{2022} one", "\u{2022} two", "", "1. first", "2. second"]
        );
        let quote = rows("> quoted words", MarkupMode::Render);
        assert_eq!(quote, vec!["\u{2502} quoted words"]);
        assert_eq!(
            rows(
                "see [the docs](https://example.com) now",
                MarkupMode::Render
            ),
            vec!["see the docs now"]
        );
        let table = rows(
            "| Name | Value |\n| --- | --- |\n| A | 1 |",
            MarkupMode::Render,
        );
        assert_eq!(table, vec!["Name \u{2502} Value", "A \u{2502} 1"]);
        assert_eq!(
            rows("```rust\nlet x = 1;\n```", MarkupMode::Render),
            vec!["let x = 1;"]
        );
        // An ordered list starting at the largest u64 must not overflow
        // while numbering later items.
        assert_eq!(
            rows(
                "<ol start=\"18446744073709551615\"><li>a</li><li>b</li></ol>",
                MarkupMode::Render
            ),
            vec!["18446744073709551615. a", "18446744073709551615. b"]
        );
        assert_eq!(
            rows("```\na\n\n```\nafter", MarkupMode::Render),
            vec!["a", "", "after"]
        );
        assert!(style_at("**bold** and *italic*", "bold")
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(
            style_at("*italic*", "italic").fg,
            theme::current().prose_color(true, false, false)
        );
    }

    #[test]
    fn prose_speech_macros_and_raw_mode_stay_available() {
        let t = theme::current();
        let lines = render("\"speech\" {{char}}", MarkupMode::Render);
        let chars: Vec<StyledChar> = lines[0].clone();
        let speech = chars.iter().find(|(c, _)| *c == 's').unwrap().1;
        assert_eq!(speech.fg, t.prose_color(false, true, false));
        let macro_start = "\"speech\" ".chars().count();
        for &(c, st) in &chars[macro_start..] {
            let _ = c;
            assert_eq!(st, t.macro_style());
        }
        // Raw shows the markup literally but keeps the prose colours.
        let raw = render("*soft* \"talk\" {{char}}", MarkupMode::Raw);
        let raw_chars = &raw[0];
        let narration = t.prose_color(true, false, false);
        let soft_at = "*soft*".find("soft").unwrap();
        for &(_, st) in &raw_chars[soft_at..soft_at + 4] {
            assert_eq!(st.fg, narration, "raw narration keeps its colour");
        }
        let marker = raw_chars[0].1;
        assert_eq!(marker.fg, narration, "raw narration markers are coloured");
        let talk_at = "*soft* \"".chars().count();
        assert_eq!(
            raw_chars[talk_at].1.fg,
            t.prose_color(false, true, false),
            "raw speech keeps its colour"
        );
        let macro_at = "*soft* \"talk\" ".chars().count();
        for &(_, st) in &raw_chars[macro_at..] {
            assert_eq!(st, t.macro_style(), "raw macro keeps its colour");
        }
        assert_eq!(
            rows("<b>bold</b> **x** ## head", MarkupMode::Raw),
            vec!["<b>bold</b> **x** ## head"]
        );
        // Strip keeps the words and hides markup blocks whole, while the
        // prose colours that survive stripping stay styled.
        assert_eq!(
            rows("<b>Hello</b> **x**", MarkupMode::Strip),
            vec!["Hello x"]
        );
        let stripped = render("**x** \"talk\" {{char}}", MarkupMode::Strip);
        let stripped_chars = &stripped[0];
        let text: String = stripped_chars.iter().map(|(c, _)| *c).collect();
        assert_eq!(text, "x \"talk\" {{char}}");
        let talk_at = "x \"".chars().count();
        assert_eq!(
            stripped_chars[talk_at].1.fg,
            t.prose_color(false, true, false),
            "stripped speech keeps its colour"
        );
        let macro_at = "x \"talk\" ".chars().count();
        for &(_, st) in &stripped_chars[macro_at..] {
            assert_eq!(st, t.macro_style(), "stripped macro keeps its colour");
        }
        assert_eq!(
            rows(
                "before<details><summary>Hidden</summary>x</details>after",
                MarkupMode::Strip
            ),
            vec!["beforeafter"]
        );
        // Decoded entities are words, not markup to parse again.
        assert_eq!(
            rows("&lt;b&gt;hi&lt;/b&gt;", MarkupMode::Strip),
            vec!["<b>hi</b>"]
        );
    }

    #[test]
    fn inline_elements_keep_words_spaced_and_streaming_partials_render() {
        let glued = "<strong>Vale</strong><span>Day 1</span>";
        assert_eq!(rows(glued, MarkupMode::Render), vec!["Vale Day 1"]);
        let partial = render("<b>still typ", MarkupMode::Render);
        assert_eq!(
            partial
                .iter()
                .map(|l| l.iter().map(|(c, _)| *c).collect::<String>())
                .collect::<Vec<_>>(),
            vec!["still typ"]
        );
        assert!(partial[0][0].1.add_modifier.contains(Modifier::BOLD));
        // Unclosed markdown markers remain literal rather than eating words.
        assert_eq!(rows("2 * 3 = 6", MarkupMode::Render), vec!["2 * 3 = 6"]);
        assert_eq!(
            rows("snake_case stays", MarkupMode::Render),
            vec!["snake_case stays"]
        );
    }

    #[test]
    fn emphasis_tolerates_spaces_just_inside_the_markers() {
        let t = theme::current();
        let narr = t.prose_color(true, false, false);
        for text in ["*hi *", "**hi **", "_hi _", "***hi ***"] {
            assert_eq!(rows(text, MarkupMode::Render), vec!["hi"], "{text:?}");
        }
        // Leading-space emphasis works mid-line (a line-leading `* ` is a bullet).
        for text in ["said * hi*", "said * hi *"] {
            assert_eq!(rows(text, MarkupMode::Render), vec!["said hi"], "{text:?}");
        }
        // Words stay separated when the stray space was the only separator.
        assert_eq!(rows("said* hi*", MarkupMode::Render), vec!["said hi"]);
        assert_eq!(
            rows("she nodded *hi * and left", MarkupMode::Render),
            vec!["she nodded hi and left"]
        );
        // The words keep the prose colours.
        assert_eq!(style_at("*hi *", "hi").fg, narr);
        assert!(style_at("**hi **", "hi")
            .add_modifier
            .contains(Modifier::BOLD));

        // Maths, bullets, code and HTML are not rewritten.
        assert_eq!(rows("2 * 3 * 4", MarkupMode::Render), vec!["2 * 3 * 4"]);
        assert_eq!(
            rows("* bullet * two", MarkupMode::Render),
            vec!["\u{2022} bullet * two"]
        );
        assert_eq!(rows("`*hi *`", MarkupMode::Render), vec!["*hi *"]);
        assert_eq!(rows("```\n*hi *\n```", MarkupMode::Render), vec!["*hi *"]);
        assert_eq!(
            rows("<span title=\"*hi *\">x</span>", MarkupMode::Render),
            vec!["x"]
        );
    }

    #[test]
    fn image_render_modes_show_text_or_hide_without_image_specs() {
        let src = "data:image/png;base64,AAAA";
        let md = format!("before\n\n![cat]({src})\n\nafter");
        let html = format!("<p>a <img src=\"{src}\" alt=\"cat\" width=\"40\"> b</p>");

        for input in [&md, &html] {
            let doc =
                render_document_with_image_mode(input, MarkupMode::Render, ImageRenderMode::Text);
            assert!(
                doc.images.is_empty(),
                "text mode must not emit an image spec"
            );
            assert!(
                !doc.lines.iter().any(|l| inlineimg::is_marker_line(l)),
                "text mode must not emit an image marker"
            );
            let text: String = doc
                .lines
                .iter()
                .flat_map(|l| l.iter().map(|(c, _)| *c))
                .collect();
            assert!(
                text.contains("[Image]"),
                "text mode shows [Image]: {text:?}"
            );
            assert!(!text.contains("cat"), "alt text is not used: {text:?}");
            assert!(!text.contains(src), "source URL is not shown: {text:?}");

            let doc =
                render_document_with_image_mode(input, MarkupMode::Render, ImageRenderMode::Hide);
            assert!(
                doc.images.is_empty(),
                "hide mode must not emit an image spec"
            );
            assert!(
                !doc.lines.iter().any(|l| inlineimg::is_marker_line(l)),
                "hide mode must not emit an image marker"
            );
            let text: String = doc
                .lines
                .iter()
                .flat_map(|l| l.iter().map(|(c, _)| *c))
                .collect();
            assert!(!text.contains("[Image]"), "hide shows nothing: {text:?}");
            assert!(!text.contains("cat"), "hide shows no alt text: {text:?}");
            assert!(text.contains("before") || text.contains('a'), "{text:?}");
        }

        // Strip and raw keep their own markup handling; image mode does not
        // override them.
        let strip = render_document_with_image_mode(&md, MarkupMode::Strip, ImageRenderMode::Text);
        assert!(strip.images.is_empty());
        let strip_text: String = strip
            .lines
            .iter()
            .flat_map(|l| l.iter().map(|(c, _)| *c))
            .collect();
        assert!(!strip_text.contains("[Image]"), "{strip_text:?}");
        assert!(strip_text.contains("cat"), "{strip_text:?}");
        let raw = render_document_with_image_mode(&md, MarkupMode::Raw, ImageRenderMode::Text);
        assert!(raw.images.is_empty());
        let raw_text: String = raw
            .lines
            .iter()
            .flat_map(|l| l.iter().map(|(c, _)| *c))
            .collect();
        assert!(raw_text.contains("![cat]"), "{raw_text:?}");
        assert!(!raw_text.contains("[Image]"), "{raw_text:?}");
    }
}
