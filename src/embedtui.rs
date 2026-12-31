//! `/embedding` (`/embed`): a full-screen manager for embedding connections
//! and the Lorebooks / Vector memory scopes, opened from inside a chat like
//! `/api` and `/lore`.
//!
//! Layout mirrors `/api`: on wide terminals the **Connections** list sits
//! in a left column beside the rest of the form (**Lorebooks**, then
//! **Vector memory**, each with a `< >` selector over the added
//! connections); on narrow terminals the connections become a stacked
//! segment bar on top and the rest follows below. The selected
//! connection's own settings stay in the Edit-connection modal (`e`).
//! Settings save straight to `~/.config/tarpi/embeddings.yaml`;
//! keyword/word matching remains active whether embeddings are on, off,
//! or failing.

use crate::embeddings::{
    self, ConnectionKind, EmbeddingConfig, EmbeddingConnection, EmbeddingProbe, OnnxDevice,
    OnnxRuntime,
};
use crate::fmttui::{
    draw_multi, multi_edit_key, multi_edit_mouse, multi_edit_tap_text, EditEnd, MultiEdit,
    NumericKind,
};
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

/// Direction of a grid move on the stacked connections bar.
#[derive(Clone, Copy)]
enum GridDir {
    Left,
    Right,
    Up,
    Down,
}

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
    Runtime,
    Device,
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

#[cfg(any(feature = "tract", feature = "onnx"))]
const KINDS: &[ConnectionKind] = &[
    ConnectionKind::Api,
    ConnectionKind::LocalM2v,
    ConnectionKind::LocalOnnx,
];
#[cfg(not(any(feature = "tract", feature = "onnx")))]
const KINDS: &[ConnectionKind] = &[ConnectionKind::Api, ConnectionKind::LocalM2v];

fn onnx_available() -> bool {
    cfg!(any(feature = "tract", feature = "onnx"))
}

fn runtime_choices() -> Vec<OnnxRuntime> {
    let mut choices = Vec::new();
    if OnnxRuntime::Tract.supported() {
        choices.push(OnnxRuntime::Tract);
    }
    if OnnxRuntime::Ort.supported() {
        choices.push(OnnxRuntime::Ort);
    }
    choices
}

/// Normalized status shown for either local backend in the connection editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalModelInfo {
    dims: usize,
    size: u64,
}

struct Tui {
    cfg: Input,
    emb: EmbeddingConfig,
    save_root: Option<crate::config::StorageRoot>,
    /// Selected connection (highlighted in the Connections group and edited below it).
    cur: usize,
    rows: Vec<Row>,
    sel: usize,
    /// Scroll offset within the rest-of-form rows (everything below the
    /// Connections group).
    scroll: usize,
    follow: bool,
    /// Where the rest-of-form rows were drawn (for the mouse).
    rows_rect: Rect,
    /// Where the connections column/bar was drawn (wide list or stacked
    /// block), for the mouse.
    conn_rect: Rect,
    /// First visible item in the wide connections column (below its
    /// header), for mouse mapping.
    conn_list_start: usize,
    /// Clickable connection segments of the stacked (narrow) bar:
    /// rect + connection index (`None` = the `+ new` segment).
    conn_segments: Vec<(Rect, Option<usize>)>,
    /// Keyboard focus area: `true` = the Connections list/bar (the
    /// default — selection starts there); `false` = the rest of the
    /// form. Tab is the only way across: arrows, Home/End and paging
    /// stay within the focused area (like `/api`), so Down from the
    /// last connection never spills into Lorebooks.
    focus_list: bool,
    edit: Option<(Box<MultiEdit>, Field)>,
    modal: Modal,
    status: Option<(String, bool)>,
    local_status: Option<Result<LocalModelInfo, String>>,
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
            conn_rect: Rect::default(),
            conn_list_start: 0,
            conn_segments: Vec::new(),
            focus_list: true,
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
            Some(c) if c.kind == ConnectionKind::LocalM2v => Some(
                crate::localm2v::validate(&c.model_path).map(|i| LocalModelInfo {
                    dims: i.dims,
                    size: i.size,
                }),
            ),
            Some(c) if c.kind == ConnectionKind::LocalOnnx => Some(
                embeddings::validate_onnx_model(&c.model_path, c.onnx_device, c.runtime)
                    .map(|(dims, size)| LocalModelInfo { dims, size }),
            ),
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
        for (i, c) in self.emb.connections.iter().enumerate() {
            rows.push(Row::Connection(i));
            let _ = c;
        }
        if self.emb.connections.is_empty() {
            rows.push(Row::Note(
                "No connections yet — press Enter on + new or n to add one.".to_string(),
            ));
        }
        rows.push(Row::NewConnection);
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
            "LocalM2v models are user-supplied .m2v files; tarpi does not download models.".to_string(),
        ));
        if onnx_available() {
            rows.push(Row::Note(
                "LocalOnnx models are user-supplied ONNX directories/files (.onnx, tokenizer.json, optional config.json / 1_Pooling/config.json).".to_string(),
            ));
        }
        self.rows = rows;
        if self.sel >= self.rows.len() || !is_selectable(&self.rows[self.sel]) {
            self.sel = self.fallback_row();
        }
    }

    /// Index of the blank row separating the Connections group from the
    /// rest of the form (or the row count when there is none).
    fn conn_group_end(&self) -> usize {
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Blank))
            .unwrap_or(self.rows.len())
    }

    /// First row of the rest-of-form group (Lorebooks onward).
    fn rest_start(&self) -> usize {
        let end = self.conn_group_end();
        if end < self.rows.len() {
            end + 1
        } else {
            end
        }
    }

    /// Unified row index of the first selectable entry in the
    /// Connections list (the first connection, or `+ new` when empty).
    fn first_selectable(&self) -> usize {
        self.rows.iter().position(is_selectable).unwrap_or(0)
    }

    /// Unified row indices of the rest-of-form fields (Lorebooks on).
    fn form_nav_rows(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::Field(_)))
            .map(|(i, _)| i)
            .collect()
    }

    /// The selectable rows of the focused area (Connections list while
    /// it has focus, otherwise the rest of the form). Keyboard movement
    /// never leaves this set; Tab crosses between areas.
    fn area_nav_rows(&self) -> Vec<usize> {
        if self.focus_list {
            self.conn_nav_rows()
        } else {
            self.form_nav_rows()
        }
    }

    /// Where selection lands when its row vanishes: the top of the
    /// focused area.
    fn fallback_row(&self) -> usize {
        self.area_nav_rows().first().copied().unwrap_or(0)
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

    /// Step within the focused area only, clamped at both ends: Down
    /// from the last connection stays put (Tab reaches the form), and
    /// Up from the first form field stays put (Tab reaches the list).
    fn move_selection(&mut self, dir: i64) {
        let nav = self.area_nav_rows();
        if nav.is_empty() {
            return;
        }
        let at = nav.iter().position(|&r| r == self.sel).unwrap_or_else(|| {
            if dir >= 0 {
                0
            } else {
                nav.len() - 1
            }
        });
        let next = (at as i64 + dir.signum()).clamp(0, nav.len() as i64 - 1) as usize;
        self.set_selection(nav[next]);
    }

    /// Unified row indices of the connections entries (each connection,
    /// then `+ new` at the end) — the stops when the list has focus.
    fn conn_nav_rows(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::NewConnection | Row::Connection(_)))
            .map(|(i, _)| i)
            .collect()
    }

    /// The stacked (narrow) connections bar is showing (segments drawn).
    fn stacked_list(&self) -> bool {
        !self.conn_segments.is_empty()
    }

    /// Step within the connections entries only (wide list focus),
    /// clamped at both ends.
    fn list_step(&mut self, dir: i64) {
        let nav = self.conn_nav_rows();
        if nav.is_empty() {
            return;
        }
        let at = nav.iter().position(|&r| r == self.sel).unwrap_or_else(|| {
            let cur_row = self.connection_row(self.cur).unwrap_or(usize::MAX);
            nav.iter().position(|&r| r == cur_row).unwrap_or(0)
        });
        let next = (at as i64 + dir.signum()).clamp(0, nav.len() as i64 - 1) as usize;
        self.set_selection(nav[next]);
    }

    /// Grid navigation on the stacked connections bar: Left/Right step
    /// through the segments in reading order (wrapping, `+ new`
    /// included), Up/Down jump to the nearest segment in the row
    /// above/below (wrapping; single-row falls back to Left/Right) —
    /// the same rules as `/api`'s bar.
    fn move_conn_grid(&mut self, dir: GridDir) {
        if self.conn_rect.width == 0 {
            return;
        }
        let seg_rows = emb_conn_segment_rows(self, self.conn_rect.width as usize);
        let new_row = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::NewConnection));
        // (row, x offset, unified row index) in reading order.
        let mut pos: Vec<(usize, u16, usize)> = Vec::new();
        for (r, row) in seg_rows.iter().enumerate() {
            for (x, _, idx, _) in row {
                let unified = match idx {
                    Some(ci) => self.connection_row(*ci),
                    None => new_row,
                };
                if let Some(u) = unified {
                    pos.push((r, *x, u));
                }
            }
        }
        if pos.is_empty() {
            return;
        }
        let Some(cur_at) = pos.iter().position(|(_, _, u)| *u == self.sel) else {
            return;
        };
        let (cur_row, cur_x, _) = pos[cur_at];
        let nearest_in_row = |r: usize| -> Option<usize> {
            pos.iter()
                .filter(|(pr, _, _)| *pr == r)
                .min_by_key(|(_, x, _)| (x.abs_diff(cur_x), *x))
                .map(|(_, _, u)| *u)
        };
        let last_row = pos.last().map(|(r, _, _)| *r).unwrap_or(0);
        let target = match dir {
            GridDir::Left => pos[(cur_at + pos.len() - 1) % pos.len()].2,
            GridDir::Right => pos[(cur_at + 1) % pos.len()].2,
            GridDir::Down => {
                let t = nearest_in_row(cur_row + 1)
                    .or_else(|| nearest_in_row(0))
                    .unwrap_or(self.sel);
                if t == self.sel {
                    pos[(cur_at + 1) % pos.len()].2
                } else {
                    t
                }
            }
            GridDir::Up => {
                let t = nearest_in_row(cur_row.saturating_sub(1))
                    .filter(|_| cur_row > 0)
                    .or_else(|| nearest_in_row(last_row))
                    .unwrap_or(self.sel);
                if t == self.sel {
                    pos[(cur_at + pos.len() - 1) % pos.len()].2
                } else {
                    t
                }
            }
        };
        if target != self.sel {
            self.set_selection(target);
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

    fn apply(&mut self, next: EmbeddingConfig) -> bool {
        match self.save(next) {
            Ok(()) => {
                self.say("embedding settings saved", false);
                true
            }
            Err(e) => {
                self.say(format!("could not save embeddings: {e}"), true);
                false
            }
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

    fn add_connection(&mut self, kind: ConnectionKind) -> bool {
        let base = match kind {
            ConnectionKind::Api => "API",
            ConnectionKind::LocalM2v => "LocalM2v",
            ConnectionKind::LocalOnnx => "LocalOnnx",
        };
        let was_empty = self.emb.connections.is_empty();
        let c = EmbeddingConnection {
            id: EmbeddingConnection::new_id(),
            name: self.unique_name(base),
            kind,
            runtime: OnnxRuntime::default(),
            ..EmbeddingConnection::default()
        };
        let id = c.id.clone();
        let mut next = self.emb.clone();
        next.connections.push(c);
        // Select the first connection. Later additions leave valid, empty
        // (first-connection fallback) or explicit off selectors alone, only
        // repairing stale ids.
        let stale = |current: &str, connections: &[EmbeddingConnection]| {
            !current.trim().is_empty()
                && !current
                    .trim()
                    .eq_ignore_ascii_case(embeddings::CONNECTION_OFF)
                && !connections.iter().any(|x| x.id == current)
        };
        if next.lorebooks.connection.is_empty() && was_empty
            || stale(&next.lorebooks.connection, &next.connections)
        {
            next.lorebooks.connection = id.clone();
        }
        if next.memory.connection.is_empty() && was_empty
            || stale(&next.memory.connection, &next.connections)
        {
            next.memory.connection = id;
        }
        if !self.apply(next) {
            return false;
        }
        self.cur = self.emb.connections.len() - 1;
        self.status = Some(("new connection added".to_string(), false));
        self.refresh_local_status();
        self.focus_list = true;
        self.rebuild_rows();
        self.sel = self
            .connection_row(self.cur)
            .unwrap_or_else(|| self.first_selectable());
        true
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
        if !self.apply(next) {
            return;
        }
        self.cur = self.cur.min(self.emb.connections.len().saturating_sub(1));
        self.status = Some((format!("deleted '{}'", gone.name), false));
        self.refresh_local_status();
        self.focus_list = true;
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
            ConnectionKind::LocalM2v => {
                vec![Field::Name, Field::ModelPath, Field::ModelStatus]
            }
            ConnectionKind::LocalOnnx => {
                vec![
                    Field::Name,
                    Field::ModelPath,
                    Field::Runtime,
                    Field::Device,
                    Field::ModelStatus,
                ]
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
            Field::Runtime => "Runtime",
            Field::Device => "Device",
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
            Field::ModelPath => "Path to a user-supplied .m2v Model2Vec file (LocalM2v) or an ONNX model file/directory (LocalOnnx; tokenizer.json and optional config.json / 1_Pooling/config.json are found beside it). ~ is expanded. tarpi does not download models. Enter edits it.",
            Field::Runtime => "Inference runtime for LocalOnnx: Tract is pure Rust (CPU via tract, GPU via tract-wgpu). ONNX Runtime uses the official ONNX Runtime library with a mature CPU path and, on supported desktop targets, the WebGPU GPU provider. Not every target ships ONNX Runtime; unsupported choices report a clear error. Left / Right switches it.",
            Field::Device => "Compute device for LocalOnnx: CPU uses CPU kernels; GPU uses WebGPU (Vulkan, Metal or Direct3D 12) via the selected Runtime (tract-wgpu or ONNX Runtime WebGPU). GPU requires a compatible device/driver; the ONNX Runtime GPU path is the more reliable one on desktop. On Android/Termux, Tract GPU uses Vulkan automatically (the system driver, or Turnip when installed). Left / Right switches it.",
            Field::ModelStatus => "Local model check: ready shows dimensions and size from the header/metadata; the full model is loaded and verified on first use or when tested with t.",
            Field::Enabled => "On: match lorebook entries by meaning through the selected connection, alongside their normal keys. Off: keyword matching only. Left / Right switches it.",
            Field::LoreConn => "Connection used for Lorebooks. Left / Right cycles through the added connections (no manual input).",
            Field::Query => "Latest message: embed the latest chat message (continue uses the assistant message being continued; empty send uses the last character message). Recent window: use the older scan-depth window fallback. Left / Right switches it.",
            Field::Prefixes => "Auto: apply known model-family query/document prefixes for Api connections (E5, Nomic, Qwen3; none for BGE-M3/OpenAI/LocalM2v/LocalOnnx). Off: none. Custom: use the two prefix rows. Left / Right switches it.",
            Field::QueryPrefix => "Text prepended to the query before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
            Field::EntryPrefix => "Text prepended to every entry/chunk before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
            Field::InputType => "Auto: send input_type on OpenRouter for models that use it (search_query/search_document for Cohere, Gemini and Voyage; query/document for Perplexity v2). On: always send it. Off: never send it. Not used by LocalM2v/LocalOnnx connections. Left / Right switches it.",
            Field::MinScore => "Absolute cosine-similarity cutoff in percent (0-100) used when Relative margin is 0. Default 35. 0 disables absolute threshold matching. Left / Right steps by 5, Enter types a number.",
            Field::Margin => "Relative margin in percentage points. 0: use Min score as an absolute cutoff. Above 0: anchor on the best entry and accept entries within this many points of it (Min score is ignored). Left / Right steps by 5, Enter types a number.",
            Field::Results => "At most this many semantic-only lorebook entries a book may add to one prompt. Entries that match by key are still always included. Left / Right steps by 1, Enter types a number.",
            Field::TimeoutMs => "How long one embeddings request may take, in milliseconds (100 to 120000). On timeout or error tarpi falls back to keyword matching. Not used by LocalM2v/LocalOnnx connections.",
            Field::MemEnabled => "On: vector memory recall compares messages by meaning through the selected connection, independently of Lorebooks Enabled. Embeddings replace word matching; they are never combined. Off, or on error/timeout, it falls back to offline word matching. Results, Skip, Match, Depth, Role and Template stay in /memory. Left / Right switches it.",
            Field::MemConn => "Connection used for Vector memory. Left / Right cycles through the added connections (no manual input).",
            Field::MemTimeoutMs => "How long one vector memory embeddings request may take, in milliseconds (100 to 120000). Always independent of the Lorebooks timeout. Not used by LocalM2v/LocalOnnx connections.",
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
            Field::InputType => {
                let lore = self.scope_connection(Scope::Lorebooks);
                let memory = self.scope_connection(Scope::Memory);
                (lore.is_some() || memory.is_some())
                    && lore.into_iter().chain(memory).all(|c| c.kind.is_local())
            }
            Field::TimeoutMs => self
                .scope_connection(Scope::Lorebooks)
                .is_some_and(|c| c.kind.is_local()),
            Field::MemTimeoutMs => self
                .scope_connection(Scope::Memory)
                .is_some_and(|c| c.kind.is_local()),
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
                if conn.is_some_and(|c| c.kind.is_local()) {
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
            Field::Runtime => conn
                .map(|c| {
                    let label = if c.runtime.supported() {
                        c.runtime.label().to_string()
                    } else {
                        format!("{} (unavailable)", c.runtime.label())
                    };
                    (arrows(&label), false)
                })
                .unwrap_or_else(|| ("(none)".to_string(), true)),
            Field::Device => conn
                .map(|c| {
                    let label = if c.onnx_device == OnnxDevice::Gpu && !c.runtime.gpu_supported() {
                        "GPU (unavailable)".to_string()
                    } else {
                        c.onnx_device.label().to_string()
                    };
                    (arrows(&label), false)
                })
                .unwrap_or_else(|| ("(none)".to_string(), true)),
            Field::ModelStatus => {
                let Some(c) = conn else {
                    return ("(none)".to_string(), true);
                };
                if !c.kind.is_local() {
                    return ("(Api connection)".to_string(), true);
                }
                if c.model_path.trim().is_empty() {
                    return ("missing: set model file".to_string(), true);
                }
                match &self.local_status {
                    Some(Ok(info)) => (
                        if info.dims == 0 {
                            format!(
                                "ready · dims unknown · {:.1} MiB",
                                info.size as f64 / (1024.0 * 1024.0)
                            )
                        } else {
                            format!(
                                "ready · {} dims · {:.1} MiB",
                                info.dims,
                                info.size as f64 / (1024.0 * 1024.0)
                            )
                        },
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
                            .is_some_and(|c| c.kind.is_local())
                        {
                            ("auto: (none for LocalM2v/LocalOnnx)".to_string(), true)
                        } else {
                            (format!("auto: {shown}"), false)
                        }
                    }
                }
            }
            Field::InputType => {
                if self.field_locked(f) {
                    ("Auto (not used by LocalM2v/LocalOnnx)".to_string(), true)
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
                    ("not used by LocalM2v/LocalOnnx".to_string(), true)
                } else {
                    (arrows(&format!("{} ms", emb.lorebooks.timeout_ms)), false)
                }
            }
            Field::MemTimeoutMs => {
                if self.field_locked(f) {
                    ("not used by LocalM2v/LocalOnnx".to_string(), true)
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
            Field::Runtime => {
                let choices = runtime_choices();
                if let (Some(c), false) = (next.connections.get_mut(self.cur), choices.is_empty()) {
                    c.runtime = cycle(&choices, c.runtime, dir);
                }
            }
            Field::Device => {
                if let Some(c) = next.connections.get_mut(self.cur) {
                    c.onnx_device = cycle(&[OnnxDevice::Cpu, OnnxDevice::Gpu], c.onnx_device, dir);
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
            | Field::Runtime
            | Field::Device => {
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
            Field::Runtime
            | Field::Device
            | Field::ModelStatus
            | Field::Enabled
            | Field::LoreConn
            | Field::Query
            | Field::Prefixes
            | Field::InputType
            | Field::MemEnabled
            | Field::MemConn => return,
        };
        let mut m = MultiEdit::open(&self.cfg, text, true);
        // The numeric fields here (Percents, results, timeouts) are whole
        // numbers, 0 or more: digits only.
        if numeric_field(f) {
            m.set_numeric(Some(NumericKind::UnsignedInt));
        }
        // A connection field in the Edit-connection modal opens ready to
        // type even with the vim modes on (like /api's text fields):
        // INSERT mode with the cursor at the very end, instead of the
        // NORMAL-at-start a MultiEdit otherwise opens with.
        if m.input.vim_enabled()
            && matches!(
                f,
                Field::Name | Field::Url | Field::ApiKey | Field::Model | Field::ModelPath
            )
        {
            m.input.cursor = m.input.len_chars();
            m.input.enter_insert();
        }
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
            Field::Runtime
            | Field::Device
            | Field::ModelStatus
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
                        if self.apply(next) {
                            if field == Field::ModelPath {
                                self.refresh_local_status();
                            }
                            if matches!(self.modal, Modal::EditConnection { .. }) {
                                self.rebuild_rows();
                            }
                        } else {
                            let note = self
                                .status
                                .as_ref()
                                .map(|(msg, _)| msg.clone())
                                .unwrap_or_else(|| "could not save embedding settings".to_string());
                            m.note = Some((note, true));
                            self.edit = Some((Box::new(m), field));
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
            ConnectionKind::LocalM2v | ConnectionKind::LocalOnnx => {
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
            // Tab is the only way between the Connections list/bar and
            // the rest of the form (like /api); arrows never cross.
            // Into the list: selection jumps to the current connection
            // (or `+ new`); into the form: to its first field.
            KeyCode::Tab | KeyCode::BackTab if !ctrl && !alt => {
                self.focus_list = !self.focus_list;
                let target = if self.focus_list {
                    self.connection_row(self.cur).or_else(|| {
                        self.rows
                            .iter()
                            .position(|r| matches!(r, Row::NewConnection))
                    })
                } else {
                    self.form_nav_rows().first().copied()
                };
                if let Some(i) = target {
                    self.sel = i;
                    self.follow = true;
                    self.after_selection();
                }
            }
            KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                if self.focus_list && self.stacked_list() {
                    self.move_conn_grid(GridDir::Up);
                } else if self.focus_list {
                    self.list_step(-1);
                } else {
                    self.move_selection(-1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                if self.focus_list && self.stacked_list() {
                    self.move_conn_grid(GridDir::Down);
                } else if self.focus_list {
                    self.list_step(1);
                } else {
                    self.move_selection(1);
                }
            }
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
                if let Some(&idx) = self.area_nav_rows().first() {
                    self.set_selection(idx);
                }
            }
            KeyCode::End => {
                if let Some(&idx) = self.area_nav_rows().last() {
                    self.set_selection(idx);
                }
            }
            KeyCode::Enter if self.focus_list => match self.rows.get(self.sel).cloned() {
                Some(Row::NewConnection) => self.begin_action(),
                Some(Row::Connection(i)) => {
                    self.cur = i;
                    self.cancel_test();
                    self.status = None;
                    self.refresh_local_status();
                    self.modal = Modal::EditConnection { sel: 0 };
                }
                _ => self.begin_action(),
            },
            KeyCode::Enter => self.begin_action(),
            KeyCode::Left | KeyCode::Char('h')
                if !ctrl && !alt && self.focus_list && self.stacked_list() =>
            {
                self.move_conn_grid(GridDir::Left)
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ')
                if !ctrl && !alt && self.focus_list && self.stacked_list() =>
            {
                self.move_conn_grid(GridDir::Right)
            }
            KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt && self.focus_list => {
                self.list_step(-1)
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ')
                if !ctrl && !alt && self.focus_list =>
            {
                self.list_step(1)
            }
            KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') if !ctrl && !alt => {
                self.adjust(1)
            }
            _ => {}
        }
    }

    fn adjust_modal_selector(&mut self, field: Field, dir: i64) {
        let mut next = self.emb.clone();
        if let Some(c) = next.connections.get_mut(self.cur) {
            match field {
                Field::Runtime => {
                    let choices = runtime_choices();
                    if !choices.is_empty() {
                        c.runtime = cycle(&choices, c.runtime, dir);
                    }
                }
                Field::Device => {
                    c.onnx_device = cycle(&[OnnxDevice::Cpu, OnnxDevice::Gpu], c.onnx_device, dir);
                }
                _ => return,
            }
        }
        let _ = self.apply(next);
        self.refresh_local_status();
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
                    KeyCode::Char('3') if KINDS.len() > 2 => self.modal = Modal::PickKind(2),
                    KeyCode::Enter => {
                        let kind = KINDS[sel];
                        self.modal = Modal::None;
                        if self.add_connection(kind) {
                            self.modal = Modal::EditConnection { sel: 0 };
                        }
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
                    KeyCode::Left | KeyCode::Char('h') => {
                        if let Some(f) = fields.get(sel).copied() {
                            if matches!(f, Field::Runtime | Field::Device) {
                                self.adjust_modal_selector(f, -1);
                            }
                        }
                    }
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                        if let Some(f) = fields.get(sel).copied() {
                            if matches!(f, Field::Runtime | Field::Device) {
                                self.adjust_modal_selector(f, 1);
                            }
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(f) = fields.get(sel).copied() {
                            if matches!(f, Field::Runtime | Field::Device) {
                                self.adjust_modal_selector(f, 1);
                            } else if f != Field::ModelStatus {
                                self.begin_edit_field(f);
                            }
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.modal = Modal::None;
                        self.focus_list = true;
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
            MouseEventKind::Down(MouseButton::Left) => {
                // Stacked (narrow) bar: hit-test the drawn segments.
                let segment = self
                    .conn_segments
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .map(|(_, idx)| *idx);
                let row = if let Some(idx) = segment {
                    match idx {
                        Some(ci) => self.connection_row(ci),
                        None => self
                            .rows
                            .iter()
                            .position(|r| matches!(r, Row::NewConnection)),
                    }
                } else if self.conn_rect.contains(pos) && self.conn_segments.is_empty() {
                    // Wide column: header fixed on top, items windowed by
                    // `conn_list_start` (connections, then `+ new` last).
                    // Ignore the header and especially the empty space below
                    // the items: row indices continue into the rest of the
                    // form, which must not be clickable through this column.
                    let rel = (m.row - self.conn_rect.y) as usize;
                    let split = self.conn_group_end();
                    if rel == 0 {
                        None
                    } else {
                        let idx = self.conn_list_start + rel;
                        (idx < split).then_some(idx)
                    }
                } else if self.rows_rect.contains(pos) {
                    Some(self.rest_start() + self.scroll + (m.row - self.rows_rect.y) as usize)
                } else {
                    None
                };
                if let Some(r) = row {
                    if r < self.rows.len() && is_selectable(&self.rows[r]) {
                        let was = self.sel == r;
                        self.status = None;
                        // The clicked area takes keyboard focus, so
                        // arrows continue from the click and Tab
                        // crosses to the other area.
                        self.focus_list =
                            matches!(self.rows[r], Row::NewConnection | Row::Connection(_));
                        self.set_selection(r);
                        if was {
                            self.begin_action();
                        }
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
                if onnx_available() {
                    "Add a new embedding connection (Api, LocalM2v or LocalOnnx). Enter or n opens the kind picker.".to_string()
                } else {
                    "Add a new embedding connection (Api or LocalM2v). Enter or n opens the kind picker.".to_string()
                }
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

impl Tui {
    /// One form row drawn into `rect` at column width `w`.
    fn draw_row(&self, f: &mut Frame, rect: Rect, i: usize, w: usize) {
        let selected = i == self.sel && self.modal == Modal::None;
        match &self.rows[i] {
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
                let style = Style::default().fg(theme::muted());
                let line = Line::from(Span::styled("  + new", style));
                let mut button = Button::row(line)
                    .selected(selected)
                    .hovered(self.modal == Modal::None && is_hovered(rect, self.hover));
                button.render(f, rect);
            }
            Row::Connection(ci) => {
                let Some(c) = self.emb.connections.get(*ci) else {
                    return;
                };
                let in_use =
                    self.emb.lorebooks.connection == c.id || self.emb.memory.connection == c.id;
                let (marker, marker_style) = if in_use {
                    ("* ", Style::default().fg(theme::success()))
                } else {
                    ("  ", Style::default())
                };
                let text = c.name.clone();
                let style = if selected || *ci == self.cur {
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
                    .hovered(self.modal == Modal::None && is_hovered(rect, self.hover));
                button.render(f, rect);
            }
            Row::Field(fld) => {
                let mut button = Button::row(self.field_line(*fld, selected, w))
                    .selected(selected)
                    .hovered(self.modal == Modal::None && is_hovered(rect, self.hover));
                button.render(f, rect);
            }
        }
    }
}

/// One segment of the stacked connections bar: (x offset, padded text,
/// connection index or `None` for `+ new`, in-use marker).
type EmbSeg = (u16, String, Option<usize>, bool);

/// Lay the connections out as wrapping segments for narrow terminals
/// (the same stacked bar as `/api`).
fn emb_conn_segment_rows(t: &Tui, inner_w: usize) -> Vec<Vec<EmbSeg>> {
    let mut rows: Vec<Vec<EmbSeg>> = vec![Vec::new()];
    let mut x = 0usize;
    let push = |rows: &mut Vec<Vec<EmbSeg>>, x: &mut usize, text: String, idx, active| {
        let seg_w = text.chars().count();
        if *x > 0 && *x + 1 + seg_w > inner_w {
            rows.push(Vec::new());
            *x = 0;
        }
        rows.last_mut()
            .unwrap()
            .push((*x as u16, text, idx, active));
        *x += seg_w + 1;
    };
    for (i, c) in t.emb.connections.iter().enumerate() {
        let in_use = t.emb.lorebooks.connection == c.id || t.emb.memory.connection == c.id;
        let marker = if in_use { "*" } else { " " };
        let text = clip(&format!(" {}{} ", marker, c.name), inner_w.max(1));
        push(&mut rows, &mut x, text, Some(i), in_use);
    }
    push(
        &mut rows,
        &mut x,
        clip(" + new ", inner_w.max(1)),
        None,
        false,
    );
    rows
}

/// The stacked connections block: a "Connections" header plus segment
/// rows (windowed around the selected connection when they don't fit).
fn draw_conn_stacked(f: &mut Frame, t: &mut Tui, block: Rect, seg_rows: &[Vec<EmbSeg>]) {
    t.conn_segments.clear();
    f.render_widget(
        Paragraph::new(Span::styled(
            "Connections",
            Style::default()
                .fg(theme::muted())
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(block.x, block.y, block.width, 1),
    );
    let cap = block.height.saturating_sub(1) as usize;
    if cap == 0 || seg_rows.is_empty() {
        return;
    }
    let total = seg_rows.len();
    let cur_row = seg_rows
        .iter()
        .position(|r| r.iter().any(|s| s.2 == Some(t.cur)))
        .unwrap_or(0);
    let start = if total <= cap {
        0
    } else {
        cur_row
            .saturating_sub(cap.saturating_sub(1) / 2)
            .min(total - cap)
    };
    for (vi, row) in seg_rows.iter().skip(start).take(cap).enumerate() {
        let y = block.y + 1 + vi as u16;
        for (off, text, idx, in_use) in row {
            let rect = Rect::new(
                block.x + *off,
                y,
                (text.chars().count() as u16).min(block.width),
                1,
            );
            let seg_row = match idx {
                Some(ci) => t.connection_row(*ci),
                None => t.rows.iter().position(|r| matches!(r, Row::NewConnection)),
            };
            let selected = seg_row == Some(t.sel);
            let style = if selected || *idx == Some(t.cur) {
                Style::default().add_modifier(Modifier::BOLD)
            } else if idx.is_none() {
                Style::default().fg(theme::muted())
            } else if *in_use {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::fg())
            };
            let mut button = Button::row(Line::from(Span::styled(text.clone(), style)))
                .selected(selected && t.modal == Modal::None)
                .hovered(t.modal == Modal::None && is_hovered(rect, t.hover));
            button.render(f, rect);
            t.conn_segments.push((rect, *idx));
        }
    }
}

/// The wide connections column: fixed header, items windowed around the
/// selected row. The connections come first, `+ new` last.
fn draw_conn_group_wide(f: &mut Frame, t: &mut Tui, la: Rect, split: usize) {
    f.render_widget(
        Paragraph::new(Span::styled(
            "Connections",
            Style::default()
                .fg(theme::muted())
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(la.x, la.y, la.width, 1),
    );
    let total = split.saturating_sub(1);
    let visible = la.height.saturating_sub(1) as usize;
    let sel_item = if t.sel >= 1 && t.sel < split {
        Some(t.sel - 1)
    } else {
        None
    };
    let start = if visible == 0 || total <= visible {
        0
    } else {
        sel_item.map(|s| s.min(total - visible)).unwrap_or(0)
    };
    t.conn_list_start = start;
    for vi in 0..visible {
        let i = 1 + start + vi;
        if i >= split {
            break;
        }
        let y = la.y + 1 + vi as u16;
        t.draw_row(f, Rect::new(la.x, y, la.width, 1), i, la.width as usize);
    }
}

/// The rest of the form (Lorebooks, Vector memory) in `area`, scrolled
/// by `t.scroll` over the rest rows only.
fn draw_rest_rows(f: &mut Frame, t: &mut Tui, area: Rect, rest_start: usize) {
    let h = area.height as usize;
    let w = area.width as usize;
    let rest_len = t.rows.len().saturating_sub(rest_start);
    let mapped = t.sel.saturating_sub(rest_start);
    let mut first = mapped;
    if first > 0
        && matches!(
            t.rows.get(rest_start + first - 1),
            Some(Row::Header(_) | Row::Blank)
        )
    {
        first -= 1;
    }
    if first > 0
        && matches!(
            t.rows.get(rest_start + first - 1),
            Some(Row::Header(_) | Row::Blank)
        )
    {
        first -= 1;
    }
    keep_row_visible(t.follow, &mut t.scroll, mapped, first, rest_len, h);
    let end = (t.scroll + h).min(rest_len);
    for vi in t.scroll..end {
        let y = area.y + (vi - t.scroll) as u16;
        t.draw_row(f, Rect::new(area.x, y, area.width, 1), rest_start + vi, w);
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

    // ---- body: wide terminals put Connections in a left column beside
    // the rest of the form; narrow ones stack it as a segment bar on top
    // (the same responsive pattern as /api).
    let body = chunks[2];
    let inner = Rect::new(
        body.x + 1,
        body.y,
        body.width.saturating_sub(2),
        body.height,
    );
    if t.rows.is_empty() {
        return;
    }
    let split = t.conn_group_end();
    let rest_start = t.rest_start();
    t.conn_segments.clear();
    let rest_area = if inner.width >= 65 {
        let parts = Layout::horizontal([
            Constraint::Length(22),
            Constraint::Length(2),
            Constraint::Min(30),
        ])
        .split(inner);
        t.conn_rect = parts[0];
        draw_conn_group_wide(f, t, parts[0], split);
        parts[2]
    } else if inner.height == 0 || inner.width == 0 {
        t.conn_rect = Rect::default();
        inner
    } else {
        let seg_rows = emb_conn_segment_rows(t, inner.width as usize);
        let need = seg_rows.len() + 1; // header + segment rows
                                       // Leave at least one rest row when the body allows it.
        let conn_h = need
            .min((inner.height as usize).saturating_sub(1).max(1))
            .min(inner.height as usize) as u16;
        let block = Rect::new(inner.x, inner.y, inner.width, conn_h.max(1));
        t.conn_rect = block;
        draw_conn_stacked(f, t, block, &seg_rows);
        // A blank row between the bar and the rest, when the body has
        // room for it plus a few rest rows (as in /api).
        let spacer = if inner.height.saturating_sub(conn_h) >= 4 {
            1
        } else {
            0
        };
        Rect::new(
            inner.x,
            inner.y + conn_h + spacer,
            inner.width,
            inner.height.saturating_sub(conn_h + spacer),
        )
    };
    t.rows_rect = rest_area;
    draw_rest_rows(f, t, rest_area, rest_start);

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
            " ↑↓ select  Tab form  e edit  d delete  n new  t test  q quit"
        } else if t.focus_list {
            " ↑↓←→ connections  Enter new  Tab form  t test  q quit"
        } else {
            " ↑↓ select  Tab connections  Enter edit/toggle  ←→ change  n new  d delete  t test  q quit"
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
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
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
            tap_keyboard: false,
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
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if let Some((edit, _)) = &self.t.edit {
                if multi_edit_tap_text(edit, m) {
                    self.tap_keyboard = true;
                }
            }
        }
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

    /// Whether a mouse press hit the open text window since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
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
            model_path: if kind == ConnectionKind::LocalM2v {
                "/tmp/model.m2v".to_string()
            } else if kind == ConnectionKind::LocalOnnx {
                "/tmp/onnx-model".to_string()
            } else {
                String::new()
            },
            onnx_device: OnnxDevice::Cpu,
            runtime: OnnxRuntime::default(),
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

    fn screen_text_size(t: &mut Tui, w: u16, h: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(w, h);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, t)).unwrap();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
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
    fn opens_with_side_by_side_connections_and_rest_groups() {
        let mut t = open();
        let text = screen_text(&mut t);
        assert!(text.contains("Embeddings"), "{text}");
        assert!(text.contains("Connections"), "{text}");
        assert!(text.contains("+ new"), "{text}");
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("* API")),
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
            text.contains("LocalM2v models are user-supplied .m2v"),
            "{text}"
        );
        if onnx_available() {
            assert!(
                text.contains("LocalOnnx models are user-supplied ONNX"),
                "{text}"
            );
        } else {
            assert!(
                !text.contains("LocalOnnx models are user-supplied"),
                "{text}"
            );
        }
        let lines: Vec<&str> = text.lines().collect();
        let row = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing row {needle}: {text}"))
        };
        // Wide layout: Connections column beside the rest of the form.
        assert_eq!(
            row("Connections"),
            row("Lorebooks"),
            "headers share a screen row side by side:\n{text}"
        );
        assert!(
            row("* API") < row("+ new"),
            "+ new sits at the end of the list"
        );
        assert!(row("Lorebooks") < row("Vector memory"));
        // Selected connection row shows the edit hint; + new does not.
        assert!(text.contains("e edit"), "{text}");
        t.on_key(key(KeyCode::End));
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::NewConnection)),
            "End in list focus lands on + new at the end"
        );
        let text = screen_text(&mut t);
        assert!(!text.contains("e edit"), "{text}");
    }

    #[test]
    fn narrow_terminal_stacks_connections_bar_above_the_form() {
        let mut t = open_with(vec![
            conn("c1", "API", ConnectionKind::Api),
            conn("c2", "LocalOne", ConnectionKind::LocalM2v),
        ]);
        let text = screen_text_size(&mut t, 44, 18);
        assert!(text.contains("Connections"), "{text}");
        assert!(text.contains("API"), "{text}");
        assert!(text.contains("LocalOne"), "{text}");
        assert!(text.contains("+ new"), "{text}");
        assert!(text.contains("Lorebooks"), "rest of form below:\n{text}");
        assert!(text.contains("Enabled"), "{text}");
        assert!(!t.conn_segments.is_empty(), "segments recorded for clicks");
        // Connections header above Lorebooks header in the stacked bar.
        let lines: Vec<&str> = text.lines().collect();
        let at = |needle: &str| lines.iter().position(|l| l.contains(needle)).unwrap();
        assert!(at("Connections") < at("Lorebooks"), "{text}");
        // Clicking the second segment selects that connection.
        let seg = t
            .conn_segments
            .iter()
            .find(|(_, idx)| *idx == Some(1))
            .map(|(r, _)| *r)
            .expect("second segment drawn");
        t.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: seg.x + 1,
            row: seg.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(t.cur, 1, "segment click switches the connection");
    }

    #[test]
    fn wide_terminal_left_column_click_selects_connection() {
        let mut t = open_with(vec![
            conn("c1", "Alpha", ConnectionKind::Api),
            conn("c2", "Beta", ConnectionKind::LocalM2v),
        ]);
        let _ = screen_text_size(&mut t, 120, 40);
        assert!(t.conn_rect.width > 0, "wide connections column drawn");
        assert!(t.conn_segments.is_empty(), "no stacked segments when wide");
        // Beta is the second connection row under the header (+ new last).
        let beta_row = t.conn_rect.y + 2;
        t.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: t.conn_rect.x + 2,
            row: beta_row,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(t.cur, 1, "left column click selects Beta");

        // The fixed header and the empty space below the short connection
        // list must not hit rows from the rest of the form.
        let sel = t.sel;
        let focus = t.focus_list;
        for row in [t.conn_rect.y, t.conn_rect.y + 6] {
            t.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: t.conn_rect.x + 2,
                row,
                modifiers: KeyModifiers::NONE,
            });
            assert_eq!(t.cur, 1, "row {row} should not change the connection");
            assert_eq!(t.sel, sel, "row {row} should not select another row");
            assert_eq!(t.focus_list, focus, "row {row} should not move focus");
        }
    }

    #[test]
    fn wide_layout_selector_row_still_adjusts() {
        let mut t = open_with(vec![
            conn("c1", "Mock API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::LocalM2v),
        ]);
        let _ = screen_text_size(&mut t, 100, 30);
        // Tab into the form, then walk to the Lorebooks selector.
        t.on_key(key(KeyCode::Tab));
        while t.field() != Some(Field::LoreConn) {
            t.on_key(key(KeyCode::Down));
        }
        assert_eq!(t.emb.lorebooks.connection, "c1");
        t.on_key(key(KeyCode::Right));
        assert_eq!(
            t.emb.lorebooks.connection, "c2",
            "Right cycles the lorebooks selector to the next connection"
        );
    }

    #[test]
    fn tab_switches_between_connections_and_form() {
        let mut t = open_with(vec![
            conn("c1", "Mock API", ConnectionKind::Api),
            conn("c2", "Local", ConnectionKind::LocalM2v),
        ]);
        let _ = screen_text_size(&mut t, 120, 40);
        // The connections list has focus by default (selection starts
        // there); movement is confined to it.
        assert!(t.focus_list, "connections focus by default");
        assert_eq!(t.cur, 0);
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::Connection(0))),
            "selection starts on the current connection"
        );
        t.on_key(key(KeyCode::Up));
        assert_eq!(t.cur, 0, "Up clamps at the first connection");
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.cur, 1, "Down in list focus moves to the next connection");
        t.on_key(key(KeyCode::Down));
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::NewConnection)),
            "Down from the last connection lands on + new at the end"
        );
        assert_eq!(t.field(), None, "Down never spills into Lorebooks");
        t.on_key(key(KeyCode::Down));
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::NewConnection)),
            "Down clamps at + new, still not Lorebooks"
        );
        t.on_key(key(KeyCode::Right));
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::NewConnection)),
            "Right also clamps in the wide list"
        );
        t.on_key(key(KeyCode::Up));
        assert_eq!(t.cur, 1);
        t.on_key(key(KeyCode::Up));
        assert_eq!(t.cur, 0);
        // Enter in list focus opens the connection editor.
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.modal, Modal::EditConnection { sel: 0 });
        t.on_key(key(KeyCode::Esc));
        assert!(t.focus_list, "closing the editor returns to list focus");
        // Tab is the only way into the form; it lands on the first field.
        t.on_key(key(KeyCode::Tab));
        assert!(!t.focus_list);
        assert_eq!(
            t.field(),
            Some(Field::Enabled),
            "Tab lands on the first form field"
        );
        t.on_key(key(KeyCode::Up));
        assert_eq!(
            t.field(),
            Some(Field::Enabled),
            "Up clamps at the first field"
        );
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.field(), Some(Field::LoreConn));
        // Tab back to the list: selection returns to the current connection.
        t.on_key(key(KeyCode::Tab));
        assert!(t.focus_list);
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::Connection(0))),
            "Tab back lands on the current connection, sel={}",
            t.sel
        );
    }

    #[test]
    fn stacked_bar_navigates_as_a_grid_with_tab_focus() {
        // Six 7-char names at 44 cols lay out 3 per row, 2 rows, then +new:
        //   aaaaaaa bbbbbbb ccccccc
        //   ddddddd eeeeeee fffffff +new
        let names = [
            "aaaaaaa", "bbbbbbb", "ccccccc", "ddddddd", "eeeeeee", "fffffff",
        ];
        let conns: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, n)| conn(&format!("c{}", i + 1), n, ConnectionKind::Api))
            .collect();
        let mut t = open_with(conns);
        let _ = screen_text_size(&mut t, 44, 18);
        assert!(t.stacked_list(), "narrow terminal draws the segment bar");
        assert!(t.focus_list, "the bar has focus by default");
        let press = |t: &mut Tui, code| {
            t.on_key(key(code));
            t.cur
        };
        assert_eq!(press(&mut t, KeyCode::Down), 3, "Down: a → d (same column)");
        assert_eq!(press(&mut t, KeyCode::Right), 4, "Right: d → e");
        assert_eq!(press(&mut t, KeyCode::Up), 1, "Up: e → b");
        assert_eq!(press(&mut t, KeyCode::Char('h')), 0, "h: b → a");
        assert_eq!(press(&mut t, KeyCode::Char('l')), 1, "l: a → b");
        // From b: Down → e (same column), Up → b, Right wraps through
        // the flattened order c → d → e → f → + new.
        assert_eq!(press(&mut t, KeyCode::Down), 4, "Down: b → e");
        assert_eq!(press(&mut t, KeyCode::Up), 1, "Up: e → b");
        assert_eq!(press(&mut t, KeyCode::Right), 2, "Right: b → c");
        assert_eq!(
            press(&mut t, KeyCode::Right),
            3,
            "Right wraps to the next row"
        );
        assert_eq!(press(&mut t, KeyCode::Right), 4);
        assert_eq!(press(&mut t, KeyCode::Right), 5, "Right: e → f");
        t.on_key(key(KeyCode::Right));
        assert!(
            matches!(t.rows.get(t.sel), Some(Row::NewConnection)),
            "Right from the last connection lands on + new, sel={}",
            t.sel
        );
        t.on_key(key(KeyCode::Enter));
        assert_eq!(
            t.modal,
            Modal::PickKind(0),
            "Enter on + new opens the picker"
        );
    }

    #[test]
    fn connection_fields_open_in_insert_at_the_end_with_vim_on() {
        let mut c = conn("c1", "API", ConnectionKind::Api);
        c.url = "http://127.0.0.1:9090/v1".to_string();
        let mut t = open_with(vec![c]);
        assert!(t.cfg.vim_enabled(), "default test config has vim modes on");
        // Open the URL field in the Edit-connection modal.
        t.on_key(key(KeyCode::Char('e')));
        t.on_key(key(KeyCode::Down));
        t.on_key(key(KeyCode::Enter));
        let (m, f) = t.edit.as_ref().expect("url editor");
        assert_eq!(*f, Field::Url);
        assert_eq!(m.input.mode, Mode::Insert, "opens in INSERT with vim on");
        assert_eq!(
            m.input.cursor,
            m.input.len_chars(),
            "cursor at the very end"
        );
        assert_eq!(m.input.cursor, "http://127.0.0.1:9090/v1".chars().count());
        // Typing appends immediately; Enter accepts from INSERT.
        t.on_key(key(KeyCode::Char('x')));
        t.on_key(key(KeyCode::Enter));
        assert!(t.edit.is_none());
        assert_eq!(t.emb.connections[0].url, "http://127.0.0.1:9090/v1x");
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
        t.on_key(key(KeyCode::Tab));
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
            conn("c2", "Local", ConnectionKind::LocalM2v),
        ]);
        // Tab into the form, then down to the Lorebooks selector.
        t.on_key(key(KeyCode::Tab));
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
            conn("c2", "Local", ConnectionKind::LocalM2v),
        ]);
        t.on_key(key(KeyCode::Tab));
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
    fn new_connection_modal_picks_api_or_localm2v_and_autoselects_first() {
        let mut emb = EmbeddingConfig::default();
        emb.connections.clear();
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('n')));
        assert_eq!(t.modal, Modal::PickKind(0));
        let text = screen_text(&mut t);
        assert!(text.contains("New connection: kind"), "{text}");
        assert!(text.contains("  Api"), "{text}");
        assert!(text.contains("  LocalM2v"), "{text}");
        if onnx_available() {
            assert!(text.contains("  LocalOnnx"), "{text}");
        } else {
            assert!(!text.contains("LocalOnnx"), "{text}");
        }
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
        assert!(text.contains("Edit connection · LocalM2v"), "{text}");
        assert_eq!(t.emb.connections.len(), 1);
        assert_eq!(t.emb.connections[0].kind, ConnectionKind::LocalM2v);
        assert_eq!(t.emb.connections[0].name, "LocalM2v");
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
            conn("c2", "Local", ConnectionKind::LocalM2v),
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
            conn("c2", "Local", ConnectionKind::LocalM2v),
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
        // Enter (like e) opens the editor modal; no inline fields.
        t.on_key(key(KeyCode::Enter));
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
        // End picks + new at the end of the list; the e hint is hidden
        // there and e does nothing.
        t.on_key(key(KeyCode::End));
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
        let mut t = open_with(vec![conn("c1", "Local", ConnectionKind::LocalM2v)]);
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
        // Tab into the form and jump to Input type: locked shows
        // "not used by LocalM2v/LocalOnnx" and ignores Right.
        t.on_key(key(KeyCode::Tab));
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

        let mut c = conn("c1", "Local", ConnectionKind::LocalM2v);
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
        // Tab into the form (lands on Enabled) and toggle on.
        t.on_key(key(KeyCode::Tab));
        while t.field() != Some(Field::Enabled) {
            t.on_key(key(KeyCode::Down));
        }
        t.on_key(key(KeyCode::Right));
        assert!(t.emb.lorebooks.enabled);
        let saved = std::fs::read_to_string(dir.join("embeddings.yaml")).unwrap();
        assert!(saved.contains("enabled: true"), "{saved}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_save_keeps_the_typed_editor_value_open() {
        let blocked =
            std::env::temp_dir().join(format!("tarpi-embedtui-edit-{}", uuid::Uuid::new_v4()));
        std::fs::write(&blocked, b"not a directory").unwrap();
        let root = crate::config::StorageRoot::for_root(blocked.clone());
        let mut emb = EmbeddingConfig::default();
        emb.connections = vec![conn("c1", "API", ConnectionKind::Api)];
        emb.lorebooks.connection = "c1".into();
        emb.memory.connection = "c1".into();
        let mut t = Tui::build(&Input::default(), emb, Some(root));
        t.cur = 0;
        t.begin_edit_field(Field::Url);
        {
            let (edit, _) = t.edit.as_mut().expect("url editor");
            edit.input.text = "http://127.0.0.1:9090/v1".into();
            edit.input.cursor = edit.input.text.chars().count();
        }
        t.on_key(key(KeyCode::Enter));
        let (edit, field) = t
            .edit
            .as_ref()
            .expect("editor stays open after save failure");
        assert_eq!(*field, Field::Url);
        assert_eq!(edit.input.text, "http://127.0.0.1:9090/v1");
        assert!(edit
            .note
            .as_ref()
            .is_some_and(|(note, err)| { *err && note.contains("could not save embeddings") }));
        assert_eq!(
            t.emb.connections[0].url, "https://example.test/v1",
            "failed save leaves config unchanged"
        );
        let _ = std::fs::remove_file(blocked);
    }

    #[test]
    fn input_type_unlocks_when_an_api_scope_uses_it() {
        let mut t = open_with(vec![
            conn("c1", "Local", ConnectionKind::LocalM2v),
            conn("c2", "API", ConnectionKind::Api),
        ]);
        t.emb.lorebooks.connection = "c1".into();
        t.emb.memory.connection = "c1".into();
        assert!(t.field_locked(Field::InputType));
        t.emb.memory.connection = "c2".into();
        assert!(
            !t.field_locked(Field::InputType),
            "memory's API connection still uses input_type"
        );
        t.emb.lorebooks.connection = "c2".into();
        t.emb.memory.connection = "c1".into();
        assert!(!t.field_locked(Field::InputType));
    }

    #[test]
    fn failed_save_does_not_add_or_delete_connections() {
        let blocked =
            std::env::temp_dir().join(format!("tarpi-embedtui-blocked-{}", uuid::Uuid::new_v4()));
        std::fs::write(&blocked, b"not a directory").unwrap();
        let root = crate::config::StorageRoot::for_root(blocked.clone());
        let mut t = Tui::new(&Input::default(), &root);
        t.on_key(key(KeyCode::Char('n')));
        t.on_key(key(KeyCode::Enter));
        assert!(t.emb.connections.is_empty());
        assert_eq!(t.modal, Modal::None);
        assert!(
            t.status
                .as_ref()
                .is_some_and(|(m, err)| *err && m.contains("could not save embeddings")),
            "{:?}",
            t.status
        );
        let _ = std::fs::remove_file(blocked);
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
            conn("c2", "Local", ConnectionKind::LocalM2v),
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
        t.on_key(key(KeyCode::Tab));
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
            kind: ConnectionKind::LocalM2v,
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

    #[cfg(any(feature = "tract", feature = "onnx"))]
    fn write_onnx_ui_fixture() -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tarpi-embedtui-onnx-{}", uuid::Uuid::new_v4()));
        let files: [(&str, &[u8]); 4] = [
            (
                "onnx/model.onnx",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/onnx/model.onnx"
                )),
            ),
            (
                "tokenizer.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/tokenizer.json"
                )),
            ),
            (
                "config.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/config.json"
                )),
            ),
            (
                "1_Pooling/config.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/1_Pooling/config.json"
                )),
            ),
        ];
        for (rel, bytes) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        dir
    }

    #[cfg(any(feature = "tract", feature = "onnx"))]
    #[test]
    fn local_onnx_connection_shows_status_and_is_selectable_from_kind_picker() {
        let dir = write_onnx_ui_fixture();
        let path = dir.to_string_lossy().into_owned();
        let mut c = conn("c1", "ONNX", ConnectionKind::LocalOnnx);
        c.model_path = path.clone();
        let mut t = open_with(vec![c]);
        t.on_key(key(KeyCode::Char('e')));
        let text = screen_text(&mut t);
        assert!(text.contains("Edit connection · ONNX"), "{text}");
        assert!(text.contains("ready · 8 dims"), "{text}");
        // Modal fields: Name, Model file, Runtime, Device, Status.
        t.on_key(key(KeyCode::Down));
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.modal, Modal::EditConnection { sel: 2 });
        let text = screen_text(&mut t);
        let initial_runtime = OnnxRuntime::default();
        assert!(
            text.contains("Runtime") && text.contains(initial_runtime.label()),
            "{text}"
        );
        if cfg!(all(feature = "tract", feature = "onnx")) {
            t.on_key(key(KeyCode::Right));
            assert_eq!(t.emb.connections[0].runtime, OnnxRuntime::Ort);
            let text = screen_text(&mut t);
            assert!(text.contains("‹ ONNX Runtime ›"), "{text}");
            t.on_key(key(KeyCode::Enter));
            assert_eq!(t.emb.connections[0].runtime, OnnxRuntime::Tract);
        } else {
            t.on_key(key(KeyCode::Right));
            assert_eq!(t.emb.connections[0].runtime, initial_runtime);
        }
        t.on_key(key(KeyCode::Down));
        assert_eq!(t.modal, Modal::EditConnection { sel: 3 });
        let text = screen_text(&mut t);
        assert!(
            text.contains("Device") && text.contains("‹ CPU ›"),
            "{text}"
        );
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.connections[0].onnx_device, OnnxDevice::Gpu);
        let text = screen_text(&mut t);
        assert!(text.contains("‹ GPU ›"), "{text}");
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.emb.connections[0].onnx_device, OnnxDevice::Cpu);
        t.on_key(key(KeyCode::Left));
        assert_eq!(t.emb.connections[0].onnx_device, OnnxDevice::Gpu);
        t.on_key(key(KeyCode::Left));
        assert_eq!(t.emb.connections[0].onnx_device, OnnxDevice::Cpu);
        t.on_key(key(KeyCode::Esc));
        t.on_key(key(KeyCode::Tab));
        while t.field() != Some(Field::InputType) {
            t.on_key(key(KeyCode::Down));
        }
        assert!(t.field_locked(Field::InputType));
        assert!(t.field_locked(Field::TimeoutMs));

        // '3' picks LocalOnnx directly from the new-connection modal.
        t.focus_list = true;
        t.sel = t.first_selectable();
        t.on_key(key(KeyCode::Char('n')));
        assert_eq!(t.modal, Modal::PickKind(0));
        t.on_key(key(KeyCode::Char('3')));
        assert_eq!(t.modal, Modal::PickKind(2));
        t.on_key(key(KeyCode::Enter));
        let text = screen_text(&mut t);
        assert!(text.contains("Edit connection · LocalOnnx"), "{text}");
        assert_eq!(
            t.emb.connections.last().unwrap().kind,
            ConnectionKind::LocalOnnx
        );
        assert_eq!(t.emb.connections.last().unwrap().name, "LocalOnnx");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(not(any(feature = "tract", feature = "onnx")))]
    #[test]
    fn default_build_hides_local_onnx_from_kind_picker() {
        let mut emb = EmbeddingConfig::default();
        emb.connections.clear();
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('n')));
        assert_eq!(t.modal, Modal::PickKind(0));
        let text = screen_text(&mut t);
        assert!(text.contains("  Api"), "{text}");
        assert!(text.contains("  LocalM2v"), "{text}");
        assert!(!text.contains("LocalOnnx"), "{text}");
        // Key 3 cannot select the absent third kind; the picker stays on 0.
        t.on_key(key(KeyCode::Char('3')));
        assert_eq!(t.modal, Modal::PickKind(0));
        t.on_key(key(KeyCode::Down));
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.emb.connections[0].kind, ConnectionKind::LocalM2v);
        assert_eq!(t.emb.connections[0].name, "LocalM2v");
    }
}
