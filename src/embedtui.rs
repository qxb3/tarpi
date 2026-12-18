//! `/embedding` (`/embed`): a full-screen manager for the HTTP embedding
//! endpoint, opened from inside a chat like `/api` and `/lore`.
//!
//! The window has two sections: **Lorebooks** (semantic lorebook matching,
//! working now) and **Vector memory** (reserved for embedding-based recall;
//! vector memory still uses its existing word matching for now). Settings save
//! straight to `~/.config/tarpi/embeddings.yaml`, and keyword matching always
//! remains active whether embeddings are on, off, or failing.

use crate::embeddings::{self, EmbeddingConfig};
use crate::fmttui::{draw_multi, multi_edit_key, multi_edit_mouse, EditEnd, MultiEdit};
use crate::input::{Input, Mode};
use crate::theme;
use crate::tui::{keep_row_visible, nav_selection};
use crate::ui::{arrows, fit_cols as clip, is_hovered, render_status_line, Button, Component};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Lorebooks,
    Memory,
}

const SCOPES: [Scope; 2] = [Scope::Lorebooks, Scope::Memory];
const SCOPE_LABELS: [&str; 2] = ["Lorebooks", "Vector memory"];

/// One setting on the Lorebooks page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Enabled,
    Url,
    ApiKey,
    Model,
    MinScore,
    Results,
    TimeoutMs,
}

const FIELDS: [Field; 7] = [
    Field::Enabled,
    Field::Url,
    Field::ApiKey,
    Field::Model,
    Field::MinScore,
    Field::Results,
    Field::TimeoutMs,
];

struct Tui {
    cfg: Input,
    scope: Scope,
    emb: EmbeddingConfig,
    sel: usize,
    scroll: usize,
    follow: bool,
    rows_rect: Rect,
    /// Clickable header tabs, filled in while drawing.
    tab_rects: [Rect; 2],
    edit: Option<(Box<MultiEdit>, Field)>,
    status: Option<(String, bool)>,
    /// Latest test request number and the one still waiting for a reply.
    test_req: u64,
    testing: Option<u64>,
    /// Set when `t` asks `EmbeddingScreen` to spawn a test request.
    pending_test: Option<(u64, EmbeddingConfig)>,
    hover: Option<Position>,
    quit: bool,
}

impl Tui {
    fn new(cfg: &Input) -> Tui {
        Self::with_config(cfg, embeddings::load_config())
    }

    fn with_config(cfg: &Input, emb: EmbeddingConfig) -> Tui {
        let mut t = Tui {
            cfg: Input::default(),
            scope: Scope::Lorebooks,
            emb,
            sel: 0,
            scroll: 0,
            follow: true,
            rows_rect: Rect::default(),
            tab_rects: [Rect::default(); 2],
            edit: None,
            status: None,
            test_req: 0,
            testing: None,
            pending_test: None,
            hover: None,
            quit: false,
        };
        t.cfg.copy_config(cfg);
        t
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    fn field(&self) -> Option<Field> {
        (self.scope == Scope::Lorebooks)
            .then(|| FIELDS.get(self.sel).copied())
            .flatten()
    }

    fn set_scope(&mut self, scope: Scope) {
        self.cancel_test();
        self.scope = scope;
        self.sel = 0;
        self.scroll = 0;
        self.follow = true;
        self.status = None;
    }

    fn cancel_test(&mut self) {
        if self.testing.is_some() {
            self.test_req = self.test_req.wrapping_add(1);
            self.testing = None;
        }
        self.pending_test = None;
    }

    fn switch_scope(&mut self, delta: i64) {
        let i = SCOPES.iter().position(|s| *s == self.scope).unwrap_or(0) as i64;
        let n = SCOPES.len() as i64;
        let next = ((i + delta).rem_euclid(n)) as usize;
        self.set_scope(SCOPES[next]);
    }

    fn save(&mut self, next: EmbeddingConfig) -> Result<(), String> {
        if next == self.emb {
            return Ok(());
        }
        embeddings::save_config(&next).map_err(|e| format!("{:#}", e))?;
        self.cancel_test();
        self.emb = next;
        Ok(())
    }

    fn set_status(&mut self, next: EmbeddingConfig) {
        match self.save(next) {
            Ok(()) => self.say("embedding settings saved", false),
            Err(e) => self.say(format!("could not save embeddings: {e}"), true),
        }
    }

    fn adjust(&mut self, dir: i64) {
        let Some(f) = self.field() else {
            return;
        };
        if matches!(f, Field::Url | Field::ApiKey | Field::Model) {
            return;
        }
        let next = stepped(f, &self.emb, dir);
        self.set_status(next);
    }

    fn begin_edit(&mut self) {
        let Some(f) = self.field() else {
            return;
        };
        if f == Field::Enabled {
            self.adjust(1);
            return;
        }
        let text = match f {
            Field::Url => self.emb.url.clone(),
            Field::ApiKey => self.emb.api_key.clone(),
            Field::Model => self.emb.model.clone(),
            Field::MinScore => self.emb.min_score.to_string(),
            Field::Results => self.emb.results.to_string(),
            Field::TimeoutMs => self.emb.timeout_ms.to_string(),
            Field::Enabled => return,
        };
        let mut m = MultiEdit::open(&self.cfg, text, true);
        m.hint = Some("Enter accept  Esc cancel");
        self.edit = Some((Box::new(m), f));
        self.status = None;
    }

    fn edit_key(&mut self, k: KeyEvent) {
        let Some((m, field)) = self.edit.take() else {
            return;
        };
        let mut m = *m;
        match multi_edit_key(&mut m, k) {
            EditEnd::Keep => {
                if numeric_field(field) {
                    clean_number_window(&mut m);
                }
                self.edit = Some((Box::new(m), field));
            }
            EditEnd::Cancel => {}
            EditEnd::Accept(text) => {
                let text = if numeric_field(field) {
                    keep_number(&text)
                } else {
                    text
                };
                match updated(field, &text, &self.emb) {
                    Ok(next) => {
                        let msg = match self.save(next) {
                            Ok(()) => ("embedding settings saved".to_string(), false),
                            Err(e) => (format!("could not save embeddings: {e}"), true),
                        };
                        self.status = Some(msg);
                    }
                    Err(e) => {
                        m.note = Some((e, true));
                        self.edit = Some((Box::new(m), field));
                    }
                }
            }
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.edit.is_some() {
            self.edit_key(k);
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('t') && self.scope == Scope::Lorebooks {
            if self.emb.url.trim().is_empty() || self.emb.model.trim().is_empty() {
                self.say("test needs URL and model set", true);
                return;
            }
            self.test_req = self.test_req.wrapping_add(1);
            let req = self.test_req;
            self.testing = Some(req);
            self.status = None;
            self.pending_test = Some((req, self.emb.clone()));
            return;
        }
        if matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) && !ctrl && !alt {
            self.quit = true;
            return;
        }
        if k.code == KeyCode::Tab {
            self.switch_scope(1);
            return;
        }
        if k.code == KeyCode::BackTab {
            self.switch_scope(-1);
            return;
        }
        self.status = None;
        if self.scope == Scope::Memory {
            return;
        }
        let page = self.rows_rect.height.max(1) as usize;
        if nav_selection(&k, &mut self.sel, FIELDS.len(), page, true) {
            self.follow = true;
            return;
        }
        match k.code {
            KeyCode::Enter => self.begin_edit(),
            KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') if !ctrl && !alt => {
                self.adjust(1)
            }
            _ => {}
        }
    }

    fn on_test(&mut self, req: u64, res: Result<embeddings::EmbeddingTestResult, String>) {
        if self.testing != Some(req) {
            return;
        }
        self.testing = None;
        match res {
            Ok(test) => self.say(
                format!(
                    "test ok: {} dimensions in {} ms",
                    test.dimensions, test.elapsed_ms
                ),
                false,
            ),
            Err(e) => self.say(format!("test failed: {e}"), true),
        }
    }

    fn on_paste(&mut self, s: &str) {
        let Some((m, field)) = &mut self.edit else {
            return;
        };
        if m.input.mode == Mode::Command {
            return;
        }
        if numeric_field(*field) {
            m.input.paste_text(&keep_number(s.trim()));
            clean_number_window(m);
            return;
        }
        let one: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .map(|c| if c == '\n' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        m.input.paste_text(&one);
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        if let Some((edit, _)) = &mut self.edit {
            multi_edit_mouse(edit, m);
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp if self.scope == Scope::Lorebooks => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown if self.scope == Scope::Lorebooks => {
                self.follow = false;
                self.scroll += 3;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if self.tab_rects[0].contains(pos) {
                    self.set_scope(Scope::Lorebooks);
                    return;
                }
                if self.tab_rects[1].contains(pos) {
                    self.set_scope(Scope::Memory);
                    return;
                }
                if self.scope == Scope::Lorebooks && self.rows_rect.contains(pos) {
                    let r = self.scroll + (m.row - self.rows_rect.y) as usize;
                    if r < FIELDS.len() {
                        let was = self.sel == r;
                        self.sel = r;
                        self.follow = true;
                        self.status = None;
                        if was {
                            self.begin_edit();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn header_status(&self) -> &'static str {
        match self.scope {
            Scope::Memory => "not set up yet ",
            Scope::Lorebooks if !self.emb.enabled => "keyword keys only ",
            Scope::Lorebooks if self.emb.ready() => "HTTP on ",
            Scope::Lorebooks => "setup incomplete ",
        }
    }

    fn help(&self) -> String {
        match self.scope {
            Scope::Lorebooks => self
                .field()
                .map(|f| field_help(f).to_string())
                .unwrap_or_default(),
            Scope::Memory => {
                "Vector memory still uses its existing word-matching settings in /memory; embedding recall is not implemented yet."
                    .to_string()
            }
        }
    }
}

fn numeric_field(f: Field) -> bool {
    matches!(f, Field::MinScore | Field::Results | Field::TimeoutMs)
}

/// Drop everything but digits.
fn keep_number(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Clean a numeric edit window in place (cursor kept in range).
fn clean_number_window(m: &mut MultiEdit) {
    if m.input.mode == Mode::Command {
        return;
    }
    let clean = keep_number(&m.input.text);
    if clean != m.input.text {
        m.input.text = clean;
        m.input.cursor = m.input.cursor.min(m.input.len_chars());
    }
}

fn parse_number(text: &str, what: &str) -> Result<i64, String> {
    match text.trim().parse::<i64>() {
        Ok(n) if n >= 0 => Ok(n),
        _ => Err(format!("{what}: a whole number, 0 or more")),
    }
}

/// A text edit accepted by the form: validate it and return the new settings.
fn updated(f: Field, text: &str, cur: &EmbeddingConfig) -> Result<EmbeddingConfig, String> {
    let t = text.trim().to_string();
    let mut next = cur.clone();
    match f {
        Field::Url => next.url = t,
        Field::ApiKey => next.api_key = t,
        Field::Model => next.model = t,
        Field::MinScore => {
            let n = parse_number(text, "min score")?;
            if n > 100 {
                return Err("min score: a whole number from 0 to 100".to_string());
            }
            next.min_score = n as usize;
        }
        Field::Results => {
            let n = parse_number(text, "max extra entries")?;
            if n > 32 {
                return Err("max extra entries: a whole number from 0 to 32".to_string());
            }
            next.results = n as usize;
        }
        Field::TimeoutMs => {
            let n = parse_number(text, "timeout")?;
            if !(100..=120_000).contains(&n) {
                return Err("timeout: milliseconds from 100 to 120000".to_string());
            }
            next.timeout_ms = n as u64;
        }
        Field::Enabled => {}
    }
    Ok(next)
}

/// One left/right step on an inline-adjustable field.
fn stepped(f: Field, cur: &EmbeddingConfig, dir: i64) -> EmbeddingConfig {
    let mut next = cur.clone();
    match f {
        Field::Enabled => next.enabled = !next.enabled,
        Field::MinScore => {
            next.min_score = (next.min_score as i64 + dir.signum() * 5).clamp(0, 100) as usize
        }
        Field::Results => next.results = (next.results as i64 + dir.signum()).clamp(0, 32) as usize,
        Field::TimeoutMs => {
            next.timeout_ms =
                ((next.timeout_ms as i64 + dir.signum() * 500).clamp(100, 120_000)) as u64
        }
        Field::Url | Field::ApiKey | Field::Model => {}
    }
    next
}

fn field_label(f: Field) -> &'static str {
    match f {
        Field::Enabled => "Enabled",
        Field::Url => "URL",
        Field::ApiKey => "API key",
        Field::Model => "Model",
        Field::MinScore => "Min score (%)",
        Field::Results => "Max extra entries",
        Field::TimeoutMs => "Timeout (ms)",
    }
}

fn field_help(f: Field) -> &'static str {
    match f {
        Field::Enabled => "On: use the HTTP embedding endpoint to match lorebook entries by meaning, alongside their normal keys. Off: keyword matching only. Left / Right switches it.",
        Field::Url => "Base URL of an OpenAI-compatible embeddings server (e.g. http://127.0.0.1:8081/v1), or a full /v1/embeddings endpoint. Enter edits it.",
        Field::ApiKey => "Optional bearer token for a hosted embeddings endpoint. Leave empty for local servers. Enter edits it.",
        Field::Model => "The embedding model name sent to the endpoint, for example nomic-embed-text or bge-small-en-v1.5. Enter edits it.",
        Field::MinScore => "How close in meaning (cosine similarity, in percent) a lorebook entry must be to the recent chat to be added. Default 35. Left / Right steps by 5, Enter types a number.",
        Field::Results => "At most this many semantic-only lorebook entries a book may add to one prompt. Entries that match by key are still always included. Left / Right steps by 1, Enter types a number.",
        Field::TimeoutMs => "How long one embeddings request may take, in milliseconds (100 to 120000). On timeout or error tarpi falls back to keyword matching.",
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "[x] on"
    } else {
        "[ ] off"
    }
}

fn one_line(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', " \u{21b5} ")
}

fn field_value(emb: &EmbeddingConfig, f: Field) -> (String, bool) {
    match f {
        Field::Enabled => (on_off(emb.enabled).to_string(), false),
        Field::Url => {
            if emb.url.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(&emb.url), false)
            }
        }
        Field::ApiKey => {
            if emb.api_key.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                ("*".repeat(emb.api_key.chars().count().min(16)), false)
            }
        }
        Field::Model => {
            if emb.model.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(&emb.model), false)
            }
        }
        Field::MinScore => (arrows(&format!("{}%", emb.min_score)), false),
        Field::Results => (arrows(&format!("{} per book", emb.results)), false),
        Field::TimeoutMs => (arrows(&format!("{} ms", emb.timeout_ms)), false),
    }
}

fn field_line(emb: &EmbeddingConfig, f: Field, selected: bool, width: usize) -> Line<'static> {
    const LABEL_W: usize = 22;
    let (v, empty) = field_value(emb, f);
    let label_txt = format!("{:<w$}", clip(field_label(f), LABEL_W), w = LABEL_W);
    let v = clip(&v, width.saturating_sub(LABEL_W + 4));
    let label_style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    let value_style = if empty {
        Style::default().fg(theme::muted())
    } else {
        Style::default()
    };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(label_txt, label_style),
        Span::styled(" ", Style::default()),
        Span::styled(v, value_style),
    ])
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    let help_h = if area.height >= 14 { 2 } else { 1 };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(help_h),
        Constraint::Length(1),
    ])
    .split(area);

    let bold = Style::default()
        .fg(theme::fg())
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(theme::muted());
    let title = vec![Span::styled(" Embeddings", bold)];
    let right = Span::styled(t.header_status(), dim);
    render_status_line(f, chunks[0], title, Some(right));

    // ---- section tabs
    let mut spans = vec![Span::raw("  ")];
    let mut x = chunks[1].x + 2;
    for (i, scope) in SCOPES.iter().enumerate() {
        let label = SCOPE_LABELS[i];
        let w = label.chars().count() as u16;
        t.tab_rects[i] = Rect::new(x, chunks[1].y, w, 1);
        let style = if *scope == t.scope {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else {
            dim
        };
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(label, style));
        x += w + 3;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), chunks[1]);

    // ---- body
    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    t.rows_rect = inner;
    let h = inner.height as usize;
    let w = inner.width as usize;
    match t.scope {
        Scope::Lorebooks => {
            keep_row_visible(t.follow, &mut t.scroll, t.sel, t.sel, FIELDS.len(), h);
            let end = (t.scroll + h).min(FIELDS.len());
            for (i, &fld) in FIELDS.iter().enumerate().take(end).skip(t.scroll) {
                let row_rect = Rect::new(inner.x, inner.y + (i - t.scroll) as u16, inner.width, 1);
                let mut button = Button::row(field_line(&t.emb, fld, i == t.sel, w))
                    .selected(i == t.sel)
                    .hovered(is_hovered(row_rect, t.hover));
                button.render(f, row_rect);
            }
        }
        Scope::Memory => {
            let lines = vec![
                Line::from(Span::styled("  Vector memory", bold)),
                Line::from(""),
                Line::from("  Embedding recall for vector memory is not implemented yet."),
                Line::from(Span::styled(
                    "  Vector memory still uses its existing word matching.",
                    dim,
                )),
                Line::from(Span::styled(
                    "  Its embedding settings will appear on this tab later.",
                    dim,
                )),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        }
    }

    // ---- help line
    f.render_widget(
        Paragraph::new(format!(" {}", t.help()))
            .wrap(Wrap { trim: true })
            .style(dim),
        chunks[3],
    );

    // ---- footer: message or key hints
    let footer = chunks[4];
    if t.testing.is_some() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " testing endpoint...",
                Style::default().fg(theme::accent()),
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
        let hints = match t.scope {
            Scope::Lorebooks => {
                " \u{2191}\u{2193} select  Enter edit/toggle  \u{2190}\u{2192} change  t test  Tab section  q quit"
            }
            Scope::Memory => " Tab / Shift+Tab section  q quit",
        };
        f.render_widget(
            Paragraph::new(Span::styled(clip(hints, area.width as usize), dim)),
            footer,
        );
    }

    // ---- text window
    if let Some((m, field)) = &mut t.edit {
        let title = field_label(*field);
        draw_multi(f, area, title, m);
    }
}

/// The `/embedding` manager as a screen state: owned by the main loop, which
/// draws it and routes events to it.
pub(crate) struct EmbeddingScreen {
    t: Tui,
    services: Arc<crate::services::Services>,
    inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
}

impl EmbeddingScreen {
    pub fn new(
        cfg: &Input,
        services: Arc<crate::services::Services>,
        inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    ) -> EmbeddingScreen {
        EmbeddingScreen {
            t: Tui::new(cfg),
            services,
            inbox,
        }
    }

    fn spawn_test(&self, req: u64, cfg: EmbeddingConfig) {
        let services = self.services.clone();
        let inbox = self.inbox.clone();
        self.services.spawn_service(async move {
            let res = embeddings::test_endpoint(&services.http, &cfg).await;
            let _ = inbox
                .send(crate::services::UiMsg::EmbeddingTest(req, res))
                .await;
        });
    }

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.t.on_key(k);
                if let Some((req, cfg)) = self.t.pending_test.take() {
                    self.spawn_test(req, cfg);
                }
            }
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => self.t.on_paste(&s),
            _ => {}
        }
    }

    pub fn on_test(&mut self, req: u64, res: Result<embeddings::EmbeddingTestResult, String>) {
        self.t.on_test(req, res);
    }

    pub fn draw(&mut self, f: &mut Frame) {
        draw(f, &mut self.t);
    }

    pub fn is_done(&self) -> bool {
        self.t.quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Tui {
        Tui::with_config(&Input::default(), EmbeddingConfig::default())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn screen_text(t: &mut Tui) -> String {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, t)).unwrap();
        (0..30)
            .map(|y| {
                (0..100)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn opens_on_lorebooks_and_shows_both_sections() {
        let mut t = open();
        let text = screen_text(&mut t);
        assert!(text.contains("Embeddings"), "{text}");
        assert!(text.contains("Lorebooks"), "{text}");
        assert!(text.contains("Vector memory"), "{text}");
        assert!(text.contains("URL"), "{text}");
        assert!(text.contains("Model"), "{text}");
        assert!(text.contains("Min score"), "{text}");
    }

    #[test]
    fn tab_switches_to_vector_memory_placeholder_and_back() {
        let mut t = open();
        t.on_key(key(KeyCode::Tab));
        assert_eq!(t.scope, Scope::Memory);
        let text = screen_text(&mut t);
        assert!(text.contains("not implemented yet"), "{text}");
        assert!(text.contains("existing word matching"), "{text}");
        t.on_key(key(KeyCode::Tab));
        assert_eq!(t.scope, Scope::Lorebooks);
        assert!(t.field().is_some());
    }

    #[test]
    fn clicking_the_tabs_switches_sections() {
        let mut t = open();
        let _ = screen_text(&mut t);
        let click = |x: u16, y: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let memory = t.tab_rects[1];
        t.on_mouse(click(memory.x, memory.y));
        assert_eq!(t.scope, Scope::Memory);
        let lore = t.tab_rects[0];
        t.on_mouse(click(lore.x, lore.y));
        assert_eq!(t.scope, Scope::Lorebooks);
    }

    #[test]
    fn t_requests_a_test_and_reports_result_or_error() {
        let emb = EmbeddingConfig {
            url: "https://example.test/v1".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('t')));
        let (req, cfg) = t.pending_test.take().expect("test request");
        assert_eq!(req, 1);
        assert_eq!(cfg.model, "embed-model");
        assert_eq!(t.testing, Some(1));
        assert!(t.status.is_none());
        t.on_test(
            req,
            Ok(embeddings::EmbeddingTestResult {
                dimensions: 2048,
                elapsed_ms: 1370,
            }),
        );
        assert_eq!(
            t.status,
            Some(("test ok: 2048 dimensions in 1370 ms".to_string(), false))
        );
        assert!(t.testing.is_none());
        // A stale reply is ignored.
        t.on_test(999, Err("old request".to_string()));
        assert_eq!(
            t.status,
            Some(("test ok: 2048 dimensions in 1370 ms".to_string(), false))
        );
        // A failed key/endpoint reply is shown as an error.
        t.on_key(key(KeyCode::Char('t')));
        let (req, _) = t.pending_test.take().expect("second test request");
        t.on_test(req, Err("embedding endpoint returned 401: bad key".into()));
        assert_eq!(
            t.status,
            Some((
                "test failed: embedding endpoint returned 401: bad key".to_string(),
                true,
            ))
        );
        // Missing URL/model does not launch a request.
        let mut empty = open();
        empty.on_key(key(KeyCode::Char('t')));
        assert!(empty.pending_test.is_none());
        assert_eq!(
            empty.status,
            Some(("test needs URL and model set".to_string(), true))
        );
    }

    #[test]
    fn test_key_is_ignored_on_vector_memory_page() {
        let emb = EmbeddingConfig {
            url: "https://example.test/v1".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Tab));
        t.on_key(key(KeyCode::Char('t')));
        assert!(t.pending_test.is_none());
        assert!(t.testing.is_none());
    }

    #[test]
    fn numeric_values_validate_and_step() {
        let base = EmbeddingConfig::default();
        assert_eq!(
            updated(Field::MinScore, " 55 ", &base).unwrap().min_score,
            55
        );
        assert!(updated(Field::MinScore, "101", &base).is_err());
        assert!(updated(Field::Results, "-1", &base).is_err());
        assert!(updated(Field::TimeoutMs, "50", &base).is_err());
        assert_eq!(
            updated(Field::TimeoutMs, "120000", &base)
                .unwrap()
                .timeout_ms,
            120_000
        );
        let stepped_up = stepped(Field::MinScore, &base, 1);
        assert_eq!(stepped_up.min_score, 40);
        let toggled = stepped(Field::Enabled, &base, 1);
        assert!(toggled.enabled);
        assert_eq!(keep_number("12ab3"), "123");
    }
}
