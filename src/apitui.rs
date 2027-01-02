//! `/api`: a full-screen manager for the standalone API connections
//! (see `conn`), opened from inside a chat. Lists the saved connections,
//! edits the server address and API key, and shows every model setting of the
//! selected connection as a slider, switch or text field. Which settings exist
//! comes from the connection kind (`conn::Provider::params`), so a new kind of
//! connection needs no changes here.

use crate::conn::{self, Connection, Info, ModelEntry, ModelListKey, ParamDef, ParamKind, Store};
use crate::fmttui::{
    draw_multi, multi_edit_key, multi_edit_mouse, multi_edit_tap_text, EditEnd, MultiEdit,
    NumericKind,
};
use crate::input::{Input, Mode};
use crate::modelpick::{ModelOutcome, ModelPicker, ModelUpdate, ModelsMsg};
use crate::services::Services;
use crate::theme;
use crate::tui::{
    confirm_choice, keep_row_visible, list_jump, nav_selection, ConfirmChoice, ListJump,
};
use crate::ui::{centered, fit_cols, is_hovered, Button, Component};
use anyhow::Result;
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

/// What a connection test came back with (`Err` = a message to show).
type Probe = std::result::Result<Info, String>;

/// A test reply: the request number that asked for it, then the result.
type ProbeMsg = (u64, Probe);

// ------------------------------------------------------------------- state

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Header(&'static str),
    Blank,
    Name,
    Url,
    Key,
    Param(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    Quit,
    Delete,
    ResetAll,
}

enum Modal {
    None,
    /// Typing a value for the selected row, in the shared modal text
    /// editor (vim modes, mouse selection, wrapping — like every other
    /// text window in tarpi).
    Edit {
        title: String,
        edit: Box<MultiEdit>,
    },
    Confirm(Confirm),
    /// Choosing the provider/kind of a new connection (searchable catalog).
    PickKind {
        sel: usize,
        scroll: usize,
        filter: String,
    },
    /// Choosing a preset (Normal, Creative, ...) for the selected connection.
    PickPreset(usize),
    /// Choosing the model from the backend's own list (`Provider::model_source`).
    /// The filter/list state lives in the reusable full-screen `ModelPicker`.
    PickModel,
}

/// Hosted catalog-profile connections have a fixed provider address; the
/// generic completion endpoints (`openai` text, `chat` chat), the
/// local/self-hosted profiles (a local server can live at any host/port,
/// so its catalog URL is only a default), and profiles whose default URL
/// still holds a placeholder (Azure resource, Cloudflare account,
/// Databricks workspace, Vertex project/location) keep an editable one.
fn address_locked(kind: &str) -> bool {
    conn::catalog::profile(kind).is_some_and(|p| {
        p.category != conn::catalog::Category::Local
            && !conn::catalog::base_url_has_placeholder(p.base_url)
    })
}


fn intern(s: &str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static INTERN: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let map = INTERN.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = g.get(s) {
        return *v;
    }
    let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
    g.insert(s.to_string(), leaked);
    leaked
}

fn plugin_backend_defs(services: &Arc<Services>, conn: &Connection) -> Vec<ParamDef> {
    let mut defs = conn.provider().map(|p| p.params()).unwrap_or_default();
    let backend = if conn.backend.is_empty() {
        conn.params
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        conn.backend.clone()
    };
    if backend.is_empty() {
        return defs;
    }
    let rt = match services.plugin_runtime() {
        Some(rt) => rt,
        None => return defs,
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let Some((idx, reg)) = g.runtime.find_generation_backend(&backend) else {
        return defs;
    };
    let _ = idx;
    for field in &reg.settings_schema {
        if field.key == "backend"
            || field.key == "model"
            || field.key == "max_context"
            || field.key == "amount_gen"
            || field.key == "api_key"
        {
            continue;
        }
        let kind = match field.kind {
            tarpi_plugin_protocol::SettingKind::Bool => ParamKind::Toggle {
                default: field.default.as_bool().unwrap_or(false),
            },
            tarpi_plugin_protocol::SettingKind::Integer => ParamKind::Number {
                default: field.default.as_i64().unwrap_or(0),
            },
            tarpi_plugin_protocol::SettingKind::Number => ParamKind::Slider {
                min: 0.0,
                max: 1000.0,
                step: 1.0,
                default: field.default.as_f64().unwrap_or(0.0),
            },
            _ => ParamKind::Text {
                default: intern(
                    field
                        .default
                        .as_str()
                        .unwrap_or(""),
                ),
            },
        };
        defs.push(ParamDef {
            key: intern(&field.key),
            label: intern(&field.label),
            group: "Plugin backend",
            help: intern(&field.description),
            kind,
        });
    }
    defs
}

/// Rows of the grouped provider picker visible at once (headers and blank
/// spacers included).
const PICK_KIND_VISIBLE: usize = 14;

#[derive(Clone, Copy)]
enum PickRow {
    Header(&'static str),
    Provider(usize, &'static dyn conn::Provider),
    Blank,
}

/// Providers matching every whitespace-separated word of the catalog filter
/// (label, kind id, or category title; any case), grouped in catalog order:
/// the generic kinds first, then each catalog category. Empty groups are
/// omitted.
fn grouped_kinds(filter: &str) -> Vec<(&'static str, Vec<&'static dyn conn::Provider>)> {
    let words: Vec<String> = filter
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    let mut groups: Vec<(u8, &'static str, Vec<&'static dyn conn::Provider>)> = vec![
        (0, "Generic endpoints", Vec::new()),
        (1, "Frontier cloud APIs", Vec::new()),
        (2, "Cloud inference", Vec::new()),
        (3, "Gateways and routers", Vec::new()),
        (4, "Local / self-hosted", Vec::new()),
    ];
    for p in conn::providers() {
        let (rank, title) = match conn::catalog::profile(p.kind()).map(|pr| pr.category) {
            None => (0, "Generic endpoints"),
            Some(cat) => {
                let rank = match cat {
                    conn::catalog::Category::Frontier => 1,
                    conn::catalog::Category::Cloud => 2,
                    conn::catalog::Category::Gateway => 3,
                    conn::catalog::Category::Local => 4,
                };
                (rank, cat.title())
            }
        };
        let hay = format!("{} {} {}", p.label(), p.kind(), title).to_lowercase();
        if words.iter().all(|w| hay.contains(w.as_str())) {
            groups[rank as usize].2.push(p);
        }
    }
    groups
        .into_iter()
        .filter(|(_, _, list)| !list.is_empty())
        .map(|(_, title, list)| (title, list))
        .collect()
}

/// Providers matching the filter in display order (flattened groups).
fn filtered_kinds(filter: &str) -> Vec<&'static dyn conn::Provider> {
    grouped_kinds(filter)
        .into_iter()
        .flat_map(|(_, list)| list)
        .collect()
}

/// Display rows for the grouped picker: a header per non-empty group and one
/// blank spacer line between groups. Provider rows carry their flattened
/// index so selection, Enter and click stay index-based.
fn pick_rows(groups: &[(&'static str, Vec<&'static dyn conn::Provider>)]) -> Vec<PickRow> {
    let mut rows = Vec::new();
    let mut idx = 0usize;
    for (gi, (title, providers)) in groups.iter().enumerate() {
        if gi > 0 {
            rows.push(PickRow::Blank);
        }
        rows.push(PickRow::Header(title));
        for p in providers {
            rows.push(PickRow::Provider(idx, *p));
            idx += 1;
        }
    }
    rows
}

fn pick_selected_line(rows: &[PickRow], sel: usize) -> Option<usize> {
    rows.iter()
        .position(|r| matches!(r, PickRow::Provider(i, _) if *i == sel))
}

fn pick_provider_count(rows: &[PickRow]) -> usize {
    rows.iter()
        .filter(|r| matches!(r, PickRow::Provider(..)))
        .count()
}

/// Scroll offset (top display line) that keeps the selected provider in
/// view, including its group header when it is the first provider of a group.
/// Clamped so the list never scrolls past its last full viewport.
fn pick_kind_scroll(rows: &[PickRow], sel: usize, mut scroll: usize, visible: usize) -> usize {
    let visible = visible.max(1);
    let rows_len = rows.len();
    if let Some(line) = pick_selected_line(rows, sel) {
        let anchor = if line > 0 && matches!(rows[line - 1], PickRow::Header(_)) {
            line - 1
        } else {
            line
        };
        if anchor < scroll {
            scroll = anchor;
        } else if line >= scroll + visible {
            scroll = line + 1 - visible;
        }
    }
    scroll.min(rows_len.saturating_sub(visible))
}

/// Direction of a grid move on the stacked connections bar.
#[derive(Clone, Copy)]
enum GridDir {
    Left,
    Right,
    Up,
    Down,
}

struct Tui {
    store: Store,
    /// Selected connection.
    cur: usize,
    /// Settings of the selected connection's kind.
    defs: Vec<ParamDef>,
    rows: Vec<Row>,
    /// Selected row (index into `rows`).
    row: usize,
    /// A first `g` was typed on a list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    /// Scroll to keep the selected row visible (off while using the wheel).
    follow: bool,
    focus_list: bool,
    dirty: bool,
    status: Option<(String, bool)>,
    /// Result of the last test of the selected connection.
    info: Option<Probe>,
    testing: bool,
    modal: Modal,
    quit: bool,
    drag: bool,
    // Where things were drawn, for the mouse.
    list_rect: Rect,
    /// First visible connection row in the wide list (it windows around
    /// the selected connection on short terminals).
    list_start: usize,
    /// Clickable connection segments of the stacked (narrow) layout:
    /// rect + connection index (`None` = the `+ new` segment).
    conn_segments: Vec<(Rect, Option<usize>)>,
    rows_rect: Rect,
    track_x: u16,
    track_w: u16,
    tx: Sender<ProbeMsg>,
    /// Request number of the latest probe; replies for older ones are dropped.
    probe_req: u64,
    /// Reusable full-screen model picker (also used by `/models`).
    picker: ModelPicker,
    /// Left/Right presses on the reasoning-effort selector made before the
    /// model list arrived (its levels come from the list): replayed when
    /// the list lands so the first presses are not dropped.
    pending_effort_steps: i32,
    /// Shared services: the one HTTP client and the single-flight model
    /// cache (keyed by connection identity and `conn_rev`).
    services: Arc<Services>,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
    /// Where the catalog picker's visible rows were drawn (for click picks)
    /// and the index of the first visible row.
    kind_rows: Rect,
    /// The catalog picker's filter line at the last draw.
    kind_filter_rect: Rect,
    kind_start: usize,
    kind_visible: usize,
    /// Template for the modal text editor's vim settings (copied into
    /// every `MultiEdit` it opens).
    edit_cfg: Input,
}

/// The modal editor template before `/config` is applied: vim on with
/// the default `qq` escape (tests use this; the real screen replaces it
/// from the loaded config in `ApiScreen::new`).
fn default_edit_cfg() -> Input {
    let mut cfg = Input::default();
    cfg.configure(true, vec!['q', 'q']);
    cfg
}

/// Build the modal editor template from the loaded `/config`.
fn edit_cfg_from(cfg: &crate::config::FileConfig) -> Input {
    let mut input = Input::default();
    input.configure(cfg.vim().enabled, cfg.vim().keys());
    if let Some(l) = cfg.vim().leader_char() {
        input.set_leader(l);
    }
    input.set_tap_move_cursor(cfg.mouse().tap_to_move_cursor);
    input
}

impl Tui {
    fn new(
        store: Store,
        tx: Sender<ProbeMsg>,
        mtx: Sender<ModelsMsg>,
        services: Arc<Services>,
        conn_rev: u64,
    ) -> Tui {
        let cur = store
            .connections
            .iter()
            .position(|c| c.name == store.active)
            .unwrap_or(0);
        let mut t = Tui {
            store,
            cur,
            defs: Vec::new(),
            rows: Vec::new(),
            row: 1,
            pending_g: false,
            scroll: 0,
            follow: true,
            focus_list: false,
            dirty: false,
            status: None,
            info: None,
            testing: false,
            modal: Modal::None,
            quit: false,
            drag: false,
            list_rect: Rect::default(),
            list_start: 0,
            conn_segments: Vec::new(),
            rows_rect: Rect::default(),
            track_x: 0,
            track_w: 0,
            tx,
            probe_req: 0,
            picker: ModelPicker::new(services.clone(), conn_rev, mtx),
            pending_effort_steps: 0,
            services,
            hover: None,
            kind_rows: Rect::default(),
            kind_filter_rect: Rect::default(),
            kind_start: 0,
            kind_visible: PICK_KIND_VISIBLE,
            edit_cfg: default_edit_cfg(),
        };
        t.rebuild();
        t
    }

    fn conn(&self) -> Option<&Connection> {
        self.store.connections.get(self.cur)
    }

    fn conn_mut(&mut self) -> Option<&mut Connection> {
        self.store.connections.get_mut(self.cur)
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    /// Recompute the settings list for the selected connection.
    fn rebuild(&mut self) {
        self.defs = if let Some(c) = self.conn() {
            if c.kind == "plugin" {
                plugin_backend_defs(&self.services, c)
            } else {
                c.provider().map(|p| p.params()).unwrap_or_default()
            }
        } else {
            Vec::new()
        };
        self.rows.clear();
        if self.conn().is_some() {
            self.rows.push(Row::Header("Connection"));
            self.rows.push(Row::Name);
            self.rows.push(Row::Url);
            self.rows.push(Row::Key);
            let mut group = "";
            for (i, d) in self.defs.iter().enumerate() {
                if d.group != group {
                    group = d.group;
                    self.rows.push(Row::Blank);
                    self.rows.push(Row::Header(d.group));
                }
                self.rows.push(Row::Param(i));
            }
        }
        if self.row >= self.rows.len()
            || matches!(
                self.rows.get(self.row),
                Some(Row::Header(_)) | Some(Row::Blank) | None
            )
        {
            self.row = if self.rows.len() > 1 { 1 } else { 0 };
        }
        self.update_model_limits();
    }

    /// Forget any probe in flight for the previous test: its reply can no
    /// longer describe this connection.
    fn invalidate_probe(&mut self) {
        self.probe_req = self.probe_req.wrapping_add(1);
        self.info = None;
        self.testing = false;
    }

    /// Drop the in-flight model-list request and its error/pending state.
    /// The fetched list itself stays keyed by connection identity; a list for
    /// another connection simply will not match `cached_models`.
    fn invalidate_models(&mut self) {
        self.picker.invalidate();
        self.pending_effort_steps = 0;
    }

    fn select_conn(&mut self, i: usize) {
        if i >= self.store.connections.len() {
            return;
        }
        self.cur = i;
        self.invalidate_probe();
        self.invalidate_models();
        self.row = 1;
        self.scroll = 0;
        self.follow = true;
        self.rebuild();
        self.test();
        self.prefetch_models();
    }

    /// The stacked (narrow) connections bar is showing (segments drawn).
    fn stacked_list(&self) -> bool {
        !self.conn_segments.is_empty()
    }

    /// Grid navigation on the stacked connections bar: Left/Right step
    /// through the segments in reading order (wrapping), Up/Down jump to
    /// the nearest segment in the row above/below (wrapping to the
    /// opposite edge; on a single-row grid they fall back to Left/Right).
    fn move_conn_grid(&mut self, dir: GridDir) {
        if self.store.connections.is_empty() || self.list_rect.width == 0 {
            return;
        }
        let rows = conn_segment_rows(self, self.list_rect.width as usize);
        // (row, x offset, connection index) in reading order.
        let mut pos: Vec<(usize, u16, usize)> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            for (x, _, idx, _) in row {
                if let Some(i) = idx {
                    pos.push((r, *x, *i));
                }
            }
        }
        let Some(cur_at) = pos.iter().position(|(_, _, i)| *i == self.cur) else {
            return;
        };
        let (cur_row, cur_x, _) = pos[cur_at];
        let nearest_in_row = |r: usize| -> Option<usize> {
            pos.iter()
                .filter(|(pr, _, _)| *pr == r)
                .min_by_key(|(_, x, _)| (x.abs_diff(cur_x), *x))
                .map(|(_, _, i)| *i)
        };
        let last_row = pos.last().map(|(r, _, _)| *r).unwrap_or(0);
        let target = match dir {
            GridDir::Left => pos[(cur_at + pos.len() - 1) % pos.len()].2,
            GridDir::Right => pos[(cur_at + 1) % pos.len()].2,
            GridDir::Down => {
                let t = nearest_in_row(cur_row + 1)
                    .or_else(|| nearest_in_row(0))
                    .unwrap_or(self.cur);
                if t == self.cur {
                    pos[(cur_at + 1) % pos.len()].2
                } else {
                    t
                }
            }
            GridDir::Up => {
                let t = nearest_in_row(cur_row.saturating_sub(1))
                    .filter(|_| cur_row > 0)
                    .or_else(|| nearest_in_row(last_row))
                    .unwrap_or(self.cur);
                if t == self.cur {
                    pos[(cur_at + pos.len() - 1) % pos.len()].2
                } else {
                    t
                }
            }
        };
        if target != self.cur {
            self.select_conn(target);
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
            if !matches!(self.rows[r as usize], Row::Header(_) | Row::Blank) {
                self.row = r as usize;
                self.follow = true;
                return;
            }
        }
    }

    fn selected_def(&self) -> Option<(usize, ParamDef)> {
        match self.rows.get(self.row) {
            Some(Row::Param(i)) => self.defs.get(*i).map(|d| (*i, *d)),
            _ => None,
        }
    }

    fn value(&self, d: &ParamDef) -> Value {
        self.conn().map(|c| c.get(d)).unwrap_or(Value::Null)
    }

    /// Store a setting; a value equal to the default is not written at all.
    fn set_param(&mut self, i: usize, v: Value) {
        let Some(d) = self.defs.get(i).copied() else {
            return;
        };
        if self.conn().is_some_and(|c| c.get(&d) == v) {
            return;
        }
        let is_default = v == d.default_value();
        if let Some(c) = self.conn_mut() {
            if is_default {
                c.params.remove(d.key);
            } else {
                c.set(d.key, v);
            }
            // A hand change means the samplers are no longer the RP
            // preset's as applied (its stamp would lie).
            c.preset_stamp.clear();
            c.preset_id.clear();
            self.dirty = true;
        }
        // The test result names a model (and its context length): it no
        // longer describes this connection once the model changes, like a
        // new address or key (those invalidate it in `commit_edit`).
        if d.key == "model" {
            self.invalidate_probe();
            self.update_model_limits();
        }
        if d.key == "backend" {
            self.invalidate_probe();
            self.rebuild();
        }
    }

    /// Left / Right on the selected setting (`steps` of its step size).
    fn adjust(&mut self, steps: f64) {
        let Some((i, d)) = self.selected_def() else {
            return;
        };
        let cur = self.value(&d);
        match d.kind {
            ParamKind::Slider { step, .. } => {
                let x = cur.as_f64().unwrap_or(0.0) + steps * step;
                self.set_param(i, d.snap(x));
            }
            ParamKind::Number { .. } => {
                let x = cur.as_f64().unwrap_or(0.0) + steps;
                self.set_param(i, d.snap(x));
            }
            ParamKind::Toggle { .. } => {
                let on = cur.as_bool().unwrap_or(false);
                self.set_param(i, Value::Bool(!on));
            }
            ParamKind::Text { .. } => {
                // The reasoning-effort selector steps through the levels
                // the current model takes (see `effort_choices`). Fetch
                // the model list first if it has not loaded yet, so the
                // levels come from the server's own answer when it has one.
                if d.key == "reasoning_effort" {
                    self.adjust_effort(i, steps);
                }
            }
        }
    }

    /// Step the reasoning-effort selector through the levels the current
    /// model takes. The levels usually come from the fetched model list;
    /// while that list is still on its way a step cannot be applied yet,
    /// so remember it and replay it in `on_models` instead of dropping it.
    fn adjust_effort(&mut self, i: usize, steps: f64) {
        let awaiting_list = self.cached_models().is_none() && self.model_source().is_some();
        if awaiting_list {
            self.prefetch_models();
        }
        let choices = self.effort_choices();
        let dir = if steps < 0.0 { -1 } else { 1 };
        if awaiting_list && choices.len() <= 1 {
            // Nothing but the current level (or nothing at all) on hand:
            // the fetched list is what says which levels exist. Keep the
            // press for when it arrives.
            self.pending_effort_steps += dir;
            return;
        }
        if choices.is_empty() {
            return;
        }
        let cur = self.current_effort();
        let next = match choices.iter().position(|c| *c == cur) {
            Some(p) => (p as i32 + dir).rem_euclid(choices.len() as i32) as usize,
            // Unset, or a level this model does not take:
            // step to the nearest end of its own levels.
            None => {
                if dir > 0 {
                    0
                } else {
                    choices.len() - 1
                }
            }
        };
        self.set_param(i, Value::String(choices[next].clone()));
    }

    /// Replay reasoning-effort steps made while the model list was loading.
    fn replay_pending_effort(&mut self) {
        let pending = std::mem::take(&mut self.pending_effort_steps);
        if pending == 0 {
            return;
        }
        let Some(i) = self.defs.iter().position(|d| d.key == "reasoning_effort") else {
            return;
        };
        let dir = if pending < 0 { -1.0 } else { 1.0 };
        for _ in 0..pending.unsigned_abs() {
            self.adjust_effort(i, dir);
        }
    }

    /// Start fetching the selected connection's model list when its kind
    /// has one and the list is not in hand yet (one fetch at a time).
    fn prefetch_models(&mut self) {
        if let Some(c) = self.conn().cloned() {
            self.picker.prefetch(&c);
        }
    }

    /// `gg` / `G`: the first / last connection when the connection list has
    /// focus, else the first / last settings row.
    fn jump_list(&mut self, last: bool) {
        if self.focus_list {
            let n = self.store.connections.len();
            if n > 0 {
                self.select_conn(if last { n - 1 } else { 0 });
            }
            return;
        }
        let hit = if last {
            self.rows
                .iter()
                .rposition(|r| !matches!(r, Row::Header(_) | Row::Blank))
        } else {
            self.rows
                .iter()
                .position(|r| !matches!(r, Row::Header(_) | Row::Blank))
        };
        if let Some(i) = hit {
            self.row = i;
            self.follow = true;
        }
    }

    /// Home / End on a slider; on the reasoning-effort selector they go
    /// to its first / last level.
    fn go_end(&mut self, max: bool) {
        let Some((i, d)) = self.selected_def() else {
            return;
        };
        if let ParamKind::Slider { min, max: hi, .. } = d.kind {
            self.set_param(i, d.snap(if max { hi } else { min }));
            return;
        }
        if d.key == "reasoning_effort" {
            self.prefetch_models();
            let choices = self.effort_choices();
            if !choices.is_empty() {
                let v = if max {
                    choices[choices.len() - 1].clone()
                } else {
                    choices[0].clone()
                };
                self.set_param(i, Value::String(v));
            }
        }
    }

    /// The reasoning-effort levels on offer for the model in use:
    /// exactly what the model is known to take (see
    /// `conn::efforts_for_model`) — `off` among them only when the
    /// model declares it, because a model that cannot disable
    /// reasoning rejects `off` instead of going quiet. No guessed
    /// levels are offered. The currently typed level is appended when
    /// it is not among them, so a manually typed custom level stays
    /// steppable (stepping away from it is always possible); unset is
    /// not a level, it sends nothing and the model's default applies.
    fn effort_choices(&self) -> Vec<String> {
        let model = self.current_model();
        let entry = self
            .cached_models()
            .and_then(|l| l.iter().find(|m| m.id == model));
        let mut out = conn::efforts_for_model(&model, entry);
        let cur = self.current_effort();
        if !cur.is_empty() && !out.contains(&cur) {
            out.push(cur);
        }
        out
    }

    /// Declared/heuristic levels WITHOUT the typed custom level:
    /// what a model pick may clear against.
    fn offered_efforts(&self, model: &str, entry: Option<&crate::conn::ModelEntry>) -> Vec<String> {
        conn::efforts_for_model(model, entry)
    }

    /// The reasoning effort currently set (empty = unset, nothing
    /// sent; a stored "auto" reads as unset too, while a literal
    /// "off" stays `off` — it is a level of its own, sent as-is).
    fn current_effort(&self) -> String {
        let raw = match self.defs.iter().find(|d| d.key == "reasoning_effort") {
            Some(d) => self.value(d).as_str().unwrap_or("").trim().to_lowercase(),
            None => String::new(),
        };
        if raw == "auto" {
            String::new()
        } else {
            raw
        }
    }

    /// An unset effort on a model that declares `off` becomes a stored
    /// `off`: shown as off and meant off, but unset sends nothing and
    /// the model's own default (often thinking) applies instead.
    /// Called when a model is picked and before saving, the two
    /// moments the fetched list is in hand; a model whose list was
    /// never fetched keeps the unset state.
    fn normalize_declared_off(&mut self) {
        let Some(j) = self.defs.iter().position(|d| d.key == "reasoning_effort") else {
            return;
        };
        if !self.current_effort().is_empty() {
            return;
        }
        let model = self.current_model();
        let entry = self
            .cached_models()
            .and_then(|l| l.iter().find(|m| m.id == model))
            .cloned();
        if self
            .offered_efforts(&model, entry.as_ref())
            .iter()
            .any(|e| e == "off")
        {
            self.set_param(j, Value::String("off".to_string()));
        }
    }

    fn set_from_x(&mut self, x: u16) {
        let Some((i, d)) = self.selected_def() else {
            return;
        };
        if let ParamKind::Slider { min, max, .. } = d.kind {
            if self.track_w < 2 {
                return;
            }
            let dx = x.saturating_sub(self.track_x).min(self.track_w - 1) as f64;
            let frac = dx / (self.track_w - 1) as f64;
            self.set_param(i, d.snap(min + frac * (max - min)));
        }
    }

    fn reset_row(&mut self) {
        let Some((i, d)) = self.selected_def() else {
            return;
        };
        self.set_param(i, d.default_value());
        self.say(format!("{} reset to its default", d.label), false);
    }

    fn reset_all(&mut self) {
        if let Some(c) = self.conn_mut() {
            c.params.clear();
            c.preset_stamp.clear();
            c.preset_id.clear();
            self.dirty = true;
        }
        self.invalidate_probe();
        self.update_model_limits();
        self.say("every setting is back to its default", false);
    }

    /// The presets of the selected connection's kind.
    fn presets(&self) -> Vec<conn::Preset> {
        self.conn()
            .and_then(|c| c.provider())
            .map(|p| p.presets())
            .unwrap_or_default()
    }

    /// Whether every setting of `p` already has the preset's value.
    fn preset_is_current(&self, p: &conn::Preset) -> bool {
        p.values.iter().all(|(k, v)| {
            let Some(d) = self.defs.iter().find(|d| d.key == *k) else {
                return true;
            };
            let cur = self.value(d);
            match (cur.as_f64(), v.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() < 1e-9,
                _ => cur == *v,
            }
        })
    }

    /// Open the preset list (`p`), with the cursor on the preset in use.
    fn open_presets(&mut self) {
        let presets = self.presets();
        if presets.is_empty() {
            self.say("this connection has no presets", true);
            return;
        }
        let at = presets
            .iter()
            .position(|p| self.preset_is_current(p))
            .unwrap_or(0);
        self.modal = Modal::PickPreset(at);
    }

    /// Write every value of preset number `i` into the connection.
    fn apply_preset(&mut self, i: usize) {
        let Some(preset) = self.presets().into_iter().nth(i) else {
            return;
        };
        // Choosing a built-in sampler preset ends any RP-preset ownership,
        // even when every value it sets already matches the connection.
        if self
            .conn()
            .is_some_and(|c| !c.preset_stamp.is_empty() || !c.preset_id.is_empty())
        {
            if let Some(c) = self.conn_mut() {
                c.preset_stamp.clear();
                c.preset_id.clear();
            }
            self.dirty = true;
        }
        for (key, v) in preset.values {
            if let Some(idx) = self.defs.iter().position(|d| d.key == key) {
                self.set_param(idx, v);
            }
        }
        self.say(
            format!("preset '{}' applied (press s to save)", preset.name),
            false,
        );
    }

    fn use_server_ctx(&mut self) {
        let n = match &self.info {
            Some(Ok(i)) => i.n_ctx,
            _ => None,
        }
        .or_else(|| self.model_ctx());
        let Some(n) = n else {
            self.say(
                "no context size known yet: test the connection (t) or pick a model",
                true,
            );
            return;
        };
        match self.defs.iter().position(|d| d.key == "max_context") {
            Some(i) => {
                let d = self.defs[i];
                self.set_param(i, d.snap(n as f64));
                self.say(format!("context size set to {}", n), false);
            }
            None => self.say("this connection has no context size setting", true),
        }
    }

    // ------------------------------------------------------- model list

    fn model_source(&self) -> Option<conn::ModelSource> {
        self.conn()?.provider()?.model_source()
    }

    /// Identity of the selected connection's model list (provider kind,
    /// normalised address and API key), not merely its address.
    #[cfg(test)]
    fn models_key(&self) -> Option<ModelListKey> {
        self.conn().map(|c| c.model_list_key())
    }

    /// The fetched list, if it is the selected connection's.
    fn cached_models(&self) -> Option<&Vec<ModelEntry>> {
        self.conn().and_then(|c| self.picker.cached_for(c))
    }

    /// The model the connection is set to (empty = none).
    fn current_model(&self) -> String {
        let Some(src) = self.model_source() else {
            return String::new();
        };
        let Some(c) = self.conn() else {
            return String::new();
        };
        match self.defs.iter().find(|d| d.key == src.param) {
            Some(d) => c.get(d).as_str().unwrap_or("").trim().to_string(),
            None => String::new(),
        }
    }

    /// Apply the selected model's fetched context/output limits to the
    /// slider ceilings. Without a model entry (or after switching to an
    /// unknown model) the provider's defaults are restored.
    fn update_model_limits(&mut self) {
        let Some(base) = self.conn().and_then(|c| c.provider()).map(|p| p.params()) else {
            return;
        };
        let current = self.current_model();
        let (context, max_output) = if current.is_empty() {
            (None, None)
        } else {
            self.cached_models()
                .and_then(|list| list.iter().find(|m| m.id == current))
                .map(|m| {
                    (
                        m.context.filter(|n| *n > 0),
                        m.max_output.filter(|n| *n > 0),
                    )
                })
                .unwrap_or((None, None))
        };
        let reply_limit = |base_max: Option<f64>| match (max_output, context) {
            (Some(out), Some(ctx)) => Some(out.min(ctx)),
            (Some(out), None) => Some(out),
            // No declared reply limit: never let the slider exceed the
            // model's context (or its own default ceiling when the model
            // has a much larger window).
            (None, Some(ctx)) => base_max.map(|m| ctx.min(m as i64)),
            (None, None) => None,
        };
        for (i, mut d) in base.into_iter().enumerate() {
            let base_max = match d.kind {
                ParamKind::Slider { max, .. } => Some(max),
                _ => None,
            };
            let limit = if d.key == "max_context" {
                context
            } else if d.key == "max_tokens" {
                reply_limit(base_max)
            } else {
                None
            };
            if let Some(limit) = limit {
                if let ParamKind::Slider { min, max, step, .. } = &mut d.kind {
                    if let Some(hi) = aligned_slider_max(*min, *step, limit) {
                        *max = hi;
                    }
                }
            }
            if let Some(slot) = self.defs.get_mut(i) {
                *slot = d;
            }
        }
    }

    /// Context length of the current model, when the list knows it.
    fn model_ctx(&self) -> Option<i64> {
        let cur = self.current_model();
        if cur.is_empty() {
            return None;
        }
        self.cached_models()?
            .iter()
            .find(|m| m.id == cur)
            .and_then(|m| m.context)
    }

    fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Arc<Vec<ModelEntry>>, String>,
    ) {
        match self.picker.on_result(req, key, res) {
            ModelUpdate::Stale => {}
            ModelUpdate::Loaded => {
                self.replay_pending_effort();
                self.update_model_limits();
            }
            ModelUpdate::Failed => {
                self.pending_effort_steps = 0;
                self.update_model_limits();
            }
        }
    }

    fn open_model_picker(&mut self) {
        let Some(c) = self.conn().cloned() else {
            return;
        };
        self.picker.begin(&c, Vec::new());
        self.modal = Modal::PickModel;
    }

    /// Store `id` as the model (from the list, or typed when nothing matched).
    fn pick_model(&mut self, id: &str) {
        let Some(src) = self.model_source() else {
            return;
        };
        let Some(i) = self.defs.iter().position(|d| d.key == src.param) else {
            return;
        };
        self.set_param(i, Value::String(id.to_string()));
        let entry = self
            .cached_models()
            .and_then(|l| l.iter().find(|m| m.id == id))
            .cloned();
        let ctx = entry.as_ref().and_then(|m| m.context);
        // The effort selector is dynamic: a level this model does not
        // take is cleared (back to off) rather than sent and refused —
        // but only when the fetched list actually knows this model
        // (it declares levels, or explicitly says no reasoning). For
        // a model the list does not cover, a manually typed or
        // stepped level is the user's call and stays.
        let mut cleared = String::new();
        let effort = self.current_effort();
        let knows_model = entry
            .as_ref()
            .is_some_and(|e| !e.efforts.is_empty() || e.reasoning.is_some());
        let no_reasoning = entry.as_ref().and_then(|e| e.reasoning) == Some(false);
        let has_level_list = entry.as_ref().is_some_and(|e| !e.efforts.is_empty());
        if !effort.is_empty()
            && entry.is_some()
            && knows_model
            && (no_reasoning
                || (has_level_list && !self.offered_efforts(id, entry.as_ref()).contains(&effort)))
        {
            if let Some(j) = self.defs.iter().position(|d| d.key == "reasoning_effort") {
                self.set_param(j, Value::String(String::new()));
                cleared = format!("; reasoning effort '{effort}' cleared ({id} does not take it)");
            }
        }
        // Unset on a model that declares `off` becomes a stored `off`
        // (see `normalize_declared_off`).
        self.normalize_declared_off();
        let msg = match ctx {
            Some(n) => format!(
                "model set to {} (context {}: press c to use it as Context size; s saves){}",
                id, n, cleared
            ),
            None => format!("model set to {} (press s to save){}", id, cleared),
        };
        self.say(msg, false);
    }

    fn on_mouse_picker(&mut self, m: MouseEvent) {
        if let ModelOutcome::Pick(id) = self.picker.mouse(&m) {
            self.modal = Modal::None;
            self.pick_model(&id);
        }
    }

    // ------------------------------------------------------------ editing

    fn begin_edit(&mut self) {
        let Some(row) = self.rows.get(self.row).copied() else {
            return;
        };
        // Hosted catalog profiles use their fixed provider address; nothing to edit.
        if matches!(row, Row::Url) && self.conn().is_some_and(|c| address_locked(&c.kind)) {
            return;
        }
        let (title, text, single, numeric) = match row {
            Row::Header(_) | Row::Blank => return,
            Row::Name => (
                "Name".to_string(),
                self.conn().map(|c| c.name.clone()).unwrap_or_default(),
                true,
                None,
            ),
            Row::Url => (
                "Address".to_string(),
                self.conn().map(|c| c.url.clone()).unwrap_or_default(),
                true,
                None,
            ),
            Row::Key => (
                "API key".to_string(),
                self.conn().map(|c| c.api_key.clone()).unwrap_or_default(),
                true,
                None,
            ),
            Row::Param(i) => {
                let Some(d) = self.defs.get(i).copied() else {
                    return;
                };
                if matches!(d.kind, ParamKind::Toggle { .. }) {
                    self.adjust(1.0);
                    return;
                }
                // The reasoning-effort selector is stepped with the
                // arrows, but Enter also opens the text editor: when
                // the fetched list declares no levels for this model
                // (or the user wants a custom one), typing is how the
                // level gets set (empty/`off` = off).
                if self.model_source().is_some_and(|src| src.param == d.key) {
                    self.open_model_picker();
                    return;
                }
                let v = self.value(&d);
                // JSON/grammar values are edited multi-line (Ctrl+S
                // accepts); everything else is a one-line field.
                let single = !matches!(d.key, "extra_body" | "grammar");
                // Number-only params take digits only: a plain `Number`
                // is a signed whole number (a seed may be -1); a slider
                // is a decimal when its step is ("0.05"), a whole number
                // when it is not, and signed when its range goes below 0.
                let numeric = match d.kind {
                    ParamKind::Number { .. } => Some(NumericKind::SignedInt),
                    ParamKind::Slider { min, .. } if d.is_int() => Some(if min < 0.0 {
                        NumericKind::SignedInt
                    } else {
                        NumericKind::UnsignedInt
                    }),
                    ParamKind::Slider { min, .. } => {
                        Some(NumericKind::Decimal { signed: min < 0.0 })
                    }
                    _ => None,
                };
                (d.label.to_string(), d.format(&v), single, numeric)
            }
        };
        let mut edit = MultiEdit::open(&self.edit_cfg, text, single);
        edit.set_numeric(numeric);
        // Quick-edit feel: typing starts immediately at the end, like the
        // old footer editor (vim is one Esc/qq away inside the modal).
        edit.input.cursor = edit.input.len_chars();
        edit.input.enter_insert();
        self.modal = Modal::Edit {
            title,
            edit: Box::new(edit),
        };
    }

    /// Apply typed text to the selected row. `Err` keeps the editor open.
    fn commit_edit(&mut self, text: &str) -> std::result::Result<(), String> {
        let Some(row) = self.rows.get(self.row).copied() else {
            return Ok(());
        };
        match row {
            Row::Header(_) | Row::Blank => {}
            Row::Name => {
                let n = text.trim().to_string();
                if n.is_empty() {
                    return Err("the name cannot be empty".to_string());
                }
                let cur = self.cur;
                if self
                    .store
                    .connections
                    .iter()
                    .enumerate()
                    .any(|(i, c)| i != cur && c.name == n)
                {
                    return Err(format!("there is already a connection named '{}'", n));
                }
                let old = self.conn().map(|c| c.name.clone()).unwrap_or_default();
                if self.store.active == old {
                    self.store.active = n.clone();
                }
                if let Some(c) = self.conn_mut() {
                    c.name = n;
                }
                self.dirty = true;
            }
            Row::Url => {
                if self.conn().is_some_and(|c| address_locked(&c.kind)) {
                    return Ok(());
                }
                let old = self.conn().map(|c| c.url.clone()).unwrap_or_default();
                let new = text.trim().to_string();
                if let Some(c) = self.conn_mut() {
                    c.url = new.clone();
                }
                self.dirty = true;
                if old != new {
                    self.invalidate_probe();
                    self.invalidate_models();
                    self.update_model_limits();
                    self.prefetch_models();
                }
            }
            Row::Key => {
                let old = self.conn().map(|c| c.api_key.clone()).unwrap_or_default();
                let new = text.trim().to_string();
                if let Some(c) = self.conn_mut() {
                    c.api_key = new.clone();
                }
                self.dirty = true;
                if old != new {
                    self.invalidate_probe();
                    self.invalidate_models();
                    self.update_model_limits();
                    self.prefetch_models();
                }
            }
            Row::Param(i) => {
                let Some(d) = self.defs.get(i).copied() else {
                    return Ok(());
                };
                match d.kind {
                    ParamKind::Slider { .. } | ParamKind::Number { .. } => {
                        let x: f64 = text
                            .trim()
                            .replace(',', ".")
                            .parse()
                            .map_err(|_| "type a number".to_string())?;
                        self.set_param(i, d.snap(x));
                    }
                    ParamKind::Text { .. } => {
                        if d.key == "reasoning_effort" {
                            // Manual level entry: normalized to unset
                            // (empty or `auto`) or one lowercase token;
                            // `off` stays `off` — it is a level models
                            // declare, sent as-is. Any other single token
                            // is stored as typed (the server judges it).
                            let v = text.trim().to_lowercase();
                            let v = if v.is_empty() || v == "auto" {
                                String::new()
                            } else if v.chars().any(|c| c.is_whitespace()) {
                                return Err(
                                    "type one level (e.g. low), or empty for default".to_string()
                                );
                            } else {
                                v
                            };
                            self.set_param(i, Value::String(v));
                        } else {
                            if let Some(p) = self.conn().and_then(|c| c.provider()) {
                                p.validate_text(d.key, text)?;
                            }
                            self.set_param(i, Value::String(text.to_string()));
                        }
                    }
                    ParamKind::Toggle { .. } => {}
                }
            }
        }
        Ok(())
    }

    // --------------------------------------------------------- connections

    fn test(&mut self) {
        let Some(c) = self.conn().cloned() else {
            return;
        };
        self.probe_req = self.probe_req.wrapping_add(1);
        let req = self.probe_req;
        self.testing = true;
        let tx = self.tx.clone();
        let http = self.services.http.clone();
        let svc = self.services.clone();
        self.services.spawn_service(async move {
            let res = if c.kind == "plugin" {
                let svc2 = svc.clone();
                let c2 = c.clone();
                let r = tokio::task::spawn_blocking(move || {
                    crate::plugins::backend::probe_connection_sync(&svc2, &c2)
                })
                .await;
                match r {
                    Ok(Ok(info)) => Ok(Info {
                        model: info
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("plugin backend ready")
                            .to_string(),
                        n_ctx: None,
                    }),
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(format!("probe task failed: {e}")),
                }
            } else {
                conn::probe(&http, &c).await.map_err(|e| format!("{:#}", e))
            };
            let _ = tx.send((req, res)).await;
        });
    }

    fn on_probe(&mut self, req: u64, res: Probe) {
        if req == self.probe_req {
            self.info = Some(res);
            self.testing = false;
        }
    }

    fn activate(&mut self) {
        let Some(name) = self.conn().map(|c| c.name.clone()) else {
            return;
        };
        self.store.active = name.clone();
        self.dirty = true;
        self.say(
            format!("'{}' will be used for chats (press s to save)", name),
            false,
        );
    }

    fn new_connection(&mut self) {
        let kinds = conn::providers();
        match kinds.len() {
            0 => {}
            1 => self.add_connection(kinds[0].kind()),
            _ => {
                self.modal = Modal::PickKind {
                    sel: 0,
                    scroll: 0,
                    filter: String::new(),
                }
            }
        }
    }

    fn add_connection(&mut self, kind: &str) {
        let name = self.store.unique_name(kind);
        let Some(c) = Connection::new(kind, &name) else {
            return;
        };
        self.store.connections.push(c);
        if self.store.active.is_empty() {
            self.store.active = name;
        }
        self.dirty = true;
        let last = self.store.connections.len() - 1;
        self.select_conn(last);
        if address_locked(kind) {
            self.say(
                "new connection: set its API key and model, then press s to save",
                false,
            );
        } else {
            self.say(
                "new connection: set its address, then press s to save",
                false,
            );
        }
    }

    fn delete_connection(&mut self) {
        if self.cur >= self.store.connections.len() {
            return;
        }
        let gone = self.store.connections.remove(self.cur);
        if self.store.active == gone.name {
            self.store.active = self
                .store
                .connections
                .first()
                .map(|c| c.name.clone())
                .unwrap_or_default();
        }
        self.dirty = true;
        self.cur = self.cur.min(self.store.connections.len().saturating_sub(1));
        self.invalidate_probe();
        self.invalidate_models();
        self.row = 1;
        self.rebuild();
        self.say(format!("deleted '{}' (press s to save)", gone.name), false);
        self.test();
        self.prefetch_models();
    }

    fn save(&mut self) {
        if !self
            .store
            .connections
            .iter()
            .any(|c| c.name == self.store.active)
        {
            self.store.active = self
                .store
                .connections
                .first()
                .map(|c| c.name.clone())
                .unwrap_or_default();
        }
        self.normalize_declared_off();
        match self.store.save() {
            Ok(()) => {
                self.dirty = false;
                self.say("saved: chats pick the change up on the next reply", false);
            }
            Err(e) => self.say(format!("could not save: {:#}", e), true),
        }
    }

    fn try_quit(&mut self) {
        if self.dirty {
            self.modal = Modal::Confirm(Confirm::Quit);
        } else {
            self.quit = true;
        }
    }

    // ------------------------------------------------------------- events

    fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c')) {
            self.pending_g = false;
            self.try_quit();
            return None;
        }
        // The modal text editor owns its keys while open (vim modes,
        // motions, `:s`, mouse selection results arrive via its
        // clipboard slot). Accept commits through the same `commit_edit`
        // the footer editor used; a rejected value reopens the modal.
        if matches!(self.modal, Modal::Edit { .. }) {
            let Modal::Edit { title, mut edit } = std::mem::replace(&mut self.modal, Modal::None)
            else {
                unreachable!()
            };
            // The old footer editor cleared the whole value on Ctrl+U;
            // keep that in INSERT mode (NORMAL/VISUAL keep the modal
            // editor's own Ctrl+U half-page motion).
            if ctrl && k.code == KeyCode::Char('u') && edit.input.mode == Mode::Insert {
                edit.input.clear();
                self.modal = Modal::Edit { title, edit };
                return None;
            }
            let clip = match multi_edit_key(&mut edit, k) {
                EditEnd::Keep => {
                    let clip = edit.clipboard.take();
                    self.modal = Modal::Edit { title, edit };
                    clip
                }
                EditEnd::Cancel => edit.clipboard.take(),
                EditEnd::Accept(text) => {
                    let clip = edit.clipboard.take();
                    match self.commit_edit(&text) {
                        Ok(()) => self.status = None,
                        Err(m) => {
                            self.say(m.clone(), true);
                            edit.note = Some((m, true));
                            self.modal = Modal::Edit { title, edit };
                        }
                    }
                    clip
                }
            };
            return clip;
        }
        match std::mem::replace(&mut self.modal, Modal::None) {
            // Handled above, before this match.
            Modal::Edit { .. } => unreachable!(),
            Modal::Confirm(what) => {
                let choice = confirm_choice(&k);
                match what {
                    Confirm::Quit => match choice {
                        ConfirmChoice::Yes => {
                            self.save();
                            self.quit = !self.dirty;
                        }
                        ConfirmChoice::No => self.quit = true,
                        ConfirmChoice::Cancel if k.code == KeyCode::Char('s') => {
                            self.save();
                            self.quit = !self.dirty;
                        }
                        ConfirmChoice::Cancel if ctrl && k.code == KeyCode::Char('q') => {
                            self.quit = true;
                        }
                        ConfirmChoice::Cancel => {}
                    },
                    Confirm::Delete => {
                        if choice == ConfirmChoice::Yes {
                            self.delete_connection();
                        }
                    }
                    Confirm::ResetAll => {
                        if choice == ConfirmChoice::Yes {
                            self.reset_all();
                        }
                    }
                }
            }
            Modal::PickKind {
                mut sel,
                mut scroll,
                mut filter,
            } => {
                let mut keep = true;
                if k.code == KeyCode::Esc {
                    keep = false;
                } else if ctrl && k.code == KeyCode::Char('u') {
                    filter.clear();
                    sel = 0;
                    scroll = 0;
                } else if k.code == KeyCode::Enter {
                    let kinds = filtered_kinds(&filter);
                    keep = false;
                    if let Some(p) = kinds.get(sel) {
                        self.add_connection(p.kind());
                    }
                } else if k.code == KeyCode::Backspace {
                    filter.pop();
                    sel = 0;
                    scroll = 0;
                } else if let KeyCode::Char(c) = k.code {
                    if !ctrl {
                        filter.push(c);
                        sel = 0;
                        scroll = 0;
                    }
                } else {
                    let n = filtered_kinds(&filter).len();
                    if n > 0 {
                        match k.code {
                            KeyCode::Up => sel = sel.saturating_sub(1),
                            KeyCode::Down => sel = (sel + 1).min(n - 1),
                            KeyCode::PageUp => sel = sel.saturating_sub(self.kind_visible),
                            KeyCode::PageDown => sel = (sel + self.kind_visible).min(n - 1),
                            KeyCode::Home => sel = 0,
                            KeyCode::End => sel = n - 1,
                            _ => {}
                        }
                    }
                }
                if keep {
                    let groups = grouped_kinds(&filter);
                    let rows = pick_rows(&groups);
                    let n = pick_provider_count(&rows);
                    if n == 0 {
                        sel = 0;
                        scroll = 0;
                    } else {
                        sel = sel.min(n - 1);
                        scroll = pick_kind_scroll(&rows, sel, scroll, self.kind_visible);
                    }
                    self.modal = Modal::PickKind {
                        sel,
                        scroll,
                        filter,
                    };
                }
            }
            Modal::PickPreset(mut i) => {
                let count = self.presets().len();
                let vim = self.edit_cfg.vim_enabled();
                let jump = list_jump(&mut self.pending_g, &k, vim);
                if jump == ListJump::Pending {
                    self.modal = Modal::PickPreset(i);
                    return None;
                }
                let mut keep = true;
                if matches!(
                    k.code,
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('p')
                ) {
                    keep = false;
                } else if let KeyCode::Char(c @ '1'..='9') = k.code {
                    let n = c as usize - '1' as usize;
                    if n < count {
                        i = n;
                    }
                } else if k.code == KeyCode::Enter {
                    keep = false;
                    self.apply_preset(i);
                } else if jump == ListJump::First {
                    i = 0;
                } else if jump == ListJump::Last {
                    i = count.saturating_sub(1);
                } else {
                    nav_selection(&k, &mut i, count, 10, true);
                }
                if keep {
                    self.modal = Modal::PickPreset(i);
                }
            }
            Modal::PickModel => {
                let c = self.conn().cloned()?;
                match self.picker.key(&k, &c) {
                    ModelOutcome::None => self.modal = Modal::PickModel,
                    ModelOutcome::Cancel => {}
                    ModelOutcome::Pick(id) => self.pick_model(&id),
                }
            }
            Modal::None => self.on_key_plain(k),
        }
        None
    }

    fn on_key_plain(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let big = if shift { 10.0 } else { 1.0 };
        self.status = None;
        match list_jump(&mut self.pending_g, &k, self.edit_cfg.vim_enabled()) {
            ListJump::Pending => return,
            ListJump::First => {
                self.jump_list(false);
                return;
            }
            ListJump::Last => {
                self.jump_list(true);
                return;
            }
            ListJump::None => {}
        }
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.try_quit(),
            KeyCode::Char('s') => self.save(),
            KeyCode::Tab | KeyCode::BackTab if self.list_rect.width > 0 => {
                self.focus_list = !self.focus_list;
            }
            KeyCode::Char('[') if self.cur > 0 => {
                self.select_conn(self.cur - 1);
            }
            KeyCode::Char(']') if self.cur + 1 < self.store.connections.len() => {
                self.select_conn(self.cur + 1);
            }
            KeyCode::Char('n') => self.new_connection(),
            KeyCode::Char('d') if self.conn().is_some() => {
                self.modal = Modal::Confirm(Confirm::Delete)
            }
            KeyCode::Char('a') => self.activate(),
            KeyCode::Char('p') if self.conn().is_some() => self.open_presets(),
            KeyCode::Char('t') => {
                self.info = None;
                self.test();
            }
            KeyCode::Char('c') if !ctrl => self.use_server_ctx(),
            KeyCode::Char('R') if self.conn().is_some() => {
                self.modal = Modal::Confirm(Confirm::ResetAll)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.focus_list && self.stacked_list() {
                    // Grid bar: spatially up (wide list keeps ±1 below).
                    self.move_conn_grid(GridDir::Up);
                } else if self.focus_list {
                    if self.cur > 0 {
                        self.select_conn(self.cur - 1);
                    }
                } else {
                    self.move_row(-1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.focus_list && self.stacked_list() {
                    self.move_conn_grid(GridDir::Down);
                } else if self.focus_list {
                    if self.cur + 1 < self.store.connections.len() {
                        self.select_conn(self.cur + 1);
                    }
                } else {
                    self.move_row(1);
                }
            }
            KeyCode::PageUp => {
                for _ in 0..8 {
                    self.move_row(-1);
                }
            }
            KeyCode::PageDown => {
                for _ in 0..8 {
                    self.move_row(1);
                }
            }
            KeyCode::Left | KeyCode::Char('h') if self.focus_list && self.stacked_list() => {
                self.move_conn_grid(GridDir::Left)
            }
            KeyCode::Right | KeyCode::Char('l') if self.focus_list && self.stacked_list() => {
                self.move_conn_grid(GridDir::Right)
            }
            KeyCode::Left | KeyCode::Char('h') if !self.focus_list => self.adjust(-big),
            KeyCode::Right | KeyCode::Char('l') if !self.focus_list => self.adjust(big),
            KeyCode::Char('H') if !self.focus_list => self.adjust(-10.0),
            KeyCode::Char('L') if !self.focus_list => self.adjust(10.0),
            KeyCode::Home => match self.selected_def() {
                Some(_) => self.go_end(false),
                None => {
                    self.row = if self.rows.len() > 1 { 1 } else { 0 };
                    self.follow = true;
                }
            },
            KeyCode::End => match self.selected_def() {
                Some(_) => self.go_end(true),
                None => {
                    self.row = self.rows.len().saturating_sub(1);
                    self.follow = true;
                }
            },
            KeyCode::Enter => {
                if self.focus_list {
                    self.focus_list = false;
                } else {
                    self.begin_edit();
                }
            }
            KeyCode::Char(' ') if !ctrl && !self.focus_list => {
                if self
                    .selected_def()
                    .is_some_and(|(_, d)| matches!(d.kind, ParamKind::Toggle { .. }))
                {
                    self.adjust(1.0);
                }
            }
            KeyCode::Char('r') | KeyCode::Backspace | KeyCode::Delete => self.reset_row(),
            _ => {}
        }
    }

    fn on_paste(&mut self, s: &str) {
        match &mut self.modal {
            Modal::Edit { edit, .. } => {
                if edit.input.mode == Mode::Command {
                    return;
                }
                let text = s.replace("\r\n", "\n").replace('\r', "\n");
                if edit.single {
                    // One line: a pasted line break becomes `\n`, other
                    // control characters are dropped (as in every
                    // MultiEdit window).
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
                    edit.input.paste_text(&one);
                    edit.sanitize_numeric();
                } else {
                    edit.input.paste_text(&text);
                }
                edit.input.clamp_normal();
            }
            Modal::PickModel => self.picker.paste(s),
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return None;
        }
        if let Modal::Edit { edit, .. } = &mut self.modal {
            multi_edit_mouse(edit, m);
            return edit.clipboard.take();
        }
        if matches!(self.modal, Modal::PickModel) {
            self.on_mouse_picker(m);
            return None;
        }
        if matches!(self.modal, Modal::PickKind { .. }) {
            match m.kind {
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    let (cur_sel, cur_scroll, filter) = match &self.modal {
                        Modal::PickKind {
                            sel,
                            scroll,
                            filter,
                        } => (*sel, *scroll, filter.clone()),
                        _ => return None,
                    };
                    let groups = grouped_kinds(&filter);
                    let rows = pick_rows(&groups);
                    let n = pick_provider_count(&rows);
                    if n > 0 {
                        let delta: isize = if m.kind == MouseEventKind::ScrollUp {
                            -1
                        } else {
                            1
                        };
                        let sel = (cur_sel as isize + delta).clamp(0, n as isize - 1) as usize;
                        let scroll = pick_kind_scroll(&rows, sel, cur_scroll, self.kind_visible);
                        self.modal = Modal::PickKind {
                            sel,
                            scroll,
                            filter,
                        };
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    let pos = Position::new(m.column, m.row);
                    if self.kind_rows.contains(pos) {
                        let row = (m.row - self.kind_rows.y) as usize;
                        let filter = match &self.modal {
                            Modal::PickKind { filter, .. } => filter.clone(),
                            _ => String::new(),
                        };
                        let groups = grouped_kinds(&filter);
                        let rows = pick_rows(&groups);
                        if let Some(PickRow::Provider(_, p)) = rows.get(self.kind_start + row) {
                            let kind = p.kind();
                            self.modal = Modal::None;
                            self.add_connection(kind);
                        }
                    }
                }
                _ => {}
            }
            return None;
        }
        if !matches!(self.modal, Modal::None) {
            return None;
        }
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.follow = false;
                if m.kind == MouseEventKind::ScrollUp {
                    self.scroll = self.scroll.saturating_sub(3);
                } else {
                    self.scroll += 3;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                // Stacked (narrow) layout: hit-test the drawn segments.
                let segment = self
                    .conn_segments
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .map(|(_, idx)| *idx);
                if let Some(idx) = segment {
                    self.focus_list = true;
                    match idx {
                        Some(i) => self.select_conn(i),
                        None => self.new_connection(),
                    }
                } else if self.list_rect.contains(pos) && self.conn_segments.is_empty() {
                    // Wide layout: rows below the "Connections" header,
                    // windowed by `list_start` when the list is scrolled.
                    self.focus_list = true;
                    let row = (m.row - self.list_rect.y) as usize;
                    if row == 0 {
                        return None;
                    }
                    let idx = self.list_start + (row - 1);
                    if idx < self.store.connections.len() {
                        self.select_conn(idx);
                    } else if idx == self.store.connections.len() {
                        self.new_connection();
                    }
                } else if self.rows_rect.contains(pos) {
                    self.focus_list = false;
                    let r = self.scroll + (m.row - self.rows_rect.y) as usize;
                    let hit = self.rows.get(r).copied();
                    match hit {
                        Some(Row::Header(_)) | Some(Row::Blank) | None => {}
                        Some(_) => {
                            self.row = r;
                            self.follow = true;
                            if let Some((_, d)) = self.selected_def() {
                                match d.kind {
                                    ParamKind::Slider { .. }
                                        if self.track_w > 0
                                            && m.column >= self.track_x
                                            && m.column < self.track_x + self.track_w =>
                                    {
                                        self.drag = true;
                                        self.set_from_x(m.column);
                                    }
                                    ParamKind::Toggle { .. } => self.adjust(1.0),
                                    ParamKind::Text { .. } if d.key == "reasoning_effort" => {
                                        self.adjust(1.0)
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.drag => {
                self.set_from_x(m.column);
            }
            MouseEventKind::Up(MouseButton::Left) => self.drag = false,
            _ => {}
        }
        None
    }
}

// ----------------------------------------------------------------- drawing

/// Largest slider value on the grid `(min, step)` that does not exceed
/// `limit`; `None` when the limit is below the slider's minimum.
fn aligned_slider_max(min: f64, step: f64, limit: i64) -> Option<f64> {
    if limit <= 0 || step <= 0.0 {
        return None;
    }
    let limit = limit as f64;
    if limit < min {
        return None;
    }
    let hi = min + ((limit - min) / step).floor() * step;
    (hi >= min).then_some(hi)
}

/// Column layout of the settings pane.
struct Cols {
    label: usize,
    value: usize,
    track: usize,
}

fn row_line(t: &Tui, idx: usize, _width: usize, cols: &Cols) -> Line<'static> {
    let Some(row) = t.rows.get(idx).copied() else {
        return Line::from("");
    };
    if let Row::Blank = row {
        return Line::from("");
    }
    if let Row::Header(g) = row {
        return Line::from(Span::styled(
            g.to_string(),
            Style::default()
                .fg(theme::muted())
                .add_modifier(Modifier::BOLD),
        ));
    }
    let selected = idx == t.row && !t.focus_list;
    let mut label_style = if selected {
        Style::default()
            .fg(theme::accent())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    let c = t.conn();

    let (label, value, changed, track): (String, String, bool, Option<f64>) = match row {
        Row::Name => (
            "Name".to_string(),
            c.map(|c| c.name.clone()).unwrap_or_default(),
            false,
            None,
        ),
        Row::Url => (
            "Address".to_string(),
            c.map(|c| c.url.clone()).unwrap_or_default(),
            false,
            None,
        ),
        Row::Key => {
            let k = c.map(|c| c.api_key.clone()).unwrap_or_default();
            let shown = if k.is_empty() {
                "(not set)".to_string()
            } else {
                "*".repeat(k.chars().count().min(16))
            };
            ("API key".to_string(), shown, false, None)
        }
        Row::Param(i) => {
            let Some(d) = t.defs.get(i).copied() else {
                return Line::from("");
            };
            let v = t.value(&d);
            let changed = v != d.default_value();
            let (shown, frac) = match d.kind {
                ParamKind::Slider { min, max, .. } => {
                    let x = v.as_f64().unwrap_or(min);
                    let f = if max > min {
                        (x - min) / (max - min)
                    } else {
                        0.0
                    };
                    (d.format(&v), Some(f.clamp(0.0, 1.0)))
                }
                ParamKind::Toggle { .. } => {
                    let on = v.as_bool().unwrap_or(false);
                    (
                        if on {
                            "[x]".to_string()
                        } else {
                            "[ ]".to_string()
                        },
                        None,
                    )
                }
                ParamKind::Number { .. } => (d.format(&v), None),
                ParamKind::Text { .. } => {
                    let s = d.format(&v);
                    let shown = if d.key == "reasoning_effort" {
                        // A stepped selector, shown like the lorebook
                        // editor's: `‹ value ›`; unset reads `default`
                        // (nothing is sent, the model's own default
                        // applies), while a literal `off` reads `off`.
                        let v = if s.trim().is_empty() {
                            "default"
                        } else {
                            s.trim()
                        };
                        format!("\u{2039} {} \u{203a}", v)
                    } else if s.is_empty() {
                        "(empty)".to_string()
                    } else {
                        s
                    };
                    (shown, None)
                }
            };
            (d.label.to_string(), shown, changed, frac)
        }
        // Headers and blank spacer rows never get here.
        Row::Header(_) | Row::Blank => return Line::from(""),
    };

    let mut value_style = if changed {
        Style::default().fg(theme::warning())
    } else {
        Style::default()
    };
    let locked_address =
        matches!(row, Row::Url) && t.conn().is_some_and(|c| address_locked(&c.kind));
    if locked_address {
        label_style = Style::default().fg(theme::muted());
        value_style = Style::default().fg(theme::muted());
    }
    let mut spans = vec![
        Span::styled(
            format!("  {:<w$}", fit_cols(&label, cols.label), w = cols.label),
            label_style,
        ),
        Span::raw(" "),
    ];
    match track {
        Some(frac) if cols.track > 0 => {
            // Like the mock: value column first, then the quiet thin track.
            spans.push(Span::styled(
                format!("{:>w$}", fit_cols(&value, cols.value), w = cols.value),
                value_style,
            ));
            spans.push(Span::raw(" "));
            let n = cols.track;
            let knob = ((frac * (n - 1) as f64).round() as usize).min(n - 1);
            spans.push(Span::styled(
                "\u{2500}".repeat(knob),
                Style::default().fg(theme::accent()),
            ));
            spans.push(Span::styled(
                "\u{25cf}",
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                "\u{2500}".repeat(n - 1 - knob),
                Style::default().fg(theme::muted()),
            ));
        }
        _ => {
            let dim = value == "(empty)" || value == "(none)" || value == "(not set)";
            let style = if dim {
                Style::default().fg(theme::muted())
            } else {
                value_style
            };
            spans.push(Span::styled(
                fit_cols(&value, cols.value + cols.track + 2),
                style,
            ));
        }
    }
    Line::from(spans)
}

/// Full-screen provider picker, laid out like the model picker: header,
/// always-visible filter, result count, grouped list, spacer and footer hint.
fn draw_kind_picker(f: &mut Frame, area: Rect, t: &mut Tui) {
    let (sel, scroll, filter) = match &t.modal {
        Modal::PickKind {
            sel,
            scroll,
            filter,
        } => (*sel, *scroll, filter.clone()),
        _ => return,
    };
    let groups = grouped_kinds(&filter);
    let rows = pick_rows(&groups);
    let total = pick_provider_count(&rows);
    let all = conn::providers().len();
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // filter
        Constraint::Length(1), // count / status
        Constraint::Length(1), // breathing room
        Constraint::Min(1),    // grouped list
        Constraint::Length(1), // breathing room
        Constraint::Length(1), // footer hint
    ])
    .split(area);

    // Header: plain title line (no box, like the model picker).
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " New connection: kind",
                Style::default()
                    .fg(theme::fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  / provider catalog", Style::default().fg(theme::muted())),
        ])),
        chunks[0],
    );

    // Filter line is always visible and clear; the real terminal cursor
    // sits after the typed text, like the model picker's filter.
    t.kind_filter_rect = chunks[1];
    let head = " Filter: ";
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                head,
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(filter.clone()),
        ])),
        chunks[1],
    );
    let cx = chunks[1].x + head.chars().count() as u16 + filter.chars().count() as u16;
    f.set_cursor_position((
        cx.min(chunks[1].x + chunks[1].width.saturating_sub(1)),
        chunks[1].y,
    ));

    // Result count line.
    let count_color = if total == 0 {
        theme::warning()
    } else {
        theme::muted()
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(" {total} of {all} providers"),
            Style::default().fg(count_color),
        )),
        chunks[2],
    );

    let list_rect = Rect::new(
        area.x + 1,
        chunks[4].y,
        area.width.saturating_sub(2),
        chunks[4].height,
    );
    let list_height = list_rect.height as usize;
    let start = if total > 0 {
        let adjusted = pick_kind_scroll(&rows, sel.min(total - 1), scroll, list_height);
        if let Modal::PickKind { scroll: ms, .. } = &mut t.modal {
            *ms = adjusted;
        }
        adjusted
    } else {
        0
    };
    t.kind_visible = list_height.max(1);
    t.kind_start = start;
    t.kind_rows = list_rect;
    let inner_w = list_rect.width as usize;
    for (offset, line_idx) in (start..start + list_height).enumerate() {
        let Some(row) = rows.get(line_idx) else {
            break;
        };
        let y = list_rect.y + offset as u16;
        let row_rect = Rect::new(list_rect.x, y, list_rect.width, 1);
        match row {
            PickRow::Header(title) => {
                f.render_widget(
                    Paragraph::new(Span::styled(
                        fit_cols(&format!(" {title}"), inner_w),
                        Style::default()
                            .fg(theme::muted())
                            .add_modifier(Modifier::BOLD),
                    )),
                    row_rect,
                );
            }
            PickRow::Blank => {}
            PickRow::Provider(idx, p) => {
                let text = format!("  {}", p.label());
                let style = if *idx == sel {
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let mut button =
                    Button::row(Line::from(Span::styled(fit_cols(&text, inner_w), style)))
                        .selected(*idx == sel);
                button.render(f, row_rect);
            }
        }
    }

    // Footer hint line.
    f.render_widget(
        Paragraph::new(Span::styled(
            fit_cols(
                " ↑↓ PgUp/PgDn · wheel · type to filter · Enter pick · Ctrl+U clear · Esc cancel",
                area.width.saturating_sub(2) as usize,
            ),
            Style::default().fg(theme::muted()),
        )),
        chunks[6],
    );
}

/// One segment of the stacked connections bar: (x offset, padded text,
/// connection index or `None` for `+ new`, is-active).
type ConnSeg = (u16, String, Option<usize>, bool);

/// Lay the connections out as wrapping segments (` name ` chips, `+ new`
/// last) for terminals too narrow for the two-column list.
fn conn_segment_rows(t: &Tui, inner_w: usize) -> Vec<Vec<ConnSeg>> {
    let mut rows: Vec<Vec<ConnSeg>> = vec![Vec::new()];
    let mut x = 0usize;
    let push = |rows: &mut Vec<Vec<ConnSeg>>, x: &mut usize, text: String, idx, active| {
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
    for (i, c) in t.store.connections.iter().enumerate() {
        let active = c.name == t.store.active;
        let marker = if active { "*" } else { " " };
        let text = fit_cols(&format!(" {}{} ", marker, c.name), inner_w.max(1));
        push(&mut rows, &mut x, text, Some(i), active);
    }
    let text = fit_cols(" + new ", inner_w.max(1));
    push(&mut rows, &mut x, text, None, false);
    rows
}

/// The stacked connections block: a "Connections" header plus segment rows
/// (windowed around the selected connection when they don't all fit).
fn draw_connections_stacked(f: &mut Frame, t: &mut Tui, block: Rect, seg_rows: &[Vec<ConnSeg>]) {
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
        for (off, text, idx, active) in row {
            let rect = Rect::new(
                block.x + *off,
                y,
                (text.chars().count() as u16).min(block.width),
                1,
            );
            let selected = *idx == Some(t.cur);
            let style = if selected && t.focus_list {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else if idx.is_none() {
                Style::default().fg(theme::muted())
            } else if *active {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::fg())
            };
            let mut button = Button::row(Line::from(Span::styled(text.clone(), style)))
                .selected(selected && t.focus_list && matches!(t.modal, Modal::None))
                .hovered(matches!(t.modal, Modal::None) && is_hovered(rect, t.hover));
            button.render(f, rect);
            t.conn_segments.push((rect, *idx));
        }
    }
}

/// The wide two-column connections list, windowed around the selected
/// connection so short terminals still show it (and `+ new`).
fn draw_connections_wide(f: &mut Frame, t: &mut Tui, la: Rect) {
    let w = la.width as usize;
    f.render_widget(
        Paragraph::new(Span::styled(
            "Connections",
            Style::default()
                .fg(theme::muted())
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(la.x, la.y, la.width, 1),
    );
    let total = t.store.connections.len() + 1; // + the `+ new` row
    let visible = (la.height as usize).saturating_sub(1);
    let start = if visible == 0 || total <= visible {
        0
    } else {
        t.cur.min(total - visible)
    };
    t.list_start = start;
    for vi in 0..visible {
        let i = start + vi;
        if i >= total {
            break;
        }
        let y = la.y + 1 + vi as u16;
        let row_rect = Rect::new(la.x, y, la.width, 1);
        if i == t.store.connections.len() {
            let mut button = Button::row(Line::from(Span::styled(
                "  + new",
                Style::default().fg(theme::muted()),
            )))
            .hovered(matches!(t.modal, Modal::None) && is_hovered(row_rect, t.hover));
            button.render(f, row_rect);
            continue;
        }
        let c = &t.store.connections[i];
        let selected = i == t.cur;
        let active = c.name == t.store.active;
        // Active connection: a leading `*`; the selected row gets the
        // shared highlighted-row background instead of a cursor glyph.
        let (marker, marker_style) = if active {
            ("* ", Style::default().fg(theme::success()))
        } else {
            ("  ", Style::default())
        };
        let name = fit_cols(&c.name, w.saturating_sub(2));
        let style = if selected && t.focus_list {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else if active {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::fg())
        };
        let line = Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(name, style),
        ]);
        let mut button = Button::row(line)
            .selected(selected && t.focus_list && matches!(t.modal, Modal::None))
            .hovered(matches!(t.modal, Modal::None) && is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    if matches!(t.modal, Modal::PickModel) {
        if let Some(c) = t.conn().cloned() {
            t.picker.draw(f, area, &c, t.hover);
        }
        return;
    }
    if matches!(t.modal, Modal::PickKind { .. }) {
        draw_kind_picker(f, area, t);
        return;
    }
    // Text fields open in the shared text editor: the multi-line JSON /
    // grammar values full-screen (like `/config`), everything else in the
    // small modal window (the settings list stays behind it).
    if let Modal::Edit { title, edit } = &mut t.modal {
        if edit.single {
            draw_multi(f, area, title, edit);
        } else {
            crate::fmttui::draw_multi_full(f, area, title, edit);
        }
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // breathing room under the header
        Constraint::Min(3),    // body
        Constraint::Length(1), // breathing room above the footer
        Constraint::Length(1), // footer
    ])
    .split(area);

    // ---- quiet header: screen name + connection on the left, health and
    // backend/model details on the right.
    let mut title: Vec<Span> = vec![Span::styled(
        " API",
        Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(c) = t.conn() {
        title.push(Span::styled(
            format!("  {}", c.name),
            Style::default().fg(theme::fg()),
        ));
    }
    if t.dirty {
        title.push(Span::styled(
            "  \u{b7} unsaved",
            Style::default().fg(theme::warning()),
        ));
    }
    let mut info: Vec<Span> = Vec::new();
    match t.conn() {
        None => info.push(Span::styled(
            "no connections yet: press n to add one ",
            Style::default().fg(theme::muted()),
        )),
        Some(_) => {
            if t.testing {
                info.push(Span::styled(
                    "\u{25cf} testing\u{2026} ",
                    Style::default().fg(theme::warning()),
                ));
            } else {
                match &t.info {
                    None => info.push(Span::styled(
                        "\u{25cf} not tested (t) ",
                        Style::default().fg(theme::muted()),
                    )),
                    Some(Ok(_)) => {
                        info.push(Span::styled(
                            "\u{25cf} connected ",
                            Style::default().fg(theme::success()),
                        ));
                    }
                    Some(Err(e)) => info.push(Span::styled(
                        format!("\u{25cf} {} ", fit_cols(e, 48)),
                        Style::default().fg(theme::error()),
                    )),
                }
            }
        }
    }
    crate::ui::render_line(f, chunks[0], title, info);

    // ---- body: connection list (when wide enough) + settings, no boxes:
    // plain sections aligned in two columns.
    let body = chunks[2];
    let row_body = Rect::new(
        body.x + 1,
        body.y,
        body.width.saturating_sub(2),
        body.height,
    );
    // Wide terminals keep the two-column layout; narrower ones stack the
    // connections as a segment bar on top of the settings (they used to
    // disappear entirely below 65 columns).
    t.conn_segments.clear();
    let set_area = if row_body.width >= 65 {
        let parts = Layout::horizontal([
            Constraint::Length(22),
            Constraint::Length(2),
            Constraint::Min(30),
        ])
        .split(row_body);
        t.list_rect = parts[0];
        draw_connections_wide(f, t, parts[0]);
        parts[2]
    } else if row_body.height == 0 || row_body.width == 0 {
        t.list_rect = Rect::default();
        row_body
    } else {
        let seg_rows = conn_segment_rows(t, row_body.width as usize);
        let need = seg_rows.len() + 1; // header + segment rows
                                       // Leave at least one settings row when the body allows it.
        let conn_h = need
            .min((row_body.height as usize).saturating_sub(1).max(1))
            .min(row_body.height as usize) as u16;
        let block = Rect::new(row_body.x, row_body.y, row_body.width, conn_h.max(1));
        t.list_rect = block;
        draw_connections_stacked(f, t, block, &seg_rows);
        // A blank row between the connections bar and the settings, when
        // the body has room for it plus a few settings rows (on very short
        // terminals the settings keep the space instead).
        let spacer = if row_body.height.saturating_sub(conn_h) >= 4 {
            1
        } else {
            0
        };
        Rect::new(
            row_body.x,
            row_body.y + conn_h + spacer,
            row_body.width,
            row_body.height.saturating_sub(conn_h + spacer),
        )
    };

    let inner = set_area;
    t.rows_rect = inner;

    let h = inner.height as usize;
    let w = inner.width as usize;
    let mut first = t.row;
    // Keep the heading (and its blank spacer) of the group in view too.
    if first > 0 && matches!(t.rows.get(first - 1), Some(Row::Header(_) | Row::Blank)) {
        first -= 1;
    }
    if first > 0 && matches!(t.rows.get(first - 1), Some(Row::Header(_) | Row::Blank)) {
        first -= 1;
    }
    keep_row_visible(t.follow, &mut t.scroll, t.row, first, t.rows.len(), h);

    let label_w = if w >= 56 {
        22
    } else {
        (w / 2).saturating_sub(2).max(8)
    };
    let value_w = 8;
    let track_w = w.saturating_sub(2 + label_w + 1 + value_w + 1);
    let track_w = if track_w >= 6 { track_w } else { 0 };
    let cols = Cols {
        label: label_w,
        value: value_w,
        track: track_w,
    };
    t.track_x = inner.x + (2 + label_w + 1 + value_w + 1) as u16;
    t.track_w = track_w as u16;

    let end = (t.scroll + h).min(t.rows.len());
    let rows_open = matches!(t.modal, Modal::None);
    for i in t.scroll..end {
        let row = t.rows[i];
        let line = row_line(t, i, w, &cols);
        let y = inner.y + (i - t.scroll) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let clickable = !matches!(row, Row::Header(_) | Row::Blank);
        let mut button = Button::row(line)
            .selected(clickable && i == t.row && !t.focus_list)
            .hovered(rows_open && clickable && is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }

    // ---- footer: question, message or key hints (text fields edit in
    // their modal above instead of this strip)
    let footer = chunks[4];
    match &t.modal {
        Modal::Confirm(what) => {
            let name = t.conn().map(|c| c.name.clone()).unwrap_or_default();
            let q = match what {
                Confirm::Quit => {
                    " Save changes? [y] save and quit  [n] discard  [any] cancel".to_string()
                }
                Confirm::Delete => format!(" Delete '{}'? [y/N]", name),
                Confirm::ResetAll => {
                    format!(" Reset every setting of '{}' to its default? [y/N]", name)
                }
            };
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(&q, area.width as usize),
                    Style::default().fg(theme::warning()),
                )),
                footer,
            );
        }
        _ => {
            if let Some((msg, err)) = &t.status {
                let color = if *err {
                    theme::error()
                } else {
                    theme::success()
                };
                f.render_widget(
                    Paragraph::new(Span::styled(
                        format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                        Style::default().fg(color),
                    )),
                    footer,
                );
            } else {
                let hints = " \u{2191}\u{2193} move \u{b7} \u{2190}\u{2192} adjust \u{b7} Enter edit \u{b7} t test \u{b7} a use \u{b7} n new \u{b7} s save \u{b7} q close";
                f.render_widget(
                    Paragraph::new(Span::styled(
                        fit_cols(hints, area.width as usize),
                        Style::default().fg(theme::muted()),
                    )),
                    footer,
                );
            }
        }
    }

    // ---- preset picker
    if let Modal::PickPreset(sel) = &t.modal {
        let presets = t.presets();
        let rect = centered(area, 62, presets.len() as u16 + 4);
        crate::ui::modal_backdrop(f, area);
        let inner = crate::ui::screen_panel(f, rect, "Presets (sampler settings)", true);
        let inner_w = inner.width as usize;
        for (i, p) in presets.iter().enumerate() {
            let y = inner.y + i as u16;
            if y >= inner.y + inner.height {
                break;
            }
            let star = if t.preset_is_current(p) { "* " } else { "" };
            let text = format!("  {}{:<9} {}", star, p.name, p.help);
            let style = if i == *sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let mut button = Button::row(Line::from(Span::styled(fit_cols(&text, inner_w), style)))
                .selected(i == *sel);
            button.render(f, Rect::new(inner.x, y, inner.width, 1));
        }
        let hint_y = inner.y + presets.len() as u16;
        if hint_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(" Enter apply  Esc cancel  * = in use", inner_w),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
    }
}

// ------------------------------------------------------------------- entry

/// The `/api` manager as a screen state: owned by the
/// main loop, which draws it, routes terminal events to it, and receives
/// its probe/model results through the UI inbox (forwarded below under
/// the screen's child cancellation token). Whatever was saved is in
/// `api.yaml` when it closes.
pub(crate) struct ApiScreen {
    t: Tui,
    rx: Option<Receiver<ProbeMsg>>,
    mrx: Option<Receiver<ModelsMsg>>,
    /// A mouse press landed on a text input (phone keyboard handoff).
    tap_keyboard: bool,
}

impl ApiScreen {
    pub fn new(services: Arc<Services>, conn_rev: u64) -> Result<ApiScreen> {
        let mut store = Store::load()?;

        // First time: start with one connection of the first kind (llama.cpp) to fill in.
        let mut fresh = false;
        if store.connections.is_empty() {
            if let Some(p) =
                conn::provider("llamacpp_server").or_else(|| conn::providers().first().copied())
            {
                let name = "local".to_string();
                if let Some(c) = Connection::new(p.kind(), &name) {
                    store.connections.push(c);
                    store.active = name;
                    fresh = true;
                }
            }
        }

        let (tx, rx) = channel(16);
        let (mtx, mrx) = channel(16);
        let file_cfg = crate::config::load_in(&services.root()).ok();
        let mut tui = Tui::new(store, tx, mtx, services, conn_rev);
        if let Some(cfg) = &file_cfg {
            tui.edit_cfg = edit_cfg_from(cfg);
        }
        tui.dirty = fresh;
        if fresh {
            tui.say(
                "first connection created: set its address, then press s to save",
                false,
            );
        }
        tui.test();
        tui.prefetch_models();
        Ok(ApiScreen {
            t: tui,
            rx: Some(rx),
            mrx: Some(mrx),
            tap_keyboard: false,
        })
    }

    /// Forwarder futures for the probe/model channels, to be spawned by
    /// the session under the screen's child token: results land on the
    /// UI inbox as `UiMsg::ApiProbe`/`UiMsg::ApiModels` until the token cancels.
    pub fn forwarders(
        &mut self,
        tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        token: tokio_util::sync::CancellationToken,
    ) -> Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        use crate::services::{forward_channel, UiMsg};
        let mut out = Vec::new();
        if let Some(rx) = self.rx.take() {
            out.push(forward_channel(
                rx,
                tx.clone(),
                token.clone(),
                |(req, res)| UiMsg::ApiProbe(req, res),
            ));
        }
        if let Some(mrx) = self.mrx.take() {
            out.push(forward_channel(mrx, tx, token, |(req, key, res)| {
                UiMsg::ApiModels(req, key, res)
            }));
        }
        out
    }

    pub fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            let tap = match &self.t.modal {
                Modal::Edit { edit, .. } => multi_edit_tap_text(edit, m),
                Modal::PickModel => self.t.picker.tap_filter(m),
                Modal::PickKind { .. } => {
                    matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                        && self
                            .t
                            .kind_filter_rect
                            .contains(Position::new(m.column, m.row))
                }
                _ => false,
            };
            if tap {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.t.on_key(k),
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => {
                self.t.on_paste(&s);
                None
            }
            _ => None,
        }
    }

    /// Whether a mouse press landed on a text input since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn on_probe(&mut self, req: u64, res: Probe) {
        self.t.on_probe(req, res);
    }

    pub fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Arc<Vec<ModelEntry>>, String>,
    ) {
        self.t.on_models(req, key, res);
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
    use crate::modelpick::{filter_models, short_ctx};

    fn entry(id: &str, name: &str) -> ModelEntry {
        ModelEntry {
            id: id.to_string(),
            name: name.to_string(),
            ..ModelEntry::default()
        }
    }

    fn ids<'a>(list: &'a [ModelEntry], f: &str) -> Vec<&'a str> {
        filter_models(list, f)
            .iter()
            .map(|m| m.id.as_str())
            .collect()
    }

    #[test]
    fn filter_matches_every_word_in_id_or_name() {
        let list = vec![
            entry(
                "meta-llama/llama-3.3-70b-instruct",
                "Meta: Llama 3.3 70B Instruct",
            ),
            entry(
                "anthropic/claude-3.5-sonnet",
                "Anthropic: Claude 3.5 Sonnet",
            ),
            entry("mistralai/mistral-nemo:free", "Mistral: Nemo (free)"),
        ];
        assert_eq!(ids(&list, "").len(), 3);
        assert_eq!(
            ids(&list, "LLAMA 70b"),
            ["meta-llama/llama-3.3-70b-instruct"]
        );
        assert_eq!(ids(&list, "sonnet claude"), ["anthropic/claude-3.5-sonnet"]);
        assert_eq!(ids(&list, "free"), ["mistralai/mistral-nemo:free"]);
        assert!(ids(&list, "gpt").is_empty());
    }

    #[test]
    fn context_is_short() {
        assert_eq!(short_ctx(8192), "8k");
        assert_eq!(short_ctx(131072), "131k");
        assert_eq!(short_ctx(1048576), "1M");
        assert_eq!(short_ctx(512), "512");
    }

    #[test]
    fn the_effort_selector_steps_the_models_levels_and_enter_is_off() {
        let mut c = conn::Connection::new("chat", "x").unwrap();
        c.set("model", serde_json::json!("test-model"));
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        // The model's list entry declares only low/high: the selector
        // offers exactly those (no guessed suggestions appended).
        let key = t.models_key().unwrap();
        t.picker.models = Some((
            key,
            Arc::new(vec![
                ModelEntry {
                    id: "test-model".into(),
                    efforts: vec!["low".into(), "high".into()],
                    ..ModelEntry::default()
                },
                ModelEntry {
                    id: "mystery".into(),
                    efforts: vec!["low".into()],
                    ..ModelEntry::default()
                },
                ModelEntry {
                    id: "offmodel".into(),
                    efforts: vec!["off".into(), "low".into(), "high".into(), "max".into()],
                    ..ModelEntry::default()
                },
                ModelEntry {
                    id: "flashmodel".into(),
                    efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    ..ModelEntry::default()
                },
            ]),
        ));
        t.row = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Param(i) if t.defs[*i].key == "reasoning_effort"))
            .unwrap();
        assert_eq!(t.current_effort(), "", "starts unset (nothing sent)");
        // Enter opens manual text input (for models whose fetched
        // entry declares no levels, a typed custom level is the way
        // to set one); typed values normalize, empty means off.
        t.begin_edit();
        assert!(
            matches!(t.modal, Modal::Edit { .. }),
            "Enter opens the level editor"
        );
        t.commit_edit("Turbo").unwrap();
        assert_eq!(
            t.current_effort(),
            "turbo",
            "typed level stored (normalized)"
        );
        assert!(
            t.effort_choices().contains(&"turbo".to_string()),
            "typed level stays steppable"
        );
        t.commit_edit("").unwrap();
        assert_eq!(t.current_effort(), "", "empty typed level is unset");
        t.commit_edit("two words").unwrap_err();
        assert_eq!(
            t.current_effort(),
            "",
            "a multi-word level is refused, editor stays"
        );
        // Arrows step through exactly the declared levels: no guessed
        // suggestions, and unset is not a level (Enter + empty returns
        // to it). From unset, Right lands on the first declared level.
        assert_eq!(t.effort_choices(), ["low", "high"]);
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low");
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "high");
        t.adjust(1.0);
        assert_eq!(
            t.current_effort(),
            "low",
            "wraps to the first declared level"
        );
        t.adjust(-1.0);
        assert_eq!(t.current_effort(), "high", "wraps back to the last level");
        t.commit_edit("").unwrap();
        assert_eq!(t.current_effort(), "", "empty typed level is unset again");
        t.adjust(-1.0);
        assert_eq!(
            t.current_effort(),
            "high",
            "from unset, Left lands on the last declared level"
        );
        // A typed custom level is cleared when picking a model whose
        // fetched entry declares levels that do not include it...
        t.commit_edit("turbo").unwrap();
        assert_eq!(t.current_effort(), "turbo");
        t.pick_model("mystery");
        assert_eq!(t.current_effort(), "", "incompatible typed effort cleared");
        assert_eq!(t.current_model(), "mystery");
        // ...but kept when the list does not cover the picked model.
        t.commit_edit("turbo").unwrap();
        t.pick_model("gamma");
        assert_eq!(
            t.current_effort(),
            "turbo",
            "uncovered model keeps the typed level"
        );
        assert_eq!(t.current_model(), "gamma");
        // A model declaring `off` offers it as a real level (and picking
        // it with an unset effort stores it, since unset would send
        // nothing and the model's thinking default would apply)...
        t.commit_edit("").unwrap();
        assert_eq!(t.current_effort(), "");
        t.pick_model("offmodel");
        assert_eq!(t.current_effort(), "off", "declared off stored on pick");
        assert_eq!(t.effort_choices(), ["off", "low", "high", "max"]);
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low");
        t.adjust(-1.0);
        assert_eq!(t.current_effort(), "off");
        // ...while a model that does not declare `off` (forced thinking:
        // the server rejects `off`) offers no off level at all, and a
        // stored `off` is cleared on pick.
        t.pick_model("flashmodel");
        assert_eq!(t.current_effort(), "", "undeclared off cleared on pick");
        assert_eq!(
            t.effort_choices(),
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert!(!t
            .effort_choices()
            .iter()
            .any(|c| c == "off" || c.is_empty()));
    }

    #[test]
    fn effort_steps_before_the_model_list_arrives_are_replayed() {
        let mut c = conn::Connection::new("chat", "x").unwrap();
        c.set("model", serde_json::json!("test-model"));
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t.row = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Param(i) if t.defs[*i].key == "reasoning_effort"))
            .unwrap();
        let eidx = t
            .defs
            .iter()
            .position(|d| d.key == "reasoning_effort")
            .unwrap();
        // Pretend the fetch is already in flight: no model list yet, so
        // the selector knows only the unset/default level (or the stored
        // one below); presses must wait for the list, not be dropped.
        t.picker.loading = true;
        assert_eq!(t.current_effort(), "");
        t.adjust(1.0);
        t.adjust(1.0);
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "", "presses wait for the model list");
        let key = t.models_key().unwrap();
        t.picker.expected_key = Some(key.clone());
        let listed = || {
            Arc::new(vec![ModelEntry {
                id: "test-model".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..ModelEntry::default()
            }])
        };
        t.on_models(0, key.clone(), Ok(listed()));
        assert_eq!(t.current_effort(), "high", "all queued presses replayed");
        // A stored level is the only choice while the list is missing;
        // the first press must still move once the list lands.
        t.picker.models = None;
        t.picker.loading = true;
        t.set_param(eidx, Value::String("low".into()));
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low");
        t.on_models(0, key.clone(), Ok(listed()));
        assert_eq!(
            t.current_effort(),
            "medium",
            "first press moves off the stored level"
        );
        // A failed fetch drops the queued press instead of replaying it
        // against some later list.
        t.picker.models = None;
        t.picker.loading = true;
        t.set_param(eidx, Value::String(String::new()));
        t.adjust(-1.0);
        t.on_models(0, key, Err("offline".into()));
        assert_eq!(t.pending_effort_steps, 0);
        assert_eq!(t.current_effort(), "");
    }

    #[test]
    fn model_replies_are_scoped_to_request_and_connection() {
        let mut a = conn::Connection::new("chat", "a").unwrap();
        a.url = "http://127.0.0.1:1".to_string();
        let mut b = conn::Connection::new("chat", "b").unwrap();
        b.url = "http://127.0.0.1:2".to_string();
        let store = conn::Store {
            active: "a".to_string(),
            connections: vec![a, b],
        };
        let key_a = store.connections[0].model_list_key();
        let key_b = store.connections[1].model_list_key();
        assert_ne!(key_a, key_b);
        let mut same_addr_other_key = store.connections[0].clone();
        same_addr_other_key.api_key = "other".into();
        assert_ne!(key_a, same_addr_other_key.model_list_key());
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t.picker.req = 2;
        t.picker.expected_key = Some(key_a.clone());
        t.picker.loading = true;
        // An older request's reply is dropped without clearing loading.
        t.on_models(1, key_a.clone(), Ok(Arc::new(vec![entry("stale", "")])));
        assert!(t.picker.loading, "older request leaves loading alone");
        assert!(t.cached_models().is_none());
        // A reply for another connection is dropped too.
        t.on_models(
            2,
            key_b.clone(),
            Ok(Arc::new(vec![entry("other-connection", "")])),
        );
        assert!(t.picker.loading, "other connection's reply ignored");
        assert!(t.cached_models().is_none());
        // The current request for the current connection lands.
        t.on_models(2, key_a, Ok(Arc::new(vec![entry("own", "")])));
        assert!(!t.picker.loading);
        assert_eq!(t.cached_models().unwrap()[0].id, "own");
    }

    #[test]
    fn fetched_model_limits_raise_the_slider_maxima() {
        let mut c = conn::Connection::new("chat", "x").unwrap();
        c.set("model", serde_json::json!("big-model"));
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        let slider_max = |t: &Tui, key: &str| {
            t.defs
                .iter()
                .find(|d| d.key == key)
                .and_then(|d| match d.kind {
                    ParamKind::Slider { max, .. } => Some(max),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(slider_max(&t, "max_context"), 262144.0);
        assert_eq!(slider_max(&t, "max_tokens"), 32768.0);
        let key = t.models_key().unwrap();
        t.picker.req = 1;
        t.picker.expected_key = Some(key.clone());
        t.picker.loading = true;
        t.on_models(
            1,
            key,
            Ok(Arc::new(vec![
                ModelEntry {
                    id: "big-model".into(),
                    context: Some(524288),
                    max_output: Some(65536),
                    ..ModelEntry::default()
                },
                ModelEntry {
                    id: "small-model".into(),
                    context: Some(16384),
                    ..ModelEntry::default()
                },
                ModelEntry {
                    id: "context-only".into(),
                    context: Some(524288),
                    ..ModelEntry::default()
                },
            ])),
        );
        assert_eq!(slider_max(&t, "max_context"), 524288.0);
        assert_eq!(slider_max(&t, "max_tokens"), 65536.0);
        // Another model's limits replace them; without a declared output
        // limit the context window is the reply ceiling.
        t.pick_model("small-model");
        assert_eq!(slider_max(&t, "max_context"), 16384.0);
        assert_eq!(slider_max(&t, "max_tokens"), 16384.0);
        // A large context without a declared output cap raises only the
        // context ceiling; the reply ceiling stays at its default maximum.
        t.pick_model("context-only");
        assert_eq!(slider_max(&t, "max_context"), 524288.0);
        assert_eq!(slider_max(&t, "max_tokens"), 32768.0);
        // An unknown model restores the provider's default ranges.
        t.pick_model("unknown-model");
        assert_eq!(slider_max(&t, "max_context"), 262144.0);
        assert_eq!(slider_max(&t, "max_tokens"), 32768.0);
        // End on the context slider reaches the fetched model's ceiling.
        t.pick_model("big-model");
        let ci = t.defs.iter().position(|d| d.key == "max_context").unwrap();
        let cd = t.defs[ci];
        t.set_param(ci, cd.snap(1_000_000.0));
        assert_eq!(
            t.conn().unwrap().params["max_context"],
            serde_json::json!(524288)
        );
    }

    #[test]
    fn hand_editing_a_sampler_clears_the_preset_stamp() {
        let mut c = conn::Connection::new("openai", "x").unwrap();
        c.preset_stamp = "Voyage".to_string();
        c.preset_id = "voyage".to_string();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        assert_eq!(t.conn().unwrap().preset_stamp, "Voyage");
        let temp_idx = t.defs.iter().position(|d| d.key == "temperature").unwrap();
        t.set_param(temp_idx, serde_json::json!(1.5));
        assert_eq!(t.conn().unwrap().preset_stamp, "");
        assert_eq!(t.conn().unwrap().preset_id, "");
        assert_eq!(
            t.conn().unwrap().params["temperature"],
            serde_json::json!(1.5)
        );
        assert!(t.dirty);
    }

    #[test]
    fn applying_a_builtin_sampler_preset_ends_rp_preset_ownership_even_if_unchanged() {
        let mut c = conn::Connection::new("openai", "x").unwrap();
        c.preset_stamp = "Voyage".to_string();
        c.preset_id = "voyage".to_string();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        // Put the connection on the Normal preset's values first, then set
        // the RP stamp/id again: applying Normal now fires no set_param at all.
        let normal = t.presets()[0].values.clone();
        for (k, v) in &normal {
            if let Some(i) = t.defs.iter().position(|d| d.key == *k) {
                t.set_param(i, v.clone());
            }
        }
        if let Some(c) = t.conn_mut() {
            c.preset_stamp = "Voyage".to_string();
            c.preset_id = "voyage".to_string();
        }
        t.dirty = false;
        t.apply_preset(0);
        assert_eq!(t.conn().unwrap().preset_stamp, "");
        assert_eq!(t.conn().unwrap().preset_id, "");
        assert!(t.dirty);
    }
    #[test]
    fn provider_catalog_picker_filters_scrolls_and_adds_a_profile() {
        let c = conn::Connection::new("chat", "x").unwrap();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);

        // 50+ entries are available: 2 generic + the 54-profile catalog.
        assert!(filtered_kinds("").len() >= 54);
        assert!(filtered_kinds("beaver")
            .iter()
            .any(|p| p.kind() == "beavernet"));
        assert!(
            filtered_kinds("frontier cloud").len() >= 10,
            "multi-word filter matches category + label"
        );
        assert_eq!(
            filtered_kinds("llamacpp")
                .iter()
                .map(|p| p.kind())
                .collect::<Vec<_>>(),
            ["llamacpp_server"]
        );

        // `n` opens the picker. Down past the visible window scrolls it.
        t.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(matches!(
            t.modal,
            Modal::PickKind {
                sel: 0,
                scroll: 0,
                ..
            }
        ));
        for _ in 0..(PICK_KIND_VISIBLE + 2) {
            t.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        match &t.modal {
            Modal::PickKind {
                sel,
                scroll,
                filter,
            } => {
                assert_eq!(*sel, PICK_KIND_VISIBLE + 2);
                let rows = pick_rows(&grouped_kinds(""));
                let line = pick_selected_line(&rows, *sel).unwrap();
                assert_eq!(*scroll, line + 1 - PICK_KIND_VISIBLE);
                assert!(filter.is_empty());
            }
            _ => panic!("picker still open"),
        }
        // Esc cancels without adding anything.
        t.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None));
        assert_eq!(t.store.connections.len(), 1);

        // Typing filters, Enter adds the highlighted provider with its
        // catalog defaults (base URL and parameters).
        t.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        for ch in "beaver".chars() {
            t.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert!(matches!(&t.modal, Modal::PickKind { sel: 0, .. }
            if matches!(filtered_kinds("beaver").first(), Some(p) if p.kind() == "beavernet")));
        t.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None));
        assert_eq!(t.store.connections.len(), 2);
        let added = t.store.connections.last().unwrap();
        assert_eq!(added.kind, "beavernet");
        assert_eq!(added.url, "https://net.beaverai.org/v1");
        let p = added.provider().unwrap();
        let toggle = p
            .params()
            .into_iter()
            .find(|d| d.key == "use_tokenizer")
            .unwrap();
        assert!(!p.tokenizes(&added.resolved()));
        assert!(matches!(toggle.kind, ParamKind::Toggle { default: false }));
        assert!(p.params().iter().any(|d| d.key == "reasoning_effort"));
    }

    #[test]
    fn local_catalog_profiles_show_opt_out_counting_and_reasoning_rows() {
        let mut c = conn::Connection::new("llamacpp_server", "local").unwrap();
        c.url = "http://127.0.0.1:8080".into();
        let store = conn::Store {
            active: "local".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        let p = t.conn().unwrap().provider().unwrap();
        let toggle = p
            .params()
            .into_iter()
            .find(|d| d.key == "use_tokenizer")
            .unwrap();
        assert!(matches!(toggle.kind, ParamKind::Toggle { default: true }));
        assert!(t.conn().unwrap().get(&toggle).as_bool().unwrap());
        assert!(p.tokenizes(&t.conn().unwrap().resolved()));
        // Hosted catalog profiles show the same row but off by default.
        let mut c = conn::Connection::new("openai_cloud", "cloud").unwrap();
        c.url = "https://api.openai.com".into();
        let store = conn::Store {
            active: "cloud".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        let p = t.conn().unwrap().provider().unwrap();
        let toggle = p
            .params()
            .into_iter()
            .find(|d| d.key == "use_tokenizer")
            .unwrap();
        assert!(matches!(toggle.kind, ParamKind::Toggle { default: false }));
        assert!(!t.conn().unwrap().get(&toggle).as_bool().unwrap());
    }
    #[test]
    fn provider_catalog_picker_click_picks_a_visible_row() {
        let c = conn::Connection::new("chat", "x").unwrap();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        for ch in "requesty".chars() {
            t.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        // The draw pass records where the visible rows landed; simulate a
        // click on the first visible row.
        t.kind_rows = Rect::new(2, 4, 40, 6);
        t.kind_start = 0;
        // Row 0 is the group header; row 1 is the first provider.
        t.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(matches!(t.modal, Modal::None), "click closes the picker");
        let added = t.store.connections.last().unwrap();
        assert_eq!(added.kind, "requesty");
        assert_eq!(added.url, "https://router.requesty.ai/v1");
    }
    #[test]
    fn provider_catalog_groups_generic_and_categories_with_spacers() {
        let groups = grouped_kinds("");
        let titles: Vec<&str> = groups.iter().map(|(t, _)| *t).collect();
        assert_eq!(titles[0], "Generic endpoints");
        assert!(titles.contains(&"Frontier cloud APIs"));
        assert!(titles.contains(&"Cloud inference"));
        assert!(titles.contains(&"Gateways and routers"));
        assert!(titles.contains(&"Local / self-hosted"));
        let generic: Vec<&str> = groups[0].1.iter().map(|p| p.kind()).collect();
        assert_eq!(generic, ["openai", "chat", "plugin"]);
        assert!(groups[0]
            .1
            .iter()
            .any(|p| p.label() == "Generic text completion"));
        assert!(groups[0]
            .1
            .iter()
            .any(|p| p.label() == "Generic chat completion"));
        let all_kinds: Vec<&str> = filtered_kinds("").iter().map(|p| p.kind()).collect();
        for gone in ["llamacpp", "openrouter", "ollama"] {
            assert!(!all_kinds.contains(&gone), "{gone} must not be in picker");
        }
        assert!(all_kinds.contains(&"llamacpp_server"));
        assert!(all_kinds.contains(&"ollama_chat"));
        assert!(all_kinds.contains(&"openrouter_chat"));
        let rows = pick_rows(&groups);
        let headers = rows
            .iter()
            .filter(|r| matches!(r, PickRow::Header(_)))
            .count();
        let blanks = rows.iter().filter(|r| matches!(r, PickRow::Blank)).count();
        assert_eq!(headers, groups.len());
        assert_eq!(blanks, groups.len() - 1, "blank spacer between groups");
        // Filtering keeps only matching groups and still finds both generic
        // chat/text options by label words.
        let chat = filtered_kinds("chat completion");
        assert!(chat.iter().any(|p| p.kind() == "chat"));
        let text = filtered_kinds("text completion");
        assert!(text.iter().any(|p| p.kind() == "openai"));
        let frontier = grouped_kinds("frontier");
        assert_eq!(frontier.len(), 1);
        assert_eq!(frontier[0].0, "Frontier cloud APIs");
    }
    #[test]
    fn catalog_picker_scroll_keeps_group_heading_and_wheel_steps() {
        let groups = grouped_kinds("");
        let rows = pick_rows(&groups);
        let n = pick_provider_count(&rows);
        // Selection at the top after scrolling back keeps the Generic
        // endpoints heading visible (scroll 0, provider row 1).
        assert_eq!(pick_kind_scroll(&rows, 0, 5, PICK_KIND_VISIBLE), 0);
        // Last provider scrolls to the bottom and stays fully visible.
        let last = n - 1;
        let s = pick_kind_scroll(&rows, last, 0, PICK_KIND_VISIBLE);
        let line = pick_selected_line(&rows, last).unwrap();
        assert!(line >= s && line < s + PICK_KIND_VISIBLE);

        let c = conn::Connection::new("chat", "x").unwrap();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        t.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(matches!(t.modal, Modal::PickKind { sel: 1, .. }));
        t.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        t.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert!(matches!(
            t.modal,
            Modal::PickKind {
                sel: 0,
                scroll: 0,
                ..
            }
        ));
    }
    #[test]
    fn catalog_address_is_locked_and_generic_chat_url_associates() {
        assert!(address_locked("beavernet"));
        assert!(address_locked("nanogpt"));
        assert!(!address_locked("chat"));
        assert!(!address_locked("openai"));
        // Profiles whose default URL is a placeholder (Azure resource,
        // Vertex project/location, Databricks workspace, Cloudflare
        // account) must stay editable or they can never be used.
        for placeholder in ["azure", "vertex", "databricks", "cloudflare"] {
            assert!(
                !address_locked(placeholder),
                "{placeholder} placeholder address stays editable"
            );
        }
        // Local/self-hosted profiles keep an editable address: their
        // catalog URL is only a default for whatever host/port is used.
        for local in [
            "ollama_chat",
            "llamacpp_server",
            "vllm",
            "sglang",
            "lmstudio",
            "koboldcpp",
            "tabbyapi",
            "localai",
            "mlxlm",
            "dockermodelrunner",
        ] {
            assert!(!address_locked(local), "{local} address stays editable");
        }

        // A generic chat connection keeps its kind even when pointed at a
        // catalog profile's URL; its address stays editable.
        let mut c = conn::Connection::new("chat", "x").unwrap();
        c.url = "http://127.0.0.1:9".to_string();
        c.set("model", serde_json::json!("m"));
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        let url_row = t.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        t.row = url_row;
        t.begin_edit();
        assert!(
            matches!(t.modal, Modal::Edit { .. }),
            "generic chat address edits"
        );
        t.commit_edit("https://net.beaverai.org/v1").unwrap();
        assert_eq!(t.conn().unwrap().kind, "chat");
        assert_eq!(t.conn().unwrap().url, "https://net.beaverai.org/v1");
        assert_eq!(
            t.conn().unwrap().params.get("model"),
            Some(&serde_json::json!("m"))
        );

        // A custom-address generic chat connection stays generic and editable.
        let mut c2 = conn::Connection::new("chat", "custom").unwrap();
        c2.url = "http://127.0.0.1:9".to_string();
        let store2 = conn::Store {
            active: "custom".to_string(),
            connections: vec![c2],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t2 = Tui::new(store2, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t2.row = t2.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        t2.begin_edit();
        t2.commit_edit("https://custom.example.test/v1").unwrap();
        assert_eq!(t2.conn().unwrap().kind, "chat");
        assert!(!address_locked(&t2.conn().unwrap().kind));

        // A local/self-hosted profile keeps its kind but takes a custom
        // address (any host/port), seeded from the catalog default.
        let mut c3 = conn::Connection::new("llamacpp_server", "homelab").unwrap();
        c3.url = "http://127.0.0.1:8080".to_string();
        let store3 = conn::Store {
            active: "homelab".to_string(),
            connections: vec![c3],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t3 = Tui::new(store3, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t3.row = t3.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        t3.begin_edit();
        assert!(
            matches!(t3.modal, Modal::Edit { .. }),
            "local profile address edits"
        );
        t3.commit_edit("http://192.168.1.20:9999").unwrap();
        assert_eq!(t3.conn().unwrap().kind, "llamacpp_server");
        assert_eq!(t3.conn().unwrap().url, "http://192.168.1.20:9999");
    }

    #[test]
    fn catalog_picker_filter_uses_terminal_cursor_like_model_picker() {
        use ratatui::backend::{Backend, TestBackend};
        use ratatui::Terminal;
        let c = conn::Connection::new("chat", "x").unwrap();
        let store = conn::Store {
            active: "x".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        t.modal = Modal::PickKind {
            sel: 0,
            scroll: 0,
            filter: "beaver".to_string(),
        };
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut t)).unwrap();
        // " Filter: " (9 cols) + "beaver" (6 cols) on the filter line (row 1);
        // no fake block glyph is drawn in the filter text.
        assert_eq!(
            term.backend_mut().get_cursor_position().unwrap(),
            Position::new(15, 1)
        );
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("Filter: beaver"), "{text}");
        assert!(!text.contains('\u{258f}'), "no fake cursor glyph: {text}");
    }

    fn api_tui_with_conns(names: &[&str], active: &str) -> Tui {
        let store = conn::Store {
            active: active.to_string(),
            connections: names
                .iter()
                .map(|n| conn::Connection::new("chat", n).unwrap())
                .collect(),
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0)
    }

    #[test]
    fn space_and_enter_toggle_boolean_rows() {
        let mut c = conn::Connection::new("llamacpp_server", "local").unwrap();
        c.url = "http://127.0.0.1:8080".into();
        let store = conn::Store {
            active: "local".to_string(),
            connections: vec![c],
        };
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let (mtx, _mrx) = tokio::sync::mpsc::channel(16);
        let mut t = Tui::new(store, tx, mtx, Arc::new(Services::new().unwrap()), 0);
        let idx = t
            .defs
            .iter()
            .position(|d| d.key == "use_tokenizer")
            .unwrap();
        t.row = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Param(i) if *i == idx))
            .unwrap();
        t.focus_list = false;
        let toggle = t.defs[idx];
        let before = t.conn().unwrap().get(&toggle).as_bool().unwrap_or(false);
        t.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(
            t.conn().unwrap().get(&toggle).as_bool().unwrap(),
            !before,
            "Space toggles the switch"
        );
        t.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            t.conn().unwrap().get(&toggle).as_bool().unwrap(),
            before,
            "Enter toggles it back"
        );
    }

    fn draw_api(t: &mut Tui, w: u16, h: u16) -> String {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, t)).unwrap();
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn text_fields_open_in_the_modal_editor() {
        let mut t = api_tui_with_conns(&["local"], "local");
        t.row = t.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        t.begin_edit();
        // The modal editor opens on the current value, ready to type.
        match &t.modal {
            Modal::Edit { title, edit } => {
                assert_eq!(title, "Address");
                assert_eq!(edit.input.text, "http://127.0.0.1:8000");
                assert!(edit.single, "address is a one-line field");
                assert_eq!(edit.input.mode, Mode::Insert);
                assert_eq!(edit.input.cursor, edit.input.len_chars());
            }
            _ => panic!("expected the modal editor"),
        }
        // Typing appends (Insert at end); Enter accepts and commits.
        for c in "/v1".chars() {
            assert_eq!(
                t.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
                None
            );
        }
        t.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None), "Enter closes the modal");
        assert_eq!(t.conn().unwrap().url, "http://127.0.0.1:8000/v1");
    }

    #[test]
    fn modal_editor_draws_over_the_settings() {
        let mut t = api_tui_with_conns(&["local"], "local");
        t.row = t.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        t.begin_edit();
        let text = draw_api(&mut t, 80, 20);
        assert!(
            text.contains("Address"),
            "modal titled by the field:\n{text}"
        );
        assert!(
            text.contains("http://127.0.0.1:8000"),
            "current value in the modal:\n{text}"
        );
        assert!(
            !text.contains("Connections"),
            "settings list cleared behind the modal backdrop:\n{text}"
        );
    }

    #[test]
    fn modal_editor_escape_cancels_without_committing() {
        let mut t = api_tui_with_conns(&["local"], "local");
        t.row = t.rows.iter().position(|r| matches!(r, Row::Url)).unwrap();
        let before = t.conn().unwrap().url.clone();
        t.begin_edit();
        t.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        // Esc: INSERT → NORMAL (still open); Esc again arms; Esc cancels.
        t.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(
            matches!(t.modal, Modal::Edit { .. }),
            "first Esc only leaves INSERT"
        );
        t.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        t.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(t.modal, Modal::None), "repeated Esc cancels");
        assert_eq!(t.conn().unwrap().url, before, "nothing committed");
    }

    #[test]
    fn multiline_text_fields_accept_with_ctrl_s() {
        let mut t = api_tui_with_conns(&["local"], "local");
        let row = t
            .rows
            .iter()
            .position(|r| matches!(r, Row::Param(i) if t.defs[*i].key == "extra_body"))
            .expect("extra_body row");
        t.row = row;
        t.begin_edit();
        match &t.modal {
            Modal::Edit { edit, .. } => {
                assert!(!edit.single, "extra_body edits multi-line");
            }
            _ => panic!("expected the modal editor"),
        }
        for c in "{\"a\":1}".chars() {
            t.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        t.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(matches!(t.modal, Modal::None), "Ctrl+S accepts");
        assert_eq!(
            t.conn().unwrap().params.get("extra_body"),
            Some(&serde_json::json!("{\"a\":1}"))
        );
    }

    #[test]
    fn narrow_terminal_still_shows_connections_stacked() {
        let mut t = api_tui_with_conns(&["local", "cloud", "third"], "local");
        let text = draw_api(&mut t, 40, 16);
        assert!(text.contains("Connections"), "{text}");
        for name in ["local", "cloud", "third"] {
            assert!(text.contains(name), "{name} missing:\n{text}");
        }
        assert!(text.contains("+ new"), "{text}");
        assert!(text.contains("Address"), "settings still below:\n{text}");
        // A blank row separates the connections bar from the settings.
        let lines: Vec<&str> = text.lines().collect();
        let seg_row = lines.iter().position(|l| l.contains("+ new")).unwrap();
        let settings_row = lines
            .iter()
            .position(|l| l.trim() == "Connection")
            .expect("settings header drawn");
        assert!(
            settings_row >= seg_row + 2,
            "blank spacer between connections and settings:\n{text}"
        );
        assert!(t.list_rect.width > 0, "Tab can focus the connections bar");
        assert!(!t.conn_segments.is_empty(), "segments recorded for clicks");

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
        assert_eq!(t.cur, 1);
        assert!(t.focus_list);

        // Tab leaves and re-enters the connections bar even when narrow.
        t.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(!t.focus_list);
        t.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(t.focus_list);
    }

    #[test]
    fn tab_and_down_switch_connection_on_narrow_terminal() {
        let mut t = api_tui_with_conns(&["local", "cloud", "third"], "local");
        let text = draw_api(&mut t, 44, 16);
        assert!(
            text.lines().next().is_some_and(|l| l.contains("local")),
            "header shows the active connection:\n{text}"
        );
        t.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(t.focus_list, "Tab focuses the stacked connections bar");
        t.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(t.cur, 1, "Down moves to the next connection");
        let text = draw_api(&mut t, 44, 16);
        assert!(
            text.lines().next().is_some_and(|l| l.contains("cloud")),
            "header switched to cloud:\n{text}"
        );
        assert!(!t.dirty, "switching connections alone is not a change");
        t.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(t.quit, "q quits /api straight back to the chat");
    }

    #[test]
    fn stacked_connections_navigate_as_a_grid() {
        // Six 7-char names at 44 cols lay out 3 per row, 2 rows:
        //   aaaaaaa bbbbbbb ccccccc
        //   ddddddd eeeeeee fffffff
        let names = [
            "aaaaaaa", "bbbbbbb", "ccccccc", "ddddddd", "eeeeeee", "fffffff",
        ];
        let mut t = api_tui_with_conns(&names, "aaaaaaa");
        let _ = draw_api(&mut t, 44, 16);
        assert_eq!(t.conn_segments.len(), 7, "6 connections + +new drawn");
        t.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(t.focus_list);
        let key = |t: &mut Tui, code| {
            t.on_key(KeyEvent::new(code, KeyModifiers::NONE));
            t.cur
        };
        assert_eq!(key(&mut t, KeyCode::Down), 3, "Down: a → d (same column)");
        assert_eq!(key(&mut t, KeyCode::Right), 4, "Right: d → e");
        assert_eq!(key(&mut t, KeyCode::Up), 1, "Up: e → b");
        assert_eq!(key(&mut t, KeyCode::Char('h')), 0, "h: b → a");
        assert_eq!(key(&mut t, KeyCode::Char('l')), 1, "l: a → b");
        assert_eq!(key(&mut t, KeyCode::Left), 0, "Left: b → a");
        assert_eq!(
            key(&mut t, KeyCode::Left),
            5,
            "Left at the grid start wraps to the last segment"
        );
        assert_eq!(
            key(&mut t, KeyCode::Down),
            2,
            "Down on the last row wraps to the first row, same column"
        );
        assert_eq!(
            key(&mut t, KeyCode::Up),
            5,
            "Up on the first row wraps to the last row, same column"
        );
        assert_eq!(
            key(&mut t, KeyCode::Right),
            0,
            "Right wraps from the last segment back to the first"
        );
    }

    #[test]
    fn narrow_terminal_with_many_connections_windows_around_selected() {
        let names: Vec<String> = (0..14).map(|i| format!("conn{i:02}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut t = api_tui_with_conns(&refs, "conn00");
        t.select_conn(13);
        let text = draw_api(&mut t, 44, 12);
        assert!(text.contains("Connections"), "{text}");
        assert!(
            text.contains("conn13"),
            "selected connection visible:\n{text}"
        );
        assert!(text.contains("+ new"), "{text}");
        assert!(text.contains("Address"), "settings still visible:\n{text}");
    }

    #[test]
    fn short_wide_terminal_windows_the_connection_list() {
        let names: Vec<String> = (0..12).map(|i| format!("conn{i:02}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut t = api_tui_with_conns(&refs, "conn00");
        t.select_conn(11);
        let text = draw_api(&mut t, 80, 10);
        assert!(text.contains("Connections"), "{text}");
        assert!(
            text.contains("conn11"),
            "selected connection in window:\n{text}"
        );
        assert!(text.contains("+ new"), "{text}");
        assert!(
            !text.contains("conn00"),
            "window scrolled past the first:\n{text}"
        );
        assert_eq!(t.list_start, 8);
    }
    #[test]
    fn api_screen_reports_taps_on_its_text_inputs() {
        let down = |x, y| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };

        // Text editor modal.
        let mut t = api_tui_with_conns(&["local"], "local");
        t.modal = Modal::Edit {
            title: "Name".into(),
            edit: Box::new(MultiEdit::open(&Input::default(), "local".into(), true)),
        };
        let _ = draw_api(&mut t, 80, 20);
        let rect = match &t.modal {
            Modal::Edit { edit, .. } => edit.text_rect,
            _ => panic!("edit modal expected"),
        };
        let mut screen = ApiScreen {
            t,
            rx: None,
            mrx: None,
            tap_keyboard: false,
        };
        let _ = screen.on_event(down(rect.x + 1, rect.y));
        assert!(screen.take_tap_keyboard(), "text editor tap is reported");
        let _ = screen.on_event(down(0, 0));
        assert!(!screen.take_tap_keyboard());

        // Kind picker filter line.
        let mut t = api_tui_with_conns(&["local"], "local");
        t.modal = Modal::PickKind {
            sel: 0,
            scroll: 0,
            filter: String::new(),
        };
        let _ = draw_api(&mut t, 80, 20);
        let r = t.kind_filter_rect;
        assert!(r.width > 0);
        let mut screen = ApiScreen {
            t,
            rx: None,
            mrx: None,
            tap_keyboard: false,
        };
        let _ = screen.on_event(down(r.x + 2, r.y));
        assert!(screen.take_tap_keyboard(), "kind filter tap is reported");
        let _ = screen.on_event(down(r.x + 2, r.y + 1));
        assert!(
            !screen.take_tap_keyboard(),
            "click below the filter is not a text tap"
        );
    }
    #[test]
    fn vim_motions_jump_connections_and_form_rows_only_when_enabled() {
        let mut t = api_tui_with_conns(&["a", "b", "c"], "b");
        let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        t.focus_list = false;
        let first = t
            .rows
            .iter()
            .position(|r| !matches!(r, Row::Header(_) | Row::Blank))
            .unwrap();
        let last = t
            .rows
            .iter()
            .rposition(|r| !matches!(r, Row::Header(_) | Row::Blank))
            .unwrap();
        t.row = first;
        t.on_key_plain(k('G'));
        assert_eq!(t.row, last);
        t.on_key_plain(k('g'));
        t.on_key_plain(k('g'));
        assert_eq!(t.row, first);

        t.focus_list = true;
        t.cur = 1;
        t.on_key_plain(k('G'));
        assert_eq!(t.cur, 2);
        t.on_key_plain(k('g'));
        t.on_key_plain(k('g'));
        assert_eq!(t.cur, 0);

        t.edit_cfg.configure(false, vec![]);
        t.cur = 1;
        t.focus_list = true;
        t.on_key_plain(k('G'));
        assert_eq!(t.cur, 1);
        t.focus_list = false;
        t.row = first;
        t.on_key_plain(k('G'));
        assert_eq!(t.row, first);
    }

}
