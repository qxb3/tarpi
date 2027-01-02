//! `/formatting`: a full-screen editor for the context template, the instruct
//! template and the reply-cleanup switches (see `formatting`), opened from
//! inside a chat like `/api`. Which settings exist comes from
//! `formatting::FIELDS`, so a new one needs no changes here.

use crate::formatting::{self, Field, Formatting, Kind, Sec, FIELDS};
use crate::input::{Input, Mode};
use crate::theme;
use crate::tui::{
    confirm_choice, keep_row_visible, list_jump, nav_selection, ConfirmChoice, ListJump,
};
#[cfg(test)]
use crate::ui::char_width as cw;
use crate::ui::{
    self, arrows, centered, cols_of as dwidth, fit_cols as clip, is_hovered, Button, Component,
};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use serde_json::{json, Value};

// ------------------------------------------------------------------- state

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Header(&'static str),
    /// Index into `FIELDS`.
    Field(usize),
    /// A blank line between sections.
    Blank,
}

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    Quit,
    ResetAll,
}

enum Modal {
    None,
    /// Typing a text setting, in the chat box's editor (vim modes when they
    /// are on). The story string is lines of its own; every other text is one
    /// line, with a line break typed as `\n`.
    Multi(Box<MultiEdit>),
    Confirm(Confirm),
    /// Choosing a preset of this template (the one the cursor is in).
    Presets(Sec, usize),
}

/// A text setting in a window of its own: the chat box's editor, so every vim
/// motion works (when `editor.vim.enabled`). The story string has real line breaks;
/// the other texts are one line (`single`) and the window is only as big as
/// the text needs.
/// What a number-only text window accepts: plain digits, digits with an
/// optional leading `-`, or a decimal (`digits`, one `.` — a typed `,` is
/// read as the decimal point — and an optional leading `-`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumericKind {
    UnsignedInt,
    SignedInt,
    Decimal { signed: bool },
}

impl NumericKind {
    fn allows_sign(self) -> bool {
        match self {
            NumericKind::UnsignedInt => false,
            NumericKind::SignedInt => true,
            NumericKind::Decimal { signed } => signed,
        }
    }

    fn is_decimal(self) -> bool {
        matches!(self, NumericKind::Decimal { .. })
    }
}

/// `text` with everything a number of `kind` cannot hold removed, and
/// `cursor` (a char index) mapped onto the surviving characters before it:
/// digits always survive, `-` only as the first surviving character of a
/// signed kind, and `.`/`,` only once, as `.`, in a decimal kind.
pub(crate) fn sanitize_numeric_text(
    text: &str,
    kind: NumericKind,
    cursor: usize,
) -> (String, usize) {
    let mut out = String::new();
    let mut kept_before = 0usize;
    let mut seen_dot = false;
    for (i, c) in text.chars().enumerate() {
        let keep = match c {
            '0'..='9' => true,
            '-' => kind.allows_sign() && out.is_empty(),
            '.' | ',' => kind.is_decimal() && !seen_dot,
            _ => false,
        };
        if keep {
            if c == '.' || c == ',' {
                seen_dot = true;
                out.push('.');
            } else {
                out.push(c);
            }
            if i < cursor {
                kept_before += 1;
            }
        }
    }
    (out, kept_before)
}

pub(crate) struct MultiEdit {
    pub(crate) input: Input,
    /// A one-line setting: Enter accepts, a line break is typed as `\n`.
    pub(crate) single: bool,
    /// A number-only window (`None` for ordinary text): every key and paste
    /// is cleaned to this kind in `multi_edit_key`/`sanitize_numeric`, so a
    /// letter can never stay in the text (see `set_numeric`).
    pub(crate) numeric: Option<NumericKind>,
    /// The text when the window opened (Esc asks before dropping a change).
    orig: String,
    /// First visible row (`draw_multi` keeps the cursor in view while
    /// `follow`; the wheel turns `follow` off so the view can scroll away).
    scroll: usize,
    /// First visible column when wrapping is off (`editor.wrap: false`):
    /// adjusted in `draw_multi` to keep the cursor in view, 0 when wrapping.
    hscroll: usize,
    /// Keep the cursor in view on the next draw (true after keys, false
    /// while the mouse wheel scrolls).
    follow: bool,
    /// Text width, visible rows and total wrapped rows, set when drawing.
    /// The width is the layout width: the visible width when wrapping, the
    /// full logical width when wrapping is off.
    pub(crate) w: usize,
    h: usize,
    total: usize,
    /// Screen rectangle of the visible text rows (inside the border), for
    /// clicks and taps that move the cursor.
    pub(crate) text_rect: Rect,
    /// Esc was pressed with unaccepted changes; Esc again drops them.
    armed: bool,
    pub(crate) note: Option<(String, bool)>,
    /// Shown on the bottom row instead of the usual keys, when there is no
    /// message and no `:` command.
    pub(crate) hint: Option<&'static str>,
    /// Yanked clipboard text, harvested by the screen wrapper.
    pub(crate) clipboard: Option<String>,
}

/// How a key left the text window (see `multi_edit_key`).
pub(crate) enum EditEnd {
    /// Still open.
    Keep,
    /// Accepted: this is the text.
    Accept(String),
    /// Cancelled.
    Cancel,
}

impl MultiEdit {
    /// A text window on `text`, with the vim settings of `cfg` (the chat box).
    /// `single`: one line (Enter accepts); otherwise real line breaks.
    pub(crate) fn open(cfg: &Input, text: String, single: bool) -> MultiEdit {
        // A one-line window never holds a real line break, not even one the
        // stored value arrived with (callers that encode a break as `\n`
        // pass it already escaped, so only a stray break is affected).
        let text = if single {
            text.chars()
                .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
                .collect()
        } else {
            text
        };
        let mut input = Input::default();
        input.copy_config(cfg);
        if single {
            // Quotes and brackets are typed as they are in these texts.
            input.set_autopair(false);
        }
        // The cursor starts at the very beginning; only a one-line text with
        // the vim modes off starts at its end (ready to append).
        input.cursor = if single && !input.vim_enabled() {
            text.chars().count()
        } else {
            0
        };
        input.text = text.clone();
        // The window opens in NORMAL mode (INSERT when the vim modes are off).
        input.enter_insert();
        if input.vim_enabled() {
            input.enter_normal();
        }
        MultiEdit {
            input,
            single,
            numeric: None,
            orig: text,
            scroll: 0,
            hscroll: 0,
            follow: true,
            w: 60,
            h: 10,
            total: 0,
            text_rect: Rect::default(),
            armed: false,
            note: None,
            hint: None,
            clipboard: None,
        }
    }

    /// Make this a number-only window of `kind` (or plain text with `None`),
    /// cleaning the opening text at once. Callers set it right after `open`.
    pub(crate) fn set_numeric(&mut self, kind: Option<NumericKind>) {
        self.numeric = kind;
        self.sanitize_numeric();
    }

    /// Strip whatever the text holds that a number of this window's kind
    /// cannot (see `sanitize_numeric_text`); a no-op for plain text windows
    /// and while a `:` command is being typed.
    pub(crate) fn sanitize_numeric(&mut self) {
        let Some(kind) = self.numeric else {
            return;
        };
        if self.input.mode == Mode::Command {
            return;
        }
        let (text, cursor) = sanitize_numeric_text(&self.input.text, kind, self.input.cursor);
        self.input.text = text;
        self.input.cursor = cursor;
    }
}

struct Tui {
    /// The chat box: only its vim settings are used (`editor.vim.enabled`, leader,
    /// the keys that leave INSERT mode).
    cfg: Input,
    fmt: Formatting,
    /// What the file holds (or the defaults when there is none): "unsaved
    /// changes" means `fmt` differs from this.
    saved: Formatting,
    /// Earlier states of `fmt`, newest last (`u` goes back one).
    undo: Vec<Formatting>,
    /// `formatting.yaml` could not be read: keep a copy before it is replaced.
    backup_first: bool,
    rows: Vec<Row>,
    /// Selected row (index into `rows`).
    row: usize,
    /// A first `g` was typed on a list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    /// Scroll to keep the selected row visible (off while using the wheel).
    follow: bool,
    status: Option<(String, bool)>,
    modal: Modal,
    quit: bool,
    rows_rect: Rect,
    /// Clipboard text yanked in a modal editor, for the loop to run as
    /// an External-lane job.
    pending_clipboard: Option<String>,
    save_requested: bool,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
}

impl Tui {
    fn new(fmt: Formatting) -> Tui {
        let mut rows = Vec::new();
        let mut sec = None;
        for (i, fd) in FIELDS.iter().enumerate() {
            if sec != Some(fd.sec) {
                if sec.is_some() {
                    rows.push(Row::Blank);
                }
                sec = Some(fd.sec);
                rows.push(Row::Header(fd.sec.title()));
            }
            rows.push(Row::Field(i));
        }
        Tui {
            cfg: Input::default(),
            saved: fmt.clone(),
            undo: Vec::new(),
            backup_first: false,
            fmt,
            rows,
            row: 1,
            pending_g: false,
            scroll: 0,
            follow: true,
            status: None,
            modal: Modal::None,
            quit: false,
            rows_rect: Rect::default(),
            pending_clipboard: None,
            save_requested: false,
            hover: None,
        }
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    /// Whether the settings differ from what is saved.
    fn dirty(&self) -> bool {
        self.fmt.normalized() != self.saved.normalized()
    }

    /// Remember the settings as they are, before a change.
    fn snapshot(&mut self) {
        if self.undo.len() >= 100 {
            self.undo.remove(0);
        }
        self.undo.push(self.fmt.clone());
    }

    /// `u`: take back the last change.
    fn undo_last(&mut self) {
        match self.undo.pop() {
            Some(prev) => {
                self.fmt = prev;
                self.say("undone", false);
            }
            None => self.say("nothing to undo", true),
        }
    }

    /// Tab / Shift+Tab: the first setting of the next / previous section.
    fn jump_section(&mut self, dir: i32) {
        let heads: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::Header(_)))
            .map(|(i, _)| i)
            .collect();
        if heads.is_empty() {
            return;
        }
        let cur = heads.iter().rposition(|h| *h <= self.row).unwrap_or(0) as i32;
        let next = (cur + dir).rem_euclid(heads.len() as i32) as usize;
        self.row = (heads[next] + 1).min(self.rows.len().saturating_sub(1));
        self.follow = true;
    }

    fn field(&self) -> Option<&'static Field> {
        match self.rows.get(self.row) {
            Some(Row::Field(i)) => FIELDS.get(*i),
            _ => None,
        }
    }

    fn move_row(&mut self, dir: i32) {
        let n = self.rows.len() as i32;
        let mut r = self.row as i32;
        loop {
            r += dir;
            if r < 0 || r >= n {
                return;
            }
            if matches!(self.rows[r as usize], Row::Field(_)) {
                self.row = r as usize;
                self.follow = true;
                return;
            }
        }
    }

    fn set(&mut self, fd: &Field, v: Value) {
        if self.fmt.get(fd) != v {
            self.snapshot();
            self.fmt.set(fd, v);
        }
    }

    /// Left / Right: flip a switch, step through a list of choices, or step
    /// the streaming speed (`dir` is ±1, or ±10 with Shift). Enter on the
    /// speed still opens the text editor, for an exact number.
    fn adjust(&mut self, dir: i32) {
        let Some(fd) = self.field() else {
            return;
        };
        match fd.kind {
            Kind::Toggle => {
                let on = self.fmt.get(fd).as_bool().unwrap_or(false);
                self.set(fd, Value::Bool(!on));
            }
            Kind::Choice(opts) => {
                let cur = self.fmt.get(fd);
                let i = opts
                    .iter()
                    .position(|o| Some(*o) == cur.as_str())
                    .unwrap_or(0) as i32;
                let j = (i + dir.signum()).rem_euclid(opts.len() as i32) as usize;
                self.set(fd, json!(opts[j]));
            }
            Kind::Text => {
                if fd.key == "streaming_speed" {
                    let cur = self.fmt.get(fd);
                    let n: i64 = cur.as_str().unwrap_or("").trim().parse().unwrap_or(0);
                    let n = (n + dir as i64).clamp(0, 9999);
                    self.set(fd, json!(n.to_string()));
                }
            }
        }
    }

    /// Enter: type a new text, or flip / step the setting.
    fn begin_edit(&mut self) {
        let Some(fd) = self.field() else {
            return;
        };
        if fd.kind != Kind::Text {
            self.adjust(1);
            return;
        }
        let v = self.fmt.get(fd);
        let single = fd.key != "story_string";
        let text = if single {
            // One line: a line break shows as `\n`.
            formatting::esc(v.as_str().unwrap_or(""))
        } else {
            // Several lines: real line breaks.
            v.as_str()
                .unwrap_or("")
                .replace("\r\n", "\n")
                .replace('\r', "\n")
        };
        let mut m = MultiEdit::open(&self.cfg, text, single);
        if matches!(fd.key, "streaming_speed" | "story_string_depth") {
            // The number-only texts in formatting: tokens per second, and
            // messages from the end. Both are whole numbers, 0 or more.
            m.set_numeric(Some(NumericKind::UnsignedInt));
        }
        self.modal = Modal::Multi(Box::new(m));
    }

    /// Store a typed text. `Err` (the editor stays open) when the setting
    /// cannot hold it; things that are accepted but look wrong are said in the
    /// status line.
    fn commit_edit(&mut self, text: &str) -> Result<(), String> {
        self.commit_value(formatting::unesc(text))
    }

    /// Like `commit_edit`, for a text that already has its real line breaks.
    fn commit_value(&mut self, value: String) -> Result<(), String> {
        let Some(fd) = self.field() else {
            return Ok(());
        };
        formatting::validate(fd, &value)?;
        let warn = formatting::warnings(fd, &value);
        self.set(fd, Value::String(value));
        if !warn.is_empty() {
            self.say(format!("saved as typed, but: {}", warn.join("; ")), true);
        }
        Ok(())
    }

    fn reset_row(&mut self) {
        let Some(fd) = self.field() else {
            return;
        };
        self.set(fd, fd.default_value());
        self.fmt.reset(fd);
        self.say(format!("{} reset to its default", fd.label), false);
    }

    fn reset_all(&mut self) {
        self.snapshot();
        self.fmt = Formatting::default();
        self.say("every setting is back to its default (u undoes)", false);
    }

    /// `p`: the presets of the template the selected setting belongs to.
    fn open_presets(&mut self) {
        match self.field().map(|fd| fd.sec) {
            Some(sec) if !formatting::presets(sec).is_empty() => {
                // The cursor starts on the preset in use, if there is one.
                let at = formatting::presets(sec)
                    .iter()
                    .position(|p| self.fmt.preset_is_current(p))
                    .unwrap_or(0);
                self.modal = Modal::Presets(sec, at);
            }
            _ => self.say("this part has no presets", true),
        }
    }

    fn apply_preset(&mut self, sec: Sec, i: usize) {
        let Some(p) = formatting::presets(sec).get(i).copied() else {
            return;
        };
        self.snapshot();
        self.fmt.apply_preset(p);
        self.say(
            format!(
                "{} preset '{}' applied (u undoes, s saves)",
                sec.title().to_lowercase(),
                p.name
            ),
            false,
        );
    }

    fn save(&mut self) {
        // the actual write runs as a lane job (the screen
        // wrapper harvests this flag); nothing touches disk here.
        self.save_requested = true;
    }

    fn try_quit(&mut self) {
        if self.dirty() {
            self.modal = Modal::Confirm(Confirm::Quit);
        } else {
            self.quit = true;
        }
    }

    /// The selected text setting as it is typed (`\n` for a line break),
    /// wrapped to `width` columns, at most `max` rows; nothing for a switch, a
    /// choice or an empty text.
    fn detail_lines(&self, width: usize, max: usize) -> Vec<Line<'static>> {
        let Some(fd) = self.field() else {
            return Vec::new();
        };
        if fd.kind != Kind::Text {
            return Vec::new();
        }
        let v = self.fmt.get(fd);
        let raw = v.as_str().unwrap_or("");
        // The story string preview keeps its real line breaks (the editor
        // does too); one-line values show typed line breaks as `\n`.
        let text = if fd.key == "story_string" {
            raw.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            formatting::esc(raw)
        };
        if text.trim().is_empty() {
            return Vec::new();
        }
        let width = width.max(1);
        // One short row is what the setting's own line already shows.
        let first_w = dwidth(text.lines().next().unwrap_or(""));
        if !text.contains('\n')
            && first_w <= width
            && fd.key != "story_string"
            && first_w + 30 <= width
        {
            return Vec::new();
        }
        let base = Style::default().fg(theme::soft());
        let lines = ui::text_preview_rows(&text, width, base, &[]);
        let total = lines.len();
        let mut out: Vec<Line<'static>> = lines.into_iter().take(max).collect();
        if total > max {
            if let Some(last) = out.last_mut() {
                last.spans.push(Span::styled("\u{2026}", base));
            }
        }
        out
    }

    // ------------------------------------------------------------- events

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c')) {
            self.try_quit();
            return;
        }
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::Multi(m) => {
                if let Some(m) = self.multi_key(*m, k) {
                    self.modal = Modal::Multi(Box::new(m));
                }
            }
            Modal::Confirm(what) => {
                let choice = confirm_choice(&k);
                match what {
                    Confirm::Quit => match choice {
                        ConfirmChoice::Yes => {
                            self.save();
                            self.quit = !self.dirty();
                        }
                        ConfirmChoice::No => self.quit = true,
                        ConfirmChoice::Cancel if k.code == KeyCode::Char('s') => {
                            self.save();
                            self.quit = !self.dirty();
                        }
                        ConfirmChoice::Cancel => {}
                    },
                    Confirm::ResetAll => {
                        if choice == ConfirmChoice::Yes {
                            self.reset_all();
                        }
                    }
                }
            }
            Modal::Presets(sec, mut i) => {
                let count = formatting::presets(sec).len();
                let vim = self.cfg.vim_enabled();
                let jump = list_jump(&mut self.pending_g, &k, vim);
                if jump == ListJump::Pending {
                    self.modal = Modal::Presets(sec, i);
                    return;
                }
                let mut keep = true;
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
                    keep = false;
                } else if k.code == KeyCode::Enter {
                    self.apply_preset(sec, i);
                    keep = false;
                } else if jump == ListJump::First {
                    i = 0;
                } else if jump == ListJump::Last {
                    i = count.saturating_sub(1);
                } else {
                    nav_selection(&k, &mut i, count, 8, true);
                }
                if keep {
                    self.modal = Modal::Presets(sec, i);
                }
            }
            Modal::None => self.on_key_plain(k),
        }
    }

    fn on_key_plain(&mut self, k: KeyEvent) {
        self.status = None;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
            ListJump::Pending => return,
            ListJump::First => {
                self.row = self
                    .rows
                    .iter()
                    .position(|r| matches!(r, Row::Field(_)))
                    .unwrap_or(0);
                self.follow = true;
                return;
            }
            ListJump::Last => {
                self.row = self
                    .rows
                    .iter()
                    .rposition(|r| matches!(r, Row::Field(_)))
                    .unwrap_or_else(|| self.rows.len().saturating_sub(1));
                self.follow = true;
                return;
            }
            ListJump::None => {}
        }
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.try_quit(),
            KeyCode::Char('s') => self.save(),
            KeyCode::Char('p') => self.open_presets(),
            KeyCode::Char('u') => self.undo_last(),
            KeyCode::Tab => self.jump_section(1),
            KeyCode::BackTab => self.jump_section(-1),
            KeyCode::Char('R') => self.modal = Modal::Confirm(Confirm::ResetAll),
            KeyCode::Char('r') | KeyCode::Backspace | KeyCode::Delete => self.reset_row(),
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::PageUp => (0..8).for_each(|_| self.move_row(-1)),
            KeyCode::PageDown => (0..8).for_each(|_| self.move_row(1)),
            KeyCode::Left if shift => self.adjust(-10),
            KeyCode::Right if shift => self.adjust(10),
            KeyCode::Left | KeyCode::Char('h') => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') => self.adjust(1),
            // Space flips a switch (e.g. Example messages), like Enter
            // and the arrows; on a text or choice row it does nothing.
            KeyCode::Char(' ')
                if !ctrl && self.field().is_some_and(|fd| fd.kind == Kind::Toggle) =>
            {
                self.adjust(1);
            }
            KeyCode::Home => {
                self.row = 1;
                self.follow = true;
            }
            KeyCode::End => {
                self.row = self.rows.len().saturating_sub(1);
                self.follow = true;
            }
            KeyCode::Enter => self.begin_edit(),
            _ => {}
        }
    }

    /// A key in the text window. `None`: the window is closed (accepted or
    /// cancelled).
    fn multi_key(&mut self, mut m: MultiEdit, k: KeyEvent) -> Option<MultiEdit> {
        self.status = None;
        match multi_edit_key(&mut m, k) {
            EditEnd::Keep => Some(m),
            EditEnd::Cancel => None,
            EditEnd::Accept(text) => {
                let done = if m.single {
                    self.commit_edit(&text)
                } else {
                    self.commit_value(text)
                };
                match done {
                    Ok(()) => None,
                    Err(e) => {
                        m.note = Some((e, true));
                        Some(m)
                    }
                }
            }
        }
    }

    fn on_paste(&mut self, s: &str) {
        if let Modal::Multi(m) = &mut self.modal {
            if m.input.mode == Mode::Command {
                return;
            }
            let text = s.replace("\r\n", "\n").replace('\r', "\n");
            if m.single {
                // One line: a pasted line break becomes `\n`, other control
                // characters are dropped.
                let one: String = text
                    .chars()
                    .filter(|c| *c == '\n' || !c.is_control())
                    .map(|c| {
                        if c == '\n' {
                            "\\n".to_string()
                        } else {
                            c.to_string()
                        }
                    })
                    .collect();
                m.input.paste_text(&one);
                m.sanitize_numeric();
            } else {
                m.input.paste_text(&text);
            }
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        if let Modal::Multi(edit) = &mut self.modal {
            multi_edit_mouse(edit, m);
            return;
        }
        if !matches!(self.modal, Modal::None) {
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll += 3;
            }
            MouseEventKind::Down(MouseButton::Left) if self.rows_rect.contains(pos) => {
                let r = self.scroll + (m.row - self.rows_rect.y) as usize;
                if matches!(self.rows.get(r), Some(Row::Field(_))) {
                    // A click selects; a click on the selected row acts on it.
                    let was = self.row == r;
                    self.row = r;
                    self.follow = true;
                    self.status = None;
                    if was {
                        self.begin_edit();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Up (`dir < 0`) / Down one display row in the story string window.
fn multi_vertical(m: &mut MultiEdit, dir: i32) {
    m.input.move_vertical(dir, m.w.max(1));
}

/// Scroll a text window by `delta` display rows without moving the cursor.
/// The next key press turns cursor-follow back on (`multi_edit_key`).
pub(crate) fn multi_edit_scroll(m: &mut MultiEdit, delta: isize) {
    let max = m.total.saturating_sub(m.h);
    m.scroll = (m.scroll as isize + delta).clamp(0, max as isize) as usize;
    m.follow = false;
}

/// The char index at a cell inside a text window's visible rows (the
/// pointer is clamped into the rect, so a drag past an edge still selects
/// to that edge). `None` outside the window or in COMMAND mode.
fn multi_edit_index(m: &MultiEdit, x: u16, y: u16) -> Option<usize> {
    if m.input.mode == Mode::Command || m.text_rect.width == 0 || m.text_rect.height == 0 {
        return None;
    }
    let r = m.text_rect;
    let cx = x.clamp(r.x, r.x + r.width - 1);
    let cy = y.clamp(r.y, r.y + r.height - 1);
    let row = m.scroll + (cy - r.y) as usize;
    // With wrapping off the visible columns start at `hscroll` (`m.w` is
    // the full logical width then, and `row` is a logical line).
    let col = (cx - r.x) as usize + m.hscroll;
    Some(ui::index_at(&m.input.text, m.w.max(1), row, col).min(m.input.len_chars()))
}

/// Move the cursor to a click/tap inside a text window's visible rows, and
/// remember the press point for a possible drag selection.
fn multi_edit_click(m: &mut MultiEdit, x: u16, y: u16) -> bool {
    if m.input.mode == Mode::Command {
        return false;
    }
    let pos = Position::new(x, y);
    if !m.text_rect.contains(pos) {
        return false;
    }
    let Some(idx) = multi_edit_index(m, x, y) else {
        return false;
    };
    m.input.mouse_press(idx, x, y);
    if !m.input.tap_move_cursor() {
        return false;
    }
    m.input.cursor = idx;
    m.input.cancel_pending();
    m.input.clamp_normal();
    m.follow = true;
    true
}

/// Whether a mouse press lands inside the text area of an open `MultiEdit`
/// window (used by the phone keyboard handoff; it ignores
/// `mouse.tap_to_move_cursor`).
pub(crate) fn multi_edit_tap_text(m: &MultiEdit, ev: &MouseEvent) -> bool {
    matches!(ev.kind, MouseEventKind::Down(MouseButton::Left))
        && m.text_rect.contains(Position::new(ev.column, ev.row))
}

/// Mouse scrolling, click/tap-to-move-cursor and drag text selection for a
/// text window. Returns true when it consumed the event. Every screen
/// hosting a `MultiEdit` routes mouse events here. A drag past the
/// threshold selects (VISUAL mode when vim is on) and releasing copies the
/// selection into `clipboard`, harvested by the screen wrapper like a yank.
pub(crate) fn multi_edit_mouse(m: &mut MultiEdit, ev: MouseEvent) -> bool {
    match ev.kind {
        MouseEventKind::ScrollUp => {
            multi_edit_scroll(m, -3);
            true
        }
        MouseEventKind::ScrollDown => {
            multi_edit_scroll(m, 3);
            true
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if m.text_rect.contains(Position::new(ev.column, ev.row)) {
                multi_edit_click(m, ev.column, ev.row)
            } else {
                // Pressing outside the text ends a released selection too.
                m.input.clear_mouse_selection();
                false
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            let Some(idx) = multi_edit_index(m, ev.column, ev.row) else {
                return false;
            };
            if m.input.mouse_drag(idx, ev.column, ev.row) {
                m.follow = true;
                true
            } else {
                false
            }
        }
        MouseEventKind::Up(MouseButton::Left) if m.input.mouse_release().is_some() => {
            m.clipboard = m.input.take_clipboard();
            m.note = Some(("yanking to the clipboard…".to_string(), false));
            m.follow = true;
            true
        }
        _ => false,
    }
}

/// One key in a text window (the chat box's editor, vim modes and `:` line
/// included). Shared by every window of this kind; the caller decides what
/// accepting the text means (and can keep the window open with a note).
pub(crate) fn multi_edit_key(m: &mut MultiEdit, k: KeyEvent) -> EditEnd {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let w = m.w.max(1);
    let page = m.h.saturating_sub(1).max(1);
    let vim = m.input.vim_enabled();
    let mode = m.input.mode;
    m.note = None;
    m.follow = true;
    let was_armed = std::mem::replace(&mut m.armed, false);
    let (mut accept, mut cancel) = (false, false);

    // A one-line window takes no line break from a stray '\n' key either.
    if m.single && matches!(k.code, KeyCode::Char('\n' | '\r')) {
        return EditEnd::Keep;
    }
    if ctrl && k.code == KeyCode::Char('s') {
        accept = true;
    } else if mode == Mode::Command {
        // `:` command line (`:%s/find/new/g`, `:w`, `:wq`).
        match k.code {
            KeyCode::Char('u') if ctrl => m.input.command_clear(),
            KeyCode::Char('w') if ctrl => m.input.command_delete_word(),
            KeyCode::Char(ch) if !ctrl && !alt => m.input.command_push(ch),
            KeyCode::Backspace => m.input.command_backspace(),
            KeyCode::Esc => m.input.cancel_command(),
            KeyCode::Enter => {
                match m.input.run_command() {
                    Ok(msg) if !msg.is_empty() => m.note = Some((msg, false)),
                    Ok(_) => {}
                    Err(e) => m.note = Some((e, true)),
                }
                // `:w` and `:wq` both accept the text and close.
                if m.input.take_write_req() | m.input.take_quit_req() {
                    accept = true;
                }
                if let Some(force) = m.input.take_quit_only_req() {
                    if force || m.input.text == m.orig {
                        // `:q` closes an unchanged window; `:q!` discards
                        // whatever was edited.
                        cancel = true;
                    } else {
                        m.note = Some((
                            "E37: No write since last change (add ! to override)".to_string(),
                            true,
                        ));
                    }
                }
            }
            _ => {}
        }
    } else if vim
        && ctrl
        && !alt
        && matches!(k.code, KeyCode::Char('u') | KeyCode::Char('d'))
        && matches!(mode, Mode::Normal | Mode::Visual)
    {
        let dir = if k.code == KeyCode::Char('u') { -1 } else { 1 };
        m.input.move_rows(dir, (m.h / 2).max(1), w);
    } else if matches!(mode, Mode::Normal | Mode::Visual)
        && !ctrl
        && !alt
        && matches!(k.code, KeyCode::Char(_))
    {
        // NORMAL / VISUAL mode: letters are vim commands. In a one-line
        // window `o`/`O` (open a line below/above) is refused — it would
        // put a real line break in a text that must stay on one line.
        // (In VISUAL mode `o` only swaps the selection ends: allowed.)
        if let KeyCode::Char(ch) = k.code {
            let opens_line = m.single && mode == Mode::Normal && matches!(ch, 'o' | 'O');
            if !opens_line {
                m.input.normal_key(ch, w);
                if let Some(text) = m.input.take_clipboard() {
                    m.note = Some(("yanking to the clipboard…".to_string(), false));
                    m.clipboard = Some(text);
                }
            }
        }
    } else {
        match k.code {
            KeyCode::Esc => match mode {
                Mode::Visual => m.input.exit_visual(),
                // Like vim: Esc leaves INSERT mode.
                Mode::Insert if vim => m.input.enter_normal(),
                _ => {
                    m.input.cancel_pending();
                    if m.input.text != m.orig && !was_armed {
                        m.armed = true;
                        m.note = Some((
                            "changed: Esc again drops it, Ctrl+S accepts".to_string(),
                            true,
                        ));
                    } else {
                        cancel = true;
                    }
                }
            },
            KeyCode::Enter if m.single => accept = true,
            KeyCode::Enter => match mode {
                Mode::Insert => m.input.insert_char('\n'),
                Mode::Normal => multi_vertical(m, 1),
                _ => {}
            },
            KeyCode::Backspace => m.input.backspace(),
            KeyCode::Delete => m.input.delete(),
            KeyCode::Left if alt && !ctrl => m.input.word_left(w),
            KeyCode::Right if alt && !ctrl => m.input.word_right(w),
            KeyCode::Left => m.input.left(),
            KeyCode::Right => m.input.right(),
            KeyCode::Up => multi_vertical(m, -1),
            KeyCode::Down => multi_vertical(m, 1),
            KeyCode::Home => m.input.home(),
            KeyCode::End => m.input.end(),
            KeyCode::PageUp => {
                for _ in 0..page {
                    multi_vertical(m, -1);
                }
            }
            KeyCode::PageDown => {
                for _ in 0..page {
                    multi_vertical(m, 1);
                }
            }
            // The Ctrl shortcuts exist only with the vim modes on.
            KeyCode::Char('a') if ctrl && vim => m.input.home(),
            KeyCode::Char('e') if ctrl && vim => m.input.end(),
            KeyCode::Char('w') if ctrl && vim => m.input.delete_word_back(),
            // INSERT mode; typing the NORMAL-mode keys (`qq`) quickly
            // switches to NORMAL mode.
            KeyCode::Char(ch) if (!ctrl && !alt) || (ctrl && alt) => m.input.type_char(ch),
            _ => {}
        }
    }
    m.input.clamp_normal();
    // A number-only window: whatever this key did (typing, `r` replace,
    // `p`, a `:s` substitution), only the number's own characters survive.
    m.sanitize_numeric();

    if accept {
        return EditEnd::Accept(m.input.text.replace("\r\n", "\n").replace('\r', "\n"));
    }
    if cancel {
        EditEnd::Cancel
    } else {
        EditEnd::Keep
    }
}

// ----------------------------------------------------------------- drawing

/// Columns a character takes on the screen (CJK and full-width forms take 2).
/// `buf` cut into screen rows of at most `w` columns, as `(start, end)`
/// character ranges. There is always at least one row, and a last one for the
/// cursor when the text fills its row exactly.
#[cfg(test)]
fn wrap_rows(buf: &[char], w: usize) -> Vec<(usize, usize)> {
    let w = w.max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut col = 0;
    for (i, c) in buf.iter().enumerate() {
        let k = cw(*c);
        if col + k > w && i > start {
            rows.push((start, i));
            start = i;
            col = 0;
        }
        col += k;
    }
    rows.push((start, buf.len()));
    if col >= w && !buf.is_empty() {
        rows.push((buf.len(), buf.len()));
    }
    rows
}

fn row_line(t: &Tui, idx: usize, width: usize, label_w: usize) -> Line<'static> {
    match t.rows[idx] {
        Row::Blank => Line::from(""),
        Row::Header(h) => Line::from(Span::styled(
            h.to_string(),
            Style::default()
                .fg(theme::muted())
                .add_modifier(Modifier::BOLD),
        )),
        Row::Field(i) => {
            let fd = &FIELDS[i];
            let v = t.fmt.get(fd);
            let (text, empty) = match fd.kind {
                Kind::Toggle => {
                    let s = if v.as_bool().unwrap_or(false) {
                        "[x] on"
                    } else {
                        "[ ] off"
                    };
                    (s.to_string(), false)
                }
                _ if fd.key == "preset_display"
                    || fd.key == "thinking_display"
                    || fd.key == "markup_render"
                    || fd.key == "image_render" =>
                {
                    // Stepped selectors, shown like the lorebook editor's
                    // pick rows: `‹ value ›` (arrows step, Enter steps —
                    // never a text editor).
                    (arrows(v.as_str().unwrap_or("")), false)
                }
                _ if fd.key == "streaming_speed" => {
                    let raw = v.as_str().unwrap_or("");
                    match raw.trim().parse::<i64>() {
                        Ok(n) => (arrows(&format!("{} tok/s", n)), false),
                        Err(_) => {
                            let s = formatting::esc(raw);
                            let empty = s.is_empty();
                            (if empty { "(empty)".to_string() } else { s }, empty)
                        }
                    }
                }
                Kind::Choice(_) => {
                    let s = formatting::esc(v.as_str().unwrap_or(""));
                    let empty = s.is_empty();
                    (if empty { "(empty)".to_string() } else { s }, empty)
                }
                Kind::Text => {
                    let raw = v.as_str().unwrap_or("");
                    if fd.key == "story_string" {
                        // Do not dump the raw template into the list column:
                        // show its size and let the detail pane preview it.
                        let lines = raw.lines().count().max(1);
                        let chars = raw.chars().count();
                        let what = if raw.trim().is_empty() {
                            "(empty)".to_string()
                        } else {
                            format!("{lines} lines \u{b7} {chars} chars \u{b7} preview below")
                        };
                        (what, raw.trim().is_empty())
                    } else {
                        let s = formatting::esc(raw);
                        if s.is_empty() {
                            ("(empty)".to_string(), true)
                        } else if s.contains("\\n") {
                            let first = s.split("\\n").next().unwrap_or("").trim();
                            (format!("{first} \u{2026}"), false)
                        } else {
                            (s, false)
                        }
                    }
                }
            };
            let selected = idx == t.row;
            let label = format!("  {:<w$} ", clip(fd.label, label_w), w = label_w);
            let value = clip(&text, width.saturating_sub(label_w + 4));
            if selected {
                let lstyle = Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD);
                Line::from(vec![
                    Span::styled(label, lstyle),
                    Span::styled(value, lstyle),
                ])
            } else {
                let vs = if empty {
                    Style::default().fg(theme::muted())
                } else {
                    Style::default()
                };
                Line::from(vec![Span::raw(label), Span::styled(value, vs)])
            }
        }
    }
}

/// The mode as the chat box shows it: black on a colour, on the bottom edge.
pub(crate) fn mode_tag(input: &Input) -> Span<'static> {
    let (tag, color) = match input.mode {
        Mode::Insert => (" INSERT ", theme::success()),
        Mode::Normal => (" NORMAL ", theme::special()),
        Mode::Command => (" COMMAND ", theme::info()),
        Mode::Visual => {
            if input.visual_linewise() {
                (" V-LINE ", theme::warning())
            } else {
                (" VISUAL ", theme::warning())
            }
        }
    };
    // Quiet mode tag: its role colour in bold, no filled block.
    let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
    Span::styled(tag, style)
}

/// The window of a text setting: the text as lines, the cursor, a VISUAL
/// selection, the mode on the bottom edge and, in a row below the text, the
/// `:` command, a message or the keys. A one-line setting gets a small window;
/// both grow with the text, up to the screen. A multi-line window carries
/// line numbers in a gutter (a wrapped row's gutter stays blank).
pub(crate) fn draw_multi(
    f: &mut Frame,
    area: Rect,
    title: &str,
    m: &mut MultiEdit,
) -> (Option<(u16, u16)>, Rect) {
    draw_multi_marked(f, area, title, m, &[])
}

/// `draw_multi` with the char ranges `marks` underlined in the terminal's red
/// (misspelled words). Returns the screen cell of the text cursor (`None`
/// while the `:` command line has it) and the window's rectangle.
pub(crate) fn draw_multi_marked(
    f: &mut Frame,
    area: Rect,
    title: &str,
    m: &mut MultiEdit,
    marks: &[(usize, usize)],
) -> (Option<(u16, u16)>, Rect) {
    draw_multi_inner(f, area, title, m, marks, false)
}

/// `draw_multi` full-screen, like `/config`: no bordered modal window, just
/// a header row (the title), the text filling the screen, and a footer row
/// (the mode, a message, or the keys). Used for multi-line edits; one-line
/// settings keep the small modal window above.
pub(crate) fn draw_multi_full(
    f: &mut Frame,
    area: Rect,
    title: &str,
    m: &mut MultiEdit,
) -> (Option<(u16, u16)>, Rect) {
    draw_multi_inner(f, area, title, m, &[], true)
}

/// `draw_multi_full` with spell-check `marks` underlined.
pub(crate) fn draw_multi_full_marked(
    f: &mut Frame,
    area: Rect,
    title: &str,
    m: &mut MultiEdit,
    marks: &[(usize, usize)],
) -> (Option<(u16, u16)>, Rect) {
    draw_multi_inner(f, area, title, m, marks, true)
}

fn draw_multi_inner(
    f: &mut Frame,
    area: Rect,
    title: &str,
    m: &mut MultiEdit,
    marks: &[(usize, usize)],
    fullscreen: bool,
) -> (Option<(u16, u16)>, Rect) {
    let theme = theme::current();
    if fullscreen && (area.width < 12 || area.height < 5) {
        f.render_widget(
            Paragraph::new("too small").style(Style::default().fg(theme.muted)),
            area,
        );
        return (None, area);
    }
    if !fullscreen {
        crate::ui::modal_backdrop(f, f.area());
    }
    let w = if fullscreen {
        area.width
    } else if m.single {
        area.width.saturating_sub(4).clamp(20, 64)
    } else {
        area.width.saturating_sub(4).clamp(20, 110)
    };
    // A border costs two columns (modal), an inset column each side
    // (full-screen).
    let pad = 2;
    let iw_full = (w as usize).saturating_sub(pad).max(1);
    // Full-screen layout, like `/config`: header, breathing room, body,
    // breathing room, footer.
    let chunks = fullscreen.then(|| {
        Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area)
    });
    // While a `:s/pat/new` command is being typed, the view shows the
    // prospective text and highlights the matches, like the card modal does.
    let live = m.input.command_live();
    let found = live.as_ref().map(|l| l.marks.clone()).unwrap_or_default();
    let replacing = live.as_ref().is_some_and(|l| l.text.is_some());
    let view = live
        .as_ref()
        .and_then(|l| l.text.clone())
        .unwrap_or_else(|| m.input.text.clone());
    let view_chars: Vec<char> = view.chars().collect();
    let cur = m.input.cursor.min(view_chars.len());
    // A multi-line window shows line numbers in a gutter at the left (the
    // first row of each line carries its number, wrapped rows stay blank);
    // a one-line window never does. Too narrow for the numbers: none.
    let gutter = if m.single {
        0
    } else {
        let n = view.split('\n').count().max(1);
        let g = n.to_string().len().max(2) + 1;
        if iw_full >= g + 12 {
            g
        } else {
            0
        }
    };
    let iw = iw_full.saturating_sub(gutter).max(1);
    // `editor.wrap: false`: one row per line, sliced horizontally to the
    // window (scrolling follows the cursor); motions and clicks then use
    // the full logical line width (`layout_w`), not the visible width.
    let nowrap = !m.input.wrap_enabled();
    let layout_w = if nowrap {
        ui::max_line_cols(&view).max(iw)
    } else {
        iw
    };
    let (lines, (cr, cc), starts) = if nowrap {
        let (l, p, s, hs) =
            ui::layout_input_nowrap(&view, cur, iw, m.hscroll, m.input.side_scroll_off());
        m.hscroll = hs;
        (l, p, s)
    } else {
        m.hscroll = 0;
        ui::layout_input(&view, cur, iw)
    };
    let cursor_line = ui::logical_line_of(&view_chars, cur);
    // Text rows: what the text needs, at least one (a few more for the story
    // string, which is for long texts), at most what the screen has room for
    // next to the borders (2) and the row below the text (1). Full-screen:
    // whatever the body chunk gives.
    let min_rows = if m.single { 1 } else { 12 };
    let max_rows = (area.height as usize).saturating_sub(5).max(1);
    let rows = if fullscreen {
        chunks.as_ref().expect("full-screen chunks")[2]
            .height
            .max(1) as usize
    } else {
        lines.len().max(min_rows).min(max_rows)
    };
    let rect = if fullscreen {
        area
    } else {
        centered(area, w, rows as u16 + 3)
    };
    f.render_widget(Clear, rect);
    m.w = layout_w;
    m.h = rows;
    m.total = lines.len();
    // The text-only rectangle (inside the gutter): clicks land here.
    let inner = if fullscreen {
        let c = chunks.as_ref().expect("full-screen chunks")[2];
        Rect::new(c.x + 1, c.y, c.width.saturating_sub(2), rows as u16)
    } else {
        Rect::new(rect.x + 1, rect.y + 1, iw_full as u16, rows as u16)
    };
    m.text_rect = Rect::new(inner.x + gutter as u16, inner.y, iw as u16, rows as u16);
    if m.follow {
        // `editor.scroll_off`: keep that many rows above and below the
        // cursor where the text allows (never more than half the window).
        let off = m.input.scroll_off().min(rows.saturating_sub(1) / 2);
        if cr < m.scroll + off {
            m.scroll = cr.saturating_sub(off);
        } else if cr >= m.scroll + rows - off {
            m.scroll = cr + 1 + off - rows;
        }
    }
    m.scroll = m.scroll.min(lines.len().saturating_sub(rows));
    let sel = m.input.selection();
    let hi = theme.highlight();
    let red = crate::termcolors::palette().red_color();
    let wrong = Style::default()
        .add_modifier(Modifier::UNDERLINED)
        .underline_color(red);
    let found_style = theme.button_style(if replacing {
        theme.success
    } else {
        theme.warning
    });
    // `//` and `/* */` comments of a card field are quiet; `{{char}}`,
    // `{{user}}` and prose colours (`*narration*`, `"speech"`) are drawn in
    // every modal text editor.
    let comments = if m.input.comments_enabled() {
        crate::cardedit::comment_ranges(&view)
    } else {
        Vec::new()
    };
    let note_style = Style::default().fg(theme.muted);
    let styles = ui::text_styles(&view_chars);
    let any_style = sel.is_some()
        || !found.is_empty()
        || !comments.is_empty()
        || !marks.is_empty()
        || styles.iter().any(|s| *s != Style::default());
    let mut shown: Vec<Line> = Vec::new();
    for r in m.scroll..(m.scroll + rows).min(lines.len()) {
        // The gutter: this row's line number on a line's first row, a blank
        // gutter on a row a long line wrapped onto.
        let num: Option<Span<'static>> = (gutter > 0).then(|| {
            let st = starts[r];
            let first = nowrap || st == 0 || view_chars.get(st - 1) == Some(&'\n');
            if first {
                let logical = view_chars[..st].iter().filter(|c| **c == '\n').count();
                let no =
                    ui::line_number_display(logical, cursor_line, m.input.relative_line_numbers());
                Span::styled(
                    format!("{:>1$} ", no, gutter - 1),
                    ui::gutter_number_style(
                        logical,
                        cursor_line,
                        m.input.relative_line_numbers(),
                        theme.fg,
                        theme.muted,
                    ),
                )
            } else {
                Span::raw(" ".repeat(gutter))
            }
        });
        if any_style {
            let mut spans: Vec<Span> = Vec::new();
            if let Some(n) = num {
                spans.push(n);
            }
            let mut buf = String::new();
            let mut cur = Style::default();
            for (j, c) in lines[r].chars().enumerate() {
                let i = starts[r] + j;
                let st = if sel.is_some_and(|(a, b)| i >= a && i < b) {
                    hi
                } else if found.iter().any(|&(a, b)| i >= a && i < b) {
                    found_style
                } else if comments.iter().any(|&(a, b)| i >= a && i < b) {
                    note_style
                } else if marks.iter().any(|&(a, b)| i >= a && i < b) {
                    wrong
                } else {
                    styles.get(i).copied().unwrap_or_default()
                };
                if !buf.is_empty() && st != cur {
                    spans.push(Span::styled(std::mem::take(&mut buf), cur));
                }
                cur = st;
                buf.push(c);
            }
            if !buf.is_empty() {
                spans.push(Span::styled(buf, cur));
            }
            shown.push(Line::from(spans));
        } else if let Some(n) = num {
            shown.push(Line::from(vec![n, Span::raw(lines[r].clone())]));
        } else {
            shown.push(Line::from(lines[r].clone()));
        }
    }
    while shown.len() < rows {
        shown.push(Line::from(""));
    }
    let vim = m.input.vim_enabled();
    let command = m.input.mode == Mode::Command;
    let bottom = if command {
        format!(":{}", m.input.command_text())
    } else if let Some((msg, _)) = &m.note {
        format!(" {}", msg)
    } else if let Some(h) = m.hint {
        format!(" {}", h)
    } else {
        match (vim, m.single) {
            (true, true) => " Enter accept \u{b7} Esc cancel \u{b7} \\n = line break".to_string(),
            (true, false) => {
                " Ctrl+S accept  :w accept  Esc leaves INSERT, then cancels".to_string()
            }
            (false, true) => " Enter accept  Esc cancel  \\n = line break".to_string(),
            (false, false) => " Enter new line  Ctrl+S accept  Esc cancel".to_string(),
        }
    };
    let bstyle = match &m.note {
        Some((_, true)) if !command => Style::default().fg(theme.error),
        Some((_, false)) if !command => Style::default().fg(theme.success),
        _ => Style::default().fg(theme.muted),
    };
    let scroll_info = ui::scroll_indicator(m.scroll, rows, lines.len());
    if fullscreen {
        let chunks = chunks.as_ref().expect("full-screen chunks");
        // Header: the title on the left, the scroll position on the right.
        let right = scroll_info
            .map(|info| Span::styled(format!("{info} "), Style::default().fg(theme.muted)));
        ui::render_status_line(
            f,
            chunks[0],
            vec![Span::styled(
                format!(" {title}"),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            )],
            right,
        );
        f.render_widget(Paragraph::new(shown), inner);
        // Footer: the `:` command, a message, or the mode tag and keys.
        let footer = chunks[4];
        if command {
            let cs: Vec<char> = m.input.command_text().chars().collect();
            let keep = (area.width as usize).saturating_sub(2);
            let shown_cmd: String = cs[cs.len().saturating_sub(keep)..].iter().collect();
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", Style::default().fg(theme.info)),
                    Span::raw(shown_cmd.clone()),
                ])),
                footer,
            );
            f.set_cursor_position((
                (area.x + 1).saturating_add(shown_cmd.chars().count() as u16),
                footer.y,
            ));
            return (None, rect);
        }
        let mut spans: Vec<Span> = Vec::new();
        if vim {
            spans.push(mode_tag(&m.input));
        }
        spans.push(Span::styled(clip(&bottom, iw_full), bstyle));
        f.render_widget(Paragraph::new(Line::from(spans)), footer);
        if cr >= m.scroll && cr < m.scroll + rows {
            let at = (
                inner.x + gutter as u16 + cc.min(iw) as u16,
                inner.y + (cr - m.scroll) as u16,
            );
            f.set_cursor_position(at);
            return (Some(at), rect);
        }
        return (None, rect);
    }
    shown.push(Line::from(Span::styled(clip(&bottom, iw_full), bstyle)));
    let title = match scroll_info {
        Some(info) => format!("{title} \u{b7} {info}"),
        None => title.to_string(),
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border)
        .border_style(Style::default().fg(theme.accent))
        .title(format!(" {} ", title));
    // The mode tag only exists with the vim modes on (config `editor.vim.enabled`).
    if vim {
        block = block.title_bottom(Line::from(mode_tag(&m.input)));
    }
    f.render_widget(Paragraph::new(shown).block(block), rect);
    let (ox, oy) = (1, 1);
    if command {
        let col = ox as usize + dwidth(m.input.command_text());
        f.set_cursor_position((
            rect.x + col.min(rect.width.saturating_sub(1) as usize) as u16,
            rect.y + oy + rows as u16,
        ));
        (None, rect)
    } else if cr >= m.scroll && cr < m.scroll + rows {
        let at = (
            rect.x + ox + gutter as u16 + cc.min(iw) as u16,
            rect.y + oy + (cr - m.scroll) as u16,
        );
        f.set_cursor_position(at);
        (Some(at), rect)
    } else {
        // The wheel scrolled the cursor out of view; it comes back on the
        // next key press.
        (None, rect)
    }
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    // The whole value of the selected text, when it does not fit its row (a
    // story string is several lines long).
    // Its height does not change from one setting to the next, so the list
    // does not jump while moving through it.
    let detail_h: usize = if area.height >= 24 { 3 } else { 0 };
    let detail = if detail_h > 0 {
        t.detail_lines(area.width.saturating_sub(2) as usize, detail_h)
    } else {
        Vec::new()
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(detail_h as u16),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);

    // ---- quiet header: title + current-preset status, no box
    let mut title = vec![Span::styled(
        " Formatting",
        Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::BOLD),
    )];
    if t.dirty() {
        title.push(Span::styled(
            "  \u{b7} unsaved",
            Style::default().fg(theme::warning()),
        ));
    }
    // Current-preset status is plain text in the header, not a filled chip.
    let cur_preset = |sec: Sec| {
        formatting::presets(sec)
            .into_iter()
            .find(|p| t.fmt.preset_is_current(p))
            .map(|p| p.name)
    };
    let mut tags: Vec<String> = Vec::new();
    if let Some(name) = cur_preset(Sec::Context) {
        tags.push(format!("context: {name}"));
    }
    if let Some(name) = cur_preset(Sec::Instruct) {
        tags.push(format!("instruct: {name}"));
    }
    let right = if tags.is_empty() {
        None
    } else {
        Some(Span::styled(
            format!("{} ", tags.join(" \u{b7} ")),
            Style::default().fg(theme::muted()),
        ))
    };
    ui::render_status_line(f, chunks[0], title, right);

    // ---- settings: plain grouped rows, no frame
    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    t.rows_rect = inner;

    let h = inner.height as usize;
    let w = inner.width as usize;
    let mut first = t.row;
    // Keep the heading of the group in view too.
    if first > 0 && matches!(t.rows.get(first - 1), Some(Row::Header(_))) {
        first -= 1;
    }
    keep_row_visible(t.follow, &mut t.scroll, t.row, first, t.rows.len(), h);
    let label_w = if w >= 56 {
        24
    } else {
        (w / 2).saturating_sub(2).max(8)
    };
    let end = (t.scroll + h).min(t.rows.len());
    let rows_open = matches!(t.modal, Modal::None);
    for i in t.scroll..end {
        let clickable = matches!(t.rows.get(i), Some(Row::Field(_)));
        let line = row_line(t, i, w, label_w);
        let y = inner.y + (i - t.scroll) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let mut button = Button::row(line)
            .selected(clickable && i == t.row)
            .hovered(rows_open && clickable && is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }

    // ---- full value of the selected text
    if !detail.is_empty() {
        let lines: Vec<Line> = detail
            .into_iter()
            .map(|mut line| {
                line.spans.insert(0, Span::raw(" "));
                line
            })
            .collect();
        f.render_widget(Paragraph::new(lines), chunks[3]);
    }

    // ---- help line
    let help = t.field().map(|fd| fd.help).unwrap_or("");
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", clip(help, area.width.saturating_sub(2) as usize)),
            Style::default().fg(theme::muted()),
        )),
        chunks[4],
    );

    // ---- footer: question, message or key hints
    let footer = chunks[6];
    if let Modal::Confirm(what) = &t.modal {
        let q = match what {
            Confirm::Quit => " Save changes? [y] save and quit  [n] discard  [any] cancel",
            Confirm::ResetAll => " Reset every setting to its default? [y/N]",
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(q, area.width as usize),
                Style::default().fg(theme::warning()),
            )),
            footer,
        );
    } else if let Some((msg, err)) = &t.status {
        let color = if *err {
            theme::error()
        } else {
            theme::success()
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", clip(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            footer,
        );
    } else {
        let hints = " \u{2191}\u{2193} select  \u{2190}\u{2192}/Space toggle  Enter edit  Tab section  r reset  u undo  p presets  s save  q quit";
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(hints, area.width as usize),
                Style::default().fg(theme::muted()),
            )),
            footer,
        );
    }

    // ---- text editor
    if matches!(t.modal, Modal::Multi(_)) {
        let title = t.field().map(|fd| fd.label).unwrap_or("");
        if let Modal::Multi(m) = &mut t.modal {
            // Multi-line texts edit full-screen (like `/config`); one-line
            // settings keep the small modal window.
            if m.single {
                draw_multi(f, area, title, m);
            } else {
                draw_multi_full(f, area, title, m);
            }
        }
    }

    // ---- preset picker
    if let Modal::Presets(sec, sel) = &t.modal {
        let list = formatting::presets(*sec);
        let rect = centered(area, 70, list.len() as u16 + 4);
        ui::modal_backdrop(f, area);
        let inner = ui::screen_panel(f, rect, &format!("{} presets", sec.title()), true);
        let inner_w = inner.width as usize;
        // The list scrolls when the window is shorter than it.
        let vis = (rect.height as usize).saturating_sub(3).max(1);
        let start = if *sel >= vis { *sel + 1 - vis } else { 0 };
        let mut shown = 0usize;
        for (k, (i, p)) in list.iter().enumerate().skip(start).take(vis).enumerate() {
            let style = if i == *sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let star = if t.fmt.preset_is_current(p) { "* " } else { "" };
            let line = Line::from(Span::styled(
                clip(&format!("  {}{:<14} {}", star, p.name, p.help), inner_w),
                style,
            ));
            let mut button = Button::row(line).selected(i == *sel);
            button.render(f, Rect::new(inner.x, inner.y + k as u16, inner.width, 1));
            shown = k + 1;
        }
        let note = match sec {
            Sec::Context => " Enter apply  Esc cancel  * = in use  (story string, separator and chat start change)",
            _ => " Enter apply  Esc cancel  * = in use  (the story string is kept)",
        };
        let note_y = inner.y + shown as u16;
        if note_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    clip(note, inner_w),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, note_y, inner.width, 1),
            );
        }
    }
}

// ------------------------------------------------------------------- entry

/// Open the editor in the chat's own terminal and run it until it is quit.
/// With no `formatting.yaml` yet it starts from the built-in defaults.
/// Whatever was saved is in `formatting.yaml` when this returns.
/// What one formatting-screen event asks the loop to run as a job.
#[derive(Default)]
pub(crate) struct FmtAction {
    pub clipboard: Option<String>,
    /// (snapshot to save, keep a .bad copy of the unreadable original)
    pub save: Option<(Formatting, bool)>,
}

/// The `/formatting` manager as a screen state: owned by
/// the main loop, which draws it and routes events to it; generation and
/// ticks keep flowing behind it.
pub(crate) struct FmtScreen {
    t: Tui,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

impl FmtScreen {
    pub fn new(cfg: &Input) -> FmtScreen {
        // A file that cannot be read still opens the editor (on the defaults), so
        // it can be fixed from here; saving keeps a copy of the old file.
        let (fmt, fresh, broken) = match Formatting::load() {
            Ok(Some(f)) => (f, false, None),
            Ok(None) => (Formatting::default(), true, None),
            Err(e) => (Formatting::default(), false, Some(format!("{:#}", e))),
        };
        let mut t = Tui::new(fmt);
        // The same vim settings as the chat box.
        t.cfg.copy_config(cfg);
        if let Some(e) = broken {
            t.backup_first = true;
            t.say(
                format!("{} \u{2014} showing the defaults; saving keeps the old file as formatting.yaml.bad", e),
                true,
            );
        } else if fresh {
            t.say(
                "no formatting.yaml yet: these are the defaults, press s to save them",
                false,
            );
        }
        FmtScreen {
            t,
            tap_keyboard: false,
        }
    }

    /// Handles one terminal event; returns what the loop must run as
    /// jobs (clipboard yank, formatting save).
    pub fn on_event(&mut self, ev: Event) -> FmtAction {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if let Modal::Multi(edit) = &self.t.modal {
                if multi_edit_tap_text(edit, m) {
                    self.tap_keyboard = true;
                }
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.t.on_key(k),
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => self.t.on_paste(&s),
            _ => {}
        }
        if let Modal::Multi(m) = &mut self.t.modal {
            if let Some(text) = m.clipboard.take() {
                self.t.pending_clipboard = Some(text);
            }
        }
        let save = if self.t.save_requested {
            self.t.save_requested = false;
            Some((self.t.fmt.clone(), self.t.backup_first))
        } else {
            None
        };
        FmtAction {
            clipboard: self.t.pending_clipboard.take(),
            save,
        }
    }

    /// A lane formatting-save finished: apply it to the saved snapshot.
    pub fn on_saved(&mut self, res: Result<Formatting, String>) {
        match res {
            Ok(fmt) => {
                self.t.saved = fmt;
                self.t.backup_first = false;
                self.t
                    .say("saved: chats pick the change up on the next reply", false);
            }
            Err(e) => self.t.say(format!("could not save: {e}"), true),
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        draw(f, &mut self.t);
    }

    pub fn is_done(&self) -> bool {
        self.t.quit
    }

    /// Whether a mouse press hit the open text window since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn rows_break_at_the_width() {
        assert_eq!(wrap_rows(&chars(""), 5), vec![(0, 0)]);
        assert_eq!(wrap_rows(&chars("abc"), 5), vec![(0, 3)]);
        assert_eq!(wrap_rows(&chars("abcdefg"), 5), vec![(0, 5), (5, 7)]);
        // a full row leaves a row for the cursor
        assert_eq!(wrap_rows(&chars("abcde"), 5), vec![(0, 5), (5, 5)]);
    }

    #[test]
    fn modal_text_window_colours_comments_and_macros_and_scrolls() {
        let mut text = "*soft* \"talk\" {{char}} // comment".to_string();
        for i in 0..30 {
            text.push_str(&format!("\nline {i}"));
        }
        let mut m = MultiEdit::open(&Input::default(), text, false);
        m.input.set_comments(true);
        let backend = ratatui::backend::TestBackend::new(80, 16);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("{{char}}"))
            .expect("macro row");
        let row = row_text(y);
        let t = theme::current();
        let soft = row.find("soft").unwrap() as u16;
        assert_eq!(Some(buf[(soft, y)].fg), t.prose_color(true, false, false));
        let talk = row.find("talk").unwrap() as u16;
        assert_eq!(Some(buf[(talk, y)].fg), t.prose_color(false, true, false));
        let x = row.find("{{char}}").unwrap() as u16;
        assert_eq!(buf[(x, y)].fg, t.macro_style().fg.unwrap());
        let c = row.find("//").unwrap() as u16;
        assert_eq!(buf[(c, y)].fg, t.muted);
        // The title carries the scroll position when the text overflows.
        let title_row = (0..4)
            .map(row_text)
            .find(|r| r.contains("note"))
            .expect("modal title row");
        assert!(title_row.contains("1/"), "scroll indicator: {title_row:?}");
        let before = m.scroll;
        let wheel = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert!(multi_edit_mouse(&mut m, wheel));
        assert!(m.scroll > before);
        assert!(!m.follow, "wheel scrolls away from the cursor");
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let top = (0..4)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .find(|r| r.contains("note"))
            .expect("modal title row after scroll");
        assert!(
            top.contains(&format!("{}", m.scroll + 1)),
            "new scroll indicator: {top:?}"
        );
    }

    #[test]
    fn a_multi_line_window_numbers_its_lines_and_a_single_line_one_does_not() {
        let mut m = MultiEdit::open(&Input::default(), "one\ntwo\nthree".to_string(), false);
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        for (word, no) in [("one", "1"), ("two", "2"), ("three", "3")] {
            let y = (0..buf.area.height)
                .find(|&y| row_text(y).contains(word))
                .expect("text row");
            let row = row_text(y);
            let at = row[..row.find(word).unwrap()].chars().count() as u16;
            assert_eq!(
                at, m.text_rect.x,
                "{word:?} starts right of its gutter: {row:?}"
            );
            let prefix: String = row.chars().take(at as usize).collect();
            assert!(prefix.contains(no), "{word:?} is numbered {no}: {row:?}");
        }

        // Absolute numbers are all muted, the cursor line's included.
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("one"))
            .expect("text row");
        let row = row_text(y);
        let at = row[..row.find("one").unwrap()].chars().count() as u16;
        assert_eq!(buf[(at - 2, y)].fg, theme::current().muted);

        // merged: a_one_line_window_has_no_gutter

        let mut m = MultiEdit::open(&Input::default(), "hello".to_string(), true);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "one", &mut m);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let y = (0..buf.area.height)
            .find(|&y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains("hello")
            })
            .expect("text row");
        let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        let at = row[..row.find("hello").unwrap()].chars().count() as u16;
        assert_eq!(
            at, m.text_rect.x,
            "single-line text hugs the border: {row:?}"
        );
        let prefix: String = row.chars().take(at as usize).collect();
        assert!(
            !prefix.trim().chars().any(|c| c.is_ascii_digit()),
            "no number in a one-line window: {row:?}"
        );
    }

    #[test]
    fn relative_numbers_count_from_the_cursor_and_no_wrap_slices_by_line() {
        let buffer_rows = |buf: &ratatui::buffer::Buffer| -> Vec<String> {
            (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
                .collect()
        };
        let gutter_no = |rows: &[String], word: &str| -> String {
            let row = rows
                .iter()
                .find(|r| r.contains(word))
                .unwrap_or_else(|| panic!("no row containing {word:?}"));
            let at = row[..row.find(word).unwrap()].chars().count();
            row.chars()
                .take(at)
                .collect::<String>()
                .split_whitespace()
                .last()
                .unwrap_or("")
                .to_string()
        };

        // Relative numbers: cursor on "two" (line 2): it keeps 2, the
        // lines around it show their distance (1 and 1).
        let mut cfg = Input::default();
        cfg.set_relative_line_numbers(true);
        let mut m = MultiEdit::open(&cfg, "one\ntwo\nthree".to_string(), false);
        m.input.cursor = 5;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let rows = buffer_rows(term.backend().buffer());
        assert_eq!(gutter_no(&rows, "one"), "1");
        assert_eq!(gutter_no(&rows, "two"), "2");
        assert_eq!(gutter_no(&rows, "three"), "1");
        // With relative numbers the cursor line's number is in the normal
        // foreground; the distance numbers are muted.
        let buf = term.backend().buffer().clone();
        let theme = theme::current();
        let digit_fg = |word: &str| {
            let y = rows.iter().position(|r| r.contains(word)).unwrap() as u16;
            let row = &rows[y as usize];
            let at = row[..row.find(word).unwrap()].chars().count() as u16;
            buf[(at - 2, y)].fg
        };
        assert_eq!(digit_fg("two"), theme.fg, "current line number stands out");
        assert_eq!(digit_fg("one"), theme.muted);
        assert_eq!(digit_fg("three"), theme.muted);

        // merged: no_wrap_slices_long_lines_and_moves_by_line

        let text = format!("{}{}", "0123456789".repeat(6), "\nsecond");
        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        cfg.set_wrap(false);
        let mut m = MultiEdit::open(&cfg, text.clone(), false);
        m.input.cursor = 60;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 24)).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let rows = buffer_rows(term.backend().buffer());
        // Visible width is 31 (40 - borders - gutter): the cursor at
        // column 60 pulls the slice to start at column 30.
        assert_eq!(m.hscroll, 30);
        assert!(
            rows.iter()
                .any(|r| r.contains("012345678901234567890123456789")),
            "first line sliced at the scroll offset: {rows:?}"
        );
        // A click at the left edge lands at logical column 30, not 0.
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: m.text_rect.x,
            row: m.text_rect.y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(multi_edit_mouse(&mut m, click));
        assert_eq!(m.input.cursor, 30);
        // Up from the second line lands on the first line (same column),
        // however long it is: motions use the logical line width.
        m.input.cursor = 63;
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert!(matches!(multi_edit_key(&mut m, up), EditEnd::Keep));
        assert_eq!(m.input.cursor, 2, "up from 'second' col 2 to line 1 col 2");

        // merged: side_scroll_off_keeps_columns_right_of_the_cursor

        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        cfg.set_wrap(false);
        cfg.set_side_scroll_off(3);
        let mut m = MultiEdit::open(&cfg, text.clone(), false);
        m.input.cursor = 60;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 24)).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        // 60 + 1 + 3 - 31: three columns stay visible right of the cursor.
        assert_eq!(m.hscroll, 33);
        let rows = buffer_rows(term.backend().buffer());
        assert!(
            rows.iter().any(|r| r.contains(&text[33..60])),
            "first line sliced at the side-scroll offset: {rows:?}"
        );
    }

    #[test]
    fn scroll_off_keeps_context_around_the_cursor_when_scrolling() {
        // 30 short lines, scroll_off 3: the window (19 rows at 80x24)
        // scrolls only when the cursor comes within 3 rows of an edge.
        let text: Vec<String> = (0..30).map(|i| format!("l{i}")).collect();
        let text = text.join("\n");
        let mut starts = Vec::new();
        let mut acc = 0usize;
        for l in text.split('\n') {
            starts.push(acc);
            acc += l.chars().count() + 1;
        }
        let mut cfg = Input::default();
        cfg.set_scroll_off(3);
        let mut m = MultiEdit::open(&cfg, text.clone(), false);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let draw = |term: &mut ratatui::Terminal<_>, m: &mut MultiEdit| {
            term.draw(|f| {
                draw_multi(f, f.area(), "note", m);
            })
            .unwrap();
        };
        m.input.cursor = starts[18];
        draw(&mut term, &mut m);
        assert_eq!(m.h, 19, "window rows");
        assert_eq!(m.scroll, 3, "18 + 1 + 3 - 19: 3 rows stay below the cursor");
        m.input.cursor = starts[3];
        draw(&mut term, &mut m);
        assert_eq!(m.scroll, 0, "3 rows stay above it going up");
        // merged: scroll_off_zero_keeps_the_edge_row_behavior

        let cfg = Input::default();
        let mut m = MultiEdit::open(&cfg, text, false);
        m.input.cursor = starts[18];
        draw(&mut term, &mut m);
        assert_eq!(
            m.scroll, 0,
            "without scroll_off the cursor fits until the edge"
        );
        m.input.cursor = starts[19];
        draw(&mut term, &mut m);
        assert_eq!(m.scroll, 1, "and only then scrolls by one");
    }

    #[test]
    fn a_multi_line_window_draws_full_screen_and_a_single_line_stays_modal() {
        let mut m = MultiEdit::open(&Input::default(), "one\ntwo".to_string(), false);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let mut cursor = None;
        term.draw(|f| {
            cursor = draw_multi_full(f, f.area(), "note", &mut m).0;
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        // Header row carries the title, the text starts two rows down
        // with its gutter number, and there is no modal border anywhere.
        assert!(row_text(0).contains("note"), "header: {}", row_text(0));
        assert!(row_text(2).contains("1 one"), "first line: {}", row_text(2));
        assert!(
            (0..buf.area.height).all(|y| !row_text(y).contains('\u{2502}')),
            "no border in the full-screen editor"
        );
        // The footer (last row) carries the mode tag and keys.
        let last = row_text(23);
        assert!(last.contains("Ctrl+S"), "footer hints: {last:?}");
        assert!(
            last.contains("INSERT") || last.contains("NORMAL"),
            "mode tag: {last:?}"
        );
        assert_eq!(cursor, Some((m.text_rect.x, m.text_rect.y)));
        assert_eq!(m.text_rect.y, 2);

        // merged: a_single_line_window_keeps_its_modal_border

        let mut m = MultiEdit::open(&Input::default(), "hello".to_string(), true);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "one", &mut m);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let any_border = (0..buf.area.height).any(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .contains('\u{2502}')
        });
        assert!(any_border, "the one-line window stays a bordered modal");
    }

    #[test]
    fn clicking_or_tapping_in_a_modal_text_window_moves_the_cursor() {
        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        let mut m = MultiEdit::open(&cfg, "abc\ndefgh".to_string(), false);
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let click = |x: u16, y: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let at = (m.text_rect.x + 1, m.text_rect.y + 1);
        assert!(multi_edit_mouse(&mut m, click(at.0, at.1)));
        assert_eq!(m.input.cursor, 5, "second line, second column");
        assert!(m.follow);
        // The config switch turns tap-to-move-cursor off.
        m.input.set_tap_move_cursor(false);
        let before = m.input.cursor;
        let at = (m.text_rect.x + 2, m.text_rect.y);
        assert!(!multi_edit_mouse(&mut m, click(at.0, at.1)));
        assert_eq!(m.input.cursor, before);
    }

    #[test]
    fn dragging_in_a_modal_text_window_selects_and_copies() {
        // Vim on (the window opens in NORMAL mode).
        let mut cfg = Input::default();
        cfg.configure(true, vec!['q', 'q']);
        let mut m = MultiEdit::open(&cfg, "hello world".to_string(), false);
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "note", &mut m);
        })
        .unwrap();
        let ev = |kind, x: u16, y: u16| MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let (x0, y) = (m.text_rect.x, m.text_rect.y);
        assert!(multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Down(MouseButton::Left), x0, y)
        ));
        assert_eq!(m.input.mode, Mode::Normal, "a press alone changes no mode");
        assert!(multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Drag(MouseButton::Left), x0 + 4, y)
        ));
        assert_eq!(m.input.mode, Mode::Visual, "the drag enters VISUAL mode");
        assert_eq!(m.input.selection(), Some((0, 5)));
        assert!(multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Up(MouseButton::Left), x0 + 4, y)
        ));
        assert_eq!(m.clipboard.as_deref(), Some("hello"));
        // Pressing somewhere new clears the released selection.
        assert!(multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Down(MouseButton::Left), x0 + 8, y)
        ));
        assert_eq!(m.input.selection(), None);
        assert_eq!(m.input.mode, Mode::Normal);
        assert!(!multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Up(MouseButton::Left), x0 + 8, y)
        ));
        assert_eq!(m.clipboard.as_deref(), Some("hello"), "no new copy");
        // A plain click afterwards copies nothing new.
        m.clipboard = None;
        assert!(multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Down(MouseButton::Left), x0 + 1, y)
        ));
        assert!(!multi_edit_mouse(
            &mut m,
            ev(MouseEventKind::Up(MouseButton::Left), x0 + 1, y)
        ));
        assert_eq!(m.clipboard, None);
    }

    #[test]
    fn q_refuses_unsaved_modal_text_and_q_bang_discards_it() {
        let mut cfg = Input::default();
        cfg.configure(true, vec![]);
        let mut m = MultiEdit::open(&cfg, "abc".to_string(), false);
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        // Change the text, then `:q` keeps the window open with E37.
        assert!(matches!(multi_edit_key(&mut m, key('x')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, key(':')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, key('q')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, enter), EditEnd::Keep));
        assert!(m
            .note
            .as_ref()
            .is_some_and(|(msg, err)| *err && msg.starts_with("E37")));
        // `:q!` discards the edit and closes the modal.
        assert!(matches!(multi_edit_key(&mut m, key(':')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, key('q')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, key('!')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, enter), EditEnd::Cancel));
        // An unchanged window closes with plain `:q`.
        let mut m = MultiEdit::open(&cfg, "abc".to_string(), false);
        assert!(matches!(multi_edit_key(&mut m, key(':')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, key('q')), EditEnd::Keep));
        assert!(matches!(multi_edit_key(&mut m, enter), EditEnd::Cancel));
    }

    #[test]
    fn a_single_line_window_refuses_line_breaks() {
        let mut cfg = Input::default();
        cfg.configure(true, vec![]);
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        // A stray real line break in the opening text does not survive.
        let mut m = MultiEdit::open(&cfg, "a\nb\rc".to_string(), true);
        assert_eq!(m.input.text, "a b c");

        // NORMAL-mode `o`/`O` (open a line) cannot add one either, and
        // stays in NORMAL instead of dropping into INSERT on a new line.
        assert_eq!(m.input.mode, Mode::Normal);
        assert!(matches!(multi_edit_key(&mut m, key('o')), EditEnd::Keep));
        assert_eq!(m.input.text, "a b c");
        assert_eq!(m.input.mode, Mode::Normal);
        assert!(matches!(multi_edit_key(&mut m, key('O')), EditEnd::Keep));
        assert_eq!(m.input.text, "a b c");

        // merged: a_multi_line_window_still_opens_lines

        let mut m = MultiEdit::open(&cfg, "abc".to_string(), false);
        assert!(matches!(multi_edit_key(&mut m, key('o')), EditEnd::Keep));
        assert!(m.input.text.contains('\n'), "{:?}", m.input.text);
    }

    #[test]
    fn a_numeric_window_only_keeps_digits_sign_and_one_point() {
        let mut cfg = Input::default();
        cfg.configure(true, vec![]);
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let type_str = |m: &mut MultiEdit, s: &str| {
            for c in s.chars() {
                let _ = multi_edit_key(m, key(c));
            }
        };

        // Unsigned whole numbers: letters, `.` and `-` never stay.
        let mut m = MultiEdit::open(&cfg, "12".to_string(), true);
        m.set_numeric(Some(NumericKind::UnsignedInt));
        m.input.enter_insert();
        m.input.cursor = m.input.len_chars();
        type_str(&mut m, "a3.-4b");
        assert_eq!(m.input.text, "1234", "{:?}", m.input.text);

        // Signed whole numbers: one leading `-`, no point.
        let mut m = MultiEdit::open(&cfg, String::new(), true);
        m.set_numeric(Some(NumericKind::SignedInt));
        m.input.enter_insert();
        type_str(&mut m, "x-1.5-");
        assert_eq!(m.input.text, "-15", "{:?}", m.input.text);

        // Decimals: one point (`,` counts as it and is shown as `.`),
        // a leading `-` only when the range is signed.
        let mut m = MultiEdit::open(&cfg, String::new(), true);
        m.set_numeric(Some(NumericKind::Decimal { signed: true }));
        m.input.enter_insert();
        type_str(&mut m, "-1,5.2a");
        assert_eq!(m.input.text, "-1.52", "{:?}", m.input.text);
        let mut m = MultiEdit::open(&cfg, String::new(), true);
        m.set_numeric(Some(NumericKind::Decimal { signed: false }));
        m.input.enter_insert();
        type_str(&mut m, "-0.7");
        assert_eq!(m.input.text, "0.7", "{:?}", m.input.text);

        // merged: paste_and_accept_are_cleaned_too

        let mut m = MultiEdit::open(&cfg, "9".to_string(), true);
        m.set_numeric(Some(NumericKind::UnsignedInt));
        m.input.cursor = m.input.len_chars();
        m.input.paste_text("a1b2");
        m.sanitize_numeric();
        assert_eq!(m.input.text, "912");
        m.input.text = "x7y".to_string();
        match multi_edit_key(
            &mut m,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ) {
            EditEnd::Accept(t) => assert_eq!(t, "7"),
            _ => panic!("Ctrl+S accepts"),
        }

        // merged: sanitize_maps_the_cursor_over_dropped_characters

        assert_eq!(
            sanitize_numeric_text("a-1b2", NumericKind::SignedInt, 5),
            ("-12".to_string(), 3)
        );
        assert_eq!(
            sanitize_numeric_text("1.2.3", NumericKind::Decimal { signed: false }, 5),
            ("1.23".to_string(), 4)
        );
    }

    #[test]
    fn wide_characters_count_twice() {
        // each of these takes two columns: three fit in six, not four
        let t = chars("\u{ff5c}\u{ff5c}\u{ff5c}\u{ff5c}");
        assert_eq!(wrap_rows(&t, 6), vec![(0, 3), (3, 4)]);
        assert_eq!(dwidth("a\u{ff5c}"), 3);
        assert_eq!(clip("ab\u{ff5c}cd", 4), "ab\u{2026}");
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("anything", 0), "");
    }

    #[test]
    fn a_change_can_be_undone_and_unsaved_follows_the_content() {
        let mut t = Tui::new(Formatting::default());
        let fd = FIELDS.iter().find(|f| f.key == "wrap").unwrap();
        assert!(!t.dirty());
        t.set(fd, json!(false));
        assert!(t.dirty());
        t.set(fd, json!(true)); // back to what is saved
        assert!(!t.dirty());
        t.undo_last();
        assert!(t.dirty());
        t.undo_last();
        assert!(!t.dirty());
        t.undo_last(); // nothing left
        assert!(!t.dirty());
    }

    #[test]
    fn an_invalid_text_is_refused_and_a_warning_is_kept() {
        let mut t = Tui::new(Formatting::default());
        let i = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Field(i) if FIELDS[*i].key == "story_string_depth"))
            .unwrap();
        t.row = i;
        assert!(t.commit_edit("abc").is_err());
        assert!(!t.dirty());
        assert!(t.commit_edit("4").is_ok());
        assert!(t.dirty());
        let j = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Field(i) if FIELDS[*i].key == "story_string"))
            .unwrap();
        t.row = j;
        assert!(t.commit_edit("{{#if description}}x").is_ok());
        assert!(t
            .status
            .as_ref()
            .is_some_and(|(m, err)| *err && m.contains("never closed")));
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn select(t: &mut Tui, name: &str) {
        t.row = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Field(i) if FIELDS[*i].key == name))
            .unwrap();
    }

    #[test]
    fn thinking_display_is_a_pure_arrow_selector() {
        // The thinking-blocks setting is a ‹ › choice (hidden / collapsed /
        // expanded): arrows step it and Enter steps it too — Enter never
        // opens a text editor for it.
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "thinking_display");
        let fd = FIELDS.iter().find(|f| f.key == "thinking_display").unwrap();
        assert_eq!(t.fmt.get(fd), json!("collapsed"), "default is collapsed");
        t.begin_edit();
        assert!(
            matches!(t.modal, Modal::None),
            "Enter must not open a text editor"
        );
        assert_eq!(t.fmt.get(fd), json!("expanded"), "Enter steps the choice");
        t.adjust(-1);
        assert_eq!(t.fmt.get(fd), json!("collapsed"));
        t.adjust(-1);
        assert_eq!(t.fmt.get(fd), json!("hidden"));
        t.adjust(-1);
        assert_eq!(t.fmt.get(fd), json!("expanded"), "wraps around");
    }

    #[test]
    fn space_flips_a_switch() {
        // Space toggles a switch on its row, both ways, and leaves
        // text/choice rows alone.
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "wrap");
        let fd = FIELDS.iter().find(|f| f.key == "wrap").unwrap();
        assert_eq!(t.fmt.get(fd), json!(true), "default is on");
        t.on_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(t.fmt.get(fd), json!(false), "space turns it off");
        assert!(matches!(t.modal, Modal::None), "space opens no editor");
        t.on_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(t.fmt.get(fd), json!(true), "space turns it back on");
        // On a choice row, space does not step or open anything.
        select(&mut t, "thinking_display");
        let cd = FIELDS.iter().find(|f| f.key == "thinking_display").unwrap();
        t.on_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(t.fmt.get(cd), json!("collapsed"), "choice unchanged");
        assert!(matches!(t.modal, Modal::None));
    }

    #[test]
    fn the_story_string_is_edited_as_lines_and_ctrl_s_keeps_it() {
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "story_string");
        t.begin_edit();
        assert!(matches!(t.modal, Modal::Multi(_)));
        // It opens in NORMAL mode; `i` goes to INSERT mode, where Enter is a
        // line break and letters are typed.
        t.on_key(key(KeyCode::Char('i'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Enter, KeyModifiers::NONE));
        t.on_key(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::Multi(_)));
        t.on_key(key(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(matches!(t.modal, Modal::None));
        let fd = FIELDS.iter().find(|f| f.key == "story_string").unwrap();
        assert!(t.fmt.get(fd).as_str().unwrap().starts_with("\nx"));
        assert!(t.dirty());
    }

    #[test]
    fn esc_in_the_story_string_asks_before_dropping_a_change() {
        let mut t = Tui::new(Formatting::default());
        t.cfg.configure(false, vec![]);
        select(&mut t, "story_string");
        t.begin_edit();
        t.on_key(key(KeyCode::Char('x'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::Multi(_)));
        t.on_key(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None));
        assert!(!t.dirty());
    }

    fn mode_of(t: &Tui) -> Mode {
        match &t.modal {
            Modal::Multi(m) => m.input.mode,
            _ => panic!("no editor"),
        }
    }

    #[test]
    fn every_text_opens_in_normal_mode_with_vim_and_in_insert_without() {
        for name in [
            "story_string",
            "input_sequence",
            "story_string_depth",
            "custom_stopping_strings",
        ] {
            let mut t = Tui::new(Formatting::default());
            select(&mut t, name);
            t.begin_edit();
            assert_eq!(mode_of(&t), Mode::Normal, "{}", name);
            let mut t = Tui::new(Formatting::default());
            t.cfg.configure(false, vec![]);
            select(&mut t, name);
            t.begin_edit();
            assert_eq!(mode_of(&t), Mode::Insert, "{}", name);
        }
    }

    #[test]
    fn a_one_line_text_is_typed_with_vim_and_enter_accepts_it() {
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "input_sequence");
        t.begin_edit();
        assert!(matches!(&t.modal, Modal::Multi(m) if m.single));
        t.on_key(key(KeyCode::Char('i'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Char('b'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None));
        let fd = FIELDS.iter().find(|f| f.key == "input_sequence").unwrap();
        assert_eq!(t.fmt.get(fd).as_str(), Some("ab"));
        // The same with Enter pressed in NORMAL mode.
        t.begin_edit();
        t.on_key(key(KeyCode::Char('x'), KeyModifiers::NONE)); // the cursor is on the `a`
        t.on_key(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None));
        assert_eq!(t.fmt.get(fd).as_str(), Some("b"));
    }

    #[test]
    fn a_one_line_text_opens_with_the_cursor_at_the_start_or_at_the_end_without_vim() {
        let cursor = |t: &Tui| match &t.modal {
            Modal::Multi(m) => m.input.cursor,
            _ => panic!("no editor"),
        };
        let fd = FIELDS.iter().find(|f| f.key == "output_suffix").unwrap();
        // Vim modes on: the very beginning.
        let mut t = Tui::new(Formatting::default());
        t.set(fd, json!("hello"));
        select(&mut t, "output_suffix");
        t.begin_edit();
        assert_eq!(cursor(&t), 0);
        // Vim modes off: the end.
        let mut t = Tui::new(Formatting::default());
        t.cfg.configure(false, vec![]);
        t.set(fd, json!("hello"));
        select(&mut t, "output_suffix");
        t.begin_edit();
        assert_eq!(cursor(&t), 5);
    }

    #[test]
    fn a_one_line_text_shows_line_breaks_as_backslash_n_and_keeps_them() {
        let mut t = Tui::new(Formatting::default());
        t.cfg.configure(false, vec![]);
        let fd = FIELDS.iter().find(|f| f.key == "output_suffix").unwrap();
        t.set(fd, json!("x\ny"));
        select(&mut t, "output_suffix");
        t.begin_edit();
        match &t.modal {
            Modal::Multi(m) => assert_eq!(m.input.text, "x\\ny"),
            _ => panic!("no editor"),
        }
        t.on_key(key(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(t.fmt.get(fd).as_str(), Some("x\ny"));
    }

    #[test]
    fn a_pasted_line_break_in_a_one_line_text_becomes_backslash_n() {
        let mut t = Tui::new(Formatting::default());
        t.cfg.configure(false, vec![]);
        select(&mut t, "input_sequence");
        t.begin_edit();
        t.on_paste("a\r\nb\u{7}");
        match &t.modal {
            Modal::Multi(m) => assert_eq!(m.input.text, "a\\nb"),
            _ => panic!("no editor"),
        }
    }

    #[test]
    fn a_one_line_text_is_checked_before_it_is_accepted() {
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "story_string_depth");
        t.begin_edit();
        // Letters cannot be typed into this number-only window at all…
        t.on_key(key(KeyCode::Char('A'), KeyModifiers::NONE));
        t.on_key(key(KeyCode::Char('z'), KeyModifiers::NONE));
        // …but an out-of-range number is still refused on accept: the
        // window stays open and says why.
        for c in "9999".chars() {
            t.on_key(key(KeyCode::Char(c), KeyModifiers::NONE));
        }
        t.on_key(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(&t.modal, Modal::Multi(m) if matches!(m.note, Some((_, true)))));
        assert!(!t.dirty());
    }

    #[test]
    fn every_mode_has_its_own_tag_colour() {
        let mut i = Input::default();
        let mut seen = Vec::new();
        for mode in [Mode::Insert, Mode::Normal, Mode::Command] {
            i.mode = mode;
            let tag = mode_tag(&i);
            assert!(tag.style.bg.is_none(), "quiet tags have no filled block");
            let fg = tag.style.fg.expect("the tag has a role colour");
            assert_ne!(fg, crate::theme::fg());
            assert!(!seen.contains(&fg), "two modes share a colour");
            seen.push(fg);
        }
    }

    #[test]
    fn the_streaming_speed_steps_like_a_lorebook_value() {
        let mut t = Tui::new(Formatting::default());
        select(&mut t, "streaming_speed");
        let fd = FIELDS.iter().find(|f| f.key == "streaming_speed").unwrap();
        assert_eq!(t.fmt.get(fd), json!("0"));
        // Shown as `‹ value ›`, like the lorebook editor's stepped values.
        let shown = |t: &Tui| -> String {
            row_line(t, t.row, 80, 24)
                .spans
                .iter()
                .map(|s| s.content.clone().into_owned())
                .collect()
        };
        assert!(
            shown(&t).contains("\u{2039} 0 tok/s \u{203a}"),
            "{}",
            shown(&t)
        );
        t.adjust(1);
        assert_eq!(t.fmt.get(fd), json!("1"));
        t.adjust(10); // Shift+Right
        assert_eq!(t.fmt.get(fd), json!("11"));
        assert!(
            shown(&t).contains("\u{2039} 11 tok/s \u{203a}"),
            "{}",
            shown(&t)
        );
        t.adjust(-10);
        assert_eq!(t.fmt.get(fd), json!("1"));
        t.adjust(-10); // clamped at 0
        assert_eq!(t.fmt.get(fd), json!("0"));
        // An exact value typed (or hand-edited) in still steps from there,
        // and Enter still opens the text editor for it.
        t.set(fd, json!("45"));
        t.adjust(1);
        assert_eq!(t.fmt.get(fd), json!("46"));
        t.begin_edit();
        assert!(matches!(t.modal, Modal::Multi(_)));
    }

    #[test]
    fn preset_display_thinking_and_markup_render_show_as_selectors() {
        // Like the lorebook editor's pick rows: `‹ value ›`, stepped by
        // the arrows, Enter stepping too (never a text editor).
        let mut t = Tui::new(Formatting::default());
        let shown = |t: &Tui| -> String {
            row_line(t, t.row, 80, 24)
                .spans
                .iter()
                .map(|s| s.content.clone().into_owned())
                .collect()
        };
        select(&mut t, "preset_display");
        assert!(
            shown(&t).contains("\u{2039} native \u{203a}"),
            "{}",
            shown(&t)
        );
        let fd = FIELDS.iter().find(|f| f.key == "preset_display").unwrap();
        assert_eq!(fd.label, "Preset display");
        select(&mut t, "thinking_display");
        assert!(
            shown(&t).contains("\u{2039} collapsed \u{203a}"),
            "{}",
            shown(&t)
        );
        select(&mut t, "markup_render");
        assert!(
            shown(&t).contains("\u{2039} render \u{203a}"),
            "{}",
            shown(&t)
        );
        let md = FIELDS.iter().find(|f| f.key == "markup_render").unwrap();
        t.adjust(1);
        assert_eq!(t.fmt.get(md), json!("strip"));
        t.adjust(1);
        assert_eq!(t.fmt.get(md), json!("raw"));
        t.adjust(1);
        assert_eq!(t.fmt.get(md), json!("render"), "wraps around");
        select(&mut t, "image_render");
        assert!(
            shown(&t).contains("\u{2039} render \u{203a}"),
            "{}",
            shown(&t)
        );
        let img = FIELDS.iter().find(|f| f.key == "image_render").unwrap();
        assert_eq!(img.label, "Image rendering");
        t.adjust(1);
        assert_eq!(t.fmt.get(img), json!("text"));
        t.adjust(1);
        assert_eq!(t.fmt.get(img), json!("hide"));
        t.adjust(1);
        assert_eq!(t.fmt.get(img), json!("render"), "wraps around");
        let md_pos = FIELDS
            .iter()
            .position(|f| f.key == "markup_render")
            .unwrap();
        let img_pos = FIELDS.iter().position(|f| f.key == "image_render").unwrap();
        assert_eq!(img_pos, md_pos + 1, "Image rendering sits below markup");
        assert!(FIELDS.iter().all(|f| f.key != "hide_markup"));
    }

    #[test]
    fn sections_are_separated_by_a_blank_row() {
        let mut t = Tui::new(Formatting::default());
        // A blank row before every section but the first, none before it.
        assert!(matches!(t.rows[0], Row::Header(_)));
        for (i, r) in t.rows.iter().enumerate() {
            if matches!(r, Row::Header(_)) && i > 0 {
                assert!(matches!(t.rows[i - 1], Row::Blank), "header at {i}");
            }
        }
        // Moving down skips the blank and the heading onto the next
        // section's first setting.
        select(&mut t, "names_as_stop_strings"); // the last Context setting
        let at = t.row;
        t.move_row(1);
        assert!(t.row > at + 1);
        assert!(matches!(t.rows[t.row], Row::Field(i) if FIELDS[i].key == "enabled"));
        // And back up again.
        t.move_row(-1);
        assert!(matches!(t.rows[t.row], Row::Field(i) if FIELDS[i].key == "names_as_stop_strings"));
    }

    #[test]
    fn tab_walks_the_sections() {
        let mut t = Tui::new(Formatting::default());
        let first = t.row;
        t.jump_section(1);
        assert!(t.row > first);
        assert!(matches!(t.rows[t.row - 1], Row::Header(_)));
        t.jump_section(-1);
        assert_eq!(t.row, first);
        t.jump_section(-1); // wraps to the last section
        assert!(t.row > first);
    }
    #[test]
    fn multi_edit_tap_text_uses_the_last_drawn_text_area() {
        let mut m = MultiEdit::open(&Input::default(), "hello world".to_string(), false);
        let backend = ratatui::backend::TestBackend::new(60, 12);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_multi(f, f.area(), "test", &mut m);
        })
        .unwrap();
        let r = m.text_rect;
        assert!(r.width > 0 && r.height > 0);
        let ev = |kind, x, y| MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(multi_edit_tap_text(
            &m,
            &ev(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y)
        ));
        assert!(!multi_edit_tap_text(
            &m,
            &ev(MouseEventKind::Down(MouseButton::Left), r.x + r.width, r.y)
        ));
        assert!(!multi_edit_tap_text(
            &m,
            &ev(MouseEventKind::Up(MouseButton::Left), r.x + 1, r.y)
        ));
    }

    #[test]
    fn fmt_screen_reports_taps_in_the_open_text_window() {
        let m = MultiEdit::open(&Input::default(), "hello".to_string(), false);
        let mut t = Tui::new(Formatting::default());
        t.modal = Modal::Multi(Box::new(m));
        let mut screen = FmtScreen {
            t,
            tap_keyboard: false,
        };
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        term.draw(|f| screen.draw(f)).unwrap();
        let r = match &screen.t.modal {
            Modal::Multi(edit) => edit.text_rect,
            _ => panic!("modal should stay open"),
        };
        let down = |x, y| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        screen.on_event(down(r.x + 1, r.y));
        assert!(
            screen.take_tap_keyboard(),
            "tap inside the text window is reported"
        );
        assert!(!screen.take_tap_keyboard(), "reported once");
        screen.on_event(down(0, 0));
        assert!(
            !screen.take_tap_keyboard(),
            "a click outside is not a text tap"
        );
    }
    #[test]
    fn vim_motions_jump_settings_rows_only_when_enabled() {
        let mut t = Tui::new(Formatting::default());
        let first = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Field(_)))
            .unwrap();
        let last = t
            .rows
            .iter()
            .rposition(|r| matches!(r, Row::Field(_)))
            .unwrap();
        t.row = 3;
        t.on_key_plain(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
        assert_eq!(t.row, last);
        t.on_key_plain(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        t.on_key_plain(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(t.row, first);

        let mut t = Tui::new(Formatting::default());
        t.cfg.configure(false, vec![]);
        t.row = 3;
        t.on_key_plain(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
        assert_eq!(t.row, 3);
    }

}
