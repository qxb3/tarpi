//! `/api`: a full-screen manager for the standalone API connections
//! (see `conn`), opened from inside a chat. Lists the saved connections,
//! edits the server address and API key, and shows every model setting of the
//! selected connection as a slider, switch or text field. Which settings exist
//! comes from the connection kind (`conn::Provider::params`), so a new kind of
//! connection needs no changes here.

use crate::conn::{self, Connection, Info, ModelEntry, ModelListKey, ParamDef, ParamKind, Store};
use crate::services::Services;
use crate::theme;
use crate::ui::{is_hovered, Button, Component};
use crate::tui::{confirm_choice, nav_selection, keep_row_visible, ConfirmChoice};
use std::sync::Arc;
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use serde_json::Value;
use tokio::sync::mpsc::{channel, Receiver, Sender};

/// What a connection test came back with (`Err` = a message to show).
type Probe = std::result::Result<Info, String>;

/// A test reply: the request number that asked for it, then the result.
type ProbeMsg = (u64, Probe);

/// A fetched model list: the request number, the connection identity the
/// fetch was for, then the list (or a message to show).
type ModelsMsg = (
    u64,
    ModelListKey,
    std::result::Result<Vec<ModelEntry>, String>,
);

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
    /// Typing a value for the selected row.
    Edit {
        title: String,
        buf: Vec<char>,
        cur: usize,
    },
    Confirm(Confirm),
    /// Choosing the kind of a new connection.
    PickKind(usize),
    /// Choosing a preset (Normal, Creative, ...) for the selected connection.
    PickPreset(usize),
    /// Choosing the model from the backend's own list (`Provider::model_source`):
    /// the typed filter and the highlighted entry of the matches.
    PickModel {
        filter: Vec<char>,
        sel: usize,
    },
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
    rows_rect: Rect,
    track_x: u16,
    track_w: u16,
    tx: Sender<ProbeMsg>,
    /// Request number of the latest probe; replies for older ones are dropped.
    probe_req: u64,
    /// The last model list fetched, with the connection identity it came
    /// from. A different connection must never reuse it.
    models: Option<(ModelListKey, Vec<ModelEntry>)>,
    models_loading: bool,
    models_err: Option<String>,
    /// Request number of the latest model-list fetch; replies for older ones
    /// (another connection, or before an address/key edit) are dropped.
    models_req: u64,
    /// Left/Right presses on the reasoning-effort selector made before the
    /// model list arrived (its levels come from the list): replayed when
    /// the list lands so the first presses are not dropped.
    pending_effort_steps: i32,
    mtx: Sender<ModelsMsg>,
    /// Shared services: the one HTTP client and the single-flight model
    /// cache (keyed by connection identity and `conn_rev`).
    services: Arc<Services>,
    conn_rev: u64,
    /// Where the model picker drew its list, and the first entry shown.
    pick_rect: Rect,
    pick_top: usize,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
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
            rows_rect: Rect::default(),
            track_x: 0,
            track_w: 0,
            tx,
            probe_req: 0,
            models: None,
            models_loading: false,
            models_err: None,
            models_req: 0,
            pending_effort_steps: 0,
            mtx,
            services,
            conn_rev,
            pick_rect: Rect::default(),
            pick_top: 0,
            hover: None,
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
        self.defs = self
            .conn()
            .and_then(|c| c.provider())
            .map(|p| p.params())
            .unwrap_or_default();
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
            || matches!(self.rows.get(self.row), Some(Row::Header(_)) | Some(Row::Blank) | None)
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
        self.models_req = self.models_req.wrapping_add(1);
        self.models_loading = false;
        self.models_err = None;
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
            self.dirty = true;
        }
        // The test result names a model (and its context length): it no
        // longer describes this connection once the model changes, like a
        // new address or key (those invalidate it in `commit_edit`).
        if d.key == "model" {
            self.invalidate_probe();
            self.update_model_limits();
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
        if self.model_source().is_some()
            && self.cached_models().is_none()
            && !self.models_loading
        {
            self.load_models(false);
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
                let v = if max { choices[choices.len() - 1].clone() } else { choices[0].clone() };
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
    fn models_key(&self) -> Option<ModelListKey> {
        self.conn().map(|c| c.model_list_key())
    }

    /// The fetched list, if it is the selected connection's.
    fn cached_models(&self) -> Option<&Vec<ModelEntry>> {
        let key = self.models_key()?;
        match &self.models {
            Some((k, list)) if *k == key => Some(list),
            _ => None,
        }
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
            } else if matches!(d.key, "max_tokens" | "n_predict" | "num_predict") {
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

    /// Ids of the models matching `filter`, in list order.
    fn match_ids(&self, filter: &[char]) -> Vec<String> {
        let text: String = filter.iter().collect();
        match self.cached_models() {
            Some(list) => filter_models(list, &text)
                .into_iter()
                .map(|m| m.id.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    /// Where the current model sits among the matches (0 if it is not there).
    fn model_pos(&self, filter: &[char]) -> usize {
        let cur = self.current_model();
        self.match_ids(filter)
            .iter()
            .position(|id| *id == cur)
            .unwrap_or(0)
    }

    /// Fetch the selected connection's model list. `force` bypasses a fresh
    /// cached success (Ctrl+R in the picker); ordinary prefetches reuse it.
    fn load_models(&mut self, force: bool) {
        let Some(c) = self.conn().cloned() else {
            return;
        };
        let key = c.model_list_key();
        self.models_req = self.models_req.wrapping_add(1);
        let req = self.models_req;
        self.models_loading = true;
        self.models_err = None;
        let tx = self.mtx.clone();
        let services = self.services.clone();
        let conn_rev = self.conn_rev;
        self.services.spawn_service(async move {
            // Single-flighted through the services model cache.
            let res = if force {
                services.refresh_models(&c, conn_rev).await
            } else {
                services.models_for(&c, conn_rev).await
            }
            .map(|arc| (*arc).clone());
            let _ = tx.send((req, key, res)).await;
        });
    }

    fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Vec<ModelEntry>, String>,
    ) {
        // A reply for an older request or another connection must not touch
        // the selected connection's list or loading state.
        if req != self.models_req || self.models_key().as_ref() != Some(&key) {
            return;
        }
        self.models_loading = false;
        match res {
            Ok(list) => {
                self.models = Some((key, list));
                self.models_err = None;
                // Put the highlight on the model in use, unless the person
                // already started typing or moving.
                let pos = if let Modal::PickModel { filter, sel } = &self.modal {
                    if filter.is_empty() && *sel == 0 {
                        Some(self.model_pos(filter))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let (Some(p), Modal::PickModel { sel, .. }) = (pos, &mut self.modal) {
                    *sel = p;
                }
                self.replay_pending_effort();
            }
            Err(e) => {
                self.models_err = Some(e);
                self.pending_effort_steps = 0;
            }
        }
        self.update_model_limits();
    }

    fn open_model_picker(&mut self) {
        self.prefetch_models();
        let filter: Vec<char> = Vec::new();
        let sel = self.model_pos(&filter);
        self.modal = Modal::PickModel { filter, sel };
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
        if !effort.is_empty()
            && entry.is_some()
            && knows_model
            && (no_reasoning || !self.offered_efforts(id, entry.as_ref()).contains(&effort))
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
        let Modal::PickModel { filter, sel } = std::mem::replace(&mut self.modal, Modal::None)
        else {
            return;
        };
        let ids = self.match_ids(&filter);
        let last = ids.len().saturating_sub(1);
        let mut sel = sel.min(last);
        let mut keep = true;
        match m.kind {
            MouseEventKind::ScrollUp => sel = sel.saturating_sub(3),
            MouseEventKind::ScrollDown => sel = (sel + 3).min(last),
            MouseEventKind::Down(MouseButton::Left)
                if self.pick_rect.contains(Position::new(m.column, m.row)) => {
                    let idx = self.pick_top + (m.row - self.pick_rect.y) as usize;
                    if let Some(id) = ids.get(idx) {
                        keep = false;
                        self.pick_model(id);
                    }
                }
            _ => {}
        }
        if keep {
            self.modal = Modal::PickModel { filter, sel };
        }
    }

    // ------------------------------------------------------------ editing

    fn begin_edit(&mut self) {
        let Some(row) = self.rows.get(self.row).copied() else {
            return;
        };
        let (title, text) = match row {
            Row::Header(_) | Row::Blank => return,
            Row::Name => (
                "Name".to_string(),
                self.conn().map(|c| c.name.clone()).unwrap_or_default(),
            ),
            Row::Url => (
                "Address".to_string(),
                self.conn().map(|c| c.url.clone()).unwrap_or_default(),
            ),
            Row::Key => (
                "API key".to_string(),
                self.conn().map(|c| c.api_key.clone()).unwrap_or_default(),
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
                (d.label.to_string(), d.format(&v))
            }
        };
        let buf: Vec<char> = text.chars().collect();
        let cur = buf.len();
        self.modal = Modal::Edit { title, buf, cur };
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
        self.services.spawn_service(async move {
            let res = conn::probe(&http, &c).await.map_err(|e| format!("{:#}", e));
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
            _ => self.modal = Modal::PickKind(0),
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
        self.say(
            "new connection: set its address, then press s to save",
            false,
        );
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

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c')) {
            self.try_quit();
            return;
        }
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::Edit {
                title,
                mut buf,
                mut cur,
            } => {
                let mut keep = true;
                match k.code {
                    KeyCode::Esc => keep = false,
                    KeyCode::Enter => {
                        let text: String = buf.iter().collect();
                        match self.commit_edit(&text) {
                            Ok(()) => {
                                self.status = None;
                                keep = false;
                            }
                            Err(m) => self.say(m, true),
                        }
                    }
                    KeyCode::Char('u') if ctrl => {
                        buf.clear();
                        cur = 0;
                    }
                    KeyCode::Char(c) if !ctrl => {
                        buf.insert(cur, c);
                        cur += 1;
                    }
                    KeyCode::Backspace
                        if cur > 0 => {
                            buf.remove(cur - 1);
                            cur -= 1;
                        }
                    KeyCode::Delete
                        if cur < buf.len() => {
                            buf.remove(cur);
                        }
                    KeyCode::Left => cur = cur.saturating_sub(1),
                    KeyCode::Right => cur = (cur + 1).min(buf.len()),
                    KeyCode::Home => cur = 0,
                    KeyCode::End => cur = buf.len(),
                    _ => {}
                }
                if keep {
                    self.modal = Modal::Edit { title, buf, cur };
                }
            }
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
            Modal::PickKind(mut i) => {
                let kinds = conn::providers();
                let mut keep = true;
                if k.code == KeyCode::Esc {
                    keep = false;
                } else if k.code == KeyCode::Enter {
                    keep = false;
                    if let Some(p) = kinds.get(i) {
                        self.add_connection(p.kind());
                    }
                } else {
                    nav_selection(&k, &mut i, kinds.len(), 10, true);
                }
                if keep {
                    self.modal = Modal::PickKind(i);
                }
            }
            Modal::PickPreset(mut i) => {
                let count = self.presets().len();
                let mut keep = true;
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('p')) {
                    keep = false;
                } else if let KeyCode::Char(c @ '1'..='9') = k.code {
                    let n = c as usize - '1' as usize;
                    if n < count {
                        i = n;
                    }
                } else if k.code == KeyCode::Enter {
                    keep = false;
                    self.apply_preset(i);
                } else {
                    nav_selection(&k, &mut i, count, 10, true);
                }
                if keep {
                    self.modal = Modal::PickPreset(i);
                }
            }
            Modal::PickModel {
                mut filter,
                mut sel,
            } => {
                let ids = self.match_ids(&filter);
                let mut keep = true;
                match k.code {
                    KeyCode::Esc => keep = false,
                    KeyCode::Enter => {
                        let typed: String = filter.iter().collect();
                        let typed = typed.trim();
                        // The highlighted match, or (when nothing matches) what
                        // was typed, so a model missing from the list still works.
                        let chosen = match ids.get(sel) {
                            Some(id) => Some(id.clone()),
                            None if !typed.is_empty() => Some(typed.to_string()),
                            None => None,
                        };
                        if let Some(id) = chosen {
                            keep = false;
                            self.pick_model(&id);
                        }
                    }
                    KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                    | KeyCode::Home | KeyCode::End => {
                        nav_selection(&k, &mut sel, ids.len(), 10, false);
                    }
                    KeyCode::Char('u') if ctrl => {
                        filter.clear();
                        sel = 0;
                    }
                    KeyCode::Char('r') if ctrl => self.load_models(true),
                    KeyCode::Char(c) if !ctrl => {
                        filter.push(c);
                        sel = 0;
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        sel = 0;
                    }
                    _ => {}
                }
                if keep {
                    self.modal = Modal::PickModel { filter, sel };
                }
            }
            Modal::None => self.on_key_plain(k),
        }
    }

    fn on_key_plain(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let big = if shift { 10.0 } else { 1.0 };
        self.status = None;
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.try_quit(),
            KeyCode::Char('s') => self.save(),
            KeyCode::Tab | KeyCode::BackTab
                if self.list_rect.width > 0 => {
                    self.focus_list = !self.focus_list;
                }
            KeyCode::Char('[')
                if self.cur > 0 => {
                    self.select_conn(self.cur - 1);
                }
            KeyCode::Char(']')
                if self.cur + 1 < self.store.connections.len() => {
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
                if self.focus_list {
                    if self.cur > 0 {
                        self.select_conn(self.cur - 1);
                    }
                } else {
                    self.move_row(-1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.focus_list {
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
            KeyCode::Char('r') | KeyCode::Backspace | KeyCode::Delete => self.reset_row(),
            _ => {}
        }
    }

    fn on_paste(&mut self, s: &str) {
        match &mut self.modal {
            Modal::Edit { buf, cur, .. } => {
                for c in s.chars().filter(|c| !c.is_control()) {
                    buf.insert(*cur, c);
                    *cur += 1;
                }
            }
            Modal::PickModel { filter, sel } => {
                filter.extend(s.chars().filter(|c| !c.is_control()));
                *sel = 0;
            }
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        if matches!(self.modal, Modal::PickModel { .. }) {
            self.on_mouse_picker(m);
            return;
        }
        if !matches!(self.modal, Modal::None) {
            return;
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
                if self.list_rect.contains(pos) {
                    self.focus_list = true;
                    let idx = (m.row - self.list_rect.y).saturating_sub(1) as usize;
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
                                            && m.column < self.track_x + self.track_w
                                        => {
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
            MouseEventKind::Drag(MouseButton::Left)
                if self.drag => {
                    self.set_from_x(m.column);
                }
            MouseEventKind::Up(MouseButton::Left) => self.drag = false,
            _ => {}
        }
    }
}

// ----------------------------------------------------------------- drawing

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

/// The models whose id or name has every word of `filter` (any case).
fn filter_models<'a>(list: &'a [ModelEntry], filter: &str) -> Vec<&'a ModelEntry> {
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

/// `131072` -> `131k`, `1048576` -> `1M`.
fn short_ctx(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{}M", (n + 500_000) / 1_000_000)
    } else if n >= 1000 {
        format!("{}k", (n + 500) / 1000)
    } else {
        n.to_string()
    }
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
    let label_style = if selected {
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
                    (if on { "[x]".to_string() } else { "[ ]".to_string() }, None)
                }
                ParamKind::Number { .. } => (d.format(&v), None),
                ParamKind::Text { .. } => {
                    let s = d.format(&v);
                    let shown = if d.key == "reasoning_effort" {
                        // A stepped selector, shown like the lorebook
                        // editor's: `‹ value ›`; unset reads `default`
                        // (nothing is sent, the model's own default
                        // applies), while a literal `off` reads `off`.
                        let v = if s.trim().is_empty() { "default" } else { s.trim() };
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

    let value_style = if changed {
        Style::default().fg(theme::warning())
    } else {
        Style::default()
    };
    let mut spans = vec![
        Span::styled(
            format!("  {:<w$}", clip(&label, cols.label), w = cols.label),
            label_style,
        ),
        Span::raw(" "),
    ];
    match track {
        Some(frac) if cols.track > 0 => {
            // Like the mock: value column first, then the quiet thin track.
            spans.push(Span::styled(
                format!("{:>w$}", clip(&value, cols.value), w = cols.value),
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
            spans.push(Span::styled(clip(&value, cols.value + cols.track + 2), style));
        }
    }
    Line::from(spans)
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.render_widget(Paragraph::new("too small"), area);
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
        Style::default().fg(theme::fg()).add_modifier(Modifier::BOLD),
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
                        format!("\u{25cf} {} ", clip(e, 48)),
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
    let (list_area, set_area) = if row_body.width >= 65 {
        let parts = Layout::horizontal([
            Constraint::Length(22),
            Constraint::Length(2),
            Constraint::Min(30),
        ])
        .split(row_body);
        (Some(parts[0]), parts[2])
    } else {
        (None, row_body)
    };

    t.list_rect = list_area.unwrap_or_default();
    if let Some(la) = list_area {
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
        for (i, c) in t.store.connections.iter().enumerate() {
            let y = la.y + 1 + i as u16;
            if y >= la.y + la.height {
                break;
            }
            let selected = i == t.cur;
            let active = c.name == t.store.active;
            // Active connection: a leading `*`; the selected row gets the
            // shared highlighted-row background instead of a cursor glyph.
            let (marker, marker_style) = if active {
                ("* ", Style::default().fg(theme::success()))
            } else {
                ("  ", Style::default())
            };
            let name = clip(&c.name, w.saturating_sub(2));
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
            let row_rect = Rect::new(la.x, y, la.width, 1);
            let mut button = Button::row(line)
                .selected(selected && t.focus_list && matches!(t.modal, Modal::None))
                .hovered(matches!(t.modal, Modal::None) && is_hovered(row_rect, t.hover));
            button.render(f, row_rect);
        }
        let new_y = la.y + 1 + t.store.connections.len() as u16;
        if new_y < la.y + la.height {
            let row_rect = Rect::new(la.x, new_y, la.width, 1);
            let mut button = Button::row(Line::from(Span::styled(
                "  + new",
                Style::default().fg(theme::muted()),
            )))
            .hovered(matches!(t.modal, Modal::None) && is_hovered(row_rect, t.hover));
            button.render(f, row_rect);
        }
    }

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

    // ---- footer: editor, question, message or key hints
    let footer = chunks[4];
    match &t.modal {
        Modal::Edit { title, buf, cur } => {
            let text: String = buf.iter().collect();
            let head = format!(" {}: ", title);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(head.clone(), Style::default().fg(theme::muted())),
                    Span::styled(text, Style::default().fg(theme::fg())),
                ])),
                footer,
            );
            let x = footer.x + head.chars().count() as u16 + *cur as u16;
            f.set_cursor_position((x.min(footer.x + footer.width.saturating_sub(1)), footer.y));
        }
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
                    clip(&q, area.width as usize),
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
                        format!(" {}", clip(msg, area.width.saturating_sub(2) as usize)),
                        Style::default().fg(color),
                    )),
                    footer,
                );
            } else {
                let hints = " \u{2191}\u{2193} move \u{b7} \u{2190}\u{2192} adjust \u{b7} Enter edit \u{b7} t test \u{b7} a use \u{b7} n new \u{b7} s save \u{b7} q close";
                f.render_widget(
                    Paragraph::new(Span::styled(
                        clip(hints, area.width as usize),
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
            let mut button = Button::row(Line::from(Span::styled(clip(&text, inner_w), style)))
                .selected(i == *sel);
            button.render(f, Rect::new(inner.x, y, inner.width, 1));
        }
        let hint_y = inner.y + presets.len() as u16;
        if hint_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    clip(" Enter apply  Esc cancel  * = in use", inner_w),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
    }

    // ---- model picker
    let picking = if let Modal::PickModel { filter, sel } = &t.modal {
        Some((filter.iter().collect::<String>(), *sel))
    } else {
        None
    };
    if let Some((filter_s, sel)) = picking {
        let rect = centered(area, 100, area.height.saturating_sub(2));
        crate::ui::modal_backdrop(f, area);
        let inner = crate::ui::screen_panel(f, rect, "Pick a model", true);
        let parts = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

        let head = " Filter: ";
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(head, Style::default().fg(theme::accent())),
                Span::raw(filter_s.clone()),
            ])),
            parts[0],
        );
        let cx = parts[0].x + head.chars().count() as u16 + filter_s.chars().count() as u16;
        f.set_cursor_position((
            cx.min(parts[0].x + parts[0].width.saturating_sub(1)),
            parts[0].y,
        ));

        let current = t.current_model();
        let h = parts[2].height as usize;
        let w = parts[2].width as usize;
        let (lines, total, all, top) = {
            let hits: Vec<&ModelEntry> = match t.cached_models() {
                Some(l) => filter_models(l, &filter_s),
                None => Vec::new(),
            };
            let all = t.cached_models().map(|l| l.len()).unwrap_or(0);
            let total = hits.len();
            let sel = sel.min(total.saturating_sub(1));
            let mut top = t.pick_top;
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
        t.pick_top = top;
        t.pick_rect = parts[2];
        let sel_eff = sel.min(total.saturating_sub(1));
        let hover_row = t
            .hover
            .filter(|p| parts[2].contains(*p))
            .map(|p| (p.y.saturating_sub(parts[2].y)) as usize);
        for (k, line) in lines.into_iter().enumerate() {
            let row_rect = Rect::new(
                parts[2].x,
                parts[2].y + k as u16,
                parts[2].width,
                1,
            );
            if row_rect.y >= parts[2].y + parts[2].height {
                break;
            }
            let mut button = Button::row(line)
                .selected(top + k == sel_eff)
                .hovered(hover_row == Some(k));
            button.render(f, row_rect);
        }

        let (msg, color) = if t.models_loading && all == 0 {
            (
                " loading the model list\u{2026}".to_string(),
                theme::warning(),
            )
        } else if let (Some(e), 0) = (&t.models_err, all) {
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
                    if t.models_loading {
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
                clip(&msg, parts[1].width as usize),
                Style::default().fg(color),
            )),
            parts[1],
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(
                    " \u{2191}\u{2193} select  Enter pick  Esc cancel  Ctrl+U clear  Ctrl+R reload  * = in use",
                    parts[3].width as usize,
                ),
                Style::default().fg(theme::muted()),
            )),
            parts[3],
        );
    }

    // ---- kind picker
    if let Modal::PickKind(sel) = &t.modal {
        let kinds = conn::providers();
        let rect = centered(area, 34, kinds.len() as u16 + 4);
        crate::ui::modal_backdrop(f, area);
        let inner = crate::ui::screen_panel(f, rect, "New connection: kind", true);
        for (i, p) in kinds.iter().enumerate() {
            let y = inner.y + i as u16;
            if y >= inner.y + inner.height {
                break;
            }
            let style = if i == *sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let mut button = Button::row(Line::from(Span::styled(
                format!("  {}", p.label()),
                style,
            )))
            .selected(i == *sel);
            button.render(f, Rect::new(inner.x, y, inner.width, 1));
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
}

impl ApiScreen {
    pub fn new(services: Arc<Services>, conn_rev: u64) -> Result<ApiScreen> {
        let mut store = Store::load()?;

        // First time: start with one connection of the first kind (llama.cpp) to fill in.
        let mut fresh = false;
        if store.connections.is_empty() {
            if let Some(p) = conn::providers().first() {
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
        let mut tui = Tui::new(store, tx, mtx, services, conn_rev);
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
        })
    }

    /// Forwarder futures for the probe/model channels, to be spawned by
    /// the session under the screen's child token: results land on the
    /// UI inbox as `UiMsg::ApiProbe`/`ApiModels` until the token cancels.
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
            out.push(
                Box::pin(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = tok.cancelled() => break,
                            r = rx.recv() => match r {
                                Some((req, res)) => {
                                    if tx.send(UiMsg::ApiProbe(req, res)).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            );
        }
        if let Some(mut mrx) = self.mrx.take() {
            let tok = token.clone();
            out.push(
                Box::pin(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = tok.cancelled() => break,
                            r = mrx.recv() => match r {
                                Some((req, key, res)) => {
                                    if tx.send(UiMsg::ApiModels(req, key, res)).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            );
        }
        out
    }

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.t.on_key(k),
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => self.t.on_paste(&s),
            _ => {}
        }
    }

    pub fn on_probe(&mut self, req: u64, res: Probe) {
        self.t.on_probe(req, res);
    }

    pub fn on_models(
        &mut self,
        req: u64,
        key: ModelListKey,
        res: std::result::Result<Vec<ModelEntry>, String>,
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
        t.models = Some((
            key,
            vec![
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
            ],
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
        assert!(matches!(t.modal, Modal::Edit { .. }), "Enter opens the level editor");
        t.commit_edit("Turbo").unwrap();
        assert_eq!(t.current_effort(), "turbo", "typed level stored (normalized)");
        assert!(t.effort_choices().contains(&"turbo".to_string()), "typed level stays steppable");
        t.commit_edit("").unwrap();
        assert_eq!(t.current_effort(), "", "empty typed level is unset");
        t.commit_edit("two words").unwrap_err();
        assert_eq!(t.current_effort(), "", "a multi-word level is refused, editor stays");
        // Arrows step through exactly the declared levels: no guessed
        // suggestions, and unset is not a level (Enter + empty returns
        // to it). From unset, Right lands on the first declared level.
        assert_eq!(t.effort_choices(), ["low", "high"]);
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low");
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "high");
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low", "wraps to the first declared level");
        t.adjust(-1.0);
        assert_eq!(t.current_effort(), "high", "wraps back to the last level");
        t.commit_edit("").unwrap();
        assert_eq!(t.current_effort(), "", "empty typed level is unset again");
        t.adjust(-1.0);
        assert_eq!(t.current_effort(), "high", "from unset, Left lands on the last declared level");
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
        assert_eq!(t.current_effort(), "turbo", "uncovered model keeps the typed level");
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
        assert_eq!(t.effort_choices(), ["low", "medium", "high", "xhigh", "max"]);
        assert!(!t.effort_choices().iter().any(|c| c == "off" || c.is_empty()));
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
        let eidx = t.defs.iter().position(|d| d.key == "reasoning_effort").unwrap();
        // Pretend the fetch is already in flight: no model list yet, so
        // the selector knows only the unset/default level (or the stored
        // one below); presses must wait for the list, not be dropped.
        t.models_loading = true;
        assert_eq!(t.current_effort(), "");
        t.adjust(1.0);
        t.adjust(1.0);
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "", "presses wait for the model list");
        let key = t.models_key().unwrap();
        let listed = || {
            vec![ModelEntry {
                id: "test-model".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..ModelEntry::default()
            }]
        };
        t.on_models(0, key.clone(), Ok(listed()));
        assert_eq!(t.current_effort(), "high", "all queued presses replayed");
        // A stored level is the only choice while the list is missing;
        // the first press must still move once the list lands.
        t.models = None;
        t.models_loading = true;
        t.set_param(eidx, Value::String("low".into()));
        t.adjust(1.0);
        assert_eq!(t.current_effort(), "low");
        t.on_models(0, key.clone(), Ok(listed()));
        assert_eq!(t.current_effort(), "medium", "first press moves off the stored level");
        // A failed fetch drops the queued press instead of replaying it
        // against some later list.
        t.models = None;
        t.models_loading = true;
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
        t.models_req = 2;
        t.models_loading = true;
        // An older request's reply is dropped without clearing loading.
        t.on_models(1, key_a.clone(), Ok(vec![entry("stale", "")]));
        assert!(t.models_loading, "older request leaves loading alone");
        assert!(t.cached_models().is_none());
        // A reply for another connection is dropped too.
        t.on_models(2, key_b, Ok(vec![entry("other-connection", "")]));
        assert!(t.models_loading, "other connection's reply ignored");
        assert!(t.cached_models().is_none());
        // The current request for the current connection lands.
        t.on_models(2, key_a, Ok(vec![entry("own", "")]));
        assert!(!t.models_loading);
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
        t.models_req = 1;
        t.models_loading = true;
        t.on_models(
            1,
            key,
            Ok(vec![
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
            ]),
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
        assert_eq!(t.conn().unwrap().params["max_context"], serde_json::json!(524288));
    }

    #[test]
    fn hand_editing_a_sampler_clears_the_preset_stamp() {
        let mut c = conn::Connection::new("openai", "x").unwrap();
        c.preset_stamp = "Voyage".to_string();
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
        assert_eq!(t.conn().unwrap().params["temperature"], serde_json::json!(1.5));
        assert!(t.dirty);
    }
}
