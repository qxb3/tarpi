//! Host-owned `/plugins` management screen. It is not hookable, drawable by
//! plugins, or interceptable by plugin input/command hooks; it stays usable
//! under `--disable-plugins` and with a broken registry.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;
use serde_json::{json, Value};
use std::sync::Arc;
use tarpi_plugin_host::{
    display_source, set_master_enabled, set_plugin_enabled, InstallOptions, ToggleOutcome,
};
use tarpi_plugin_protocol::{Health, InstalledPlugin};

use crate::app::App;
use crate::input::Input;
use crate::services::{Services, UiMsg};
use crate::theme;
use crate::tui::{keep_row_visible, list_jump, nav_selection_vim, ListJump};
use crate::ui::{
    arrows, centered, fit_cols as clip, is_hovered, modal_backdrop, render_status_line,
    screen_panel, Button, Component,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Normal,
    Filter,
    Add,
    ConfirmRemove,
    Settings,
    KeyActions,
    CaptureKey,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AddField {
    Url,
    Rev,
    Prebuilt,
    Enabled,
}

#[derive(Clone)]
struct RowView {
    entry: InstalledPlugin,
    badge: String,
}

#[derive(Clone, Copy)]
struct SlotFlags {
    removed: bool,
    faulted: bool,
    loaded: bool,
    active: bool,
}

pub struct PluginsScreen {
    services: Arc<Services>,
    cfg: Input,
    mode: Mode,
    filter: String,
    all_rows: Vec<RowView>,
    rows: Vec<RowView>,
    selected: usize,
    /// A first `g` was typed on a list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    registry_error: Option<String>,
    master_enabled: bool,
    status: String,
    status_error: bool,
    build_progress: Vec<String>,
    build_error: Option<String>,
    add_url: String,
    add_rev: String,
    add_prebuilt: bool,
    add_enabled: bool,
    add_field: AddField,
    confirm_id: Option<String>,
    confirm_purge: bool,
    /// Body rows of whichever list is on screen (plugins, settings, key actions).
    rows_rect: Rect,
    hover: Option<Position>,
    quit: bool,
    build_running: bool,
    settings_field: usize,
    settings_scroll: usize,
    settings_editing: bool,
    settings_buffer: String,
    key_action_sel: usize,
    key_action_scroll: usize,
    capture_action: Option<String>,
}

impl PluginsScreen {
    pub fn new(services: Arc<Services>, cfg: &Input) -> Self {
        let mut s = Self {
            services,
            cfg: Input::default(),
            mode: Mode::Normal,
            filter: String::new(),
            all_rows: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            pending_g: false,
            scroll: 0,
            registry_error: None,
            master_enabled: true,
            status: String::new(),
            status_error: false,
            build_progress: Vec::new(),
            build_error: None,
            add_url: String::new(),
            add_rev: String::new(),
            add_prebuilt: false,
            add_enabled: true,
            add_field: AddField::Url,
            confirm_id: None,
            confirm_purge: false,
            rows_rect: Rect::default(),
            hover: None,
            quit: false,
            build_running: false,
            settings_field: 0,
            settings_scroll: 0,
            settings_editing: false,
            settings_buffer: String::new(),
            key_action_sel: 0,
            key_action_scroll: 0,
            capture_action: None,
        };
        s.cfg.copy_config(cfg);
        s.refresh();
        s
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn refresh(&mut self) {
        let reg = match self.services.plugins.load_registry() {
            Ok(r) => {
                self.registry_error = None;
                r
            }
            Err(e) => {
                self.registry_error = Some(e.message);
                self.all_rows.clear();
                self.rows.clear();
                return;
            }
        };
        self.master_enabled = reg.enabled;
        let slot_flags: std::collections::HashMap<String, SlotFlags> =
            if let Some(rt) = self.services.plugin_runtime() {
                let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                g.runtime
                    .slots
                    .iter()
                    .map(|slot| {
                        (
                            slot.entry.id.clone(),
                            SlotFlags {
                                removed: slot.removed,
                                faulted: slot.faulted,
                                loaded: slot.instance.is_some(),
                                active: slot.active,
                            },
                        )
                    })
                    .collect()
            } else {
                Default::default()
            };
        let mut rows = Vec::new();
        for entry in reg.plugins.values() {
            let health = crate::plugins::entry_health(self.services.plugins.dir(), entry);
            let badge = self.badge_for(&entry, health, slot_flags.get(&entry.id));
            rows.push(RowView {
                entry: entry.clone(),
                badge,
            });
        }
        rows.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
        self.all_rows = rows;
        self.apply_filter();
    }

    fn apply_filter(&mut self) {
        let f = self.filter.trim().to_ascii_lowercase();
        self.rows = if f.is_empty() {
            self.all_rows.clone()
        } else {
            self.all_rows
                .iter()
                .filter(|row| {
                    let entry = &row.entry;
                    entry.id.to_ascii_lowercase().contains(&f)
                        || entry.name.to_ascii_lowercase().contains(&f)
                        || entry.source.to_ascii_lowercase().contains(&f)
                        || display_source(&entry.source, entry.source_path.as_deref())
                            .to_ascii_lowercase()
                            .contains(&f)
                })
                .cloned()
                .collect()
        };
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
    }

    fn badge_for(
        &self,
        entry: &InstalledPlugin,
        health: Health,
        slot: Option<&SlotFlags>,
    ) -> String {
        if let Some(slot) = slot {
            if slot.removed {
                return "removed · restart to unload".into();
            }
            if slot.faulted {
                return "faulted".into();
            }
        }
        if health != Health::Ok && health != Health::Disabled {
            return match health {
                Health::MissingArtifact => "missing artifact".into(),
                Health::ChecksumMismatch => "checksum mismatch".into(),
                Health::IncompatibleAbi => "incompatible ABI".into(),
                Health::InvalidManifest => "invalid manifest".into(),
                _ => health.label().into(),
            };
        }
        let gate = self.services.plugins.gate_disabled();
        let paused = gate || !self.master_enabled;
        if let Some(slot) = slot {
            if slot.loaded {
                if slot.active && !paused {
                    return "active".into();
                }
                if !entry.enabled {
                    return "disabled".into();
                }
                if paused {
                    return if entry.enabled {
                        "disabled · paused by master switch".into()
                    } else {
                        "disabled".into()
                    };
                }
                return "disabled".into();
            }
        }
        if entry.enabled {
            "enabled · next run".into()
        } else {
            "disabled".into()
        }
    }

    fn current_entry(&self) -> Option<&InstalledPlugin> {
        self.rows.get(self.selected).map(|r| &r.entry)
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_error = false;
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_error = true;
    }

    fn set_plugin_enabled(&mut self, id: &str, label: &str, enabled: bool, app: &mut App) {
        match set_plugin_enabled(self.services.plugins.dir(), id, enabled) {
            Ok(_) => {
                let outcome = if let Some(rt) = self.services.plugin_runtime() {
                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                    ps.set_plugin_enabled(id, enabled)
                } else {
                    ToggleOutcome::NeedsRestart
                };
                let msg = match (enabled, outcome) {
                    (true, ToggleOutcome::Active) => format!("{label} enabled (active now)"),
                    (true, ToggleOutcome::Faulted) => format!("{label} enabled · starts next run (faulted)"),
                    (true, _) => format!("{label} enabled · starts next run"),
                    (false, ToggleOutcome::Disabled) => format!("{label} disabled (inactive now)"),
                    (false, _) => format!("{label} disabled · starts next run"),
                };
                self.say(msg.clone());
                app.show_status(msg, false);
                self.refresh();
            }
            Err(e) => {
                self.fail(e.message.clone());
                app.show_status(e.message, true);
            }
        }
    }

    fn toggle_selected(&mut self, app: &mut App) {
        let Some(entry) = self.current_entry().cloned() else {
            return;
        };
        let new = !entry.enabled;
        let label = display_source(&entry.source, entry.source_path.as_deref());
        self.set_plugin_enabled(&entry.id, &label, new, app);
    }

    fn toggle_master(&mut self, app: &mut App) {
        let new = !self.master_enabled;
        match set_master_enabled(self.services.plugins.dir(), new) {
            Ok(()) => {
                if let Some(rt) = self.services.plugin_runtime() {
                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                    ps.set_master_paused(!new);
                }
                self.master_enabled = new;
                let msg = if new {
                    "plugins master switch enabled"
                } else {
                    "plugins master switch disabled (paused)"
                };
                self.say(msg);
                app.show_status(msg.to_string(), false);
                self.refresh();
            }
            Err(e) => {
                self.fail(e.message.clone());
                app.show_status(e.message, true);
            }
        }
    }

    fn start_remove(&mut self) {
        if let Some(e) = self.current_entry() {
            self.confirm_id = Some(e.id.clone());
            self.confirm_purge = false;
            self.mode = Mode::ConfirmRemove;
        }
    }

    fn confirm_remove(&mut self, app: &mut App, inbox: &tokio::sync::mpsc::Sender<UiMsg>) {
        let Some(id) = self.confirm_id.take() else {
            self.mode = Mode::Normal;
            return;
        };
        match tarpi_plugin_host::remove_plugin(self.services.plugins.dir(), &id, self.confirm_purge) {
            Ok(entry) => {
                let loaded = if let Some(rt) = self.services.plugin_runtime() {
                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                    ps.remove_loaded(&id)
                } else {
                    false
                };
                let label = display_source(&entry.source, entry.source_path.as_deref());
                let msg = if loaded {
                    format!(
                        "removed {} {} · restart to unload (data {})",
                        label,
                        entry.version,
                        if self.confirm_purge { "purged" } else { "kept" }
                    )
                } else {
                    format!(
                        "removed {} {} (data {})",
                        label,
                        entry.version,
                        if self.confirm_purge { "purged" } else { "kept" }
                    )
                };
                self.say(msg.clone());
                app.show_status(msg, false);
                let _ = inbox;
                self.refresh();
            }
            Err(e) => {
                self.fail(e.message.clone());
                app.show_status(e.message, true);
            }
        }
        self.mode = Mode::Normal;
    }

    fn submit_add(&mut self, app: &mut App, inbox: &tokio::sync::mpsc::Sender<UiMsg>) {
        let url = self.add_url.trim().to_string();
        if url.is_empty() {
            self.fail("repository URL or path is required");
            return;
        }
        let opts = InstallOptions {
            repo: url.clone(),
            rev: if self.add_rev.trim().is_empty() {
                None
            } else {
                Some(self.add_rev.trim().to_string())
            },
            disabled: !self.add_enabled,
            replace: false,
            prebuilt: self.add_prebuilt,
        };
        self.build_progress.clear();
        self.build_error = None;
        self.build_running = true;
        self.build_progress.push(format!("starting install of {url}"));
        self.say(format!("installing {url} in background…"));
        self.mode = Mode::Normal;
        self.add_url.clear();
        self.add_rev.clear();
        self.add_prebuilt = false;
        app.show_status(format!("plugin install started: {url}"), false);
        let manager = self.services.plugins.clone();
        let services = self.services.clone();
        manager.spawn_install(services, inbox.clone(), opts);
    }

    pub fn on_build_progress(&mut self, label: String) {
        self.build_running = true;
        self.build_progress.push(label);
        if self.build_progress.len() > 40 {
            self.build_progress.remove(0);
        }
    }

    pub fn on_build_done(&mut self, result: Result<tarpi_plugin_host::InstallOutcome, String>) {
        self.build_running = false;
        match result {
            Ok(o) => {
                let label = display_source(&o.source, o.source_path.as_deref());
                self.build_progress.push(format!(
                    "{} {} {} commit {}",
                    o.kind.label(),
                    label,
                    o.version,
                    o.commit
                ));
                self.build_error = None;
                self.say(format!("{} {} {}", o.kind.label(), label, o.version));
            }
            Err(e) => {
                self.build_error = Some(e.clone());
                self.build_progress.push(format!("failed: {e}"));
                self.fail(format!("build failed: {e}"));
            }
        }
        self.refresh();
    }


    fn selected_schema(&self) -> Option<tarpi_plugin_protocol::SettingsSchema> {
        let id = self.current_entry()?.id.clone();
        let rt = self.services.plugin_runtime()?;
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime.settings_schema(&id).cloned()
    }

    fn selected_key_actions(&self) -> Vec<(String, tarpi_plugin_protocol::KeyActionRegistration)> {
        let Some(entry) = self.current_entry() else {
            return Vec::new();
        };
        let prefix = format!("{}:", entry.id);
        let Some(rt) = self.services.plugin_runtime() else {
            return Vec::new();
        };
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime
            .key_actions()
            .into_iter()
            .filter(|(id, _)| id.starts_with(&prefix))
            .collect()
    }

    fn flattened_fields(
        fields: &[tarpi_plugin_protocol::SettingField],
        prefix: &str,
        out: &mut Vec<(String, tarpi_plugin_protocol::SettingField)>,
    ) {
        for f in fields {
            let key = if prefix.is_empty() {
                f.key.clone()
            } else {
                format!("{prefix}.{}", f.key)
            };
            if f.kind == tarpi_plugin_protocol::SettingKind::Group {
                Self::flattened_fields(&f.fields, &key, out);
            } else {
                let mut leaf = f.clone();
                leaf.key = key;
                out.push((leaf.key.clone(), leaf));
            }
        }
    }

    fn settings_fields(&self) -> Vec<(String, tarpi_plugin_protocol::SettingField)> {
        let Some(schema) = self.selected_schema() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        Self::flattened_fields(&schema.fields, "", &mut out);
        out
    }

    fn apply_setting(&mut self, app: &mut App, plugin_id: &str, key: &str, value: Value) {
        let Some(rt) = self.services.plugin_runtime() else {
            return;
        };
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        let schema = g.runtime.settings_schema(plugin_id).cloned();
        match g.settings.set(plugin_id, schema.as_ref(), key, value.clone()) {
            Ok(v) => {
                g.runtime.settings_changed(plugin_id, key, v.clone());
                g.runtime.deliver_event(tarpi_plugin_protocol::PluginEvent {
                    topic: "settings.changed".into(),
                    plugin_id: Some(plugin_id.to_string()),
                    payload: json!({"key": key, "value": v}),
                    request_id: None,
                });
                g.bridge.update_schemas(g.runtime.all_settings_schemas());
                drop(g);
                self.say(format!("{plugin_id}.{key} updated"));
                app.show_status(format!("setting {plugin_id}.{key} updated"), false);
            }
            Err(e) => {
                drop(g);
                self.fail(e.message.clone());
                app.show_status(e.message, true);
            }
        }
    }

    pub fn on_event(
        &mut self,
        ev: Event,
        app: &mut App,
        inbox: &tokio::sync::mpsc::Sender<UiMsg>,
    ) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k, app, inbox),
            Event::Paste(text) => match self.mode {
                Mode::Filter => self.filter.push_str(&text.replace(['\r', '\n'], " ")),
                Mode::Add => match self.add_field {
                    AddField::Url => self.add_url.push_str(&text.replace(['\r', '\n'], "")),
                    AddField::Rev => self.add_rev.push_str(&text.replace(['\r', '\n'], "")),
                    AddField::Prebuilt | AddField::Enabled => {}
                },
                _ => {}
            },
            Event::Mouse(m) => self.on_mouse(m, app),
            Event::Resize(..) => self.apply_filter(),
            _ => {}
        }
    }

    fn on_key(
        &mut self,
        k: KeyEvent,
        app: &mut App,
        inbox: &tokio::sync::mpsc::Sender<UiMsg>,
    ) {
        self.status.clear();
        self.status_error = false;
        match self.mode {
            Mode::Filter => match k.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.mode = Mode::Normal;
                    self.apply_filter();
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.apply_filter();
                }
                KeyCode::Char(c) => {
                    self.filter.push(c);
                    self.apply_filter();
                }
                _ => {}
            },
            Mode::Add => match k.code {
                KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    self.say("cancelled add");
                }
                KeyCode::Tab | KeyCode::Down => {
                    self.add_field = match self.add_field {
                        AddField::Url => AddField::Rev,
                        AddField::Rev => AddField::Prebuilt,
                        AddField::Prebuilt => AddField::Enabled,
                        AddField::Enabled => AddField::Url,
                    };
                }
                KeyCode::BackTab | KeyCode::Up => {
                    self.add_field = match self.add_field {
                        AddField::Url => AddField::Enabled,
                        AddField::Rev => AddField::Url,
                        AddField::Prebuilt => AddField::Rev,
                        AddField::Enabled => AddField::Prebuilt,
                    };
                }
                KeyCode::Enter => match self.add_field {
                    AddField::Prebuilt => self.add_prebuilt = !self.add_prebuilt,
                    AddField::Enabled => self.add_enabled = !self.add_enabled,
                    _ => self.submit_add(app, inbox),
                },
                KeyCode::Char(' ') if self.add_field == AddField::Prebuilt => {
                    self.add_prebuilt = !self.add_prebuilt;
                }
                KeyCode::Char(' ') if self.add_field == AddField::Enabled => {
                    self.add_enabled = !self.add_enabled;
                }
                KeyCode::Backspace => match self.add_field {
                    AddField::Url => {
                        self.add_url.pop();
                    }
                    AddField::Rev => {
                        self.add_rev.pop();
                    }
                    AddField::Prebuilt | AddField::Enabled => {}
                },
                KeyCode::Char(c) => match self.add_field {
                    AddField::Url => self.add_url.push(c),
                    AddField::Rev => self.add_rev.push(c),
                    AddField::Prebuilt | AddField::Enabled => {}
                },
                _ => {}
            },
            Mode::ConfirmRemove => match k.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.confirm_id = None;
                    self.mode = Mode::Normal;
                    self.say("remove cancelled");
                }
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    self.confirm_purge = !self.confirm_purge;
                }
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.confirm_remove(app, inbox);
                }
                _ => {}
            },
            Mode::Settings => {
                let fields = self.settings_fields();
                if self.settings_editing {
                    match k.code {
                        KeyCode::Esc => {
                            self.settings_editing = false;
                            self.settings_buffer.clear();
                        }
                        KeyCode::Enter => {
                            let Some((key, field)) = fields.get(self.settings_field).cloned() else {
                                self.settings_editing = false;
                                return;
                            };
                            let Some(entry) = self.current_entry().cloned() else { return };
                            let parsed: Result<Value, ()> = match field.kind {
                                tarpi_plugin_protocol::SettingKind::Integer => self
                                    .settings_buffer
                                    .trim()
                                    .parse::<i64>()
                                    .map(Value::from)
                                    .map_err(|_| ()),
                                tarpi_plugin_protocol::SettingKind::Number => self
                                    .settings_buffer
                                    .trim()
                                    .parse::<f64>()
                                    .ok()
                                    .and_then(serde_json::Number::from_f64)
                                    .map(Value::Number)
                                    .ok_or(()),
                                _ => Ok(Value::String(self.settings_buffer.clone())),
                            };
                            if let Ok(v) = parsed {
                                self.apply_setting(app, &entry.id, &key, v);
                                self.settings_editing = false;
                                self.settings_buffer.clear();
                            } else {
                                self.fail("invalid value for setting");
                            }
                        }
                        KeyCode::Backspace => {
                            self.settings_buffer.pop();
                        }
                        KeyCode::Char(c) => self.settings_buffer.push(c),
                        _ => {}
                    }
                } else {
                    let page = self.rows_rect.height.max(1) as usize;
                    let vim = self.cfg.vim_enabled();
                    if nav_selection_vim(
                        &k,
                        &mut self.settings_field,
                        fields.len(),
                        page,
                        true,
                        vim,
                        &mut self.pending_g,
                    ) {
                        return;
                    }
                    match k.code {
                        KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                        KeyCode::Char(' ') | KeyCode::Enter => {
                            let Some((key, field)) = fields.get(self.settings_field).cloned() else { return };
                            let Some(entry) = self.current_entry().cloned() else { return };
                            let schema = self.selected_schema();
                            let current = {
                                let Some(rt) = self.services.plugin_runtime() else { return };
                                let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                                g.settings.get(&entry.id, schema.as_ref(), &key).unwrap_or(Value::Null)
                            };
                            match field.kind {
                                tarpi_plugin_protocol::SettingKind::Bool => {
                                    let new = !current.as_bool().unwrap_or(false);
                                    self.apply_setting(app, &entry.id, &key, json!(new));
                                }
                                tarpi_plugin_protocol::SettingKind::Enum => {
                                    let idx = field
                                        .options
                                        .iter()
                                        .position(|o| current.as_str() == Some(o.as_str()))
                                        .unwrap_or(0);
                                    let next = field
                                        .options
                                        .get((idx + 1) % field.options.len().max(1))
                                        .cloned()
                                        .unwrap_or_default();
                                    self.apply_setting(app, &entry.id, &key, json!(next));
                                }
                                _ => {
                                    self.settings_editing = true;
                                    self.settings_buffer = match &current {
                                        Value::String(s) => s.clone(),
                                        Value::Null => String::new(),
                                        other => other.to_string(),
                                    };
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Mode::KeyActions => {
                let actions = self.selected_key_actions();
                let page = self.rows_rect.height.max(1) as usize;
                let vim = self.cfg.vim_enabled();
                if nav_selection_vim(
                    &k,
                    &mut self.key_action_sel,
                    actions.len(),
                    page,
                    true,
                    vim,
                    &mut self.pending_g,
                ) {
                    return;
                }
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Enter => {
                        if let Some((id, _)) = actions.get(self.key_action_sel) {
                            self.capture_action = Some(id.clone());
                            self.mode = Mode::CaptureKey;
                        }
                    }
                    KeyCode::Char('x') => {
                        if let Some((id, _)) = actions.get(self.key_action_sel) {
                            if let Err(e) = crate::plugins::keybindings::reset_override(
                                self.services.plugins.dir(),
                                id,
                            ) {
                                self.fail(e.message.clone());
                            } else {
                                self.say(format!("reset override for {id}"));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Mode::CaptureKey => {
                if k.code == KeyCode::Esc {
                    self.capture_action = None;
                    self.mode = Mode::KeyActions;
                    self.say("capture cancelled");
                } else if let Some(action) = self.capture_action.clone() {
                    if let Some(chord) = crate::plugins::keybindings::key_event_to_chord(&k) {
                        match crate::plugins::keybindings::set_override(
                            self.services.plugins.dir(),
                            &action,
                            &[chord.clone()],
                        ) {
                            Ok(()) => self.say(format!("bound {action} -> {chord}")),
                            Err(e) => self.fail(e.message.clone()),
                        }
                    } else {
                        self.fail("that key cannot be bound");
                    }
                    self.capture_action = None;
                    self.mode = Mode::KeyActions;
                }
            }
            Mode::Normal => {
                match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
                    ListJump::Pending => return,
                    ListJump::First => {
                        self.selected = 0;
                        return;
                    }
                    ListJump::Last => {
                        self.selected = self.rows.len().saturating_sub(1);
                        return;
                    }
                    ListJump::None => {}
                }
                match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.quit = true;
                }
                KeyCode::Char('A') => self.toggle_master(app),
                KeyCode::Char('a') => {
                    self.mode = Mode::Add;
                    self.add_field = AddField::Url;
                    self.add_prebuilt = false;
                    self.add_enabled = true;
                }
                KeyCode::Char('/') => {
                    self.mode = Mode::Filter;
                }
                KeyCode::Char('r') => {
                    self.refresh();
                    self.say("refreshed from disk");
                }
                KeyCode::Char('e') => {
                    if self.selected_schema().is_some() {
                        self.mode = Mode::Settings;
                        self.settings_field = 0;
                        self.settings_scroll = 0;
                        self.settings_editing = false;
                    } else {
                        self.fail("selected plugin declares no settings schema");
                    }
                }
                KeyCode::Char('k') => {
                    if !self.selected_key_actions().is_empty() {
                        self.mode = Mode::KeyActions;
                        self.key_action_sel = 0;
                        self.key_action_scroll = 0;
                    } else {
                        self.fail("selected plugin registers no key actions");
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete => self.start_remove(),
                KeyCode::Char(' ') | KeyCode::Enter => self.toggle_selected(app),
                KeyCode::Up => {
                    if self.selected > 0 {
                        self.selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if self.selected + 1 < self.rows.len() {
                        self.selected += 1;
                    }
                }
                KeyCode::PageUp => {
                    let page = self.rows_rect.height.max(1) as usize;
                    self.selected = self.selected.saturating_sub(page);
                }
                KeyCode::PageDown => {
                    let page = self.rows_rect.height.max(1) as usize;
                    self.selected = (self.selected + page).min(self.rows.len().saturating_sub(1));
                }
                KeyCode::Home => self.selected = 0,
                KeyCode::End => {
                    self.selected = self.rows.len().saturating_sub(1)
                }
                _ => {}
                }
            }
        }
    }

    fn on_mouse(&mut self, m: MouseEvent, app: &mut App) {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        match m.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let down = matches!(m.kind, MouseEventKind::ScrollDown);
                match self.mode {
                    Mode::Settings if !self.settings_editing => {
                        let len = self.settings_fields().len();
                        if len > 0 {
                            let last = len - 1;
                            self.settings_field = if down {
                                (self.settings_field + 1).min(last)
                            } else {
                                self.settings_field.saturating_sub(1)
                            };
                        }
                    }
                    Mode::KeyActions => {
                        let len = self.selected_key_actions().len();
                        if len > 0 {
                            let last = len - 1;
                            self.key_action_sel = if down {
                                (self.key_action_sel + 1).min(last)
                            } else {
                                self.key_action_sel.saturating_sub(1)
                            };
                        }
                    }
                    Mode::Normal | Mode::Filter | Mode::ConfirmRemove => {
                        if down && self.selected + 1 < self.rows.len() {
                            self.selected += 1;
                        } else if !down && self.selected > 0 {
                            self.selected -= 1;
                        }
                    }
                    _ => {}
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !self.rows_rect.contains(pos) {
                    return;
                }
                let rel = (m.row - self.rows_rect.y) as usize;
                match self.mode {
                    Mode::Normal | Mode::Filter => {
                        let idx = self.scroll + rel;
                        if idx < self.rows.len() {
                            self.selected = idx;
                            self.toggle_selected(app);
                        }
                    }
                    Mode::Settings if !self.settings_editing => {
                        let fields = self.settings_fields();
                        let idx = self.settings_scroll + rel;
                        if idx < fields.len() {
                            self.settings_field = idx;
                        }
                    }
                    Mode::KeyActions => {
                        let actions = self.selected_key_actions();
                        let idx = self.key_action_scroll + rel;
                        if idx < actions.len() {
                            self.key_action_sel = idx;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        if area.width < 30 || area.height < 9 {
            f.render_widget(Paragraph::new("too small"), area);
            return;
        }
        let filter_line = self.mode == Mode::Filter || !self.filter.trim().is_empty();
        let help_h = if area.height >= 14 { 2 } else { 1 };
        let chunks = Layout::vertical([
            Constraint::Length(1),                             // header
            Constraint::Length(if filter_line { 1 } else { 0 }), // filter line
            Constraint::Length(1),                             // breathing room
            Constraint::Min(3),                                // body
            Constraint::Length(help_h),                        // help line
            Constraint::Length(1),                             // breathing room
            Constraint::Length(1),                             // footer
        ])
        .split(area);
        self.rows_rect = Rect::default();
        self.draw_header(f, chunks[0]);
        if filter_line {
            self.draw_filter_line(f, chunks[1]);
        }
        match self.mode {
            Mode::Settings => self.draw_settings_body(f, chunks[3]),
            Mode::KeyActions | Mode::CaptureKey => self.draw_key_actions_body(f, chunks[3]),
            _ => self.draw_main_body(f, chunks[3]),
        }
        self.draw_help(f, chunks[4]);
        if self.mode != Mode::Add {
            self.draw_footer(f, chunks[6]);
        }
        if self.mode == Mode::Add {
            self.draw_add_modal(f, area);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let bold = Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::BOLD);
        let dim = dim_style();
        let mut title: Vec<Span<'static>> = vec![Span::styled(" Plugins", bold)];
        let subview = matches!(
            self.mode,
            Mode::Settings | Mode::KeyActions | Mode::CaptureKey
        );
        if subview {
            if let Some(entry) = self.current_entry() {
                let label = display_source(&entry.source, entry.source_path.as_deref());
                title.push(Span::styled(" / ", dim));
                title.push(Span::styled(
                    clip(&label, area.width.saturating_sub(28) as usize),
                    bold,
                ));
                title.push(Span::styled(" / ", dim));
                let section = match self.mode {
                    Mode::Settings => "Settings",
                    _ => "Key actions",
                };
                title.push(Span::styled(section, bold));
            }
        }
        if self.build_running {
            title.push(Span::styled(
                "  \u{b7} building\u{2026}",
                Style::default().fg(theme::warning()),
            ));
        }
        if self.registry_error.is_some() {
            title.push(Span::styled(
                "  \u{b7} registry error",
                Style::default().fg(theme::error()),
            ));
        }
        let right = if subview {
            let count = match self.mode {
                Mode::Settings => (self.settings_fields().len(), self.settings_field),
                _ => (self.selected_key_actions().len(), self.key_action_sel),
            };
            if count.0 > 0 {
                Some(Span::styled(
                    format!("{} / {} ", count.1 + 1, count.0),
                    dim,
                ))
            } else {
                None
            }
        } else {
            let (active, faulted, loaded) = self
                .services
                .plugin_runtime()
                .map(|rt| {
                    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        g.runtime.active_plugin_count(),
                        g.runtime.faulted_count(),
                        g.runtime
                            .slots
                            .iter()
                            .filter(|s| s.instance.is_some())
                            .count(),
                    )
                })
                .unwrap_or((0, 0, 0));
            let gate = self.services.plugins.gate_reason();
            if let Some(reason) = gate {
                Some(Span::styled(
                    format!("{reason} "),
                    Style::default().fg(theme::warning()),
                ))
            } else if !self.master_enabled {
                Some(Span::styled(
                    "master off \u{b7} paused ".to_string(),
                    Style::default().fg(theme::warning()),
                ))
            } else if faulted > 0 {
                Some(Span::styled(
                    format!(
                        "master on \u{b7} {loaded} loaded \u{b7} {active} active \u{b7} {faulted} faulted "
                    ),
                    Style::default().fg(theme::warning()),
                ))
            } else {
                Some(Span::styled(
                    format!("master on \u{b7} {loaded} loaded \u{b7} {active} active "),
                    dim,
                ))
            }
        };
        render_status_line(f, area, title, right);
    }

    fn draw_filter_line(&self, f: &mut Frame, area: Rect) {
        let accent = Style::default()
            .fg(theme::accent())
            .add_modifier(Modifier::BOLD);
        let mut left = vec![
            Span::styled(" Filter: ", accent),
            Span::raw(self.filter.clone()),
        ];
        if self.mode == Mode::Filter {
            left.push(Span::styled(
                "_",
                Style::default().fg(theme::accent()),
            ));
        }
        let right = if self.filter.trim().is_empty() {
            format!(
                "{} {} ",
                self.rows.len(),
                if self.rows.len() == 1 {
                    "plugin"
                } else {
                    "plugins"
                }
            )
        } else {
            format!("{} of {} plugins ", self.rows.len(), self.all_rows.len())
        };
        render_status_line(f, area, left, Some(Span::styled(right, dim_style())));
        if self.mode == Mode::Filter {
            let x = area.x + 9 + crate::ui::cols_of(&self.filter) as u16;
            f.set_cursor_position((
                x.min(area.x + area.width.saturating_sub(1)),
                area.y,
            ));
        }
    }

    fn draw_main_body(&mut self, f: &mut Frame, body: Rect) {
        let inner = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        if inner.width >= 86 {
            let left_w = (inner.width as u32 * 55 / 100).clamp(38, 70) as u16;
            let cols = Layout::horizontal([
                Constraint::Length(left_w),
                Constraint::Length(2),
                Constraint::Min(30),
            ])
            .split(inner);
            self.rows_rect = cols[0];
            self.draw_plugin_list(f, cols[0]);
            self.draw_detail(f, cols[2]);
        } else if inner.height >= 12 {
            let rows = Layout::vertical([
                Constraint::Percentage(42),
                Constraint::Length(1),
                Constraint::Min(3),
            ])
            .split(inner);
            self.rows_rect = rows[0];
            self.draw_plugin_list(f, rows[0]);
            self.draw_detail(f, rows[2]);
        } else {
            let rows =
                Layout::vertical([Constraint::Percentage(45), Constraint::Min(1)]).split(inner);
            self.rows_rect = rows[0];
            self.draw_plugin_list(f, rows[0]);
            self.draw_detail(f, rows[1]);
        }
    }

    fn draw_plugin_list(&mut self, f: &mut Frame, area: Rect) {
        let h = area.height as usize;
        let w = area.width as usize;
        if h == 0 || w == 0 {
            return;
        }
        if self.registry_error.is_some() {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Registry unreadable.",
                    Style::default().fg(theme::error()),
                )),
                Line::from(Span::styled(
                    "  Fix or remove the file, then press r.",
                    dim_style(),
                )),
            ];
            f.render_widget(Paragraph::new(lines), area);
            return;
        }
        if self.rows.is_empty() {
            let lines = if self.all_rows.is_empty() {
                vec![
                    Line::from(""),
                    Line::from(Span::styled("  No plugins installed yet.", dim_style())),
                    Line::from(Span::styled(
                        "  a  add a plugin repository",
                        dim_style(),
                    )),
                ]
            } else {
                vec![
                    Line::from(""),
                    Line::from(Span::styled("  No plugins match the filter.", dim_style())),
                    Line::from(Span::styled("  /  edit the filter", dim_style())),
                ]
            };
            f.render_widget(Paragraph::new(lines), area);
            return;
        }
        let count = self.rows.len();
        keep_row_visible(
            true,
            &mut self.scroll,
            self.selected,
            self.selected,
            count,
            h,
        );
        let end = (self.scroll + h).min(count);
        let badge_w = 18.min(w.saturating_sub(7 + 10)).max(6);
        let label_w = w.saturating_sub(7 + badge_w).max(8);
        for i in self.scroll..end {
            let row = &self.rows[i];
            let selected = i == self.selected;
            let mark = if row.entry.enabled { "[x]" } else { "[ ]" };
            let mark_style = if row.entry.enabled {
                Style::default().fg(theme::success())
            } else {
                dim_style()
            };
            let mut label = display_source(&row.entry.source, row.entry.source_path.as_deref());
            if row.entry.prebuilt.is_some() {
                label.push_str(" [prebuilt]");
            }
            let label_style = if selected {
                Style::default().add_modifier(Modifier::BOLD)
            } else if row.entry.enabled {
                Style::default()
            } else {
                dim_style()
            };
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(mark, mark_style),
                Span::raw(" "),
                Span::styled(
                    format!("{:<lw$}", clip(&label, label_w), lw = label_w),
                    label_style,
                ),
                Span::raw(" "),
                Span::styled(clip(&row.badge, badge_w), self.badge_style(&row.badge)),
            ]);
            let y = area.y + (i - self.scroll) as u16;
            let row_rect = Rect::new(area.x, y, area.width, 1);
            let mut button = Button::row(line)
                .selected(selected)
                .hovered(is_hovered(row_rect, self.hover));
            button.render(f, row_rect);
        }
    }

    fn badge_style(&self, badge: &str) -> Style {
        if badge == "active" {
            Style::default().fg(theme::success())
        } else if badge.contains("faulted") || badge.starts_with("removed") {
            Style::default().fg(theme::warning())
        } else if badge.contains("missing")
            || badge.contains("mismatch")
            || badge.contains("incompatible")
            || badge.contains("invalid")
            || badge.contains("error")
        {
            Style::default().fg(theme::error())
        } else {
            dim_style()
        }
    }

    fn draw_detail(&self, f: &mut Frame, area: Rect) {
        let mut lines: Vec<Line<'static>> = Vec::new();
        if let Some(row) = self.rows.get(self.selected) {
            let e = &row.entry;
            let label = display_source(&e.source, e.source_path.as_deref());
            lines.push(Line::from(Span::styled(
                format!(" {} \u{2014} {} {}", label, e.name, e.version),
                bold_style(),
            )));
            if !e.description.trim().is_empty() {
                lines.push(Line::from(Span::styled(
                    format!(" {}", e.description),
                    Style::default().fg(theme::soft()),
                )));
            }
            lines.push(Line::from(""));
            lines.push(kv_line("state", &row.badge, self.badge_style(&row.badge)));
            lines.push(kv_line(
                "origin",
                &format!("{}  target: {}", e.origin(), e.build.target),
                Style::default(),
            ));
            lines.push(kv_line("source", &e.source, Style::default()));
            if let Some(path) = &e.source_path {
                lines.push(kv_line("plugin path", path, Style::default()));
            }
            lines.push(kv_line(
                "ref",
                &format!(
                    "{}  commit {}",
                    e.requested_ref.as_deref().unwrap_or("HEAD"),
                    e.commit
                ),
                Style::default(),
            ));
            lines.push(kv_line(
                "artifact",
                &format!(
                    "{} ({}…)",
                    e.artifact,
                    e.artifact_sha256.get(..12).unwrap_or(&e.artifact_sha256)
                ),
                Style::default(),
            ));
            for a in &e.assets {
                lines.push(kv_line(
                    "asset",
                    &format!("{} ({} bytes)", a.path, a.size),
                    Style::default(),
                ));
            }
            if let Some(p) = &e.prebuilt {
                let release = p.release_tag.as_deref().unwrap_or("offline");
                lines.push(kv_line(
                    "prebuilt",
                    &format!(
                        "release {release}  archive {}  sha256 {}...  sdk {}  abi minor {}{}",
                        p.archive,
                        p.archive_sha256.get(..12).unwrap_or(&p.archive_sha256),
                        p.sdk_tag,
                        p.abi_minor,
                        if p.offline { "  offline" } else { "" }
                    ),
                    Style::default(),
                ));
                if let Some(commit) = &p.source_commit {
                    lines.push(kv_line("prebuilt commit", commit, Style::default()));
                }
            }
            lines.push(kv_line(
                "installed",
                &format!(
                    "{}  target: {}  profile: {}",
                    e.installed_at, e.build.target, e.build.profile
                ),
                Style::default(),
            ));
            if let Some(log) = &e.build.log_path {
                lines.push(kv_line(
                    "build log",
                    &self.services.plugins.dir().join(log).display().to_string(),
                    dim_style(),
                ));
            }
            if let Some(rt) = self.services.plugin_runtime() {
                let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = g.runtime.slot(&e.id) {
                    if let Some(err) = &slot.fault_message {
                        lines.push(kv_line(
                            "fault",
                            err,
                            Style::default().fg(theme::error()),
                        ));
                    }
                    if let Some(err) = &slot.load_error {
                        lines.push(kv_line(
                            "load error",
                            err,
                            Style::default().fg(theme::error()),
                        ));
                    }
                    if slot.callback_count > 0 {
                        lines.push(kv_line(
                            "callbacks",
                            &format!(
                                "{}  max: {} ms  slow: {}  commands: {}",
                                slot.callback_count,
                                slot.max_callback_us / 1000,
                                slot.slow_callbacks,
                                slot.command_count
                            ),
                            Style::default(),
                        ));
                    }
                    let regs = g.runtime.registrations_summary(&e.id);
                    if !regs.is_empty() {
                        lines.push(section_line("registered"));
                        for r in regs.into_iter().take(24) {
                            lines.push(Line::from(format!("   {r}")));
                        }
                    }
                    let logs = g.runtime.logs.recent_lines(&e.id, 8);
                    if !logs.is_empty() {
                        lines.push(section_line("recent log"));
                        for l in logs {
                            lines.push(Line::from(Span::styled(
                                format!("   [{}] {} {}", l.level, l.message, l.fields),
                                dim_style(),
                            )));
                        }
                    }
                    if let Some(schema) = g.runtime.settings_schema(&e.id) {
                        let mut flat = Vec::new();
                        Self::flattened_fields(&schema.fields, "", &mut flat);
                        let count = flat.len();
                        lines.push(kv_line(
                            "settings",
                            &format!(
                                "{count} {} \u{b7} press e",
                                if count == 1 { "field" } else { "fields" }
                            ),
                            dim_style(),
                        ));
                    }
                    let prefix = format!("{}:", e.id);
                    let actions = g
                        .runtime
                        .key_actions()
                        .into_iter()
                        .filter(|(id, _)| id.starts_with(&prefix))
                        .count();
                    if actions > 0 {
                        lines.push(kv_line(
                            "key actions",
                            &format!(
                                "{actions} {} \u{b7} press k",
                                if actions == 1 { "action" } else { "actions" }
                            ),
                            dim_style(),
                        ));
                    }
                }
            }
        } else {
            lines.push(Line::from(Span::styled(
                " No plugin selected.",
                dim_style(),
            )));
        }
        if !self.build_progress.is_empty() {
            lines.push(Line::from(""));
            lines.push(section_line(if self.build_running {
                "build progress"
            } else {
                "last build"
            }));
            for b in self.build_progress.iter().rev().take(8).rev() {
                lines.push(Line::from(format!("   {b}")));
            }
            if let Some(e) = &self.build_error {
                lines.push(Line::from(Span::styled(
                    format!("   error: {e}"),
                    Style::default().fg(theme::error()),
                )));
            }
        }
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn draw_settings_body(&mut self, f: &mut Frame, body: Rect) {
        let inner = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.rows_rect = inner;
        let fields = self.settings_fields();
        let h = inner.height as usize;
        if h == 0 || inner.width == 0 {
            return;
        }
        if fields.is_empty() {
            f.render_widget(
                Paragraph::new(Span::styled("  No settings declared.", dim_style())),
                inner,
            );
            return;
        }
        if self.settings_field >= fields.len() {
            self.settings_field = fields.len() - 1;
        }
        keep_row_visible(
            true,
            &mut self.settings_scroll,
            self.settings_field,
            self.settings_field,
            fields.len(),
            h,
        );
        let values = self
            .current_entry()
            .and_then(|entry| {
                let rt = self.services.plugin_runtime()?;
                let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                Some(g.settings.masked_values(
                    &entry.id,
                    g.runtime.settings_schema(&entry.id),
                ))
            })
            .unwrap_or(Value::Null);
        let w = inner.width as usize;
        let label_w = (w / 3).clamp(10, 24);
        let value_w = w.saturating_sub(2 + label_w + 1);
        let end = (self.settings_scroll + h).min(fields.len());
        for i in self.settings_scroll..end {
            let (key, field) = &fields[i];
            let selected = i == self.settings_field;
            let mut val = nested_value(&values, key);
            let secret =
                field.secret || field.kind == tarpi_plugin_protocol::SettingKind::Secret;
            if secret && !val.as_str().unwrap_or("").is_empty() {
                val = json!("********");
            }
            let (shown, empty) =
                if self.settings_editing && i == self.settings_field {
                    (format!("{}_", self.settings_buffer), false)
                } else {
                    setting_value(&val, &field.kind)
                };
            let label = if field.label.trim().is_empty() {
                key.clone()
            } else {
                field.label.clone()
            };
            let label_style = if selected {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let value_style = if empty {
                dim_style()
            } else {
                Style::default()
            };
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("{:<lw$}", clip(&label, label_w), lw = label_w),
                    label_style,
                ),
                Span::raw(" "),
                Span::styled(clip(&shown, value_w), value_style),
            ]);
            let y = inner.y + (i - self.settings_scroll) as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let mut button = Button::row(line)
                .selected(selected)
                .hovered(is_hovered(row_rect, self.hover));
            button.render(f, row_rect);
        }
    }

    fn draw_key_actions_body(&mut self, f: &mut Frame, body: Rect) {
        let inner = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.rows_rect = inner;
        let h = inner.height as usize;
        if h == 0 || inner.width == 0 {
            return;
        }
        let actions = self.selected_key_actions();
        if actions.is_empty() {
            f.render_widget(
                Paragraph::new(Span::styled(
                    "  No key actions registered.",
                    dim_style(),
                )),
                inner,
            );
            return;
        }
        if self.key_action_sel >= actions.len() {
            self.key_action_sel = actions.len() - 1;
        }
        keep_row_visible(
            true,
            &mut self.key_action_scroll,
            self.key_action_sel,
            self.key_action_sel,
            actions.len(),
            h,
        );
        let overrides = crate::plugins::keybindings::load(self.services.plugins.dir());
        let w = inner.width as usize;
        let label_w = (w / 2).clamp(14, 30);
        let end = (self.key_action_scroll + h).min(actions.len());
        for i in self.key_action_scroll..end {
            let (id, reg) = &actions[i];
            let selected = i == self.key_action_sel;
            let label = if reg.label.trim().is_empty() {
                id.clone()
            } else {
                reg.label.clone()
            };
            let keys = overrides
                .get(id)
                .cloned()
                .unwrap_or_else(|| reg.default_keys.clone());
            let keys_text = if keys.is_empty() {
                "none".to_string()
            } else {
                keys.join(", ")
            };
            let overridden = overrides.contains_key(id);
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(
                    format!("{:<lw$}", clip(&label, label_w), lw = label_w),
                    if selected {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
                Span::raw(" "),
                Span::styled(keys_text, Style::default()),
            ];
            if overridden {
                spans.push(Span::styled(
                    " [override]",
                    Style::default().fg(theme::warning()),
                ));
            }
            let used: usize = 2 + label_w + 1;
            let rest = w.saturating_sub(used + 24);
            if rest >= 8 {
                spans.push(Span::styled(
                    format!("  {}", clip(&reg.context, rest)),
                    dim_style(),
                ));
            }
            let line = Line::from(spans);
            let y = inner.y + (i - self.key_action_scroll) as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let mut button = Button::row(line)
                .selected(selected)
                .hovered(is_hovered(row_rect, self.hover));
            button.render(f, row_rect);
        }
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let (text, style) = match self.mode {
            Mode::Add => (
                "Add plugin: repository URL, owner/repo or local path; optional git ref and initial enabled state."
                    .to_string(),
                dim_style(),
            ),
            Mode::Filter => (
                "Filter plugins by id, name, source or repository path. Enter accepts; Esc keeps the filter."
                    .to_string(),
                dim_style(),
            ),
            Mode::Settings => {
                let fields = self.settings_fields();
                let selected = fields.get(self.settings_field);
                let msg = match selected {
                    Some((key, field)) if !field.description.trim().is_empty() => {
                        format!("{key}: {}", field.description)
                    }
                    Some((key, field)) => format!(
                        "{key} \u{b7} {}",
                        setting_kind_label(&field.kind)
                    ),
                    None => "No settings declared.".to_string(),
                };
                (msg, dim_style())
            }
            Mode::KeyActions | Mode::CaptureKey => {
                if self.mode == Mode::CaptureKey {
                    ("Press a key to bind; Esc cancels.".to_string(), dim_style())
                } else {
                    let actions = self.selected_key_actions();
                    let msg = match actions.get(self.key_action_sel) {
                        Some((id, reg)) => format!("{id} \u{b7} {}", reg.context),
                        None => "No key actions registered.".to_string(),
                    };
                    (msg, dim_style())
                }
            }
            Mode::ConfirmRemove => (
                "Removing keeps plugin data unless purge is on. Enter/y confirms; Esc/n cancels."
                    .to_string(),
                Style::default().fg(theme::warning()),
            ),
            Mode::Normal => {
                if let Some(err) = &self.registry_error {
                    (
                        format!(
                            "Registry error: {err}. Repair: fix or remove {} (safe under --disable-plugins).",
                            tarpi_plugin_host::registry_path(self.services.plugins.dir()).display()
                        ),
                        Style::default().fg(theme::error()),
                    )
                } else {
                    (
                        "Plugins are trusted native code with your full user access; --disable-plugins is the escape hatch."
                            .to_string(),
                        dim_style(),
                    )
                }
            }
        };
        f.render_widget(
            Paragraph::new(format!(" {text}"))
                .wrap(Wrap { trim: true })
                .style(style),
            area,
        );
    }

    fn draw_add_modal(&self, f: &mut Frame, area: Rect) {
        let width = area.width.saturating_sub(8).clamp(40, 76);
        let height = 8.min(area.height);
        let rect = centered(area, width, height);
        modal_backdrop(f, area);
        let inner = screen_panel(f, rect, "Add plugin", true);
        let w = inner.width as usize;
        if w == 0 || inner.height < 3 {
            return;
        }
        let label_w = 16.min(w.saturating_sub(6));
        let rows = [
            (
                AddField::Url,
                "Repository",
                self.add_url.clone(),
            ),
            (
                AddField::Rev,
                "Ref (optional)",
                self.add_rev.clone(),
            ),
            (
                AddField::Prebuilt,
                "Prebuilt",
                if self.add_prebuilt {
                    "[x] on".to_string()
                } else {
                    "[ ] off".to_string()
                },
            ),
            (
                AddField::Enabled,
                "Enabled",
                if self.add_enabled {
                    "[x] on".to_string()
                } else {
                    "[ ] off".to_string()
                },
            ),
        ];
        let mut cursor_pos: Option<(u16, u16)> = None;
        for (i, (field, label, value)) in rows.iter().enumerate() {
            if i as u16 >= inner.height {
                break;
            }
            let selected = self.add_field == *field;
            let display = clip(value, w.saturating_sub(2 + label_w + 1));
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("{:<lw$}", clip(label, label_w), lw = label_w),
                    if selected {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
                Span::raw(" "),
                Span::styled(
                    display,
                    if selected {
                        Style::default()
                    } else {
                        Style::default().fg(theme::soft())
                    },
                ),
            ]);
            let y = inner.y + i as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let mut button = Button::row(line).selected(selected);
            button.render(f, row_rect);
            if selected && !matches!(field, AddField::Prebuilt | AddField::Enabled) {
                let cols = 2 + label_w + 1 + crate::ui::cols_of(value);
                let cx = inner.x + cols.min(w.saturating_sub(1)) as u16;
                cursor_pos = Some((cx, y));
            }
        }
        let hint_y = inner.y + 5;
        if hint_y < inner.y + inner.height {
            let (hint, style) = if !self.status.is_empty() && self.status_error {
                (self.status.clone(), Style::default().fg(theme::error()))
            } else {
                (
                    "Tab next field \u{b7} Space toggles \u{b7} Enter installs \u{b7} Esc cancels"
                        .to_string(),
                    dim_style(),
                )
            };
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", clip(&hint, w.saturating_sub(1))),
                    style,
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
        if let Some((x, y)) = cursor_pos {
            f.set_cursor_position((x, y));
        }
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let line = if self.mode == Mode::ConfirmRemove {
            let label = self
                .current_entry()
                .map(|e| display_source(&e.source, e.source_path.as_deref()))
                .unwrap_or_default();
            let text = format!(
                " Remove {}?  Enter/y confirm  \u{b7}  p purge data: {}  \u{b7}  Esc/n cancel",
                label,
                if self.confirm_purge { "yes" } else { "no" }
            );
            Line::from(Span::styled(
                clip(&text, area.width as usize),
                Style::default().fg(theme::warning()),
            ))
        } else if !self.status.is_empty() && self.mode != Mode::Add {
            let color = if self.status_error {
                theme::error()
            } else {
                theme::success()
            };
            Line::from(Span::styled(
                format!(
                    " {}",
                    clip(&self.status, area.width.saturating_sub(2) as usize)
                ),
                Style::default().fg(color),
            ))
        } else {
            let hints = match self.mode {
                Mode::Normal => {
                    " \u{2191}\u{2193} select  Space toggle  a add  e settings  k keys  d remove  A master  / filter  r refresh  q quit"
                }
                Mode::Settings if self.settings_editing => {
                    " Enter save  \u{b7}  Esc cancel"
                }
                Mode::Settings => " \u{2191}\u{2193} select  Enter edit/toggle  Esc back",
                Mode::KeyActions => " \u{2191}\u{2193} select  Enter capture  x reset  Esc back",
                Mode::CaptureKey => " Press key to bind  \u{b7}  Esc cancels",
                Mode::Filter => " Type to filter  \u{b7}  Enter accepts  \u{b7}  Esc keeps filter",
                Mode::Add => " Tab next field  \u{b7}  Enter installs  \u{b7}  Esc cancels",
                Mode::ConfirmRemove => "",
            };
            Line::from(Span::styled(
                clip(hints, area.width as usize),
                dim_style(),
            ))
        };
        f.render_widget(Paragraph::new(line), area);
    }
}

fn dim_style() -> Style {
    Style::default().fg(theme::muted())
}

fn bold_style() -> Style {
    Style::default()
        .fg(theme::fg())
        .add_modifier(Modifier::BOLD)
}

fn kv_line(label: &str, value: &str, value_style: Style) -> Line<'static> {
    Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{:<12}", clip(label, 12)), dim_style()),
        Span::styled(value.to_string(), value_style),
    ])
}

fn section_line(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!(" {title}"),
        dim_style().add_modifier(Modifier::BOLD),
    ))
}

fn nested_value(values: &Value, key: &str) -> Value {
    let mut cur = Some(values);
    for part in key.split('.') {
        cur = cur.and_then(|c| c.get(part));
    }
    cur.cloned().unwrap_or(Value::Null)
}

fn setting_value(v: &Value, kind: &tarpi_plugin_protocol::SettingKind) -> (String, bool) {
    use tarpi_plugin_protocol::SettingKind;
    match kind {
        SettingKind::Bool => {
            if v.as_bool().unwrap_or(false) {
                ("[x] on".to_string(), false)
            } else {
                ("[ ] off".to_string(), false)
            }
        }
        SettingKind::Enum => {
            let raw = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if raw.is_empty() {
                ("(unset)".to_string(), true)
            } else {
                (arrows(&raw), false)
            }
        }
        _ => {
            if v.is_null() {
                return ("(unset)".to_string(), true);
            }
            let text = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if text.is_empty() {
                ("(empty)".to_string(), true)
            } else {
                (text, false)
            }
        }
    }
}

fn setting_kind_label(kind: &tarpi_plugin_protocol::SettingKind) -> &'static str {
    use tarpi_plugin_protocol::SettingKind;
    match kind {
        SettingKind::String => "text",
        SettingKind::Text => "multiline text",
        SettingKind::Bool => "on / off",
        SettingKind::Integer => "integer",
        SettingKind::Number => "number",
        SettingKind::Enum => "choice",
        SettingKind::Path => "path",
        SettingKind::Secret => "secret",
        SettingKind::List => "list",
        SettingKind::Map => "map",
        SettingKind::Group => "group",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn empty_screen_starts_normal_and_quits() {
        // Construction needs a Services/HTTP client; use an isolated root.
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugins-screen-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let s = PluginsScreen::new(services, &Input::default());
        assert!(!s.is_done());
        assert!(s.rows.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn badge_rules_for_next_run_fault_and_removed() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugins-screen-badge-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let s = PluginsScreen::new(services, &Input::default());
        let mut entry = InstalledPlugin {
            id: "org.example.x".into(),
            version: "0.1.0".into(),
            abi: 1,
            name: "X".into(),
            description: String::new(),
            source: "file:///tmp/x".into(),
            source_path: None,
            requested_ref: None,
            commit: "a".repeat(40),
            artifact: "store/org.example.x/0.1.0-aaaaaaaaaaaa/plugin.so".into(),
            artifact_sha256: "b".repeat(64),
            assets: vec![],
            install_dir: "store/org.example.x/0.1.0-aaaaaaaaaaaa".into(),
            installed_at: "1".into(),
            manifest: tarpi_plugin_protocol::PluginManifest {
                id: "org.example.x".into(),
                name: "X".into(),
                version: "0.1.0".into(),
                abi: 1,
                description: String::new(),
                crate_name: None,
                requires: vec![],
                assets: vec![],
            },
            build: Default::default(),
            prebuilt: None,
            enabled: true,
        };
        let badge = s.badge_for(&entry, Health::Ok, None);
        assert!(badge.contains("next run"), "{badge}");
        entry.enabled = false;
        assert_eq!(s.badge_for(&entry, Health::Ok, None), "disabled");
        assert_eq!(
            s.badge_for(&entry, Health::MissingArtifact, None),
            "missing artifact"
        );
        assert_eq!(
            s.badge_for(&entry, Health::IncompatibleAbi, None),
            "incompatible ABI"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn management_surface_toggles_plugin_and_master_switch_through_keys() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugins-screen-toggle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let plugins_dir = services.plugins.dir().to_path_buf();
        let entry = InstalledPlugin {
            id: "org.example.toggle".into(),
            version: "0.1.0".into(),
            abi: 1,
            name: "Toggle".into(),
            description: "toggle test".into(),
            source: "file:///tmp/toggle".into(),
            source_path: None,
            requested_ref: None,
            commit: "a".repeat(40),
            artifact: "store/org.example.toggle/0.1.0-aaaaaaaaaaaa/plugin.so".into(),
            artifact_sha256: "b".repeat(64),
            assets: vec![],
            install_dir: "store/org.example.toggle/0.1.0-aaaaaaaaaaaa".into(),
            installed_at: "1".into(),
            manifest: tarpi_plugin_protocol::PluginManifest {
                id: "org.example.toggle".into(),
                name: "Toggle".into(),
                version: "0.1.0".into(),
                abi: 1,
                description: "toggle test".into(),
                crate_name: None,
                requires: vec![],
                assets: vec![],
            },
            build: tarpi_plugin_protocol::BuildMeta {
                target: "test".into(),
                profile: "release".into(),
                cargo_version: None,
                rustc_version: None,
                built_at: "0".into(),
                log_path: None,
                cargo_lock: None,
            },
            prebuilt: None,
            enabled: false,
        };
        let mut reg = tarpi_plugin_protocol::PluginRegistry::default();
        reg.plugins.insert(entry.id.clone(), entry);
        tarpi_plugin_host::save_registry(&plugins_dir, &mut reg).unwrap();

        let mut s = PluginsScreen::new(services.clone(), &Input::default());
        assert_eq!(s.rows.len(), 1);
        assert!(s.rows[0].badge.contains("disabled"), "{}", s.rows[0].badge);
        let chat = crate::chat::ChatState::from_parts(
            "", "", "", crate::chat::ChatMetadata::from(serde_json::json!({})), Vec::new(),
        );
        let mut app = App::for_test(serde_json::json!({}), crate::character::Character::default(), chat);
        let (tx, _rx) = tokio::sync::mpsc::channel(4);

        // Space toggles selected plugin and persists via registry.
        s.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE), &mut app, &tx);
        assert!(tarpi_plugin_host::load_registry(&plugins_dir).unwrap().plugins["org.example.toggle"].enabled);
        s.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE), &mut app, &tx);
        assert!(!tarpi_plugin_host::load_registry(&plugins_dir).unwrap().plugins["org.example.toggle"].enabled);

        // A toggles persisted master switch.
        s.on_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE), &mut app, &tx);
        assert!(!tarpi_plugin_host::load_registry(&plugins_dir).unwrap().enabled);
        s.on_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE), &mut app, &tx);
        assert!(tarpi_plugin_host::load_registry(&plugins_dir).unwrap().enabled);

        // Quit key closes host-only surface.
        s.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut app, &tx);
        assert!(s.is_done());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample_entry(id: &str, name: &str) -> InstalledPlugin {
        InstalledPlugin {
            id: id.into(),
            version: "0.1.0".into(),
            abi: 1,
            name: name.into(),
            description: "Local ONNX embedding runtime plugin.".into(),
            source: "https://github.com/acme/plugins".into(),
            source_path: Some("sample-embed".into()),
            requested_ref: None,
            commit: "e491e2d05882c9134c0288d9a169e1a27d9437b2".into(),
            artifact: format!("store/{id}/0.1.0-e491e2d05882/plugin.so"),
            artifact_sha256: "a".repeat(64),
            assets: vec![],
            install_dir: format!("store/{id}/0.1.0-e491e2d05882"),
            installed_at: "1".into(),
            manifest: tarpi_plugin_protocol::PluginManifest {
                id: id.into(),
                name: name.into(),
                version: "0.1.0".into(),
                abi: 1,
                description: "Local ONNX embedding runtime plugin.".into(),
                crate_name: None,
                requires: vec![],
                assets: vec![],
            },
            build: Default::default(),
            prebuilt: None,
            enabled: true,
        }
    }

    fn render_screen(s: &mut PluginsScreen, w: u16, h: u16) -> (Vec<String>, ratatui::buffer::Buffer) {
        let backend = ratatui::backend::TestBackend::new(w, h);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| s.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect();
        (rows, buf)
    }

    #[test]
    fn screen_draws_full_screen_menu_with_quiet_header_and_no_frame() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugins-screen-draw-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(
            Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap(),
        );
        let plugins_dir = services.plugins.dir().to_path_buf();
        let entry = sample_entry("org.example.sample", "Sample");
        let mut reg = tarpi_plugin_protocol::PluginRegistry::default();
        reg.plugins.insert(entry.id.clone(), entry);
        tarpi_plugin_host::save_registry(&plugins_dir, &mut reg).unwrap();
        let session = crate::plugins::session::PluginSession::new(services.clone(), None);
        services.set_plugin_runtime(Arc::new(std::sync::Mutex::new(session)));

        let mut s = PluginsScreen::new(services, &Input::default());
        let (rows, buf) = render_screen(&mut s, 120, 30);
        let text = rows.join("\n");
        assert!(rows[0].contains("Plugins"), "{text}");
        assert!(rows[0].contains("master on"), "{text}");
        assert!(text.contains("[x]"), "{text}");
        assert!(text.contains("sample-embed"), "{text}");
        assert!(text.contains("Local ONNX embedding runtime plugin."), "{text}");
        assert!(!text.contains('\u{250c}') && !text.contains('\u{2502}'), "no boxed frame:\n{text}");
        // Selected row has the shared highlighted-row style.
        let row_y = rows
            .iter()
            .position(|r| r.contains("[x]"))
            .expect("plugin row") as u16;
        let x = rows[row_y as usize]
            .find('[')
            .unwrap() as u16;
        assert!(buf[(x, row_y)].modifier.contains(Modifier::REVERSED));

        // Filter mode gets a dedicated input line with a cursor.
        s.mode = Mode::Filter;
        s.filter = "sample".into();
        s.apply_filter();
        let (rows, _) = render_screen(&mut s, 120, 30);
        let text = rows.join("\n");
        assert!(rows[1].contains("Filter: sample_"), "{text}");
        assert!(text.contains("1 of 1"), "{text}");

        // Narrow terminals still render in the stacked layout; tiny ones bail out.
        let (rows, _) = render_screen(&mut s, 60, 16);
        let text = rows.join("\n");
        assert!(text.contains("Plugins") && text.contains("sample-embed"), "{text}");
        let (rows, _) = render_screen(&mut s, 20, 5);
        assert!(rows.join("\n").contains("too small"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_modal_and_confirm_footer_render() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugins-screen-modal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(
            Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap(),
        );
        let plugins_dir = services.plugins.dir().to_path_buf();
        let entry = sample_entry("org.example.sample", "Sample");
        let mut reg = tarpi_plugin_protocol::PluginRegistry::default();
        reg.plugins.insert(entry.id.clone(), entry);
        tarpi_plugin_host::save_registry(&plugins_dir, &mut reg).unwrap();
        let mut s = PluginsScreen::new(services, &Input::default());
        s.mode = Mode::Add;
        s.add_field = AddField::Url;
        s.add_url = "acme/plugins".into();
        let (rows, _) = render_screen(&mut s, 100, 24);
        let text = rows.join("\n");
        assert!(text.contains("Add plugin"), "{text}");
        assert!(text.contains("Repository"), "{text}");
        assert!(text.contains("acme/plugins"), "{text}");
        assert!(text.contains("Tab next field"), "{text}");

        s.mode = Mode::ConfirmRemove;
        s.confirm_id = Some("org.example.sample".into());
        let (rows, _) = render_screen(&mut s, 100, 24);
        let text = rows.join("\n");
        assert!(text.contains("Remove"), "{text}");
        assert!(text.contains("purge data: no"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

}

/// A plugin-provided full screen or modal surface routed through the normal
/// UI loop. The plugin owns its content rect and draws into the host frame.
pub struct PluginSurfaceScreen {
    services: Arc<Services>,
    pub plugin_id: String,
    pub surface_id: String,
    pub title: String,
    pub key_hints: Vec<String>,
    pub is_modal: bool,
    pub fullscreen: bool,
    pub done: bool,
    pub result: Value,
}

impl PluginSurfaceScreen {
    pub fn new(
        services: Arc<Services>,
        plugin_id: String,
        surface_id: String,
        title: String,
        key_hints: Vec<String>,
        is_modal: bool,
        fullscreen: bool,
    ) -> Self {
        let mut s = Self {
            services,
            plugin_id,
            surface_id,
            title,
            key_hints,
            is_modal,
            fullscreen,
            done: false,
            result: Value::Null,
        };
        s.open();
        s
    }

    pub fn open(&mut self) {
        let Some(rt) = self.services.plugin_runtime() else {
            return;
        };
        let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
        let req = tarpi_plugin_protocol::SurfaceRequest {
            action: "open".into(),
            surface: self.surface_id.clone(),
            event: None,
            rect: tarpi_plugin_protocol::Rect::default(),
            geometry: session.ui.geometry.clone(),
            tick: 0,
            payload: Value::Null,
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&self.plugin_id, req) {
            if resp.close {
                self.done = true;
                self.result = resp.result;
            }
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let rect = if self.is_modal && !self.fullscreen {
            let w = (area.width * 3 / 4).max(20).min(area.width);
            let h = (area.height * 3 / 4).max(8).min(area.height);
            Rect::new(
                area.x + (area.width.saturating_sub(w)) / 2,
                area.y + (area.height.saturating_sub(h)) / 2,
                w,
                h,
            )
        } else {
            area
        };
        let Some(rt) = self.services.plugin_runtime() else {
            return;
        };
        let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
        let prect = crate::plugins::ui::ra_to_p(rect);
        let mut geo = crate::plugins::ui::synthetic_geometry(area.width, area.height);
        geo.screen = crate::plugins::ui::ra_to_p(area);
        geo.content = prect;
        geo.active_surface = self.surface_id.clone();
        geo.modal = Some((self.surface_id.clone(), prect));
        let req = tarpi_plugin_protocol::SurfaceRequest {
            action: "render".into(),
            surface: self.surface_id.clone(),
            event: None,
            rect: prect,
            geometry: geo,
            tick: 0,
            payload: json!({
                "title": self.title,
                "key_hints": self.key_hints,
                "modal": self.is_modal,
            }),
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&self.plugin_id, req) {
            let _ = crate::plugins::ui::apply_ops(f, rect, &resp.ops);
            if resp.close {
                self.done = true;
                self.result = resp.result;
            }
        }
        drop(session);
    }

    pub fn on_event(&mut self, ev: Event, app: &mut App) {
        let Some(proto) = crate::plugins::hooks::terminal_to_protocol(&ev) else {
            return;
        };
        let Some(rt) = self.services.plugin_runtime() else {
            return;
        };
        let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
        let req = tarpi_plugin_protocol::SurfaceRequest {
            action: "event".into(),
            surface: self.surface_id.clone(),
            event: Some(proto),
            rect: tarpi_plugin_protocol::Rect::default(),
            geometry: session.ui.geometry.clone(),
            tick: 0,
            payload: json!({"hit": Value::Null}),
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&self.plugin_id, req) {
            session.drain_commands(app);
            if !resp.result.is_null() {
                self.result = resp.result.clone();
            }
            if resp.close {
                self.done = true;
            }
        }
    }

    pub fn on_tick(&mut self) {
        let Some(rt) = self.services.plugin_runtime() else {
            return;
        };
        let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
        let req = tarpi_plugin_protocol::SurfaceRequest {
            action: "tick".into(),
            surface: self.surface_id.clone(),
            event: None,
            rect: tarpi_plugin_protocol::Rect::default(),
            geometry: session.ui.geometry.clone(),
            tick: 0,
            payload: Value::Null,
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&self.plugin_id, req) {
            if resp.close {
                self.done = true;
                self.result = resp.result;
            }
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }
}
