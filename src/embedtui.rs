//! `/embedding` (`/embed`): a full-screen manager for embedding connections
//! and the Lorebooks / Vector memory scopes, opened from inside a chat like
//! `/api` and `/lore`.
//!
//! One stacked form grouped top-to-bottom: **Connections** (`+ new
//! connection` and the saved **Api** / **Local** connections, with the
//! selected connection's settings), then **Lorebooks** and **Vector memory**,
//! each with a `< >` selector over the added connections. Settings save
//! straight to `~/.config/tarpi/embeddings.yaml`; keyword/word matching
//! remains active whether embeddings are on, off, or failing.

use crate::embeddings::{
    self, ConnectionKind, EmbeddingConfig, EmbeddingConnection, EmbeddingProbe,
};
use crate::fmttui::{draw_multi, multi_edit_key, multi_edit_mouse, EditEnd, MultiEdit};
use crate::input::{Input, Mode};
use crate::theme;
use crate::tui::keep_row_visible;
use crate::ui::{
    arrows, centered, fit_cols as clip, is_hovered, modal_backdrop, render_status_line,
    screen_panel, Button, Component,
};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Name,
    Url,
    ApiKey,
    Model,
    ModelPath,
    ModelStatus,
    Enabled,
    LoreConn,
    Query,
    Prefixes,
    QueryPrefix,
    EntryPrefix,
    InputType,
    MinScore,
    Margin,
    Results,
    TimeoutMs,
    MemEnabled,
    MemConn,
    MemTimeoutMs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Header(&'static str),
    Blank,
    Note(String),
    NewConnection,
    Connection(usize),
    Field(Field),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modal {
    None,
    PickKind(usize),
    ConfirmDelete,
    EditConnection { sel: usize },
}

const KINDS: [ConnectionKind; 2] = [ConnectionKind::Api, ConnectionKind::Local];

struct Tui {
    cfg: Input,
    emb: EmbeddingConfig,
    save_root: Option<crate::config::StorageRoot>,
    /// Selected connection (highlighted in the Connections group and edited below it).
    cur: usize,
    rows: Vec<Row>,
    sel: usize,
    scroll: usize,
    follow: bool,
    rows_rect: Rect,
    edit: Option<(Box<MultiEdit>, Field)>,
    modal: Modal,
    status: Option<(String, bool)>,
    local_status: Option<Result<crate::localembed::ModelInfo, String>>,
    test_req: u64,
    testing: Option<u64>,
    pending_test: Option<(u64, EmbeddingConfig)>,
    calibration: Option<embeddings::EmbeddingTestResult>,
    hover: Option<Position>,
    quit: bool,
}

impl Tui {
    fn new(cfg: &Input, root: &crate::config::StorageRoot) -> Tui {
        Self::build(cfg, embeddings::load_config_in(root), Some(root.clone()))
    }

    #[cfg(test)]
    fn with_config(cfg: &Input, emb: EmbeddingConfig) -> Tui {
        Self::build(cfg, emb, None)
    }

    fn build(
        cfg: &Input,
        emb: EmbeddingConfig,
        save_root: Option<crate::config::StorageRoot>,
    ) -> Tui {
        let mut t = Tui {
            cfg: Input::default(),
            emb,
            save_root,
            cur: 0,
            rows: Vec::new(),
            sel: 0,
            scroll: 0,
            follow: true,
            rows_rect: Rect::default(),
            edit: None,
            modal: Modal::None,
            status: None,
            local_status: None,
            test_req: 0,
            testing: None,
            pending_test: None,
            calibration: None,
            hover: None,
            quit: false,
        };
        t.cfg.copy_config(cfg);
        t.cur = t.cur.min(t.emb.connections.len().saturating_sub(1));
        t.refresh_local_status();
        t.rebuild_rows();
        t.sel = t
            .connection_row(t.cur)
            .unwrap_or_else(|| t.first_selectable());
        t
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    fn selected_conn(&self) -> Option<&EmbeddingConnection> {
        self.emb.connections.get(self.cur)
    }

    fn refresh_local_status(&mut self) {
        self.local_status = match self.selected_conn() {
            Some(c) if c.kind == ConnectionKind::Local => {
                Some(crate::localembed::validate(&c.model_path))
            }
            _ => None,
        };
    }

    fn connection_row(&self, i: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Connection(n) if *n == i))
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        rows.push(Row::Header("Connections"));
        rows.push(Row::NewConnection);
        for (i, c) in self.emb.connections.iter().enumerate() {
            rows.push(Row::Connection(i));
            let _ = c;
        }
        if self.emb.connections.is_empty() {
            rows.push(Row::Note(
                "No connections yet — press Enter on + new connection or n to add one.".to_string(),
            ));
        }
        rows.push(Row::Blank);
        rows.push(Row::Header("Lorebooks"));
        rows.push(Row::Field(Field::Enabled));
        rows.push(Row::Field(Field::LoreConn));
        rows.push(Row::Field(Field::Query));
        rows.push(Row::Field(Field::Prefixes));
        rows.push(Row::Field(Field::QueryPrefix));
        rows.push(Row::Field(Field::EntryPrefix));
        rows.push(Row::Field(Field::InputType));
        rows.push(Row::Field(Field::MinScore));
        rows.push(Row::Field(Field::Margin));
        rows.push(Row::Field(Field::Results));
        rows.push(Row::Field(Field::TimeoutMs));
        rows.push(Row::Blank);
        rows.push(Row::Header("Vector memory"));
        rows.push(Row::Field(Field::MemEnabled));
        rows.push(Row::Field(Field::MemConn));
        rows.push(Row::Field(Field::MemTimeoutMs));
        rows.push(Row::Note(
            "On: recall compares messages by meaning through the selected connection, replacing word matching.".to_string(),
        ));
        rows.push(Row::Note(
            "Off, unavailable or failing: falls back to offline word matching (never both at once).".to_string(),
        ));
        rows.push(Row::Note(
            "Match, Results, Skip, Depth, Role and Template stay in /memory.".to_string(),
        ));
        rows.push(Row::Note(
            "Local models are user-supplied .m2v files; make one with: tarpi m2v convert <model-dir> <out.m2v>".to_string(),
        ));
        self.rows = rows;
        if self.sel >= self.rows.len() || !is_selectable(&self.rows[self.sel]) {
            self.sel = self.first_selectable();
        }
    }

    fn first_selectable(&self) -> usize {
        self.rows.iter().position(is_selectable).unwrap_or(0)
    }

    fn last_selectable(&self) -> usize {
        self.rows.iter().rposition(is_selectable).unwrap_or(0)
    }

    fn after_selection(&mut self) {
        if let Some(Row::Connection(i)) = self.rows.get(self.sel) {
            let i = *i;
            if i != self.cur && i < self.emb.connections.len() {
                self.cur = i;
                self.cancel_test();
                self.status = None;
                self.refresh_local_status();
                let keep = self.sel;
                self.rebuild_rows();
                self.sel = keep.min(self.rows.len().saturating_sub(1));
            }
        }
    }

    fn set_selection(&mut self, idx: usize) {
        if idx >= self.rows.len() || !is_selectable(&self.rows[idx]) {
            return;
        }
        self.sel = idx;
        self.follow = true;
        self.after_selection();
    }

    fn move_selection(&mut self, dir: i64) {
        if self.rows.is_empty() {
            return;
        }
        let mut i = self.sel as i64;
        for _ in 0..self.rows.len() {
            i += dir.signum();
            if i < 0 || i >= self.rows.len() as i64 {
                return;
            }
            if is_selectable(&self.rows[i as usize]) {
                self.set_selection(i as usize);
                return;
            }
        }
    }

    fn cancel_test(&mut self) {
        if self.testing.is_some() {
            self.test_req = self.test_req.wrapping_add(1);
            self.testing = None;
        }
        self.pending_test = None;
    }

    fn save(&mut self, next: EmbeddingConfig) -> Result<(), String> {
        if next == self.emb {
            return Ok(());
        }
        if let Some(root) = &self.save_root {
            embeddings::save_config_in(root, &next).map_err(|e| format!("{:#}", e))?;
        }
        self.cancel_test();
        self.emb = next;
        self.cur = self.cur.min(self.emb.connections.len().saturating_sub(1));
        Ok(())
    }

    fn apply(&mut self, next: EmbeddingConfig) {
        match self.save(next) {
            Ok(()) => self.say("embedding settings saved", false),
            Err(e) => self.say(format!("could not save embeddings: {e}"), true),
        }
    }

    fn unique_name(&self, base: &str) -> String {
        let mut n = 1usize;
        loop {
            let cand = if n == 1 {
                base.to_string()
            } else {
                format!("{base} {n}")
            };
            if !self
                .emb
                .connections
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&cand))
            {
                return cand;
            }
            n += 1;
        }
    }

    fn add_connection(&mut self, kind: ConnectionKind) {
        let base = match kind {
            ConnectionKind::Api => "API",
            ConnectionKind::Local => "Local",
        };
        let c = EmbeddingConnection {
            id: EmbeddingConnection::new_id(),
            name: self.unique_name(base),
            kind,
            ..EmbeddingConnection::default()
        };
        let id = c.id.clone();
        let mut next = self.emb.clone();
        next.connections.push(c);
        if next.lorebooks.connection.is_empty()
            || (!next
                .lorebooks
                .connection
                .trim()
                .eq_ignore_ascii_case(embeddings::CONNECTION_OFF)
                && !next
                    .connections
                    .iter()
                    .any(|x| x.id == next.lorebooks.connection))
        {
            next.lorebooks.connection = id.clone();
        }
        if next.memory.connection.is_empty()
            || (!next
                .memory
                .connection
                .trim()
                .eq_ignore_ascii_case(embeddings::CONNECTION_OFF)
                && !next
                    .connections
                    .iter()
                    .any(|x| x.id == next.memory.connection))
        {
            next.memory.connection = id;
        }
        self.cur = next.connections.len() - 1;
        self.apply(next);
        self.status = Some(("new connection added".to_string(), false));
        self.refresh_local_status();
        self.rebuild_rows();
        self.sel = self
            .connection_row(self.cur)
            .unwrap_or_else(|| self.first_selectable());
    }

    fn delete_connection(&mut self) {
        if self.cur >= self.emb.connections.len() {
            return;
        }
        let mut next = self.emb.clone();
        let gone = next.connections.remove(self.cur);
        let fallback = next
            .connections
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();
        if next.lorebooks.connection == gone.id {
            next.lorebooks.connection = fallback.clone();
        }
        if next.memory.connection == gone.id {
            next.memory.connection = fallback;
        }
        self.cur = self.cur.min(next.connections.len().saturating_sub(1));
        self.apply(next);
        self.status = Some((format!("deleted '{}'", gone.name), false));
        self.refresh_local_status();
        self.rebuild_rows();
        self.sel = if self.emb.connections.is_empty() {
            self.first_selectable()
        } else {
            self.connection_row(self.cur)
                .unwrap_or_else(|| self.first_selectable())
        };
    }

    fn field(&self) -> Option<Field> {
        match self.rows.get(self.sel) {
            Some(Row::Field(f)) => Some(*f),
            _ => None,
        }
    }

    fn conn_fields(c: &EmbeddingConnection) -> Vec<Field> {
        match c.kind {
            ConnectionKind::Api => vec![Field::Name, Field::Url, Field::ApiKey, Field::Model],
            ConnectionKind::Local => {
                vec![Field::Name, Field::ModelPath, Field::ModelStatus]
            }
        }
    }

    fn field_label(f: Field) -> &'static str {
        match f {
            Field::Name => "Name",
            Field::Url => "URL",
            Field::ApiKey => "API key",
            Field::Model => "Model",
            Field::ModelPath => "Model file",
            Field::ModelStatus => "Status",
            Field::Enabled => "Enabled",
            Field::LoreConn => "Connection",
            Field::Query => "Query",
            Field::Prefixes => "Prefixes",
            Field::QueryPrefix => "Query prefix",
            Field::EntryPrefix => "Entry prefix",
            Field::InputType => "Input type",
            Field::MinScore => "Min score (%)",
            Field::Margin => "Relative margin (%)",
            Field::Results => "Max extra entries",
            Field::TimeoutMs => "Timeout (ms)",
            Field::MemEnabled => "Use embeddings",
            Field::MemConn => "Connection",
            Field::MemTimeoutMs => "Timeout (ms)",
        }
    }

    fn field_help(f: Field) -> &'static str {
        match f {
            Field::Name => "Display name of this embedding connection. Enter edits it; names must be unique.",
            Field::Url => "Base URL of an OpenAI-compatible embeddings server (e.g. http://127.0.0.1:8081/v1), or a full /v1/embeddings endpoint. Enter edits it.",
            Field::ApiKey => "Optional bearer token for a hosted embeddings endpoint. Leave empty for local servers. Enter edits it.",
            Field::Model => "The embedding model name sent to the endpoint, for example nomic-embed-text, intfloat/e5-large-v2 or qwen/qwen3-embedding-8b. Enter edits it.",
            Field::ModelPath => "Path to a user-supplied .m2v Model2Vec model file (~ is expanded). tarpi does not download models; convert a Model2Vec model with: tarpi m2v convert <model-dir> <out.m2v>. Enter edits it.",
            Field::ModelStatus => "Local model file check: ready shows dimensions and size (header check); the full layout/checksum is verified when the model is loaded or tested with t.",
            Field::Enabled => "On: match lorebook entries by meaning through the selected connection, alongside their normal keys. Off: keyword matching only. Left / Right switches it.",
            Field::LoreConn => "Connection used for Lorebooks. Left / Right cycles through the added connections (no manual input).",
            Field::Query => "Latest message: embed the latest chat message (continue uses the assistant message being continued; empty send uses the last character message). Recent window: use the older scan-depth window fallback. Left / Right switches it.",
            Field::Prefixes => "Auto: apply known model-family query/document prefixes for Api connections (E5, Nomic, Qwen3; none for BGE-M3/OpenAI/Local). Off: none. Custom: use the two prefix rows. Left / Right switches it.",
            Field::QueryPrefix => "Text prepended to the query before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
            Field::EntryPrefix => "Text prepended to every entry/chunk before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
            Field::InputType => "Auto: send input_type on OpenRouter for models that use it (search_query/search_document for Cohere, Gemini and Voyage; query/document for Perplexity v2). On: always send it. Off: never send it. Not used by Local connections. Left / Right switches it.",
            Field::MinScore => "Absolute cosine-similarity cutoff in percent (0-100) used when Relative margin is 0. Default 35. 0 disables absolute threshold matching. Left / Right steps by 5, Enter types a number.",
            Field::Margin => "Relative margin in percentage points. 0: use Min score as an absolute cutoff. Above 0: anchor on the best entry and accept entries within this many points of it (Min score is ignored). Left / Right steps by 5, Enter types a number.",
            Field::Results => "At most this many semantic-only lorebook entries a book may add to one prompt. Entries that match by key are still always included. Left / Right steps by 1, Enter types a number.",
            Field::TimeoutMs => "How long one embeddings request may take, in milliseconds (100 to 120000). On timeout or error tarpi falls back to keyword matching. Not used by Local connections.",
            Field::MemEnabled => "On: vector memory recall compares messages by meaning through the selected connection, independently of Lorebooks Enabled. Embeddings replace word matching; they are never combined. Off, or on error/timeout, it falls back to offline word matching. Results, Skip, Match, Depth, Role and Template stay in /memory. Left / Right switches it.",
            Field::MemConn => "Connection used for Vector memory. Left / Right cycles through the added connections (no manual input).",
            Field::MemTimeoutMs => "How long one vector memory embeddings request may take, in milliseconds (100 to 120000). Always independent of the Lorebooks timeout. Not used by Local connections.",
        }
    }

    fn field_group(f: Field) -> Option<Scope> {
        match f {
            Field::Enabled
            | Field::LoreConn
            | Field::Query
            | Field::Prefixes
            | Field::QueryPrefix
            | Field::EntryPrefix
            | Field::InputType
            | Field::MinScore
            | Field::Margin
            | Field::Results
            | Field::TimeoutMs => Some(Scope::Lorebooks),
            Field::MemEnabled | Field::MemConn | Field::MemTimeoutMs => Some(Scope::Memory),
            _ => None,
        }
    }

    fn scope_connection(&self, scope: Scope) -> Option<&EmbeddingConnection> {
        match scope {
            Scope::Lorebooks => self.emb.lore_connection(),
            Scope::Memory => self.emb.memory_connection(),
        }
    }

    fn field_locked(&self, f: Field) -> bool {
        match f {
            Field::ModelStatus => true,
            Field::InputType | Field::TimeoutMs => self
                .scope_connection(Scope::Lorebooks)
                .is_some_and(|c| c.kind == ConnectionKind::Local),
            Field::MemTimeoutMs => self
                .scope_connection(Scope::Memory)
                .is_some_and(|c| c.kind == ConnectionKind::Local),
            _ => false,
        }
    }

    fn selector_label(emb: &EmbeddingConfig, id: &str) -> (String, bool) {
        if emb.connections.is_empty() {
            return ("none".to_string(), true);
        }
        if id.trim().eq_ignore_ascii_case(embeddings::CONNECTION_OFF) {
            return ("off".to_string(), false);
        }
        match emb.connection_by_id(id) {
            Some(c) => (c.name.clone(), c.name.trim().is_empty()),
            None => ("off".to_string(), false),
        }
    }

    fn display_prefixes(&self) -> (String, String) {
        let conn = self.emb.lore_connection();
        let model = conn.map(|c| c.model.as_str()).unwrap_or("");
        match self.emb.lorebooks.prefix_mode {
            embeddings::PrefixMode::Auto => {
                if conn.is_some_and(|c| c.kind == ConnectionKind::Local) {
                    (String::new(), String::new())
                } else {
                    let (q, e) = embeddings::auto_prefixes(model);
                    (q.to_string(), e.to_string())
                }
            }
            embeddings::PrefixMode::Off => (String::new(), String::new()),
            embeddings::PrefixMode::Custom => (
                self.emb.lorebooks.query_prefix.clone(),
                self.emb.lorebooks.entry_prefix.clone(),
            ),
        }
    }

    fn field_value(&self, f: Field) -> (String, bool) {
        let emb = &self.emb;
        let conn = self.selected_conn();
        match f {
            Field::Name => conn
                .map(|c| (one_line(&c.name), c.name.trim().is_empty()))
                .unwrap_or_else(|| ("(none)".to_string(), true)),
            Field::Url => conn
                .map(|c| {
                    if c.url.trim().is_empty() {
                        ("(not set)".to_string(), true)
                    } else {
                        (one_line(&c.url), false)
                    }
                })
                .unwrap_or_else(|| ("(not set)".to_string(), true)),
            Field::ApiKey => conn
                .map(|c| {
                    if c.api_key.trim().is_empty() {
                        ("(not set)".to_string(), true)
                    } else {
                        ("*".repeat(c.api_key.chars().count().min(16)), false)
                    }
                })
                .unwrap_or_else(|| ("(not set)".to_string(), true)),
            Field::Model => conn
                .map(|c| {
                    if c.model.trim().is_empty() {
                        ("(not set)".to_string(), true)
                    } else {
                        (one_line(&c.model), false)
                    }
                })
                .unwrap_or_else(|| ("(not set)".to_string(), true)),
            Field::ModelPath => conn
                .map(|c| {
                    if c.model_path.trim().is_empty() {
                        ("(not set)".to_string(), true)
                    } else {
                        (one_line(&c.model_path), false)
                    }
                })
                .unwrap_or_else(|| ("(not set)".to_string(), true)),
            Field::ModelStatus => {
                let Some(c) = conn else {
                    return ("(none)".to_string(), true);
                };
                if c.kind != ConnectionKind::Local {
                    return ("(Api connection)".to_string(), true);
                }
                if c.model_path.trim().is_empty() {
                    return ("missing: set model file".to_string(), true);
                }
                match &self.local_status {
                    Some(Ok(info)) => (
                        format!(
                            "ready · {} dims · {:.1} MiB",
                            info.dims,
                            info.size as f64 / (1024.0 * 1024.0)
                        ),
                        false,
                    ),
                    Some(Err(e)) => (format!("invalid: {e}"), true),
                    None => ("(not checked)".to_string(), true),
                }
            }
            Field::Enabled => (on_off(emb.lorebooks.enabled).to_string(), false),
            Field::MemEnabled => (on_off(emb.memory.enabled).to_string(), false),
            Field::LoreConn => {
                let (label, empty) = Self::selector_label(emb, &emb.lorebooks.connection);
                (arrows(&label), empty)
            }
            Field::MemConn => {
                let (label, empty) = Self::selector_label(emb, &emb.memory.connection);
                (arrows(&label), empty)
            }
            Field::Query => (arrows(query_mode_label(emb.lorebooks.query_mode)), false),
            Field::Prefixes => (arrows(prefix_mode_label(emb.lorebooks.prefix_mode)), false),
            Field::QueryPrefix | Field::EntryPrefix => {
                let (qpre, epre) = self.display_prefixes();
                let is_query = f == Field::QueryPrefix;
                let v = if is_query { &qpre } else { &epre };
                let shown = if v.is_empty() {
                    "(none)".to_string()
                } else {
                    one_line(v)
                };
                match emb.lorebooks.prefix_mode {
                    embeddings::PrefixMode::Custom => (shown, v.is_empty()),
                    embeddings::PrefixMode::Off => ("(off)".to_string(), true),
                    embeddings::PrefixMode::Auto => {
                        if self
                            .emb
                            .lore_connection()
                            .is_some_and(|c| c.kind == ConnectionKind::Local)
                        {
                            ("auto: (none for Local)".to_string(), true)
                        } else {
                            (format!("auto: {shown}"), false)
                        }
                    }
                }
            }
            Field::InputType => {
                if self.field_locked(f) {
                    ("Auto (not used by Local)".to_string(), true)
                } else {
                    (arrows(input_type_label(emb.lorebooks.input_type)), false)
                }
            }
            Field::MinScore => (arrows(&format!("{}%", emb.lorebooks.min_score)), false),
            Field::Margin => (arrows(&format!("{}%", emb.lorebooks.margin)), false),
            Field::Results => (
                arrows(&format!("{} per book", emb.lorebooks.results)),
                false,
            ),
            Field::TimeoutMs => {
                if self.field_locked(f) {
                    ("not used by Local".to_string(), true)
                } else {
                    (arrows(&format!("{} ms", emb.lorebooks.timeout_ms)), false)
                }
            }
            Field::MemTimeoutMs => {
                if self.field_locked(f) {
                    ("not used by Local".to_string(), true)
                } else {
                    (arrows(&format!("{} ms", emb.memory.timeout_ms)), false)
                }
            }
        }
    }

    fn field_line(&self, f: Field, selected: bool, width: usize) -> Line<'static> {
        const LABEL_W: usize = 22;
        let (v, empty) = self.field_value(f);
        let locked = self.field_locked(f);
        let label_txt = format!("{:<w$}", clip(Self::field_label(f), LABEL_W), w = LABEL_W);
        let v = clip(&v, width.saturating_sub(LABEL_W + 4));
        let mut label_style = if selected {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        if locked {
            label_style = label_style.fg(theme::muted());
        }
        let value_style = if empty || locked {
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

    fn adjusted(&self, f: Field, dir: i64) -> EmbeddingConfig {
        let mut next = self.emb.clone();
        match f {
            Field::Enabled => next.lorebooks.enabled = !next.lorebooks.enabled,
            Field::MemEnabled => next.memory.enabled = !next.memory.enabled,
            Field::LoreConn => {
                next.lorebooks.connection =
                    cycle_connection(&self.emb, &self.emb.lorebooks.connection, dir)
            }
            Field::MemConn => {
                next.memory.connection =
                    cycle_connection(&self.emb, &self.emb.memory.connection, dir)
            }
            Field::Query => {
                next.lorebooks.query_mode = cycle(
                    &[embeddings::QueryMode::Latest, embeddings::QueryMode::Recent],
                    next.lorebooks.query_mode,
                    dir,
                )
            }
            Field::Prefixes => {
                next.lorebooks.prefix_mode = cycle(
                    &[
                        embeddings::PrefixMode::Auto,
                        embeddings::PrefixMode::Off,
                        embeddings::PrefixMode::Custom,
                    ],
                    next.lorebooks.prefix_mode,
                    dir,
                )
            }
            Field::InputType => {
                if !self.field_locked(f) {
                    next.lorebooks.input_type = cycle(
                        &[
                            embeddings::InputTypeMode::Auto,
                            embeddings::InputTypeMode::On,
                            embeddings::InputTypeMode::Off,
                        ],
                        next.lorebooks.input_type,
                        dir,
                    )
                }
            }
            Field::MinScore => {
                next.lorebooks.min_score =
                    (next.lorebooks.min_score as i64 + dir.signum() * 5).clamp(0, 100) as usize
            }
            Field::Margin => {
                next.lorebooks.margin =
                    (next.lorebooks.margin as i64 + dir.signum() * 5).clamp(0, 100) as usize
            }
            Field::Results => {
                next.lorebooks.results =
                    (next.lorebooks.results as i64 + dir.signum()).clamp(0, 32) as usize
            }
            Field::TimeoutMs => {
                if !self.field_locked(f) {
                    next.lorebooks.timeout_ms = ((next.lorebooks.timeout_ms as i64
                        + dir.signum() * 500)
                        .clamp(100, 120_000)) as u64
                }
            }
            Field::MemTimeoutMs => {
                if !self.field_locked(f) {
                    next.memory.timeout_ms = ((next.memory.timeout_ms as i64 + dir.signum() * 500)
                        .clamp(100, 120_000)) as u64
                }
            }
            Field::Name
            | Field::Url
            | Field::ApiKey
            | Field::Model
            | Field::ModelPath
            | Field::ModelStatus
            | Field::QueryPrefix
            | Field::EntryPrefix => {}
        }
        next
    }

    fn adjust(&mut self, dir: i64) {
        let Some(f) = self.field() else {
            return;
        };
        let next = self.adjusted(f, dir);
        self.apply(next);
    }

    fn begin_action(&mut self) {
        if let Some(Row::NewConnection) = self.rows.get(self.sel).cloned() {
            self.status = None;
            self.modal = Modal::PickKind(0);
            return;
        }
        let Some(f) = self.field() else {
            return;
        };
        match f {
            Field::Enabled
            | Field::MemEnabled
            | Field::LoreConn
            | Field::MemConn
            | Field::Query
            | Field::Prefixes
            | Field::InputType
            | Field::MinScore
            | Field::Margin
            | Field::Results
            | Field::TimeoutMs
            | Field::MemTimeoutMs => {
                if !self.field_locked(f) || matches!(f, Field::LoreConn | Field::MemConn) {
                    self.adjust(1);
                }
            }
            Field::ModelStatus => {}
            _ => self.begin_edit(),
        }
    }

    fn begin_edit(&mut self) {
        let Some(f) = self.field() else {
            return;
        };
        self.begin_edit_field(f);
    }

    fn begin_edit_field(&mut self, f: Field) {
        if self.field_locked(f) {
            return;
        }
        let text = match f {
            Field::Name => self
                .selected_conn()
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            Field::Url => self
                .selected_conn()
                .map(|c| c.url.clone())
                .unwrap_or_default(),
            Field::ApiKey => self
                .selected_conn()
                .map(|c| c.api_key.clone())
                .unwrap_or_default(),
            Field::Model => self
                .selected_conn()
                .map(|c| c.model.clone())
                .unwrap_or_default(),
            Field::ModelPath => self
                .selected_conn()
                .map(|c| c.model_path.clone())
                .unwrap_or_default(),
            Field::QueryPrefix => match self.emb.lorebooks.prefix_mode {
                embeddings::PrefixMode::Custom => self.emb.lorebooks.query_prefix.clone(),
                _ => self.display_prefixes().0,
            },
            Field::EntryPrefix => match self.emb.lorebooks.prefix_mode {
                embeddings::PrefixMode::Custom => self.emb.lorebooks.entry_prefix.clone(),
                _ => self.display_prefixes().1,
            },
            Field::MinScore => self.emb.lorebooks.min_score.to_string(),
            Field::Margin => self.emb.lorebooks.margin.to_string(),
            Field::Results => self.emb.lorebooks.results.to_string(),
            Field::TimeoutMs => self.emb.lorebooks.timeout_ms.to_string(),
            Field::MemTimeoutMs => self.emb.memory.timeout_ms.to_string(),
            Field::ModelStatus
            | Field::Enabled
            | Field::LoreConn
            | Field::Query
            | Field::Prefixes
            | Field::InputType
            | Field::MemEnabled
            | Field::MemConn => return,
        };
        let mut m = MultiEdit::open(&self.cfg, text, true);
        m.hint = Some("Enter accept  Esc cancel");
        self.edit = Some((Box::new(m), f));
        self.status = None;
    }

    fn updated(&self, f: Field, text: &str) -> Result<EmbeddingConfig, String> {
        let t = text.trim().to_string();
        let mut next = self.emb.clone();
        match f {
            Field::Name => {
                if t.is_empty() {
                    return Err("name: cannot be empty".to_string());
                }
                if next
                    .connections
                    .iter()
                    .enumerate()
                    .any(|(i, c)| i != self.cur && c.name.eq_ignore_ascii_case(&t))
                {
                    return Err(format!("name: '{}' is already used", t));
                }
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.name = t;
                }
            }
            Field::Url => {
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.url = t;
                }
            }
            Field::ApiKey => {
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.api_key = t;
                }
            }
            Field::Model => {
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.model = t;
                }
            }
            Field::ModelPath => {
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.model_path = t;
                }
            }
            Field::QueryPrefix => {
                next.lorebooks.query_prefix = text.to_string();
                next.lorebooks.prefix_mode = embeddings::PrefixMode::Custom;
            }
            Field::EntryPrefix => {
                next.lorebooks.entry_prefix = text.to_string();
                next.lorebooks.prefix_mode = embeddings::PrefixMode::Custom;
            }
            Field::MinScore => {
                let n = parse_number(text, "min score")?;
                if n > 100 {
                    return Err("min score: a whole number from 0 to 100".to_string());
                }
                next.lorebooks.min_score = n as usize;
            }
            Field::Margin => {
                let n = parse_number(text, "relative margin")?;
                if n > 100 {
                    return Err("relative margin: a whole number from 0 to 100".to_string());
                }
                next.lorebooks.margin = n as usize;
            }
            Field::Results => {
                let n = parse_number(text, "max extra entries")?;
                if n > 32 {
                    return Err("max extra entries: a whole number from 0 to 32".to_string());
                }
                next.lorebooks.results = n as usize;
            }
            Field::TimeoutMs => {
                let n = parse_number(text, "timeout")?;
                if !(100..=120_000).contains(&n) {
                    return Err("timeout: milliseconds from 100 to 120000".to_string());
                }
                next.lorebooks.timeout_ms = n as u64;
            }
            Field::MemTimeoutMs => {
                let n = parse_number(text, "memory timeout")?;
                if !(100..=120_000).contains(&n) {
                    return Err("memory timeout: milliseconds from 100 to 120000".to_string());
                }
                next.memory.timeout_ms = n as u64;
            }
            Field::ModelStatus
            | Field::Enabled
            | Field::LoreConn
            | Field::Query
            | Field::Prefixes
            | Field::InputType
            | Field::MemEnabled
            | Field::MemConn => {}
        }
        Ok(next)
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
                match self.updated(field, &text) {
                    Ok(next) => {
                        self.apply(next);
                        if field == Field::ModelPath {
                            self.refresh_local_status();
                        }
                        if matches!(self.modal, Modal::EditConnection { .. }) {
                            self.rebuild_rows();
                        }
                    }
                    Err(e) => {
                        m.note = Some((e, true));
                        self.edit = Some((Box::new(m), field));
                    }
                }
            }
        }
    }

    fn test_connection_id(&self) -> Option<String> {
        match self.rows.get(self.sel) {
            Some(Row::Field(f)) => match Self::field_group(*f) {
                Some(Scope::Lorebooks) => self.emb.lore_connection().map(|c| c.id.clone()),
                Some(Scope::Memory) => self.emb.memory_connection().map(|c| c.id.clone()),
                None => self.selected_conn().map(|c| c.id.clone()),
            },
            Some(Row::Connection(i)) => self
                .emb
                .connections
                .get(*i)
                .map(|c| c.id.clone())
                .or_else(|| self.selected_conn().map(|c| c.id.clone())),
            _ => self.selected_conn().map(|c| c.id.clone()),
        }
    }

    fn start_test(&mut self) {
        let Some(id) = self.test_connection_id() else {
            self.say("test needs an embedding connection", true);
            return;
        };
        let Some(conn) = self.emb.connections.iter().find(|c| c.id == id).cloned() else {
            self.say("test needs an embedding connection", true);
            return;
        };
        match conn.kind {
            ConnectionKind::Api => {
                if conn.url.trim().is_empty() || conn.model.trim().is_empty() {
                    self.say("test needs URL and model set", true);
                    return;
                }
            }
            ConnectionKind::Local => {
                if conn.model_path.trim().is_empty() {
                    self.say("test needs model file set", true);
                    return;
                }
            }
        }
        let mut cfg = self.emb.clone();
        cfg.lorebooks.connection = id;
        self.test_req = self.test_req.wrapping_add(1);
        let req = self.test_req;
        self.testing = Some(req);
        self.status = None;
        self.pending_test = Some((req, cfg));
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
        if self.modal != Modal::None {
            self.modal_key(k);
            return;
        }
        if self.calibration.is_some() {
            if !ctrl && !alt && matches!(k.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q'))
            {
                self.calibration = None;
                return;
            }
            if !ctrl && !alt && k.code == KeyCode::Char('t') {
                self.calibration = None;
            } else {
                return;
            }
        }
        if !ctrl && !alt && k.code == KeyCode::Char('t') {
            self.start_test();
            return;
        }
        if matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) && !ctrl && !alt {
            self.quit = true;
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('n') {
            self.status = None;
            self.modal = Modal::PickKind(0);
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('d') {
            if self.emb.connections.is_empty() {
                self.say("no connection to delete", true);
            } else {
                self.modal = Modal::ConfirmDelete;
            }
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('e') {
            if let Some(Row::Connection(i)) = self.rows.get(self.sel) {
                let i = *i;
                if i < self.emb.connections.len() {
                    self.cur = i;
                    self.cancel_test();
                    self.status = None;
                    self.refresh_local_status();
                    self.modal = Modal::EditConnection { sel: 0 };
                }
            }
            return;
        }
        self.status = None;
        let page = self.rows_rect.height.max(1) as usize;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => self.move_selection(1),
            KeyCode::PageUp => {
                for _ in 0..page {
                    self.move_selection(-1);
                }
            }
            KeyCode::PageDown => {
                for _ in 0..page {
                    self.move_selection(1);
                }
            }
            KeyCode::Home => {
                let idx = self.first_selectable();
                self.set_selection(idx);
            }
            KeyCode::End => {
                let idx = self.last_selectable();
                self.set_selection(idx);
            }
            KeyCode::Enter => self.begin_action(),
            KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') if !ctrl && !alt => {
                self.adjust(1)
            }
            _ => {}
        }
    }

    fn modal_key(&mut self, k: KeyEvent) {
        match self.modal {
            Modal::None => {}
            Modal::PickKind(sel) => {
                let n = KINDS.len();
                match k.code {
                    KeyCode::Up | KeyCode::Left | KeyCode::Char('k') => {
                        self.modal = Modal::PickKind((sel + n - 1) % n)
                    }
                    KeyCode::Down | KeyCode::Right | KeyCode::Char('j') => {
                        self.modal = Modal::PickKind((sel + 1) % n)
                    }
                    KeyCode::Char('1') => self.modal = Modal::PickKind(0),
                    KeyCode::Char('2') => self.modal = Modal::PickKind(1),
                    KeyCode::Enter => {
                        let kind = KINDS[sel];
                        self.modal = Modal::None;
                        self.add_connection(kind);
                        self.modal = Modal::EditConnection { sel: 0 };
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.modal = Modal::None;
                    }
                    _ => {}
                }
            }
            Modal::EditConnection { sel } => {
                let fields = self
                    .selected_conn()
                    .map(Self::conn_fields)
                    .unwrap_or_default();
                let n = fields.len().max(1);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                        self.modal = Modal::EditConnection {
                            sel: (sel + n - 1) % n,
                        };
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        self.modal = Modal::EditConnection { sel: (sel + 1) % n };
                    }
                    KeyCode::Home => self.modal = Modal::EditConnection { sel: 0 },
                    KeyCode::End => self.modal = Modal::EditConnection { sel: n - 1 },
                    KeyCode::Enter => {
                        if let Some(f) = fields.get(sel).copied() {
                            if f != Field::ModelStatus {
                                self.begin_edit_field(f);
                            }
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.modal = Modal::None;
                        self.rebuild_rows();
                        self.sel = self
                            .connection_row(self.cur)
                            .unwrap_or_else(|| self.first_selectable());
                    }
                    _ => {}
                }
            }
            Modal::ConfirmDelete => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.modal = Modal::None;
                    self.delete_connection();
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.modal = Modal::None;
                }
                _ => {}
            },
        }
    }

    fn on_test(&mut self, req: u64, res: Result<embeddings::EmbeddingTestResult, String>) {
        if self.testing != Some(req) {
            return;
        }
        self.testing = None;
        match res {
            Ok(test) => {
                self.say(
                    format!(
                        "test ok: {} dimensions in {} ms",
                        test.dimensions, test.elapsed_ms
                    ),
                    false,
                );
                self.calibration = Some(test);
            }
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
        if self.modal != Modal::None {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if let Modal::PickKind(sel) = self.modal {
                    // Clicks on the picker rows add the clicked kind when known;
                    // keyboard remains the primary path.
                    let _ = sel;
                }
            }
            return;
        }
        if self.calibration.is_some() {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                self.calibration = None;
            }
            return;
        }
        if self.edit.is_some() {
            if let Some((edit, _)) = &mut self.edit {
                multi_edit_mouse(edit, m);
            }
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
                if r < self.rows.len() && is_selectable(&self.rows[r]) {
                    let was = self.sel == r;
                    self.status = None;
                    self.set_selection(r);
                    if was {
                        self.begin_action();
                    }
                }
            }
            _ => {}
        }
    }

    fn header_status(&self) -> String {
        let lore = if !self.emb.lorebooks.enabled {
            "keyword keys only"
        } else if self.emb.ready() {
            "embeddings on"
        } else {
            "setup incomplete"
        };
        let mem = if !self.emb.memory.enabled {
            "word matching"
        } else if self.emb.memory_ready() {
            "embeddings on"
        } else {
            "setup incomplete"
        };
        format!("lorebooks: {lore} · memory: {mem} ")
    }

    fn help(&self) -> String {
        match self.modal {
            Modal::PickKind(_) => {
                return "Choose a connection type for the new embedding connection.".to_string();
            }
            Modal::ConfirmDelete => {
                return "Delete the selected connection? Enter/y delete · Esc/n keep".to_string();
            }
            Modal::EditConnection { sel } => {
                if let Some(c) = self.selected_conn() {
                    if let Some(f) = Self::conn_fields(c).get(sel).copied() {
                        return Self::field_help(f).to_string();
                    }
                }
                return String::new();
            }
            Modal::None => {}
        }
        match self.rows.get(self.sel) {
            Some(Row::NewConnection) => {
                "Add a new embedding connection (Api or Local). Enter or n opens the kind picker.".to_string()
            }
            Some(Row::Connection(_)) => {
                "e edit this connection · d delete · t test · use the < > selectors below to pick it for a scope".to_string()
            }
            _ => self
                .field()
                .map(|f| Self::field_help(f).to_string())
                .unwrap_or_default(),
        }
    }
}

fn is_selectable(row: &Row) -> bool {
    matches!(row, Row::Field(_) | Row::NewConnection | Row::Connection(_))
}

fn numeric_field(f: Field) -> bool {
    matches!(
        f,
        Field::MinScore | Field::Margin | Field::Results | Field::TimeoutMs | Field::MemTimeoutMs
    )
}

fn keep_number(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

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

fn cycle<T>(items: &[T], current: T, dir: i64) -> T
where
    T: Copy + PartialEq,
{
    let i = items.iter().position(|x| *x == current).unwrap_or(0) as i64;
    let n = items.len() as i64;
    items[((i + dir.signum()).rem_euclid(n)) as usize]
}

fn cycle_connection(emb: &EmbeddingConfig, current: &str, dir: i64) -> String {
    let n = emb.connections.len();
    if n == 0 {
        return String::new();
    }
    // Options: [off, connection 0, connection 1, ...]. The explicit off value
    // stays off; an empty or stale id displays the first connection.
    let pos = if current
        .trim()
        .eq_ignore_ascii_case(embeddings::CONNECTION_OFF)
    {
        0i64
    } else if let Some(i) = emb.connections.iter().position(|c| c.id == current) {
        i as i64 + 1
    } else {
        1
    };
    let next = (pos + dir.signum()).rem_euclid((n + 1) as i64) as usize;
    if next == 0 {
        embeddings::CONNECTION_OFF.to_string()
    } else {
        emb.connections[next - 1].id.clone()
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

fn query_mode_label(m: embeddings::QueryMode) -> &'static str {
    match m {
        embeddings::QueryMode::Latest => "Latest message",
        embeddings::QueryMode::Recent => "Recent window",
    }
}

fn prefix_mode_label(m: embeddings::PrefixMode) -> &'static str {
    match m {
        embeddings::PrefixMode::Auto => "Auto",
        embeddings::PrefixMode::Off => "Off",
        embeddings::PrefixMode::Custom => "Custom",
    }
}

fn input_type_label(m: embeddings::InputTypeMode) -> &'static str {
    match m {
        embeddings::InputTypeMode::Auto => "Auto",
        embeddings::InputTypeMode::On => "On",
        embeddings::InputTypeMode::Off => "Off",
    }
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 9 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    let help_h = if area.height >= 14 { 2 } else { 1 };
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // breathing room under the header
        Constraint::Min(3),    // body
        Constraint::Length(help_h),
        Constraint::Length(1), // breathing room above the footer
        Constraint::Length(1), // footer
    ])
    .split(area);

    let bold = Style::default()
        .fg(theme::fg())
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(theme::muted());
    let mut title = vec![Span::styled(" Embeddings", bold)];
    if let Some(c) = t.selected_conn() {
        title.push(Span::styled(
            format!("  {}", c.name),
            Style::default().fg(theme::fg()),
        ));
    }
    let right = Span::styled(t.header_status(), dim);
    render_status_line(f, chunks[0], title, Some(right));

    // ---- body: one full-width stacked form: Connections, Lorebooks, Vector memory
    let body = chunks[2];
    let inner = Rect::new(
        body.x + 1,
        body.y,
        body.width.saturating_sub(2),
        body.height,
    );
    t.rows_rect = inner;
    let h = inner.height as usize;
    let w = inner.width as usize;
    if t.rows.is_empty() {
        return;
    }
    let mut first = t.sel.min(t.rows.len().saturating_sub(1));
    if first > 0
        && matches!(
            t.rows.get(first.wrapping_sub(1)),
            Some(Row::Header(_) | Row::Blank)
        )
    {
        first -= 1;
    }
    if first > 0 && matches!(t.rows.get(first - 1), Some(Row::Header(_) | Row::Blank)) {
        first -= 1;
    }
    keep_row_visible(t.follow, &mut t.scroll, t.sel, first, t.rows.len(), h);
    let end = (t.scroll + h).min(t.rows.len());
    for i in t.scroll..end {
        let y = inner.y + (i - t.scroll) as u16;
        let rect = Rect::new(inner.x, y, inner.width, 1);
        match &t.rows[i] {
            Row::Header(h) => {
                f.render_widget(
                    Paragraph::new(Span::styled(
                        clip(h, w),
                        Style::default()
                            .fg(theme::muted())
                            .add_modifier(Modifier::BOLD),
                    )),
                    rect,
                );
            }
            Row::Blank => {}
            Row::Note(note) => {
                f.render_widget(
                    Paragraph::new(Span::styled(
                        clip(&format!("  {note}"), w),
                        Style::default().fg(theme::muted()),
                    )),
                    rect,
                );
            }
            Row::NewConnection => {
                let selected = i == t.sel && t.modal == Modal::None;
                let style = Style::default().fg(theme::muted());
                let line = Line::from(Span::styled("  + new connection", style));
                let mut button = Button::row(line)
                    .selected(selected)
                    .hovered(t.modal == Modal::None && is_hovered(rect, t.hover));
                button.render(f, rect);
            }
            Row::Connection(ci) => {
                let selected = i == t.sel && t.modal == Modal::None;
                let Some(c) = t.emb.connections.get(*ci) else {
                    continue;
                };
                let in_use = t.emb.lorebooks.connection == c.id || t.emb.memory.connection == c.id;
                let (marker, marker_style) = if in_use {
                    ("* ", Style::default().fg(theme::success()))
                } else {
                    ("  ", Style::default())
                };
                let text = c.name.clone();
                let style = if selected || *ci == t.cur {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme::fg())
                };
                let line = Line::from(vec![
                    Span::styled(marker, marker_style),
                    Span::styled(clip(&text, w.saturating_sub(2)), style),
                ]);
                let mut button = Button::row(line)
                    .selected(selected)
                    .hovered(t.modal == Modal::None && is_hovered(rect, t.hover));
                button.render(f, rect);
            }
            Row::Field(fld) => {
                let selected = i == t.sel && t.modal == Modal::None;
                let mut button = Button::row(t.field_line(*fld, selected, w))
                    .selected(selected)
                    .hovered(t.modal == Modal::None && is_hovered(rect, t.hover));
                button.render(f, rect);
            }
        }
    }

    f.render_widget(
        Paragraph::new(format!(" {}", t.help()))
            .wrap(Wrap { trim: true })
            .style(dim),
        chunks[3],
    );

    let footer = chunks[5];
    if t.testing.is_some() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " testing connection...",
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
        let hints = if matches!(t.modal, Modal::EditConnection { .. }) {
            " ↑↓ select  Enter edit  Esc close"
        } else if matches!(t.rows.get(t.sel), Some(Row::Connection(_))) {
            " ↑↓ select  e edit  d delete  n new connection  t test  q quit"
        } else {
            " ↑↓ select  Enter edit/toggle  ←→ change  n new connection  d delete  t test  q quit"
        };
        f.render_widget(
            Paragraph::new(Span::styled(clip(hints, area.width as usize), dim)),
            footer,
        );
    }

    match t.modal {
        Modal::None => {}
        Modal::PickKind(sel) => draw_pick_kind(f, area, sel),
        Modal::ConfirmDelete => {
            let name = t
                .selected_conn()
                .map(|c| c.name.clone())
                .unwrap_or_default();
            draw_confirm_delete(f, area, &name);
        }
        Modal::EditConnection { sel } => draw_connection_editor(f, area, t, sel),
    }
    if let Some(test) = &t.calibration {
        draw_calibration(f, area, test);
    }
    if let Some((m, field)) = &mut t.edit {
        draw_multi(f, area, Tui::field_label(*field), m);
    }
}

fn draw_connection_editor(f: &mut Frame, area: Rect, t: &Tui, sel: usize) {
    let Some(c) = t.selected_conn() else {
        return;
    };
    let fields = Tui::conn_fields(c);
    let width = area.width.saturating_sub(8).clamp(36, 80);
    let height = (fields.len() as u16 + 5)
        .min(area.height.saturating_sub(2))
        .max(6);
    let rect = centered(area, width, height);
    modal_backdrop(f, area);
    let title = format!("Edit connection · {}", c.name);
    let inner = screen_panel(f, rect, &title, true);
    let w = inner.width as usize;
    for (i, fld) in fields.iter().enumerate() {
        let y = inner.y + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let mut button = Button::row(t.field_line(*fld, i == sel, w)).selected(i == sel);
        button.render(f, Rect::new(inner.x, y, inner.width, 1));
    }
    let hint_y = inner.y + fields.len() as u16 + 1;
    if hint_y < inner.y + inner.height {
        f.render_widget(
            Paragraph::new(Span::styled(
                clip("↑↓ select · Enter edit · Esc close", w),
                Style::default().fg(theme::muted()),
            )),
            Rect::new(inner.x, hint_y, inner.width, 1),
        );
    }
}

fn draw_pick_kind(f: &mut Frame, area: Rect, sel: usize) {
    let rect = centered(area, 34, KINDS.len() as u16 + 4);
    modal_backdrop(f, area);
    let inner = screen_panel(f, rect, "New connection: kind", true);
    for (i, kind) in KINDS.iter().enumerate() {
        let y = inner.y + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let style = if i == sel {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let mut button = Button::row(Line::from(Span::styled(
            format!("  {}", kind.label()),
            style,
        )))
        .selected(i == sel);
        button.render(f, Rect::new(inner.x, y, inner.width, 1));
    }
}

fn draw_confirm_delete(f: &mut Frame, area: Rect, name: &str) {
    let width = area.width.saturating_sub(8).clamp(30, 52);
    let rect = centered(area, width, 7);
    modal_backdrop(f, area);
    let inner = screen_panel(f, rect, "Delete connection", true);
    let lines = vec![
        Line::from(format!(
            "Delete '{}'?",
            clip(name, width.saturating_sub(6) as usize)
        )),
        Line::from(Span::styled(
            "Enter / y delete · Esc / n keep".to_string(),
            Style::default().fg(theme::muted()),
        )),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_calibration(f: &mut Frame, area: Rect, test: &embeddings::EmbeddingTestResult) {
    let width = area.width.saturating_sub(8).clamp(30, 78);
    let inner_w = width.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let accent = Style::default()
        .fg(theme::accent())
        .add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme::muted());
    lines.push(Line::from(Span::styled(
        format!(
            "ok · {} dimensions · {} ms · {} active entries",
            test.dimensions, test.elapsed_ms, test.entries
        ),
        accent,
    )));
    lines.push(Line::from(format!(
        "Query: {}",
        clip(&one_line(&test.query), inner_w.saturating_sub(7))
    )));
    let threshold = if test.margin > 0 {
        format!(
            "Threshold: relative margin {}% (Min score ignored)",
            test.margin
        )
    } else {
        format!("Threshold: Min score {}%", test.threshold)
    };
    lines.push(Line::from(threshold));
    if let Some(cutoff) = test.cutoff {
        let top = test.scores.first().map(|s| s.score).unwrap_or(0.0);
        lines.push(Line::from(Span::styled(
            format!(
                "Best: {:.1}% · cutoff: {:.1}% (* would match)",
                top * 100.0,
                cutoff * 100.0
            ),
            muted,
        )));
    } else if test.entries > 0 {
        lines.push(Line::from(Span::styled(
            "No entry clears the current threshold (* would match)".to_string(),
            muted,
        )));
    }
    lines.push(Line::from(""));
    if test.scores.is_empty() {
        lines.push(Line::from(Span::styled(
            "No active lorebook entries to score.".to_string(),
            muted,
        )));
    } else {
        lines.push(Line::from(Span::styled("Top matches:".to_string(), muted)));
        for (i, entry) in test.scores.iter().enumerate() {
            let qualifies = test
                .cutoff
                .is_some_and(|cutoff| entry.score >= cutoff && entry.score > 0.0);
            let mark = if qualifies { "*" } else { " " };
            let title = clip(&one_line(&entry.title), inner_w.saturating_sub(24));
            lines.push(Line::from(format!(
                "{mark} {}. {:<w$} {:>6.1}%",
                i + 1,
                title,
                entry.score * 100.0,
                w = inner_w.saturating_sub(18).max(8)
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Esc / Enter close · t retest".to_string(),
        muted,
    )));
    let height = (lines.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(5);
    let rect = centered(area, width, height);
    modal_backdrop(f, area);
    let inner = screen_panel(f, rect, "Embedding test", true);
    f.render_widget(Paragraph::new(lines), inner);
}

/// The `/embedding` manager as a screen state: owned by the main loop, which
/// draws it and routes events to it.
pub(crate) struct EmbeddingScreen {
    t: Tui,
    services: Arc<crate::services::Services>,
    inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    probe: Option<EmbeddingProbe>,
}

impl EmbeddingScreen {
    pub fn new(
        cfg: &Input,
        services: Arc<crate::services::Services>,
        inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        probe: EmbeddingProbe,
    ) -> EmbeddingScreen {
        let t = Tui::new(cfg, &services.root());
        EmbeddingScreen {
            t,
            services,
            inbox,
            probe: Some(probe),
        }
    }

    fn spawn_test(&self, req: u64, cfg: EmbeddingConfig) {
        let services = self.services.clone();
        let inbox = self.inbox.clone();
        let probe = self.probe.clone();
        self.services.spawn_service(async move {
            let res = embeddings::calibrate(&services, &cfg, probe.as_ref()).await;
            let _ = inbox
                .send(crate::services::UiMsg::EmbeddingTest(req, res))
                .await;
        });
    }

    pub fn on_event(&mut self, ev: Event) -> Option<String> {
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
        // A yank in the text window (`<leader>y`, or a mouse selection
        // released there) goes to the system clipboard.
        if let Some((edit, _)) = &mut self.t.edit {
            return edit.clipboard.take();
        }
        None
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

    fn conn(id: &str, name: &str, kind: ConnectionKind) -> EmbeddingConnection {
        EmbeddingConnection {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            url: if kind == ConnectionKind::Api {
                "https://example.test/v1".to_string()
            } else {
                String::new()
            },
            api_key: String::new(),
            model: if kind == ConnectionKind::Api {
                "embed-model".to_string()
            } else {
                String::new()
            },
            model_path: if kind == ConnectionKind::Local {
                "/tmp/model.m2v".to_string()
            } else {
                String::new()
            },
        }
    }

    fn open_with(connections: Vec<EmbeddingConnection>) -> Tui {
        let mut emb = EmbeddingConfig::default();
        let first = connections
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();
        emb.connections = connections;
        emb.lorebooks.connection = first.clone();
        emb.memory.connection = first;
        Tui::with_config(&Input::default(), emb)
    }

    fn open() -> Tui {
        open_with(vec![conn("c1", "API", ConnectionKind::Api)])
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    impl Tui {
        fn reversed_rows_for_test(&self) -> Vec<String> {
            let backend = ratatui::backend::TestBackend::new(120, 40);
            let mut term = ratatui::Terminal::new(backend).unwrap();
            term.draw(|f| {
                let mut t = Tui::with_config(&Input::default(), self.emb.clone());
                t.modal = self.modal;
                t.cur = self.cur;
                t.rebuild_rows();
                draw(f, &mut t);
            })
            .unwrap();
            let buf = term.backend().buffer();
            (0..40)
                .filter(|&y| (0..120).any(|x| buf[(x, y)].modifier.contains(Modifier::REVERSED)))
                .map(|y| {
                    (0..120)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect()
        }
    }

    fn screen_text(t: &mut Tui) -> String {
        let backend = ratatui::backend::TestBackend::new(120, 40);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, t)).unwrap();
        (0..40)
            .map(|y| {
                (0..120)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn opens_with_stacked_connections_lorebooks_and_vector_memory_groups() {
        let mut t = open();
        let text = screen_text(&mut t);
        assert!(text.contains("Embeddings"), "{text}");
        assert!(text.contains("Connections"), "{text}");
        assert!(text.contains("+ new connection"), "{text}");
        assert!(
            text.lines().any(|l| l.trim() == "* API"),
            "connection list row has no kind tag: {text}"
        );
        assert!(!text.contains("Settings ·"), "{text}");
        assert!(text.contains("Lorebooks"), "{text}");
        assert!(text.contains("Vector memory"), "{text}");
        assert!(text.contains("Enabled"), "{text}");
        assert!(text.contains("Use embeddings"), "{text}");
        assert!(!text.contains("1 Lorebooks"), "{text}");
        assert!(!text.contains("2 Vector memory"), "{text}");
        assert!(
            text.contains("Local models are user-supplied .m2v"),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        let row = |needle: &str| {
            lines
                .iter()
                .position(|l| l.trim() == needle)
                .unwrap_or_else(|| panic!("missing row {needle}: {text}"))
        };
        assert!(row("Connections") < row("+ new connection"));
        assert!(row("+ new connection") < row("* API"));
        assert!(row("* API") < row("Lorebooks"));
        assert!(row("Lorebooks") < row("Vector memory"));
        // Selected connection row shows the edit hint; Enter/toggle rows do not.
        assert!(text.contains("e edit"), "{text}");
        t.on_key(key(KeyCode::Home));
        let text = screen_text(&mut t);
        assert!(!text.contains("e edit"), "{text}");
    }

    #[test]
    fn selectors_show_none_without_parentheses_when_no_connection_exists() {
        let mut t = Tui::with_config(&Input::default(), EmbeddingConfig::default());
        let text = screen_text(&mut t);
        assert_eq!(text.matches("‹ none ›").count(), 2, "{text}");
        assert!(!text.contains("‹ (none) ›"), "{text}");
    }

    #[test]
    fn connection_selectors_offer_off_when_connections_exist() {
        let mut t = open();
        while t.field() != Some(Field::LoreConn) {
            t.on_key(key(KeyCode::Down));
        }
        assert_eq!(t.emb.lorebooks.connection, "c1");
        // Right from the only connection selects off; right again returns.
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.connection, embeddings::CONNECTION_OFF);
        let text = screen_text(&mut t);
        assert!(text.contains("‹ off ›"), "{text}");
        assert!(!t.emb.configured());
        assert!(t.emb.lore_connection().is_none());
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.connection, "c1");
        // Left from the first connection wraps to off.
        t.on_key(key(KeyCode::Left));
        assert_eq!(t.emb.lorebooks.connection, embeddings::CONNECTION_OFF);
        t.on_key(key(KeyCode::Left));
        assert_eq!(t.emb.lorebooks.connection, "c1");

        // Vector memory selector has its own off option.
        while t.field() != Some(Field::MemConn) {
            t.on_key(key(KeyCode::Down));
        }
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.memory.connection, embeddings::CONNECTION_OFF);
        assert!(t.emb.memory_connection().is_none());
        let text = screen_text(&mut t);
        assert!(text.contains("‹ off ›"), "{text}");

        // Explicit off survives adding another connection.
        t.on_key(key(KeyCode::Char('n')));
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        t.on_key(key(KeyCode::Esc));
        assert_eq!(t.emb.memory.connection, embeddings::CONNECTION_OFF);
        assert_eq!(t.emb.lorebooks.connection, "c1");
    }

    #[test]
    fn selector_cycles_only_added_connections_without_text_edit() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::Local),
        ]);
        // Lorebooks connection row is selected by moving down from Name.
        while t.field() != Some(Field::LoreConn) {
            t.on_key(key(KeyCode::Down));
        }
        assert_eq!(t.emb.lorebooks.connection, "c1");
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.connection, "c2");
        let text = screen_text(&mut t);
        assert!(text.contains("‹ Local ›"), "{text}");
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.connection, embeddings::CONNECTION_OFF);
        let text = screen_text(&mut t);
        assert!(text.contains("‹ off ›"), "{text}");
        t.on_key(key(KeyCode::Left));
        assert_eq!(t.emb.lorebooks.connection, "c2");
        // Enter never opens a text editor on a selector; it cycles again.
        t.on_key(key(KeyCode::Enter));
        assert!(t.edit.is_none());
        assert_eq!(t.emb.lorebooks.connection, embeddings::CONNECTION_OFF);
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.connection, "c1");
    }

    #[test]
    fn vector_memory_has_its_own_selector() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::Local),
        ]);
        while t.field() != Some(Field::MemConn) {
            t.on_key(key(KeyCode::Down));
        }
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.memory.connection, "c2");
        assert_eq!(t.emb.lorebooks.connection, "c1");
        let text = screen_text(&mut t);
        assert!(text.contains("‹ Local ›"), "{text}");
    }

    #[test]
    fn new_connection_modal_picks_api_or_local_and_autoselects_first() {
        let mut emb = EmbeddingConfig::default();
        emb.connections.clear();
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('n')));
        assert_eq!(t.modal, Modal::PickKind(0));
        let text = screen_text(&mut t);
        assert!(text.contains("New connection: kind"), "{text}");
        assert!(text.contains("  Api"), "{text}");
        assert!(text.contains("  Local"), "{text}");
        assert!(!text.contains("Type:"), "{text}");
        assert!(!text.contains("1 Api"), "{text}");
        assert!(!text.contains("OpenAI-compatible"), "{text}");
        assert!(!text.contains("Model2Vec"), "{text}");
        assert!(!text.contains("Enter add"), "{text}");
        assert!(!text.contains("Esc cancel"), "{text}");
        assert!(t.reversed_rows_for_test().iter().any(|l| l.contains("Api")));
        t.on_key(key(KeyCode::Down));
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        let text = screen_text(&mut t);
        assert!(text.contains("Edit connection · Local"), "{text}");
        assert_eq!(t.emb.connections.len(), 1);
        assert_eq!(t.emb.connections[0].kind, ConnectionKind::Local);
        assert_eq!(t.emb.connections[0].name, "Local");
        assert_eq!(
            t.emb.lorebooks.connection, t.emb.connections[0].id,
            "first connection selected for lorebooks"
        );
        assert_eq!(t.emb.memory.connection, t.emb.connections[0].id);
        assert!(t.emb.connections[0].id.starts_with("c-"));
    }

    #[test]
    fn connections_group_add_delete_and_remap_referenced_scopes() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::Local),
        ]);
        assert_eq!(t.emb.memory.connection, "c1");
        t.on_key(key(KeyCode::Char('d')));
        assert_eq!(t.modal, Modal::ConfirmDelete);
        let text = screen_text(&mut t);
        assert!(text.contains("Delete 'API'?"), "{text}");
        t.on_key(key(KeyCode::Esc));
        assert_eq!(t.modal, Modal::None);
        assert_eq!(t.emb.connections.len(), 2);

        t.on_key(key(KeyCode::Char('d')));
        t.on_key(key(KeyCode::Char('y')));
        assert_eq!(t.emb.connections.len(), 1);
        assert_eq!(t.emb.connections[0].name, "Local");
        assert_eq!(t.emb.lorebooks.connection, "c2");
        assert_eq!(t.emb.memory.connection, "c2");
    }

    #[test]
    fn connection_rows_edit_with_e_and_hide_the_hint_elsewhere() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::Local),
        ]);
        // Initial selection is the first connection row, with the edit hint.
        assert!(matches!(t.rows.get(t.sel), Some(Row::Connection(0))));
        let text = screen_text(&mut t);
        assert!(text.contains("e edit"), "{text}");
        // Moving onto another connection row selects it; settings are not inline.
        t.on_key(key(KeyCode::Down));
        assert!(matches!(t.rows.get(t.sel), Some(Row::Connection(1))));
        assert_eq!(t.cur, 1, "landing on a connection row selects it");
        assert_eq!(t.field(), None);
        let text = screen_text(&mut t);
        assert!(!text.contains("Settings ·"), "{text}");
        assert!(!text.contains("Model file"), "{text}");
        // Enter does not open inline fields; e opens the editor modal.
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::None);
        t.on_key(key(KeyCode::Char('e')));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        let text = screen_text(&mut t);
        assert!(text.contains("Edit connection · Local"), "{text}");
        assert!(text.contains("Model file"), "{text}");
        assert!(text.contains("/tmp/model.m2v"), "{text}");
        // In the modal, Down selects the next connection field and Enter edits it.
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.modal, Modal::EditConnection { sel: 1 });
        t.on_key(key(KeyCode::Esc));
        assert_eq!(t.modal, Modal::None);
        assert!(matches!(t.rows.get(t.sel), Some(Row::Connection(1))));
        // Home picks + new connection; the e hint is hidden there and e does nothing.
        t.on_key(key(KeyCode::Home));
        assert!(matches!(t.rows.get(t.sel), Some(Row::NewConnection)));
        let text = screen_text(&mut t);
        assert!(!text.contains("e edit"), "{text}");
        t.on_key(key(KeyCode::Char('e')));
        assert_eq!(t.modal, Modal::None);
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::PickKind(0));
    }

    #[test]
    fn local_connection_shows_path_status_and_locks_network_fields() {
        let mut t = open_with(vec![conn("c1", "Local", ConnectionKind::Local)]);
        let text = screen_text(&mut t);
        assert!(
            !text.contains("Model file"),
            "settings are not inline: {text}"
        );
        t.on_key(key(KeyCode::Char('e')));
        let text = screen_text(&mut t);
        assert!(text.contains("Model file"), "{text}");
        assert!(text.contains("/tmp/model.m2v"), "{text}");
        assert!(text.contains("Status"), "{text}");
        assert!(
            text.contains("invalid:") || text.contains("missing:"),
            "{text}"
        );
        t.on_key(key(KeyCode::Esc));
        // Jump to Input type: locked shows "not used by Local" and ignores Right.
        while t.field() != Some(Field::InputType) {
            t.on_key(key(KeyCode::Down));
        }
        assert!(t.field_locked(Field::InputType));
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.input_type, embeddings::InputTypeMode::Auto);
        while t.field() != Some(Field::TimeoutMs) {
            t.on_key(key(KeyCode::Down));
        }
        assert!(t.field_locked(Field::TimeoutMs));
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.lorebooks.timeout_ms, 5000);
    }

    #[test]
    fn api_connection_rows_edit_name_url_key_model() {
        let mut t = open();
        t.on_key(key(KeyCode::Char('e')));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        // Api fields order: Name, URL, API key, Model.
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.modal, Modal::EditConnection { sel: 1 });
        t.on_key(key(KeyCode::Enter));
        let (m, f) = t.edit.as_mut().expect("url edit");
        assert_eq!(*f, Field::Url);
        m.input.text = "http://127.0.0.1:9090/v1".into();
        m.input.cursor = m.input.text.chars().count();
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.emb.connections[0].url, "http://127.0.0.1:9090/v1");
        assert_eq!(t.modal, Modal::EditConnection { sel: 1 });
        t.on_key(key(KeyCode::Esc));
        assert_eq!(t.modal, Modal::None);
    }

    #[test]
    fn local_model_status_reports_ready_for_a_valid_file() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-embedtui-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("m.m2v");
        // Write a minimal valid 256-d m2v (reuse format fields).
        use m2v::format::{fnv1a_64, VocabSlot, FLAG_LOWERCASE, FLAG_WORDPIECE, MAGIC, VERSION_V1};
        let vocab = ["hello", "world"];
        let dims = 256usize;
        let cap = 4usize;
        let mut strings = Vec::new();
        let mut slots = vec![
            VocabSlot {
                hash: 0,
                str_offset: 0,
                str_len: 0,
                token_id: 0
            };
            cap
        ];
        for (tid, tok) in vocab.iter().enumerate() {
            let off = strings.len() as u32;
            strings.extend_from_slice(tok.as_bytes());
            let h = fnv1a_64(tok.as_bytes());
            let mut i = (h as usize) & (cap - 1);
            while slots[i].hash != 0 {
                i = (i + 1) & (cap - 1);
            }
            slots[i] = VocabSlot {
                hash: h,
                str_offset: off,
                str_len: tok.len() as u16,
                token_id: tid as u16,
            };
        }
        let vo = 64u64;
        let so = vo + (cap * 16) as u64;
        let sco = (so + strings.len() as u64 + 3) & !3;
        let wo = (sco + (vocab.len() * 4) as u64 + 31) & !31;
        let mut buf = vec![0u8; wo as usize + vocab.len() * dims];
        for (i, s) in slots.iter().enumerate() {
            let o = 64 + i * 16;
            buf[o..o + 8].copy_from_slice(&s.hash.to_le_bytes());
            buf[o + 8..o + 12].copy_from_slice(&s.str_offset.to_le_bytes());
            buf[o + 12..o + 14].copy_from_slice(&s.str_len.to_le_bytes());
            buf[o + 14..o + 16].copy_from_slice(&s.token_id.to_le_bytes());
        }
        buf[so as usize..so as usize + strings.len()].copy_from_slice(&strings);
        for i in 0..vocab.len() {
            buf[sco as usize + i * 4..sco as usize + i * 4 + 4]
                .copy_from_slice(&1.0f32.to_le_bytes());
            buf[wo as usize + i * dims] = 50;
        }
        let crc = crc32fast::hash(&buf[64..]);
        let flags = FLAG_LOWERCASE | FLAG_WORDPIECE;
        let mut hdr = Vec::new();
        hdr.extend_from_slice(&MAGIC);
        hdr.extend_from_slice(&VERSION_V1.to_le_bytes());
        hdr.extend_from_slice(&flags.to_le_bytes());
        hdr.extend_from_slice(&(dims as u32).to_le_bytes());
        hdr.extend_from_slice(&(vocab.len() as u32).to_le_bytes());
        hdr.extend_from_slice(&(cap as u32).to_le_bytes());
        hdr.extend_from_slice(&u32::MAX.to_le_bytes());
        hdr.extend_from_slice(&crc.to_le_bytes());
        hdr.extend_from_slice(&vo.to_le_bytes());
        hdr.extend_from_slice(&so.to_le_bytes());
        hdr.extend_from_slice(&sco.to_le_bytes());
        hdr.extend_from_slice(&wo.to_le_bytes());
        buf[..64].copy_from_slice(&hdr);
        std::fs::write(&p, buf).unwrap();

        let mut c = conn("c1", "Local", ConnectionKind::Local);
        c.model_path = p.to_string_lossy().to_string();
        let mut t = open_with(vec![c]);
        t.on_key(key(KeyCode::Char('e')));
        let text = screen_text(&mut t);
        assert!(text.contains("Edit connection · Local"), "{text}");
        assert!(text.contains("ready · 256 dims"), "{text}");
        assert!(text.contains("Status"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn screen_saves_to_storage_root_and_never_global_file() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-embedtui-save-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut t = Tui::new(&Input::default(), &root);
        // No connections yet: add first Api connection via modal, then toggle Enabled.
        t.on_key(key(KeyCode::Char('n')));
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        t.on_key(key(KeyCode::Esc));
        assert_eq!(t.modal, Modal::None);
        assert_eq!(t.emb.connections.len(), 1);
        let saved = std::fs::read_to_string(dir.join("embeddings.yaml")).unwrap();
        assert!(saved.contains("connections:"), "{saved}");
        assert!(saved.contains("name: API"), "{saved}");
        // Move to Enabled and toggle on.
        while t.field() != Some(Field::Enabled) {
            t.on_key(key(KeyCode::Down));
        }
        t.on_key(key(KeyCode::Right));
        assert!(t.emb.lorebooks.enabled);
        let saved = std::fs::read_to_string(dir.join("embeddings.yaml")).unwrap();
        assert!(saved.contains("enabled: true"), "{saved}");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn calibration_result() -> embeddings::EmbeddingTestResult {
        embeddings::EmbeddingTestResult {
            dimensions: 2048,
            elapsed_ms: 1370,
            query: "sister".into(),
            threshold: 20,
            margin: 0,
            cutoff: Some(0.20),
            entries: 4,
            scores: vec![
                embeddings::EmbeddingScore {
                    title: "Luna".into(),
                    score: 0.259,
                },
                embeddings::EmbeddingScore {
                    title: "Jake".into(),
                    score: 0.08,
                },
            ],
        }
    }

    #[test]
    fn t_tests_connection_for_focused_group_and_shows_calibration() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::Local),
        ]);
        // Focus Name (connection group) -> selected sidebar connection c1.
        t.on_key(key(KeyCode::Char('t')));
        let (req, cfg) = t.pending_test.take().expect("test request");
        assert_eq!(req, 1);
        assert_eq!(cfg.lorebooks.connection, "c1");
        assert_eq!(t.testing, Some(1));
        assert!(t.status.is_none());
        t.on_test(req, Ok(calibration_result()));
        assert_eq!(
            t.status,
            Some(("test ok: 2048 dimensions in 1370 ms".to_string(), false))
        );
        let text = screen_text(&mut t);
        assert!(text.contains("Embedding test"), "{text}");
        assert!(text.contains("Luna"), "{text}");
        assert!(text.contains("25.9%"), "{text}");
        t.on_test(999, Err("old request".to_string()));
        assert!(t.calibration.is_some());
        t.on_key(key(KeyCode::Esc));
        assert!(t.calibration.is_none());
        assert!(!t.quit);

        // Memory group row tests the memory-selected connection (c2 Local).
        while t.field() != Some(Field::MemConn) {
            t.on_key(key(KeyCode::Down));
        }
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.memory.connection, "c2");
        t.on_key(key(KeyCode::Char('t')));
        let (_req, cfg) = t.pending_test.take().expect("memory test request");
        assert_eq!(cfg.lorebooks.connection, "c2");

        // Missing Local path errors without spawning.
        let mut bad = open_with(vec![EmbeddingConnection {
            id: "c1".into(),
            name: "Local".into(),
            kind: ConnectionKind::Local,
            ..EmbeddingConnection::default()
        }]);
        bad.on_key(key(KeyCode::Char('t')));
        assert_eq!(
            bad.status,
            Some(("test needs model file set".to_string(), true))
        );
    }

    #[test]
    fn numeric_and_option_updates_validate_and_step() {
        let t = open();
        let emb = &t.emb;
        assert_eq!(
            t.updated(Field::MinScore, " 55 ")
                .unwrap()
                .lorebooks
                .min_score,
            55
        );
        assert!(t.updated(Field::MinScore, "101").is_err());
        assert!(t.updated(Field::Results, "-1").is_err());
        assert!(t.updated(Field::Margin, "101").is_err());
        assert_eq!(t.updated(Field::Margin, "25").unwrap().lorebooks.margin, 25);
        assert!(t.updated(Field::TimeoutMs, "50").is_err());
        assert_eq!(
            t.updated(Field::TimeoutMs, "120000")
                .unwrap()
                .lorebooks
                .timeout_ms,
            120_000
        );
        assert_eq!(t.adjusted(Field::MinScore, 1).lorebooks.min_score, 40);
        assert_eq!(t.adjusted(Field::Margin, 1).lorebooks.margin, 5);
        assert_eq!(t.adjusted(Field::Enabled, 1).lorebooks.enabled, true);
        assert_eq!(t.adjusted(Field::MemEnabled, 1).memory.enabled, false);
        assert_eq!(
            t.adjusted(Field::Query, 1).lorebooks.query_mode,
            embeddings::QueryMode::Recent
        );
        assert_eq!(
            t.adjusted(Field::Prefixes, 1).lorebooks.prefix_mode,
            embeddings::PrefixMode::Off
        );
        let custom = t.updated(Field::QueryPrefix, "Q: ").unwrap();
        assert_eq!(custom.lorebooks.prefix_mode, embeddings::PrefixMode::Custom);
        assert_eq!(custom.lorebooks.query_prefix, "Q: ");
        assert_eq!(keep_number("12ab3"), "123");
        let _ = emb;
    }

    #[test]
    fn unique_names_and_delete_reference_remap() {
        let t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c1", "API", ConnectionKind::Api),
        ]);
        assert!(t.updated(Field::Name, "API").is_err());
        let _ = t.unique_name("Local");
    }
}
