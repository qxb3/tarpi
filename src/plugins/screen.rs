//! Host-owned `/plugins` management screen. It is not hookable, drawable by
//! plugins, or interceptable by plugin input/command hooks; it stays usable
//! under `--disable-plugins` and with a broken registry.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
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
    scroll: usize,
    registry_error: Option<String>,
    master_enabled: bool,
    status: String,
    build_progress: Vec<String>,
    build_error: Option<String>,
    add_url: String,
    add_rev: String,
    add_enabled: bool,
    add_field: AddField,
    confirm_id: Option<String>,
    confirm_purge: bool,
    layout_list: Rect,
    layout_detail: Rect,
    quit: bool,
    build_running: bool,
    settings_field: usize,
    settings_editing: bool,
    settings_buffer: String,
    key_action_sel: usize,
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
            scroll: 0,
            registry_error: None,
            master_enabled: true,
            status: String::new(),
            build_progress: Vec::new(),
            build_error: None,
            add_url: String::new(),
            add_rev: String::new(),
            add_enabled: true,
            add_field: AddField::Url,
            confirm_id: None,
            confirm_purge: false,
            layout_list: Rect::default(),
            layout_detail: Rect::default(),
            quit: false,
            build_running: false,
            settings_field: 0,
            settings_editing: false,
            settings_buffer: String::new(),
            key_action_sel: 0,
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
                self.say(e.message.clone());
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
                self.say(e.message.clone());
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
                self.say(e.message.clone());
                app.show_status(e.message, true);
            }
        }
        self.mode = Mode::Normal;
    }

    fn submit_add(&mut self, app: &mut App, inbox: &tokio::sync::mpsc::Sender<UiMsg>) {
        let url = self.add_url.trim().to_string();
        if url.is_empty() {
            self.say("repository URL or path is required");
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
        };
        self.build_progress.clear();
        self.build_error = None;
        self.build_running = true;
        self.build_progress.push(format!("starting install of {url}"));
        self.say(format!("installing {url} in background…"));
        self.mode = Mode::Normal;
        self.add_url.clear();
        self.add_rev.clear();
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
                self.say(format!("build failed: {e}"));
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
                self.say(e.message.clone());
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
                    AddField::Enabled => {}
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
                        AddField::Rev => AddField::Enabled,
                        AddField::Enabled => AddField::Url,
                    };
                }
                KeyCode::BackTab | KeyCode::Up => {
                    self.add_field = match self.add_field {
                        AddField::Url => AddField::Enabled,
                        AddField::Rev => AddField::Url,
                        AddField::Enabled => AddField::Rev,
                    };
                }
                KeyCode::Enter => {
                    if self.add_field == AddField::Enabled {
                        self.add_enabled = !self.add_enabled;
                    } else {
                        self.submit_add(app, inbox);
                    }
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
                    AddField::Enabled => {}
                },
                KeyCode::Char(c) => match self.add_field {
                    AddField::Url => self.add_url.push(c),
                    AddField::Rev => self.add_rev.push(c),
                    AddField::Enabled => {}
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
                                self.say("invalid value for setting");
                            }
                        }
                        KeyCode::Backspace => {
                            self.settings_buffer.pop();
                        }
                        KeyCode::Char(c) => self.settings_buffer.push(c),
                        _ => {}
                    }
                } else {
                    match k.code {
                        KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                        KeyCode::Up | KeyCode::Char('k') => {
                            self.settings_field = self.settings_field.saturating_sub(1);
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if self.settings_field + 1 < fields.len() {
                                self.settings_field += 1;
                            }
                        }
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
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.key_action_sel = self.key_action_sel.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.key_action_sel + 1 < actions.len() {
                            self.key_action_sel += 1;
                        }
                    }
                    KeyCode::Enter => {
                        if let Some((id, _)) = actions.get(self.key_action_sel) {
                            self.capture_action = Some(id.clone());
                            self.mode = Mode::CaptureKey;
                            self.say(format!("press a key for {id} (Esc cancels)"));
                        }
                    }
                    KeyCode::Char('x') => {
                        if let Some((id, _)) = actions.get(self.key_action_sel) {
                            if let Err(e) = crate::plugins::keybindings::reset_override(
                                self.services.plugins.dir(),
                                id,
                            ) {
                                self.say(e.message.clone());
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
                            Err(e) => self.say(e.message.clone()),
                        }
                    } else {
                        self.say("that key cannot be bound");
                    }
                    self.capture_action = None;
                    self.mode = Mode::KeyActions;
                }
            }
            Mode::Normal => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.quit = true;
                }
                KeyCode::Char('A') => self.toggle_master(app),
                KeyCode::Char('a') => {
                    self.mode = Mode::Add;
                    self.add_field = AddField::Url;
                    self.add_enabled = true;
                    self.say("add plugin: URL, optional ref, initial enabled");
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
                        self.settings_editing = false;
                        self.say("settings: Up/Down select, Enter edit/toggle, Esc back");
                    } else {
                        self.say("selected plugin declares no settings schema");
                    }
                }
                KeyCode::Char('k') => {
                    if !self.selected_key_actions().is_empty() {
                        self.mode = Mode::KeyActions;
                        self.key_action_sel = 0;
                        self.say("key actions: Enter capture, x reset, Esc back");
                    } else {
                        self.say("selected plugin registers no key actions");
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
                KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
                KeyCode::End | KeyCode::Char('G') => {
                    self.selected = self.rows.len().saturating_sub(1)
                }
                _ => {}
            },
        }
    }

    fn on_mouse(&mut self, m: MouseEvent, app: &mut App) {
        if m.kind != MouseEventKind::Down(MouseButton::Left) {
            if matches!(m.kind, MouseEventKind::ScrollDown | MouseEventKind::ScrollUp) {
                if m.kind == MouseEventKind::ScrollDown && self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                } else if m.kind == MouseEventKind::ScrollUp && self.selected > 0 {
                    self.selected -= 1;
                }
            }
            return;
        }
        if self.layout_list.contains((m.column, m.row).into()) {
            let rel = m.row.saturating_sub(self.layout_list.y + 1) as usize;
            let idx = self.scroll + rel;
            if idx < self.rows.len() {
                self.selected = idx;
                self.toggle_selected(app);
            }
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(5),
                Constraint::Length(1),
                Constraint::Length(2),
            ])
            .split(area);
        self.draw_header(f, chunks[0]);
        if area.width >= 96 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
                .split(chunks[1]);
            self.layout_list = cols[0];
            self.layout_detail = cols[1];
            self.draw_list(f, cols[0]);
            self.draw_detail(f, cols[1]);
        } else {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
                .split(chunks[1]);
            self.layout_list = rows[0];
            self.layout_detail = rows[1];
            self.draw_list(f, rows[0]);
            self.draw_detail(f, rows[1]);
        }
        self.draw_footer(f, chunks[3]);
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let gate = self
            .services
            .plugins
            .gate_reason()
            .map(|r| format!("{r}"))
            .unwrap_or_else(|| {
                if !self.master_enabled {
                    "paused by master switch".into()
                } else {
                    "active".into()
                }
            });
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
        let master = if self.master_enabled { "ON " } else { "OFF" };
        let title = format!(
            " Plugins  master:[{master}] (A toggle)  run: {gate}  loaded:{loaded} active:{active} faulted:{faulted} "
        );
        let block = Block::default().borders(Borders::ALL).title(title);
        let text = if let Some(err) = &self.registry_error {
            format!(
                "Registry error: {err}\nRepair: fix or remove {} (safe under --disable-plugins)",
                tarpi_plugin_host::registry_path(self.services.plugins.dir()).display()
            )
        } else {
            "Plugins are trusted native code with your full user access (files, network, keys). No permissions or sandbox.".to_string()
        };
        let p = Paragraph::new(text).block(block).wrap(Wrap { trim: true });
        f.render_widget(p, area);
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        let title = if self.mode == Mode::Filter {
            format!(" Plugins (filter: {}_) ", self.filter)
        } else {
            format!(" Plugins ({}) ", self.rows.len())
        };
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner_h = area.height.saturating_sub(2) as usize;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
        if inner_h > 0 && self.selected >= self.scroll + inner_h {
            self.scroll = self.selected + 1 - inner_h;
        }
        let mut lines = Vec::new();
        if self.registry_error.is_some() {
            lines.push(Line::from("registry unreadable — fix the file and press r"));
        } else if self.rows.is_empty() {
            lines.push(Line::from("No plugins installed. Press a to add one."));
        } else {
            for (i, row) in self
                .rows
                .iter()
                .enumerate()
                .skip(self.scroll)
                .take(inner_h.max(1))
            {
                let marker = if i == self.selected { "▸" } else { " " };
                let en = if row.entry.enabled { "✓" } else { " " };
                let label = display_source(&row.entry.source, row.entry.source_path.as_deref());
                lines.push(Line::from(vec![
                    Span::raw(format!("{marker}{en} ")),
                    Span::raw(format!("{:<34}", label)),
                    Span::raw(format!(" {:<8}", row.entry.version)),
                    Span::raw(format!(" {}", row.badge)),
                ]));
            }
        }
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_detail(&self, f: &mut Frame, area: Rect) {
        let block = Block::default().borders(Borders::ALL).title(" Details ");
        let mut lines: Vec<Line> = Vec::new();
        if let Some(row) = self.rows.get(self.selected) {
            let e = &row.entry;
            let label = display_source(&e.source, e.source_path.as_deref());
            lines.push(Line::from(format!("{} — {} {}", label, e.name, e.version)));
            lines.push(Line::from(e.description.clone()));
            lines.push(Line::from(format!("state: {}", row.badge)));
            lines.push(Line::from(format!("source: {}", e.source)));
            if let Some(path) = &e.source_path {
                lines.push(Line::from(format!("plugin path: {path}")));
            }
            lines.push(Line::from(format!(
                "ref: {}  commit: {}",
                e.requested_ref.as_deref().unwrap_or("HEAD"),
                e.commit
            )));
            lines.push(Line::from(format!(
                "artifact: {} ({}…)",
                e.artifact,
                e.artifact_sha256.get(..12).unwrap_or(&e.artifact_sha256)
            )));
            if !e.assets.is_empty() {
                for a in &e.assets {
                    lines.push(Line::from(format!("asset: {} ({} bytes)", a.path, a.size)));
                }
            }
            lines.push(Line::from(format!(
                "installed: {}  target: {}  profile: {}",
                e.installed_at, e.build.target, e.build.profile
            )));
            if let Some(log) = &e.build.log_path {
                lines.push(Line::from(format!("build log: {}", self.services.plugins.dir().join(log).display())));
            }
            if let Some(rt) = self.services.plugin_runtime() {
                let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = g.runtime.slot(&e.id) {
                    if let Some(err) = &slot.fault_message {
                        lines.push(Line::from(format!("fault: {err}")));
                    }
                    if let Some(err) = &slot.load_error {
                        lines.push(Line::from(format!("load error: {err}")));
                    }
                    if slot.callback_count > 0 {
                        lines.push(Line::from(format!(
                            "callbacks: {}  max: {} ms  slow: {}  commands: {}",
                            slot.callback_count,
                            slot.max_callback_us / 1000,
                            slot.slow_callbacks,
                            slot.command_count
                        )));
                    }
                    let regs = g.runtime.registrations_summary(&e.id);
                    if !regs.is_empty() {
                        lines.push(Line::from("registered:"));
                        for r in regs.into_iter().take(24) {
                            lines.push(Line::from(format!("  {r}")));
                        }
                    }
                    let logs = g.runtime.logs.recent_lines(&e.id, 8);
                    if !logs.is_empty() {
                        lines.push(Line::from("recent log:"));
                        for l in logs {
                            lines.push(Line::from(format!(
                                "  [{}] {} {}",
                                l.level, l.message, l.fields
                            )));
                        }
                    }
                    if let Some(schema) = g.runtime.settings_schema(&e.id) {
                        let values = g
                            .settings
                            .masked_values(&e.id, Some(schema));
                        lines.push(Line::from("settings:"));
                        for f in &schema.fields {
                            let v = values.get(&f.key).cloned().unwrap_or(Value::Null);
                            let shown = if f.secret || f.kind == tarpi_plugin_protocol::SettingKind::Secret {
                                "********".to_string()
                            } else {
                                v.to_string()
                            };
                            lines.push(Line::from(format!("  {} = {}", f.key, shown)));
                        }
                    }
                }
            }
        } else {
            lines.push(Line::from("No plugin selected."));
        }
        if let Some(entry) = self.current_entry().cloned() {
            let fields = self.settings_fields();
            if !fields.is_empty() {
                lines.push(Line::from(if self.mode == Mode::Settings {
                    "settings (Up/Down, Enter edit/toggle, Esc back):"
                } else {
                    "settings (press e to edit):"
                }));
                let values = self
                    .services
                    .plugin_runtime()
                    .map(|rt| {
                        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
                        g.settings.masked_values(&entry.id, g.runtime.settings_schema(&entry.id))
                    })
                    .unwrap_or(Value::Null);
                for (i, (key, field)) in fields.iter().enumerate() {
                    let mut val = {
                        let mut cur: Option<&Value> = Some(&values);
                        for part in key.split('.') {
                            cur = cur.and_then(|c| c.get(part));
                        }
                        cur.cloned().unwrap_or(Value::Null)
                    };
                    if field.secret || field.kind == tarpi_plugin_protocol::SettingKind::Secret {
                        if !val.as_str().unwrap_or("").is_empty() {
                            val = json!("********");
                        }
                    }
                    let shown = if self.mode == Mode::Settings
                        && self.settings_editing
                        && i == self.settings_field
                    {
                        format!("{}_", self.settings_buffer)
                    } else {
                        val.to_string()
                    };
                    let marker = if self.mode == Mode::Settings && i == self.settings_field {
                        ">"
                    } else {
                        " "
                    };
                    lines.push(Line::from(format!(" {marker} {key} = {shown}")));
                }
            }
            let actions = self.selected_key_actions();
            if !actions.is_empty() {
                let overrides = crate::plugins::keybindings::load(self.services.plugins.dir());
                lines.push(Line::from(if self.mode == Mode::KeyActions {
                    "key actions (Up/Down, Enter capture, x reset, Esc back):"
                } else {
                    "key actions (press k):"
                }));
                for (i, (id, reg)) in actions.iter().enumerate() {
                    let keys = overrides
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| reg.default_keys.clone());
                    let marker = if self.mode == Mode::KeyActions && i == self.key_action_sel {
                        ">"
                    } else {
                        " "
                    };
                    let ov = if overrides.contains_key(id) { " [override]" } else { "" };
                    lines.push(Line::from(format!(
                        " {marker} {id} ({}) -> {}{ov}",
                        reg.context,
                        if keys.is_empty() { "none".into() } else { keys.join(", ") }
                    )));
                }
            }
        }
        if !self.build_progress.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(if self.build_running {
                "Build progress:"
            } else {
                "Last build:"
            }));
            for b in self.build_progress.iter().rev().take(8).rev() {
                lines.push(Line::from(format!("  {b}")));
            }
            if let Some(e) = &self.build_error {
                lines.push(Line::from(format!("  error: {e}")));
            }
        }
        if !self.status.is_empty() {
            lines.push(Line::from(format!("status: {}", self.status)));
        }
        let p = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false });
        f.render_widget(p, area);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let hint = match self.mode {
            Mode::Normal => "Space/Enter toggle · A master · a add · d remove · e settings · k keys · r refresh · / filter · Esc/q back",
            Mode::Settings => "Settings mode · Up/Down · Enter edit/toggle · Esc back",
            Mode::KeyActions => "Key actions · Up/Down · Enter capture · x reset · Esc back",
            Mode::CaptureKey => "Press key to bind · Esc cancels",
            Mode::Filter => "Type to filter · Enter/Esc done",
            Mode::Add => "Repo URL / owner/repo / ref / enabled (Tab) · Enter submit · Esc cancel",
            Mode::ConfirmRemove => "Enter/y confirm · p toggle purge data · Esc/n cancel",
        };
        let line = match self.mode {
            Mode::Add => {
                let cur = match self.add_field {
                    AddField::Url => format!("URL: {}_", self.add_url),
                    AddField::Rev => format!("Ref (optional): {}_", self.add_rev),
                    AddField::Enabled => format!("Enabled: {} (Space)", self.add_enabled),
                };
                Line::from(vec![Span::raw(cur), Span::raw("   "), Span::raw(hint)])
            }
            Mode::ConfirmRemove => {
                let label = self
                    .current_entry()
                    .map(|e| display_source(&e.source, e.source_path.as_deref()))
                    .unwrap_or_default();
                Line::from(format!(
                    "Remove {label}? purge data: {} · {hint}",
                    if self.confirm_purge { "yes" } else { "no" }
                ))
            }
            _ => Line::from(hint),
        };
        let reminder = "Trusted native plugins have full user access; --disable-plugins is the escape hatch.";
        f.render_widget(
            Paragraph::new(vec![line, Line::from(reminder)]),
            Rect::new(area.x, area.y.saturating_sub(1), area.width, area.height),
        );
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
