//! Reusable full-screen model picker: used by `/api` and `/models`.
//!
//! It owns the fetched list/cache state, filtering, keyboard/mouse input and
//! full-screen drawing. Callers supply the connection being edited and decide
//! what a pick means (the `/api` screen keeps the change as an unsaved edit;
//! `/models` saves the active connection immediately).

use crate::conn::{self, Connection, ModelEntry, ModelListKey, Store};
use crate::services::Services;
use crate::theme;
use crate::tui::nav_selection;
use crate::ui::{centered, fit_cols, modal_backdrop, screen_panel, Button, Component};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc::{channel, Receiver, Sender};

pub(crate) type ModelsMsg = (
    u64,
    ModelListKey,
    std::result::Result<Arc<Vec<ModelEntry>>, String>,
);

/// What a key or mouse event in the picker asks the owner to do.
pub(crate) enum ModelOutcome {
    None,
    Cancel,
    Pick(String),
}

/// Result of routing a model-list fetch reply into the picker.
pub(crate) enum ModelUpdate {
    Stale,
    Loaded,
    Failed,
}

pub struct ModelPicker {
    pub(crate) filter: Vec<char>,
    pub(crate) sel: usize,
    pub(crate) top: usize,
    pub(crate) models: Option<(ModelListKey, Arc<Vec<ModelEntry>>)>,
    pub(crate) loading: bool,
    pub(crate) err: Option<String>,
    pub(crate) req: u64,
    pub(crate) expected_key: Option<ModelListKey>,
    current_key: Option<ModelListKey>,
    current: String,
    rect: Rect,
    /// The filter line at the last draw (for the phone keyboard handoff).
    filter_rect: Rect,
    mtx: Sender<ModelsMsg>,
    services: Arc<Services>,
    conn_rev: u64,
}

impl ModelPicker {
    pub fn new(services: Arc<Services>, conn_rev: u64, mtx: Sender<ModelsMsg>) -> ModelPicker {
        ModelPicker {
            filter: Vec::new(),
            sel: 0,
            top: 0,
            models: None,
            loading: false,
            err: None,
            req: 0,
            expected_key: None,
            current_key: None,
            current: String::new(),
            rect: Rect::default(),
            filter_rect: Rect::default(),
            mtx,
            services,
            conn_rev,
        }
    }

    /// Start a picker session for `conn`, seeded with `filter` and the model
    /// currently in use. Fetches the list when it is not cached yet.
    pub fn begin(&mut self, conn: &Connection, initial_filter: Vec<char>) {
        self.current_key = Some(conn.model_list_key());
        self.current = current_model_of(conn);
        self.filter = initial_filter;
        self.sel = self.model_pos(conn);
        self.top = 0;
        self.prefetch(conn);
    }

    /// Drop an in-flight request (and its loading/error state) without
    /// discarding a list cached for another connection.
    pub fn invalidate(&mut self) {
        self.req = self.req.wrapping_add(1);
        self.expected_key = None;
        self.loading = false;
        self.err = None;
    }

    pub fn cached_for(&self, conn: &Connection) -> Option<&Vec<ModelEntry>> {
        let key = conn.model_list_key();
        match &self.models {
            Some((k, list)) if *k == key => Some(list.as_ref()),
            _ => None,
        }
    }

    fn cached(&self) -> Option<&Vec<ModelEntry>> {
        self.current_key
            .as_ref()
            .and_then(|key| match &self.models {
                Some((k, list)) if k == key => Some(list.as_ref()),
                _ => None,
            })
    }

    pub fn prefetch(&mut self, conn: &Connection) {
        if conn.provider().and_then(|p| p.model_source()).is_some()
            && self.cached_for(conn).is_none()
            && !self.loading
        {
            self.load(conn, false);
        }
    }

    pub fn reload(&mut self, conn: &Connection) {
        self.load(conn, true);
    }

    fn load(&mut self, conn: &Connection, force: bool) {
        let key = conn.model_list_key();
        self.req = self.req.wrapping_add(1);
        let req = self.req;
        self.expected_key = Some(key.clone());
        self.loading = true;
        self.err = None;
        let tx = self.mtx.clone();
        let services = self.services.clone();
        let conn = conn.clone();
        let conn_rev = self.conn_rev;
        self.services.spawn_service(async move {
            // The shared `Arc` list travels as-is: no deep clone of every
            // entry on every fetch.
            let res = if force {
                services.refresh_models(&conn, conn_rev).await
            } else {
                services.models_for(&conn, conn_rev).await
            };
            let _ = tx.send((req, key, res)).await;
        });
    }

    pub fn on_result(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Arc<Vec<ModelEntry>>, String>,
    ) -> ModelUpdate {
        if req != self.req || self.expected_key.as_ref() != Some(&key) {
            return ModelUpdate::Stale;
        }
        self.loading = false;
        match res {
            Ok(list) => {
                self.models = Some((key, list));
                self.err = None;
                // Put the highlight on the model in use, unless the person
                // already started typing or moving.
                if self.filter.is_empty() && self.sel == 0 {
                    self.sel = self.model_pos_by_current();
                }
                ModelUpdate::Loaded
            }
            Err(e) => {
                self.err = Some(e);
                ModelUpdate::Failed
            }
        }
    }

    /// The current filter as lowercase words (built once per query, not
    /// once per entry).
    fn filter_words(&self) -> Vec<String> {
        self.filter
            .iter()
            .collect::<String>()
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect()
    }

    /// How many entries match the current filter (no id cloning: key and
    /// mouse handling only need the count, plus the one picked id).
    fn match_count(&self) -> usize {
        let words = self.filter_words();
        match self.cached() {
            Some(list) => list.iter().filter(|m| entry_matches(m, &words)).count(),
            None => 0,
        }
    }

    /// The id of the `idx`-th entry matching the current filter.
    fn match_id_at(&self, idx: usize) -> Option<String> {
        let words = self.filter_words();
        self.cached()?
            .iter()
            .filter(|m| entry_matches(m, &words))
            .nth(idx)
            .map(|m| m.id.clone())
    }

    /// The model-list entries matching the current filter (tests; the
    /// interactive paths use `match_count`/`match_id_at` instead).
    #[cfg(test)]
    pub fn match_ids(&self) -> Vec<String> {
        let words = self.filter_words();
        match self.cached() {
            Some(list) => list
                .iter()
                .filter(|m| entry_matches(m, &words))
                .map(|m| m.id.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    fn model_pos(&self, conn: &Connection) -> usize {
        let words = self.filter_words();
        let list = self.cached_for(conn);
        let cur = current_model_of(conn);
        match list {
            Some(list) => list
                .iter()
                .filter(|m| entry_matches(m, &words))
                .position(|m| m.id == cur)
                .unwrap_or(0),
            None => 0,
        }
    }

    fn model_pos_by_current(&self) -> usize {
        let words = self.filter_words();
        match self.cached() {
            Some(list) => list
                .iter()
                .filter(|m| entry_matches(m, &words))
                .position(|m| m.id == self.current)
                .unwrap_or(0),
            None => 0,
        }
    }

    pub fn key(&mut self, k: &KeyEvent, conn: &Connection) -> ModelOutcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => return ModelOutcome::Cancel,
            KeyCode::Enter => {
                let typed: String = self.filter.iter().collect();
                let typed = typed.trim();
                // The highlighted match, or (when nothing matches) what was
                // typed, so a model missing from the list still works.
                let chosen = match self.match_id_at(self.sel) {
                    Some(id) => Some(id),
                    None if !typed.is_empty() => Some(typed.to_string()),
                    None => None,
                };
                if let Some(id) = chosen {
                    return ModelOutcome::Pick(id);
                }
            }
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => {
                let n = self.match_count();
                let mut sel = self.sel.min(n.saturating_sub(1));
                nav_selection(k, &mut sel, n, 10, false);
                self.sel = sel;
            }
            KeyCode::Char('u') if ctrl => {
                self.filter.clear();
                self.sel = 0;
            }
            KeyCode::Char('r') if ctrl => self.reload(conn),
            KeyCode::Char(c) if !ctrl && !alt => {
                self.filter.push(c);
                self.sel = 0;
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.sel = 0;
            }
            _ => {}
        }
        ModelOutcome::None
    }

    pub fn paste(&mut self, s: &str) {
        self.filter.extend(s.chars().filter(|c| !c.is_control()));
        self.sel = 0;
    }

    /// Whether a mouse press lands on the visible filter input line.
    pub(crate) fn tap_filter(&self, m: &MouseEvent) -> bool {
        matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
            && self.filter_rect.contains(Position::new(m.column, m.row))
    }

    pub fn mouse(&mut self, m: &MouseEvent) -> ModelOutcome {
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let last = self.match_count().saturating_sub(1);
                let sel = self.sel.min(last);
                self.sel = if m.kind == MouseEventKind::ScrollUp {
                    sel.saturating_sub(3)
                } else {
                    (sel + 3).min(last)
                };
            }
            MouseEventKind::Down(MouseButton::Left)
                if self.rect.contains(Position::new(m.column, m.row)) =>
            {
                let idx = self.top + (m.row - self.rect.y) as usize;
                if let Some(id) = self.match_id_at(idx) {
                    return ModelOutcome::Pick(id);
                }
            }
            _ => {}
        }
        ModelOutcome::None
    }

    /// Draw the full-screen picker over `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, conn: &Connection, hover: Option<Position>) {
        self.filter_rect = Rect::default();
        if area.width < 30 || area.height < 8 {
            f.render_widget(Paragraph::new("too small"), area);
            return;
        }
        let chunks = Layout::vertical([
            Constraint::Length(1), // header
            Constraint::Length(1), // filter
            Constraint::Length(1), // status
            Constraint::Length(1), // breathing room under the header
            Constraint::Min(1),    // model list
            Constraint::Length(1), // breathing room above the footer
            Constraint::Length(1), // footer
        ])
        .split(area);

        let title = vec![
            Span::styled(
                " Pick a model",
                Style::default()
                    .fg(theme::fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  / {}", conn.name),
                Style::default().fg(theme::muted()),
            ),
        ];
        crate::ui::render_line(f, chunks[0], title, Vec::new());

        self.filter_rect = chunks[1];
        let filter_s: String = self.filter.iter().collect();
        let head = " Filter: ";
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(head, Style::default().fg(theme::accent())),
                Span::raw(filter_s.clone()),
            ])),
            chunks[1],
        );
        let cx = chunks[1].x + head.chars().count() as u16 + filter_s.chars().count() as u16;
        f.set_cursor_position((
            cx.min(chunks[1].x + chunks[1].width.saturating_sub(1)),
            chunks[1].y,
        ));

        let list_rect = Rect::new(
            area.x + 1,
            chunks[4].y,
            area.width.saturating_sub(2),
            chunks[4].height,
        );
        let h = list_rect.height as usize;
        let w = list_rect.width as usize;
        let current = self.current.clone();
        let (lines, total, all, top) = {
            let hits: Vec<&ModelEntry> = match self.cached_for(conn) {
                Some(l) => filter_models(l, &filter_s),
                None => Vec::new(),
            };
            let all = self.cached_for(conn).map(|l| l.len()).unwrap_or(0);
            let total = hits.len();
            let sel = self.sel.min(total.saturating_sub(1));
            let mut top = self.top;
            if sel < top {
                top = sel;
            } else if h > 0 && sel >= top + h {
                top = sel + 1 - h;
            }
            top = top.min(total.saturating_sub(h));
            let mut lines: Vec<Line> = Vec::new();
            for (i, m) in hits.iter().enumerate().skip(top).take(h) {
                let mut right = String::new();
                if let Some(n) = m.context {
                    right.push_str(&format!("{} ctx", short_ctx(n)));
                }
                if !m.price.is_empty() {
                    if !right.is_empty() {
                        right.push_str("  ");
                    }
                    right.push_str(&m.price);
                }
                let right_w = right.chars().count();
                let show_right = right_w > 0 && w > right_w + 14;
                let left_w = if show_right { w - right_w - 2 } else { w };
                let star = if m.id == current { "* " } else { "" };
                let left = fit_cols(&format!("  {}{}", star, m.id), left_w);
                let left = format!("{:<lw$}", left, lw = left_w);
                let base = if i == sel {
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let dim = Style::default().fg(theme::muted());
                let mut spans = vec![Span::styled(left, base)];
                if show_right {
                    spans.push(Span::styled("  ", base));
                    spans.push(Span::styled(right, dim));
                }
                lines.push(Line::from(spans));
            }
            (lines, total, all, top)
        };
        self.top = top;
        self.rect = list_rect;
        let sel_eff = self.sel.min(total.saturating_sub(1));
        let hover_row = hover
            .filter(|p| list_rect.contains(*p))
            .map(|p| (p.y.saturating_sub(list_rect.y)) as usize);
        for (k, line) in lines.into_iter().enumerate() {
            let row_rect = Rect::new(list_rect.x, list_rect.y + k as u16, list_rect.width, 1);
            if row_rect.y >= list_rect.y + list_rect.height {
                break;
            }
            let mut button = Button::row(line)
                .selected(top + k == sel_eff)
                .hovered(hover_row == Some(k));
            button.render(f, row_rect);
        }

        let (msg, color) = if self.loading && all == 0 {
            (
                " loading the model list\u{2026}".to_string(),
                theme::warning(),
            )
        } else if let (Some(e), 0) = (&self.err, all) {
            (
                format!(" could not load the list: {} (Ctrl+R retries)", e),
                theme::error(),
            )
        } else if total == 0 && !filter_s.trim().is_empty() {
            (
                format!(" no match: Enter uses '{}' as typed", filter_s.trim()),
                theme::warning(),
            )
        } else {
            (
                format!(
                    " {} of {} models{}",
                    total,
                    all,
                    if self.loading {
                        " (refreshing\u{2026})"
                    } else {
                        ""
                    }
                ),
                theme::muted(),
            )
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", fit_cols(&msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            chunks[2],
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(
                    " \u{2191}\u{2193} select  Enter pick  Esc cancel  Ctrl+U clear  Ctrl+R reload  * = in use",
                    area.width as usize,
                ),
                Style::default().fg(theme::muted()),
            )),
            chunks[6],
        );
    }
}

fn current_model_of(conn: &Connection) -> String {
    let Some(src) = conn.provider().and_then(|p| p.model_source()) else {
        return String::new();
    };
    conn.provider()
        .and_then(|p| {
            p.params()
                .into_iter()
                .find(|d| d.key == src.param)
                .map(|d| conn.get(&d).as_str().unwrap_or("").trim().to_string())
        })
        .unwrap_or_default()
}

/// Whether `hay` contains `needle` (already lowercase), any case: an
/// allocation-free ASCII scan in the common case, falling back to a
/// lowercased copy only for non-ASCII text.
fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        hay.as_bytes()
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        hay.to_lowercase().contains(needle)
    }
}

/// Whether the entry matches every (already lowercased) filter word in its
/// id or name, without building a combined haystack per entry.
fn entry_matches(m: &ModelEntry, words: &[String]) -> bool {
    words
        .iter()
        .all(|w| contains_ci(&m.id, w) || contains_ci(&m.name, w))
}

/// Models whose id or name has every word of `filter` (any case).
pub(crate) fn filter_models<'a>(list: &'a [ModelEntry], filter: &str) -> Vec<&'a ModelEntry> {
    let words: Vec<String> = filter
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    list.iter().filter(|m| entry_matches(m, &words)).collect()
}

/// `131072` -> `131k`, `1048576` -> `1M`.
pub(crate) fn short_ctx(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{}M", (n + 500_000) / 1_000_000)
    } else if n >= 1000 {
        format!("{}k", (n + 500) / 1000)
    } else {
        n.to_string()
    }
}

// ------------------------------------------------------------ /models screen

/// What the `/models` screen hands back when it closes. The app applies the
/// choice to `api.yaml` and reloads the active connection.
#[derive(Clone)]
pub struct ModelsExit {
    /// The connection the picker was showing (the active one when it opened).
    pub connection: String,
    pub model: Option<String>,
    pub entry: Option<ModelEntry>,
    /// Reasoning level chosen in the follow-up modal after a pick in
    /// `/models`: `Some("")` is the modal's default row (unset, the model's
    /// own default), `Some(level)` a declared level, and `None` when no
    /// modal was shown (the usual automatic clearing/off rules apply).
    pub reasoning_effort: Option<String>,
    pub note: Option<(String, bool)>,
}

impl ModelsExit {
    pub fn cancelled(connection: String) -> ModelsExit {
        ModelsExit {
            connection,
            model: None,
            entry: None,
            reasoning_effort: None,
            note: None,
        }
    }
}

/// The reasoning-level question `/models` asks after a model that declares
/// reasoning levels is picked (the `/api` Model row never asks: it keeps
/// stepping the effort there). Row 0 is the default (unset); rows
/// `1..=levels.len()` are the declared levels.
struct ReasoningAsk {
    model: String,
    entry: ModelEntry,
    levels: Vec<String>,
    sel: usize,
    scroll: usize,
    /// Where the visible rows were drawn last (for mouse picks).
    rows: Rect,
    rows_start: usize,
}

impl ReasoningAsk {
    fn option_count(&self) -> usize {
        self.levels.len() + 1
    }

    /// The stored effort a row means: `""` for the default row.
    fn level_at(&self, idx: usize) -> String {
        if idx == 0 {
            String::new()
        } else {
            self.levels.get(idx - 1).cloned().unwrap_or_default()
        }
    }

    fn label_at(&self, idx: usize) -> String {
        if idx == 0 {
            "default (model's own)".to_string()
        } else {
            self.level_at(idx)
        }
    }
}

/// The standalone `/models` screen: the active connection's model picker.
pub struct ModelsScreen {
    active_name: String,
    conn: Connection,
    picker: ModelPicker,
    rx: Option<Receiver<ModelsMsg>>,
    done: bool,
    exit: Option<ModelsExit>,
    hover: Option<Position>,
    /// A mouse press landed on the filter input (phone keyboard handoff).
    tap_keyboard: bool,
    /// The reasoning-level modal, open between a pick and the exit.
    reasoning_ask: Option<ReasoningAsk>,
}

impl ModelsScreen {
    pub fn new(services: Arc<Services>, conn_rev: u64) -> anyhow::Result<ModelsScreen> {
        let store = Store::load_in(&services.root())?;
        let active = store
            .active_connection()
            .ok_or_else(|| anyhow::anyhow!("no active API connection \u{2014} add one in /api"))?;
        let provider = active
            .provider()
            .ok_or_else(|| anyhow::anyhow!("unknown connection kind '{}'", active.kind))?;
        if provider.model_source().is_none() {
            anyhow::bail!(
                "connection '{}' has no model list \u{2014} edit its model in /api",
                active.name
            );
        }
        let active_name = active.name.clone();
        let (mtx, rx) = channel(16);
        let mut picker = ModelPicker::new(services, conn_rev, mtx);
        picker.begin(&active, Vec::new());
        Ok(ModelsScreen {
            active_name,
            conn: active,
            picker,
            rx: Some(rx),
            done: false,
            exit: None,
            hover: None,
            tap_keyboard: false,
            reasoning_ask: None,
        })
    }

    pub fn forwarders(
        &mut self,
        tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        token: tokio_util::sync::CancellationToken,
    ) -> Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        use crate::services::{forward_channel, UiMsg};
        let mut out = Vec::new();
        if let Some(rx) = self.rx.take() {
            out.push(forward_channel(rx, tx, token, |(req, key, res)| {
                UiMsg::ApiModels(req, key, res)
            }));
        }
        out
    }

    pub fn on_event(&mut self, ev: Event) {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if self.reasoning_ask.is_none() && self.picker.tap_filter(m) {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if self.reasoning_ask.is_some() {
                    self.ask_key(&k);
                } else {
                    let out = self.picker.key(&k, &self.conn);
                    self.apply_outcome(out);
                }
            }
            Event::Mouse(m) => {
                self.hover = Some(Position::new(m.column, m.row));
                if matches!(m.kind, MouseEventKind::Moved) {
                    return;
                }
                if self.reasoning_ask.is_some() {
                    self.ask_mouse(&m);
                } else {
                    let out = self.picker.mouse(&m);
                    self.apply_outcome(out);
                }
            }
            Event::Paste(s) if self.reasoning_ask.is_none() => {
                self.picker.paste(&s);
            }
            _ => {}
        }
    }

    /// Whether a mouse press hit the filter input since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    fn apply_outcome(&mut self, out: ModelOutcome) {
        match out {
            ModelOutcome::None => {}
            ModelOutcome::Cancel => {
                self.done = true;
                self.exit = Some(ModelsExit::cancelled(self.active_name.clone()));
            }
            ModelOutcome::Pick(id) => self.pick_model(id),
        }
    }

    fn pick_model(&mut self, id: String) {
        let entry = self
            .picker
            .cached_for(&self.conn)
            .and_then(|list| list.iter().find(|m| m.id == id))
            .cloned();
        // A picked model that declares reasoning levels (and whose kind
        // has a reasoning-effort setting) gets the level modal first;
        // anything else — no entry (typed name), no declared levels, or no
        // such setting — finishes the pick at once, as before.
        let levels = self.reasoning_levels(&id, entry.as_ref());
        if !levels.is_empty() {
            if let Some(entry) = entry {
                let stored = self.stored_effort();
                let sel = levels
                    .iter()
                    .position(|l| l == &stored)
                    .map(|p| p + 1)
                    .unwrap_or(0);
                self.reasoning_ask = Some(ReasoningAsk {
                    model: id,
                    entry,
                    levels,
                    sel,
                    scroll: 0,
                    rows: Rect::default(),
                    rows_start: 0,
                });
                return;
            }
        }
        self.finish_pick(id, entry, None);
    }

    fn finish_pick(
        &mut self,
        id: String,
        entry: Option<ModelEntry>,
        reasoning_effort: Option<String>,
    ) {
        self.done = true;
        self.exit = Some(ModelsExit {
            connection: self.active_name.clone(),
            model: Some(id),
            entry,
            reasoning_effort,
            note: None,
        });
    }

    /// The declared reasoning levels worth asking about for `id`: exactly
    /// what the model-list entry declares, and only when this connection's
    /// kind actually has a reasoning-effort setting to store the answer in.
    /// A model known to reason but declaring no levels gets no modal (no
    /// levels are guessed; a custom one stays typeable in `/api`).
    fn reasoning_levels(&self, id: &str, entry: Option<&ModelEntry>) -> Vec<String> {
        let Some(entry) = entry else {
            return Vec::new();
        };
        if entry.reasoning == Some(false) {
            return Vec::new();
        }
        let Some(provider) = self.conn.provider() else {
            return Vec::new();
        };
        if !provider
            .params()
            .iter()
            .any(|d| d.key == "reasoning_effort")
        {
            return Vec::new();
        }
        conn::efforts_for_model(id, Some(entry))
    }

    /// The reasoning effort currently stored on this connection (empty =
    /// unset, a stored `auto` reads as unset too).
    fn stored_effort(&self) -> String {
        let Some(provider) = self.conn.provider() else {
            return String::new();
        };
        let Some(d) = provider
            .params()
            .into_iter()
            .find(|d| d.key == "reasoning_effort")
        else {
            return String::new();
        };
        let raw = self
            .conn
            .get(&d)
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if raw == "auto" {
            String::new()
        } else {
            raw
        }
    }

    /// Answer the reasoning modal: close it and finish the pick with the
    /// chosen level (`""` = the default row / Esc).
    fn finish_ask(&mut self, effort: String) {
        if let Some(ask) = self.reasoning_ask.take() {
            self.finish_pick(ask.model, Some(ask.entry), Some(effort));
        }
    }

    fn ask_key(&mut self, k: &KeyEvent) {
        match k.code {
            // Esc accepts the default, like pressing Enter on row 0.
            KeyCode::Esc => self.finish_ask(String::new()),
            KeyCode::Enter => {
                let level = self
                    .reasoning_ask
                    .as_ref()
                    .map(|ask| ask.level_at(ask.sel))
                    .unwrap_or_default();
                self.finish_ask(level);
            }
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => {
                if let Some(ask) = &mut self.reasoning_ask {
                    let mut sel = ask.sel.min(ask.option_count().saturating_sub(1));
                    nav_selection(k, &mut sel, ask.option_count(), 10, false);
                    ask.sel = sel;
                }
            }
            _ => {}
        }
    }

    fn ask_mouse(&mut self, m: &MouseEvent) {
        // Resolve the action under the shared borrow first; finishing the
        // pick takes the ask (and finishes the screen).
        let chosen: Option<String> = match self.reasoning_ask.as_mut() {
            None => None,
            Some(ask) => match m.kind {
                MouseEventKind::ScrollUp => {
                    ask.sel = ask.sel.saturating_sub(3);
                    None
                }
                MouseEventKind::ScrollDown => {
                    ask.sel = (ask.sel + 3).min(ask.option_count().saturating_sub(1));
                    None
                }
                MouseEventKind::Down(MouseButton::Left)
                    if ask.rows.contains(Position::new(m.column, m.row)) =>
                {
                    let idx = ask.rows_start + (m.row - ask.rows.y) as usize;
                    (idx < ask.option_count()).then(|| ask.level_at(idx))
                }
                _ => None,
            },
        };
        if let Some(level) = chosen {
            self.finish_ask(level);
        }
    }

    pub fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Arc<Vec<ModelEntry>>, String>,
    ) {
        let _ = self.picker.on_result(req, key, res);
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        if self.reasoning_ask.is_some() {
            self.draw_reasoning_ask(f, area);
        } else {
            self.picker.draw(f, area, &self.conn, self.hover);
        }
    }

    /// The reasoning-level modal over a cleared screen: the picked model on
    /// its own line, the default row plus the declared levels, and the key
    /// hints. (The picker is not drawn underneath, so its filter cursor
    /// cannot blink through the modal.)
    fn draw_reasoning_ask(&mut self, f: &mut Frame, area: Rect) {
        const VISIBLE_MAX: usize = 10;
        let hover = self.hover;
        let Some(ask) = &mut self.reasoning_ask else {
            return;
        };
        let total = ask.option_count();
        let visible = total.clamp(1, VISIBLE_MAX);
        let sel = ask.sel.min(total.saturating_sub(1));
        ask.sel = sel;
        if sel < ask.scroll {
            ask.scroll = sel;
        } else if sel >= ask.scroll + visible {
            ask.scroll = sel + 1 - visible;
        }
        ask.scroll = ask.scroll.min(total.saturating_sub(visible));

        // Inner rows: model line + level rows + hint line, plus the border.
        let rect_h = ((visible + 2) as u16 + 2).min(area.height).max(3);
        let rect = centered(area, area.width.min(62), rect_h);
        modal_backdrop(f, area);
        let inner = screen_panel(f, rect, "Reasoning effort", true);
        if inner.height < 3 || inner.width < 4 {
            ask.rows = Rect::default();
            ask.rows_start = ask.scroll;
            return;
        }
        let inner_w = inner.width as usize;
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(&format!("  {}", ask.model), inner_w),
                Style::default().fg(theme::muted()),
            )),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        let rows_y = inner.y + 1;
        let rows_h = visible.min((inner.height.saturating_sub(2)) as usize) as u16;
        ask.rows = Rect::new(inner.x, rows_y, inner.width, rows_h);
        ask.rows_start = ask.scroll;
        let hover_row = hover
            .filter(|p| ask.rows.contains(*p))
            .map(|p| (p.y.saturating_sub(ask.rows.y)) as usize);
        for (off, idx) in (ask.scroll..ask.scroll + visible).enumerate() {
            let y = rows_y + off as u16;
            if y >= rows_y + rows_h {
                break;
            }
            let text = format!("  {}", ask.label_at(idx));
            let style = if idx == sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let mut button = Button::row(Line::from(Span::styled(fit_cols(&text, inner_w), style)))
                .selected(idx == sel)
                .hovered(hover_row == Some(off));
            button.render(f, Rect::new(inner.x, y, inner.width, 1));
        }
        let hint_y = inner.y + inner.height - 1;
        if hint_y >= rows_y + rows_h {
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(
                        " \u{2191}\u{2193} select \u{b7} Enter pick \u{b7} Esc default",
                        inner_w,
                    ),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn exit(&self) -> ModelsExit {
        self.exit
            .clone()
            .unwrap_or_else(|| ModelsExit::cancelled(self.active_name.clone()))
    }
}

/// Update `c` in memory for a picked model, returning the status message.
/// Clears a reasoning-effort level the new model does not take and stores
/// `off` when an unset effort would leave a model that declares `off` thinking.
#[allow(dead_code)] // the automatic path; exercised by tests, superseded in-app by _with_effort
pub(crate) fn apply_model_choice(
    c: &mut Connection,
    id: &str,
    entry: Option<&ModelEntry>,
) -> String {
    apply_model_choice_with_effort(c, id, entry, None)
}

/// `apply_model_choice` with an explicit reasoning choice from the
/// `/models` modal: `Some("")` is its default row (unset, subject to the
/// same declared-`off` rule), `Some(level)` a declared level to store,
/// `None` keeps the automatic clearing/off behaviour above.
pub(crate) fn apply_model_choice_with_effort(
    c: &mut Connection,
    id: &str,
    entry: Option<&ModelEntry>,
    effort_choice: Option<&str>,
) -> String {
    let Some(provider) = c.provider() else {
        return format!("model set to {id}");
    };
    let Some(src) = provider.model_source() else {
        return format!("model set to {id}");
    };
    let defs = provider.params();
    if let Some(d) = defs.iter().find(|d| d.key == src.param) {
        let v = Value::String(id.to_string());
        if v == d.default_value() {
            c.params.remove(d.key);
        } else {
            c.set(d.key, v);
        }
    }
    c.preset_stamp.clear();
    c.preset_id.clear();
    let mut note = String::new();
    let offered = conn::efforts_for_model(id, entry);
    if let Some(ed) = defs.iter().find(|d| d.key == "reasoning_effort") {
        if let Some(choice) = effort_choice {
            // The modal only offers `""` (default) and declared levels;
            // anything else is treated as the default rather than stored.
            let mut effective = choice.trim().to_lowercase();
            if effective == "auto" || (!effective.is_empty() && !offered.contains(&effective)) {
                effective = String::new();
            }
            // Unset on a model that declares `off` means off, not the
            // model's own (thinking) default — the rule `/api` applies too.
            if effective.is_empty() && offered.iter().any(|e| e == "off") {
                effective = "off".to_string();
            }
            if effective == ed.default_value().as_str().unwrap_or("") {
                c.params.remove(ed.key);
            } else {
                c.set(ed.key, Value::String(effective.clone()));
            }
            note = if effective.is_empty() {
                "; reasoning effort default".to_string()
            } else {
                format!("; reasoning effort {effective}")
            };
        } else {
            let raw = conn::value_of(&c.params, ed)
                .as_str()
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let mut effort = if raw == "auto" { String::new() } else { raw };
            let knows_model = entry.is_some_and(|e| !e.efforts.is_empty() || e.reasoning.is_some());
            let no_reasoning = entry.and_then(|e| e.reasoning) == Some(false);
            let has_level_list = entry.is_some_and(|e| !e.efforts.is_empty());
            if !effort.is_empty()
                && entry.is_some()
                && knows_model
                && (no_reasoning || (has_level_list && !offered.contains(&effort)))
            {
                let default = ed.default_value();
                if default.as_str() == Some("") {
                    c.params.remove(ed.key);
                } else {
                    c.set(ed.key, default);
                }
                note = format!("; reasoning effort '{effort}' cleared ({id} does not take it)");
                effort.clear();
            }
            if effort.is_empty() && offered.iter().any(|e| e == "off") {
                let default = ed.default_value();
                if default.as_str() != Some("off") {
                    c.set(ed.key, Value::String("off".to_string()));
                }
                note = "; reasoning effort off".to_string();
            }
        }
    }
    format!("model set to {id}{note}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StorageRoot;
    use crate::conn::Store;
    use crossterm::event::KeyEvent;
    use ratatui::layout::Position;

    fn kev(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn entry(id: &str, name: &str) -> ModelEntry {
        ModelEntry {
            id: id.to_string(),
            name: name.to_string(),
            ..ModelEntry::default()
        }
    }

    fn chat_conn(model: &str) -> Connection {
        let mut c = Connection::new("chat", "mock").unwrap();
        c.url = "http://127.0.0.1:9".into();
        c.set("model", Value::String(model.into()));
        c
    }

    fn picker_with(conn: &Connection, list: Vec<ModelEntry>) -> ModelPicker {
        let (tx, _rx) = channel(16);
        let mut p = ModelPicker::new(Arc::new(Services::new().unwrap()), 0, tx);
        p.models = Some((conn.model_list_key(), Arc::new(list)));
        p.begin(conn, Vec::new());
        p
    }

    #[test]
    fn picker_filters_selects_and_cancels() {
        let conn = chat_conn("beta");
        let list = vec![
            entry("alpha", "Alpha Model"),
            entry("beta", "Beta Model"),
            entry("gamma", "Gamma Model"),
        ];
        let mut p = picker_with(&conn, list);
        assert_eq!(p.match_ids(), ["alpha", "beta", "gamma"]);
        assert_eq!(p.sel, 1, "the model in use starts highlighted");

        assert!(matches!(
            p.key(&kev(KeyCode::Down), &conn),
            ModelOutcome::None
        ));
        assert_eq!(p.sel, 2);
        assert!(matches!(
            p.key(&kev(KeyCode::Up), &conn),
            ModelOutcome::None
        ));
        assert_eq!(p.sel, 1);

        for ch in "ga".chars() {
            p.key(&kev(KeyCode::Char(ch)), &conn);
        }
        assert_eq!(p.match_ids(), ["gamma"]);
        match p.key(&kev(KeyCode::Enter), &conn) {
            ModelOutcome::Pick(id) => assert_eq!(id, "gamma"),
            _ => panic!("expected Gamma to be picked"),
        }

        assert!(matches!(
            p.key(&kev(KeyCode::Esc), &conn),
            ModelOutcome::Cancel
        ));
        for ch in "zz".chars() {
            p.key(&kev(KeyCode::Char(ch)), &conn);
        }
        assert!(p.match_ids().is_empty());
        // Nothing matches: Enter uses what was typed.
        match p.key(&kev(KeyCode::Enter), &conn) {
            ModelOutcome::Pick(id) => assert_eq!(id, "gazz"),
            _ => panic!("expected the typed model to be picked"),
        }
        // Ctrl+U clears the filter; Backspace and paste edit it.
        p.key(
            &KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &conn,
        );
        assert_eq!(p.match_ids().len(), 3);
        p.paste("beta");
        assert_eq!(p.match_ids(), ["beta"]);
        p.key(&KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT), &conn);
        assert_eq!(
            p.filter.iter().collect::<String>(),
            "beta",
            "Alt+letter must not type into the filter"
        );
        p.key(&kev(KeyCode::Backspace), &conn);
        assert_eq!(p.filter.iter().collect::<String>(), "bet");
    }

    #[test]
    fn picker_replies_are_scoped_to_request_and_connection() {
        let conn = chat_conn("beta");
        let other = Connection::new("chat", "other").unwrap();
        let (tx, _rx) = channel(16);
        let mut p = ModelPicker::new(Arc::new(Services::new().unwrap()), 0, tx);
        // No cached list: begin() starts a fetch; on_result only accepts the
        // current request and connection.
        p.begin(&conn, Vec::new());
        assert!(p.loading);
        let req = p.req;
        let key = conn.model_list_key();
        assert!(matches!(
            p.on_result(
                req.wrapping_sub(1),
                key.clone(),
                Ok(Arc::new(vec![entry("x", "")])),
            ),
            ModelUpdate::Stale
        ));
        assert!(matches!(
            p.on_result(
                req,
                other.model_list_key(),
                Ok(Arc::new(vec![entry("x", "")])),
            ),
            ModelUpdate::Stale
        ));
        assert!(matches!(
            p.on_result(
                req,
                key,
                Ok(Arc::new(vec![entry("a", ""), entry("beta", "")])),
            ),
            ModelUpdate::Loaded
        ));
        assert!(!p.loading);
        assert_eq!(p.sel, 1, "highlight lands on the model in use");
        assert_eq!(p.match_ids(), ["a", "beta"]);
    }

    #[test]
    fn apply_model_choice_updates_the_model_and_reasoning_effort() {
        let mut c = chat_conn("old-model");
        c.set("reasoning_effort", Value::String("high".into()));
        let low = ModelEntry {
            id: "new-model".into(),
            efforts: vec!["low".into()],
            ..ModelEntry::default()
        };
        let msg = apply_model_choice(&mut c, "new-model", Some(&low));
        assert_eq!(
            c.params.get("model"),
            Some(&Value::String("new-model".into()))
        );
        assert!(
            c.params.get("reasoning_effort").is_none(),
            "incompatible effort cleared"
        );
        assert!(msg.contains("model set to new-model"));
        assert!(msg.contains("cleared"));

        let mut c2 = chat_conn("old-model");
        let off = ModelEntry {
            id: "off-model".into(),
            efforts: vec!["off".into(), "low".into()],
            ..ModelEntry::default()
        };
        apply_model_choice(&mut c2, "off-model", Some(&off));
        assert_eq!(
            c2.params.get("reasoning_effort"),
            Some(&Value::String("off".into()))
        );

        let mut c3 = chat_conn("old-model");
        c3.set("reasoning_effort", Value::String("high".into()));
        let msg = apply_model_choice(&mut c3, "mystery", None);
        assert_eq!(
            c3.params.get("reasoning_effort"),
            Some(&Value::String("high".into()))
        );
        assert_eq!(msg, "model set to mystery");
        // API says reasoning is supported but publishes no allowed-level
        // list: keep the user's typed level instead of clearing it.
        let mut c4 = chat_conn("old-model");
        c4.set("reasoning_effort", Value::String("custom".into()));
        let knows_no_levels = ModelEntry {
            id: "no-list".into(),
            reasoning: Some(true),
            ..ModelEntry::default()
        };
        apply_model_choice(&mut c4, "no-list", Some(&knows_no_levels));
        assert_eq!(
            c4.params.get("reasoning_effort"),
            Some(&Value::String("custom".into()))
        );
    }

    fn temp_services(tag: &str) -> (Arc<Services>, std::path::PathBuf, StorageRoot) {
        let dir =
            std::env::temp_dir().join(format!("tarpi-modelpick-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = StorageRoot::for_root(dir.clone());
        let services = Arc::new(Services::new().unwrap());
        services.set_root(root.clone());
        (services, dir, root)
    }

    #[test]
    fn models_screen_reports_no_connection_and_no_model_list() {
        let (services, dir, root) = temp_services("errors");
        let err = ModelsScreen::new(services.clone(), 0)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("no active API connection"), "{err}");

        let mut store = Store::default();
        let c = Connection::new("openai", "plain").unwrap();
        store.active = c.name.clone();
        store.connections.push(c);
        store.save_in(&root).unwrap();
        let err = ModelsScreen::new(services, 0).err().unwrap().to_string();
        assert!(err.contains("has no model list"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn models_screen_picks_a_model_and_returns_exit() {
        let (services, dir, root) = temp_services("pick");
        let mut store = Store::default();
        let c = chat_conn("mock-model");
        store.active = c.name.clone();
        store.connections.push(c);
        store.save_in(&root).unwrap();
        let mut screen = ModelsScreen::new(services, 0).unwrap();
        screen.picker.models = Some((
            screen.conn.model_list_key(),
            Arc::new(vec![entry("mock-model", ""), entry("picked-model", "")]),
        ));
        screen.picker.begin(&screen.conn, Vec::new());
        // begin() kept the cached list (no network fetch); filter to the target.
        for ch in "picked".chars() {
            screen.on_event(Event::Key(kev(KeyCode::Char(ch))));
        }
        screen.on_event(Event::Key(kev(KeyCode::Enter)));
        assert!(screen.is_done());
        let exit = screen.exit();
        assert_eq!(exit.connection, "mock");
        assert_eq!(exit.model.as_deref(), Some("picked-model"));
        assert_eq!(exit.reasoning_effort, None, "no modal for a plain model");
        assert!(exit.note.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn think_entry() -> ModelEntry {
        ModelEntry {
            id: "thinker".into(),
            name: "Thinker".into(),
            efforts: vec!["low".into(), "medium".into(), "high".into()],
            reasoning: Some(true),
            ..ModelEntry::default()
        }
    }

    fn screen_with_models(
        tag: &str,
        conn: Connection,
        list: Vec<ModelEntry>,
    ) -> (ModelsScreen, std::path::PathBuf) {
        let (services, dir, root) = temp_services(tag);
        let store = Store {
            active: conn.name.clone(),
            connections: vec![conn],
            schema: conn::API_SCHEMA,
        };
        store.save_in(&root).unwrap();
        let mut screen = ModelsScreen::new(services, 0).unwrap();
        screen.picker.models = Some((screen.conn.model_list_key(), Arc::new(list)));
        screen.picker.begin(&screen.conn, Vec::new());
        (screen, dir)
    }

    fn pick_via_filter(screen: &mut ModelsScreen, needle: &str) {
        for ch in needle.chars() {
            screen.on_event(Event::Key(kev(KeyCode::Char(ch))));
        }
        screen.on_event(Event::Key(kev(KeyCode::Enter)));
    }

    #[test]
    fn models_reasoning_modal_asks_and_returns_the_chosen_level() {
        let (mut screen, dir) = screen_with_models(
            "ask",
            chat_conn("mock-model"),
            vec![entry("mock-model", ""), think_entry()],
        );
        pick_via_filter(&mut screen, "think");
        assert!(!screen.is_done(), "the modal holds the pick open");
        let ask = screen.reasoning_ask.as_ref().expect("reasoning modal open");
        assert_eq!(ask.model, "thinker");
        assert_eq!(ask.sel, 0, "no stored effort: the default row is selected");
        // Typing in the modal does not reach the model filter.
        screen.on_event(Event::Key(kev(KeyCode::Char('x'))));
        assert!(screen.reasoning_ask.is_some() && !screen.is_done());
        // Default -> low -> medium.
        screen.on_event(Event::Key(kev(KeyCode::Down)));
        screen.on_event(Event::Key(kev(KeyCode::Down)));
        screen.on_event(Event::Key(kev(KeyCode::Enter)));
        assert!(screen.is_done());
        let exit = screen.exit();
        assert_eq!(exit.model.as_deref(), Some("thinker"));
        assert_eq!(exit.reasoning_effort.as_deref(), Some("medium"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn models_reasoning_modal_esc_accepts_the_default() {
        let (mut screen, dir) = screen_with_models(
            "askesc",
            chat_conn("mock-model"),
            vec![entry("mock-model", ""), think_entry()],
        );
        pick_via_filter(&mut screen, "think");
        assert!(screen.reasoning_ask.is_some());
        screen.on_event(Event::Key(kev(KeyCode::Down)));
        screen.on_event(Event::Key(kev(KeyCode::Esc)));
        assert!(screen.is_done(), "Esc finishes the pick with the default");
        let exit = screen.exit();
        assert_eq!(exit.model.as_deref(), Some("thinker"));
        assert_eq!(exit.reasoning_effort.as_deref(), Some(""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn models_reasoning_modal_opens_on_repicking_the_current_model() {
        let mut c = chat_conn("thinker");
        c.set("reasoning_effort", Value::String("high".into()));
        let (mut screen, dir) =
            screen_with_models("askrepick", c, vec![think_entry(), entry("other", "")]);
        // The model in use starts highlighted; picking it again still asks,
        // preselected to the stored level.
        screen.on_event(Event::Key(kev(KeyCode::Enter)));
        let ask = screen.reasoning_ask.as_ref().expect("modal on repick");
        assert_eq!(ask.sel, 3, "default, low, medium, high: stored high wins");
        screen.on_event(Event::Key(kev(KeyCode::Enter)));
        assert!(screen.is_done());
        assert_eq!(screen.exit().reasoning_effort.as_deref(), Some("high"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn models_reasoning_without_declared_levels_gets_no_modal() {
        let no_levels = ModelEntry {
            id: "no-list".into(),
            reasoning: Some(true),
            ..ModelEntry::default()
        };
        let (mut screen, dir) = screen_with_models(
            "asknone",
            chat_conn("mock-model"),
            vec![entry("mock-model", ""), no_levels],
        );
        pick_via_filter(&mut screen, "no-list");
        assert!(
            screen.is_done(),
            "no declared levels: no modal, pick finishes"
        );
        assert!(screen.reasoning_ask.is_none());
        assert_eq!(screen.exit().reasoning_effort, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn models_reasoning_modal_draws_levels_and_click_picks() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::{backend::TestBackend, Terminal};
        let (mut screen, dir) = screen_with_models(
            "askdraw",
            chat_conn("mock-model"),
            vec![entry("mock-model", ""), think_entry()],
        );
        pick_via_filter(&mut screen, "think");
        assert!(screen.reasoning_ask.is_some());
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| screen.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("Reasoning effort"), "{text}");
        assert!(text.contains("thinker"), "{text}");
        assert!(text.contains("default (model's own)"), "{text}");
        for lvl in ["low", "medium", "high"] {
            assert!(text.contains(lvl), "{text}");
        }
        assert!(text.contains("Esc default"), "{text}");
        assert!(
            !text.contains("Pick a model"),
            "picker behind modal: {text}"
        );
        // Clicking the third row (medium) chooses it at once.
        let rows = screen.reasoning_ask.as_ref().unwrap().rows;
        screen.on_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rows.x + 2,
            row: rows.y + 2,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(screen.is_done());
        assert_eq!(screen.exit().reasoning_effort.as_deref(), Some("medium"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_model_choice_with_an_explicit_effort() {
        let levels = ModelEntry {
            id: "new-model".into(),
            efforts: vec!["low".into(), "high".into()],
            reasoning: Some(true),
            ..ModelEntry::default()
        };
        let mut c = chat_conn("old-model");
        c.set("reasoning_effort", Value::String("high".into()));
        let msg = apply_model_choice_with_effort(&mut c, "new-model", Some(&levels), Some("low"));
        assert_eq!(
            c.params.get("reasoning_effort"),
            Some(&Value::String("low".into()))
        );
        assert!(msg.contains("model set to new-model"), "{msg}");
        assert!(msg.contains("reasoning effort low"), "{msg}");

        // The default row unsets; a model declaring `off` stores `off`.
        let off = ModelEntry {
            efforts: vec!["off".into(), "low".into()],
            ..levels.clone()
        };
        let mut c2 = chat_conn("old-model");
        c2.set("reasoning_effort", Value::String("high".into()));
        let msg = apply_model_choice_with_effort(&mut c2, "new-model", Some(&off), Some(""));
        assert_eq!(
            c2.params.get("reasoning_effort"),
            Some(&Value::String("off".into()))
        );
        assert!(msg.contains("reasoning effort off"), "{msg}");

        let mut c3 = chat_conn("old-model");
        c3.set("reasoning_effort", Value::String("high".into()));
        let msg = apply_model_choice_with_effort(&mut c3, "new-model", Some(&levels), Some(""));
        assert!(
            c3.params.get("reasoning_effort").is_none(),
            "default unsets"
        );
        assert!(msg.contains("reasoning effort default"), "{msg}");

        // A level the model does not declare is never stored from a choice.
        let mut c4 = chat_conn("old-model");
        apply_model_choice_with_effort(&mut c4, "new-model", Some(&levels), Some("turbo"));
        assert!(c4.params.get("reasoning_effort").is_none());
    }

    #[test]
    fn full_screen_picker_draws_a_list_row() {
        use ratatui::{backend::TestBackend, Terminal};
        let conn = chat_conn("alpha");
        let mut p = picker_with(&conn, vec![entry("alpha", "Alpha"), entry("beta", "Beta")]);
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let hover = Some(Position::new(4, 4));
        term.draw(|f| {
            let area = f.area();
            p.draw(f, area, &conn, hover);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("Pick a model"), "{text}");
        assert!(text.contains("alpha") && text.contains("beta"), "{text}");
        assert!(text.contains("Filter:"), "{text}");
        assert!(text.contains("in use"), "{text}");
    }
    #[test]
    fn tap_filter_checks_the_drawn_filter_line() {
        use ratatui::{backend::TestBackend, Terminal};
        let conn = chat_conn("alpha");
        let mut p = picker_with(&conn, vec![entry("alpha", "Alpha")]);
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| p.draw(f, f.area(), &conn, None)).unwrap();
        let r = p.filter_rect;
        assert!(r.width > 0);
        let ev = |kind, x, y| MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(p.tap_filter(&ev(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y)));
        assert!(!p.tap_filter(&ev(MouseEventKind::Up(MouseButton::Left), r.x + 1, r.y)));
        assert!(!p.tap_filter(&ev(
            MouseEventKind::Down(MouseButton::Left),
            r.x + 1,
            r.y + 1
        )));
    }
}
