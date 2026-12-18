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
use crate::ui::{Button, Component};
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
    std::result::Result<Vec<ModelEntry>, String>,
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
    pub(crate) models: Option<(ModelListKey, Vec<ModelEntry>)>,
    pub(crate) loading: bool,
    pub(crate) err: Option<String>,
    pub(crate) req: u64,
    pub(crate) expected_key: Option<ModelListKey>,
    current_key: Option<ModelListKey>,
    current: String,
    rect: Rect,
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
            Some((k, list)) if *k == key => Some(list),
            _ => None,
        }
    }

    fn cached(&self) -> Option<&Vec<ModelEntry>> {
        self.current_key
            .as_ref()
            .and_then(|key| match &self.models {
                Some((k, list)) if k == key => Some(list),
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
            let res = if force {
                services.refresh_models(&conn, conn_rev).await
            } else {
                services.models_for(&conn, conn_rev).await
            }
            .map(|arc| (*arc).clone());
            let _ = tx.send((req, key, res)).await;
        });
    }

    pub fn on_result(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Vec<ModelEntry>, String>,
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

    /// The model-list entries matching the current filter.
    pub fn match_ids(&self) -> Vec<String> {
        let text: String = self.filter.iter().collect();
        match self.cached() {
            Some(list) => filter_models(list, &text)
                .into_iter()
                .map(|m| m.id.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    fn model_pos(&self, conn: &Connection) -> usize {
        let text: String = self.filter.iter().collect();
        let list = self.cached_for(conn);
        let cur = current_model_of(conn);
        match list {
            Some(list) => filter_models(list, &text)
                .iter()
                .position(|m| m.id == cur)
                .unwrap_or(0),
            None => 0,
        }
    }

    fn model_pos_by_current(&self) -> usize {
        let text: String = self.filter.iter().collect();
        match self.cached() {
            Some(list) => filter_models(list, &text)
                .iter()
                .position(|m| m.id == self.current)
                .unwrap_or(0),
            None => 0,
        }
    }

    pub fn key(&mut self, k: &KeyEvent, conn: &Connection) -> ModelOutcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let ids = self.match_ids();
        match k.code {
            KeyCode::Esc => return ModelOutcome::Cancel,
            KeyCode::Enter => {
                let typed: String = self.filter.iter().collect();
                let typed = typed.trim();
                // The highlighted match, or (when nothing matches) what was
                // typed, so a model missing from the list still works.
                let chosen = match ids.get(self.sel) {
                    Some(id) => Some(id.clone()),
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
                let mut sel = self.sel.min(ids.len().saturating_sub(1));
                nav_selection(k, &mut sel, ids.len(), 10, false);
                self.sel = sel;
            }
            KeyCode::Char('u') if ctrl => {
                self.filter.clear();
                self.sel = 0;
            }
            KeyCode::Char('r') if ctrl => self.reload(conn),
            KeyCode::Char(c) if !ctrl => {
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

    pub fn mouse(&mut self, m: &MouseEvent) -> ModelOutcome {
        let ids = self.match_ids();
        let last = ids.len().saturating_sub(1);
        let mut sel = self.sel.min(last);
        match m.kind {
            MouseEventKind::ScrollUp => sel = sel.saturating_sub(3),
            MouseEventKind::ScrollDown => sel = (sel + 3).min(last),
            MouseEventKind::Down(MouseButton::Left)
                if self.rect.contains(Position::new(m.column, m.row)) =>
            {
                let idx = self.top + (m.row - self.rect.y) as usize;
                if let Some(id) = ids.get(idx) {
                    return ModelOutcome::Pick(id.clone());
                }
            }
            _ => {}
        }
        self.sel = sel;
        ModelOutcome::None
    }

    /// Draw the full-screen picker over `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, conn: &Connection, hover: Option<Position>) {
        if area.width < 30 || area.height < 8 {
            f.render_widget(Paragraph::new("too small"), area);
            return;
        }
        let chunks = Layout::vertical([
            Constraint::Length(1), // header
            Constraint::Length(1), // filter
            Constraint::Length(1), // status
            Constraint::Min(1),    // model list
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
            chunks[3].y,
            area.width.saturating_sub(2),
            chunks[3].height,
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
                let left = clip(&format!("  {}{}", star, m.id), left_w);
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
                format!(" {}", clip(&msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            chunks[2],
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(
                    " \u{2191}\u{2193} select  Enter pick  Esc cancel  Ctrl+U clear  Ctrl+R reload  * = in use",
                    area.width as usize,
                ),
                Style::default().fg(theme::muted()),
            )),
            chunks[4],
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

/// Models whose id or name has every word of `filter` (any case).
pub(crate) fn filter_models<'a>(list: &'a [ModelEntry], filter: &str) -> Vec<&'a ModelEntry> {
    let words: Vec<String> = filter
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    list.iter()
        .filter(|m| {
            let hay = format!("{} {}", m.id, m.name).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

fn clip(s: &str, w: usize) -> String {
    if s.chars().count() <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(w - 1).collect();
    out.push('\u{2026}');
    out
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
    pub note: Option<(String, bool)>,
}

impl ModelsExit {
    pub fn cancelled(connection: String) -> ModelsExit {
        ModelsExit {
            connection,
            model: None,
            entry: None,
            note: None,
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
        })
    }

    pub fn forwarders(
        &mut self,
        tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        token: tokio_util::sync::CancellationToken,
    ) -> Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        use crate::services::UiMsg;
        let mut out = Vec::new();
        if let Some(mut rx) = self.rx.take() {
            let tx = tx.clone();
            let tok = token.clone();
            out.push(Box::pin(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = tok.cancelled() => break,
                        r = rx.recv() => match r {
                            Some((req, key, res)) => {
                                if tx.send(UiMsg::ApiModels(req, key, res)).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            })
                as std::pin::Pin<
                    Box<dyn std::future::Future<Output = ()> + Send>,
                >);
        }
        out
    }

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                let out = self.picker.key(&k, &self.conn);
                self.apply_outcome(out);
            }
            Event::Mouse(m) => {
                self.hover = Some(Position::new(m.column, m.row));
                if matches!(m.kind, MouseEventKind::Moved) {
                    return;
                }
                let out = self.picker.mouse(&m);
                self.apply_outcome(out);
            }
            Event::Paste(s) => self.picker.paste(&s),
            _ => {}
        }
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
        self.done = true;
        self.exit = Some(ModelsExit {
            connection: self.active_name.clone(),
            model: Some(id),
            entry,
            note: None,
        });
    }

    pub fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Vec<ModelEntry>, String>,
    ) {
        let _ = self.picker.on_result(req, key, res);
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        self.picker.draw(f, area, &self.conn, self.hover);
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
pub(crate) fn apply_model_choice(
    c: &mut Connection,
    id: &str,
    entry: Option<&ModelEntry>,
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
    let mut cleared = String::new();
    let offered = conn::efforts_for_model(id, entry);
    if let Some(ed) = defs.iter().find(|d| d.key == "reasoning_effort") {
        let raw = conn::value_of(&c.params, ed)
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let effort = if raw == "auto" { String::new() } else { raw };
        let knows_model = entry.is_some_and(|e| !e.efforts.is_empty() || e.reasoning.is_some());
        let no_reasoning = entry.and_then(|e| e.reasoning) == Some(false);
        if !effort.is_empty()
            && entry.is_some()
            && knows_model
            && (no_reasoning || !offered.contains(&effort))
        {
            let default = ed.default_value();
            if default.as_str() == Some("") {
                c.params.remove(ed.key);
            } else {
                c.set(ed.key, default);
            }
            cleared = format!("; reasoning effort '{effort}' cleared ({id} does not take it)");
        }
        if effort.is_empty() && offered.iter().any(|e| e == "off") {
            let default = ed.default_value();
            if default.as_str() != Some("off") {
                c.set(ed.key, Value::String("off".to_string()));
            }
        }
    }
    format!("model set to {id}{cleared}")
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
        p.models = Some((conn.model_list_key(), list));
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
            p.on_result(req.wrapping_sub(1), key.clone(), Ok(vec![entry("x", "")])),
            ModelUpdate::Stale
        ));
        assert!(matches!(
            p.on_result(req, other.model_list_key(), Ok(vec![entry("x", "")])),
            ModelUpdate::Stale
        ));
        assert!(matches!(
            p.on_result(req, key, Ok(vec![entry("a", ""), entry("beta", "")])),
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
            vec![entry("mock-model", ""), entry("picked-model", "")],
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
        assert!(exit.note.is_none());
        let _ = std::fs::remove_dir_all(&dir);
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
}
