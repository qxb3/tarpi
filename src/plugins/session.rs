//! UI-thread plugin session: owns the loaded runtime, host bridge, settings
//! store, and applies queued host commands at safe points.

use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tarpi_plugin_host::{LoadOptions, PluginRuntime, ToggleOutcome};
use tarpi_plugin_protocol::{
    HookOutcome, OperationResult, PluginError, PluginEvent, PluginRegistry,
};

use crate::app::App;
use crate::plugins::adapter::{AppBridge, HostCommand, HostEffect};
use crate::plugins::operations::execute_operation;
use crate::plugins::settings::PluginSettingsStore;
use crate::services::UiMsg;

pub struct ServiceRequest {
    pub request_id: String,
    pub service: String,
    pub method: String,
    pub params: Value,
}

pub struct PluginSession {
    pub bridge: Arc<AppBridge>,
    pub runtime: PluginRuntime,
    pub settings: Arc<PluginSettingsStore>,
    pub redraw_requested: bool,
    pub pending_services: Vec<ServiceRequest>,
    pub notices: Vec<(String, bool)>,
    pub ui: crate::plugins::ui::PluginUiState,
    pub pending_screen: Option<(String, String)>,
    pub pending_modal: Option<(String, String)>,
    last_tick: Instant,
    started: bool,
    schema_revision: u64,
    pub base_theme: Option<crate::theme::Theme>,
    pub last_overridden_theme: Option<crate::theme::Theme>,
}

impl PluginSession {
    pub fn new(
        services: Arc<crate::services::Services>,
        inbox: Option<tokio::sync::mpsc::Sender<UiMsg>>,
    ) -> Self {
        let plugins_dir = services.plugins.dir().to_path_buf();
        let settings = Arc::new(PluginSettingsStore::new(plugins_dir.clone()));
        let bridge = Arc::new(AppBridge::new(settings.clone()));
        if let Some(tx) = inbox {
            bridge.set_inbox(tx);
        }
        let gate_disabled = services.plugins.gate_disabled();
        let mut registry = if gate_disabled {
            PluginRegistry::default()
        } else {
            match services.plugins.load_registry() {
                Ok(r) => r,
                Err(e) => {
                    bridge.wake_ui();
                    let _ = e;
                    PluginRegistry {
                        enabled: false,
                        plugins: Default::default(),
                        updated_at: None,
                    }
                }
            }
        };
        let master_enabled = registry.enabled;
        if gate_disabled {
            // No plugin library is opened when the process gate is active;
            // do not even read the registry here (management reads it later).
            registry = PluginRegistry {
                enabled: false,
                plugins: Default::default(),
                updated_at: None,
            };
        }
        let opts = LoadOptions {
            disabled_by_gate: gate_disabled,
            master_enabled: master_enabled && !gate_disabled,
            debug_logs: services.plugins.debug_logs(),
            slow_threshold_ms: 50,
            worker_limits: Default::default(),
            reserved_slash_commands: Vec::new(),
        };
        let runtime = PluginRuntime::load(&plugins_dir, &registry, bridge.clone(), &opts);
        bridge.update_schemas(runtime.all_settings_schemas());
        let schema_revision = runtime.schema_revision();
        let mut session = Self {
            bridge,
            runtime,
            settings,
            redraw_requested: false,
            pending_services: Vec::new(),
            notices: Vec::new(),
            ui: crate::plugins::ui::PluginUiState::default(),
            pending_screen: None,
            pending_modal: None,
            last_tick: Instant::now(),
            started: false,
            schema_revision,
            base_theme: None,
            last_overridden_theme: None,
        };
        if gate_disabled {
            // A startup notice for the status line is picked up by the caller.
            session
                .notices
                .push(("plugins disabled for this run".into(), false));
        }
        session
    }

    pub fn set_inbox(&self, tx: tokio::sync::mpsc::Sender<UiMsg>) {
        self.bridge.set_inbox(tx);
    }

    pub fn set_mode(&mut self, mode: &str, surface: Option<&str>, headless: bool) {
        self.runtime.set_context_mode(mode, surface, headless);
        self.bridge.set_headless(headless);
    }

    pub fn startup(&mut self, app: &mut App) {
        if self.started {
            return;
        }
        self.started = true;
        let payload = json!({"mode": self.runtime.mode, "headless": self.runtime.headless});
        let _ = self.run_hook_on_app(app, "app.start.before", payload);
        let _ = self.run_hook_on_app(app, "app.start.after", json!({}));
        let _ = self.run_hook_on_app(app, "app.ready", json!({}));
    }

    pub fn on_session_open(&mut self, app: &mut App, avatar: &str, chat: &str) {
        let _ = self.run_hook_on_app(
            app,
            "session.open.before",
            json!({"avatar": avatar, "chat": chat}),
        );
        let _ = self.run_hook_on_app(
            app,
            "session.open.after",
            json!({"avatar": avatar, "chat": chat}),
        );
    }

    pub fn on_session_close(&mut self, app: &mut App, avatar: &str, chat: &str) {
        let _ = self.run_hook_on_app(
            app,
            "session.close.before",
            json!({"avatar": avatar, "chat": chat}),
        );
        let _ = self.run_hook_on_app(
            app,
            "session.close.after",
            json!({"avatar": avatar, "chat": chat}),
        );
        let _ = self.run_hook_on_app(app, "app.quit.before", json!({}));
    }

    pub fn shutdown(&mut self) {
        self.runtime.shutdown();
        let _ = self.runtime.take_notices();
    }

    /// Run a hook with the current App snapshot and then apply queued host
    /// commands at the safe point after the hook returns.
    pub fn run_hook_on_app(
        &mut self,
        app: &mut App,
        hook: &str,
        payload: Value,
    ) -> tarpi_plugin_host::HookResult {
        if !self.runtime.has_hook(hook) {
            return tarpi_plugin_host::HookResult {
                outcome: HookOutcome::Pass,
                payload,
                changed_by: None,
            };
        }
        self.sync_context(app);
        publish_app_snapshot(&self.bridge, app, &self.runtime);
        let ctx = self.runtime.context();
        let result = self.runtime.run_hook(hook, payload, &ctx);
        self.drain_commands(app);
        result
    }

    fn sync_context(&mut self, app: &App) {
        let surface = active_surface(app);
        let surface_ref = surface.as_deref();
        let mode = if matches!(
            app.ui.windows.active_modal(),
            Some(_)
        ) {
            "manager"
        } else {
            "chat"
        };
        self.runtime.set_context_mode(mode, surface_ref, false);
    }

    pub fn drain_commands(&mut self, app: &mut App) {
        let mut waves = 0usize;
        while waves < 64 {
            let cmds = self.bridge.take_commands();
            if cmds.is_empty() {
                break;
            }
            waves += 1;
            for cmd in cmds {
                match cmd {
                    HostCommand::Op {
                        request_id,
                        name,
                        input,
                    } => {
                        let result = execute_operation(
                            &mut self.runtime,
                            &self.bridge,
                            app,
                            &name,
                            input,
                            Some(&request_id),
                        );
                        let event_payload = match &result {
                            Ok(v) => json!({
                                "name": name,
                                "request_id": request_id,
                                "ok": true,
                                "result": v,
                            }),
                            Err(e) => json!({
                                "name": name,
                                "request_id": request_id,
                                "ok": false,
                                "error": e,
                            }),
                        };
                        self.runtime.deliver_event(PluginEvent {
                            topic: "operation.complete".into(),
                            plugin_id: None,
                            payload: event_payload,
                            request_id: Some(request_id),
                        });
                    }
                    HostCommand::Batch { batch_id, ops } => {
                        let mut results = Vec::new();
                        let mut failed_at = None;
                        for (i, (req_id, op)) in ops.iter().enumerate() {
                            let res = execute_operation(
                                &mut self.runtime,
                                &self.bridge,
                                app,
                                &op.name,
                                op.input.clone(),
                                Some(req_id),
                            );
                            match res {
                                Ok(v) => results.push(OperationResult {
                                    name: op.name.clone(),
                                    request_id: Some(req_id.clone()),
                                    ok: true,
                                    result: v,
                                    error: None,
                                }),
                                Err(e) => {
                                    results.push(OperationResult {
                                        name: op.name.clone(),
                                        request_id: Some(req_id.clone()),
                                        ok: false,
                                        result: Value::Null,
                                        error: Some(e),
                                    });
                                    failed_at = Some(i);
                                    break;
                                }
                            }
                        }
                        let applied = results.iter().filter(|r| r.ok).count();
                        let payload =
                            crate::plugins::operations::batch_completion_for(
                                &batch_id,
                                applied,
                                failed_at,
                                results,
                            );
                        self.runtime.deliver_event(PluginEvent {
                            topic: "operation.batch.complete".into(),
                            plugin_id: None,
                            payload,
                            request_id: Some(batch_id),
                        });
                    }
                    HostCommand::Effect(effect) => self.apply_effect(app, effect),
                    HostCommand::Redraw => {
                        self.redraw_requested = true;
                    }
                    HostCommand::SettingsChanged {
                        plugin_id,
                        key,
                        value,
                    } => {
                        self.runtime.settings_changed(&plugin_id, &key, value.clone());
                        self.runtime.deliver_event(PluginEvent {
                            topic: "settings.changed".into(),
                            plugin_id: Some(plugin_id),
                            payload: json!({"key": key, "value": value}),
                            request_id: None,
                        });
                    }
                    HostCommand::Emit {
                        topic,
                        plugin_id,
                        payload,
                    } => {
                        self.runtime.emit_event(&topic, plugin_id, payload);
                    }
                    HostCommand::ServiceCall {
                        request_id,
                        plugin_id,
                        service,
                        method,
                        params,
                    } => {
                        let full = if service.contains('/') {
                            service
                        } else {
                            format!("{plugin_id}/{service}")
                        };
                        self.pending_services.push(ServiceRequest {
                            request_id,
                            service: full,
                            method,
                            params,
                        });
                    }
                }
            }
        }
        for ev in self.bridge.take_posted() {
            self.runtime.deliver_event(ev);
        }
        self.refresh_schemas_if_changed();
    }

    fn refresh_schemas_if_changed(&mut self) {
        let rev = self.runtime.schema_revision();
        if rev != self.schema_revision {
            self.bridge.update_schemas(self.runtime.all_settings_schemas());
            self.schema_revision = rev;
        }
    }

    fn apply_effect(&mut self, app: &mut App, effect: HostEffect) {
        match effect {
            HostEffect::Status { message, error } => {
                app.show_status(message, error);
            }
            HostEffect::SetInput(text) => {
                app.set_input_text(&text);
            }
            HostEffect::Clipboard(text) => {
                app.runtime
                    .effects
                    .push(crate::services::Effect::CopyClipboard(text));
            }
            HostEffect::ClearScreen => {
                app.runtime
                    .effects
                    .push(crate::services::Effect::ClearScreen);
            }
            HostEffect::SetMouse(on) => {
                app.runtime
                    .effects
                    .push(crate::services::Effect::SetMouse(on));
            }
            HostEffect::WriteBytes(bytes) => {
                app.runtime
                    .effects
                    .push(crate::services::Effect::WriteBytes(bytes));
            }
            HostEffect::OpenScreen(screen) => match screen.as_str() {
                "api" => app.runtime.open_api = true,
                "formatting" => app.runtime.open_formatting = true,
                "lore" => app.runtime.open_lore = true,
                "embedding" => app.runtime.open_embeddings = true,
                "presets" => app.runtime.open_presets = true,
                "char" => app.runtime.open_char = true,
                "note" => app.runtime.open_note = true,
                "memory" => app.runtime.open_memory = true,
                "summarize_prompt" => app.runtime.open_summarize_prompt = true,
                "config" => app.runtime.open_config = true,
                "models" => app.runtime.open_models = true,
                _ => {
                    if let Some(idx) = self.runtime.find_screen(&screen) {
                        if let Some(slot) = self.runtime.slot_at(idx) {
                            if slot.active && !slot.faulted && !slot.removed {
                                self.pending_screen = Some((slot.entry.id.clone(), screen));
                            }
                        }
                    }
                }
            },
            HostEffect::CloseScreen => {}
            HostEffect::OpenModal(modal) => {
                match modal.as_str() {
                    "help" => app.ui.windows.set_show_help(true),
                    "note_edit" => app.ui.windows.set_note_edit(true),
                    "vector_edit" => app.ui.windows.set_vector_edit(true),
                    "config_edit" => app.ui.windows.set_config_edit(true),
                    _ => {
                        if let Some(idx) = self.runtime.find_modal(&modal) {
                            if let Some(slot) = self.runtime.slot_at(idx) {
                                if slot.active && !slot.faulted && !slot.removed {
                                    self.pending_modal = Some((slot.entry.id.clone(), modal));
                                }
                            }
                        }
                    }
                }
            }
            HostEffect::CloseModal => {
                app.ui.windows.set_show_help(false);
                app.ui.windows.set_note_edit(false);
                app.ui.windows.set_vector_edit(false);
                app.ui.windows.set_config_edit(false);
            }
        }
    }

    pub fn tick(&mut self, app: &mut App) {
        let now = Instant::now();
        let elapsed_ms = now.duration_since(self.last_tick).as_millis() as u64;
        self.last_tick = now;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.runtime.tick(now_ms, elapsed_ms);
        let notices = self.runtime.take_notices();
        for n in notices {
            self.notices.push((n, true));
        }
        // Apply host commands from tick callbacks.
        self.drain_commands(app);
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    pub fn take_pending_screen(&mut self) -> Option<(String, String)> {
        self.pending_screen.take()
    }

    pub fn take_pending_modal(&mut self) -> Option<(String, String)> {
        self.pending_modal.take()
    }

    pub fn take_pending_services(&mut self) -> Vec<ServiceRequest> {
        std::mem::take(&mut self.pending_services)
    }

    pub fn take_redraw(&mut self) -> bool {
        let r = self.redraw_requested;
        self.redraw_requested = false;
        r
    }

    /// Reconcile live enable/disable and removal with the registry.
    pub fn set_plugin_enabled(&mut self, id: &str, enabled: bool) -> ToggleOutcome {
        self.runtime.sync_entry_enabled(id, enabled);
        let outcome = self.runtime.set_enabled(id, enabled);
        self.refresh_schemas_if_changed();
        outcome
    }

    pub fn set_master_paused(&mut self, paused: bool) {
        self.runtime.set_master_paused(paused);
        self.refresh_schemas_if_changed();
    }

    pub fn remove_loaded(&mut self, id: &str) -> bool {
        let removed = self.runtime.remove_loaded(id);
        self.refresh_schemas_if_changed();
        removed
    }

    /// Dispatch a registered plugin command (slash command provider).
    pub fn run_plugin_command(
        &mut self,
        plugin_id: &str,
        name: &str,
        args: Value,
    ) -> Result<Value, PluginError> {
        self.runtime.dispatch_command(plugin_id, name, args)
    }

    pub fn run_input_hooks(
        &mut self,
        event: &tarpi_plugin_protocol::InputEvent,
        hook: &str,
        app: &mut App,
    ) -> tarpi_plugin_protocol::InputDecision {
        if !self.runtime.has_hook(hook) {
            return tarpi_plugin_protocol::InputDecision::Pass;
        }
        self.sync_context(app);
        publish_app_snapshot(&self.bridge, app, &self.runtime);
        let ctx = self.runtime.context();
        let decision = self.runtime.run_input(event, hook, &ctx);
        self.drain_commands(app);
        decision
    }

}

pub fn active_surface(app: &App) -> Option<String> {
    match app.ui.windows.active_modal() {
        Some(crate::app::ActiveModal::ImportAsk) => Some("import_ask".into()),
        Some(crate::app::ActiveModal::LoreAsk) => Some("lore_ask".into()),
        Some(crate::app::ActiveModal::GreetAsk) => Some("greet_ask".into()),
        Some(crate::app::ActiveModal::GreetEdit) => Some("greet_edit".into()),
        Some(crate::app::ActiveModal::ImageModal) => Some("image_modal".into()),
        Some(crate::app::ActiveModal::CardModal) => Some("card_modal".into()),
        Some(crate::app::ActiveModal::PosEdit) => Some("pos_edit".into()),
        Some(crate::app::ActiveModal::Picker) => Some("picker".into()),
        Some(crate::app::ActiveModal::ChatSearch) => Some("search".into()),
        Some(crate::app::ActiveModal::PromptView) => Some("prompt_view".into()),
        Some(crate::app::ActiveModal::ShowHelp) => Some("help".into()),
        None => None,
    }
}

/// Publish a consistent read snapshot for callbacks. Large chats are
/// paginated by optional params at read time; the snapshot carries the full
/// message list for v1 compatibility with hooks that inspect the transcript.
pub fn publish_app_snapshot(bridge: &AppBridge, app: &App, runtime: &PluginRuntime) {
    let chat = &app.chat_session.chat;
    let messages: Vec<Value> = chat
        .messages()
        .iter()
        .map(|m| m.value().clone())
        .collect();
    let character = &app.chat_session.character;
    let tools: Vec<Value> = runtime
        .tools()
        .into_iter()
        .map(|(_, t)| {
            json!({
                "name": t.name,
                "description": t.description,
                "parameters": t.parameters,
                "input_capable": t.input_capable,
            })
        })
        .collect();
    let mut map = Map::new();
    let surface = active_surface(app);
    map.insert(
        "app".into(),
        json!({
            "mode": if surface.is_some() { "manager" } else { "chat" },
            "surface": surface,
            "headless": false,
            "chat_file": chat.file(),
            "character": character.name,
            "message_count": chat.messages().len(),
            "draft": app.chat_session.input.text,
            "generating": app.runtime.jobs.is_generating(),
            "one_shot": chat.is_one_shot(),
            "avatar": character.avatar,
        }),
    );
    map.insert(
        "chat".into(),
        json!({
            "file": chat.file(),
            "avatar": chat.avatar(),
            "character": chat.char_name(),
            "header": chat.header().to_value(),
            "messages": messages,
            "revision": chat.revision(),
        }),
    );
    map.insert(
        "character".into(),
        json!({
            "avatar": character.avatar,
            "name": character.name,
            "description": character.description,
            "personality": character.personality,
            "scenario": character.scenario,
            "first_mes": character.first_mes,
            "mes_example": character.mes_example,
            "system_prompt": character.system_prompt,
            "post_history_instructions": character.post_history_instructions,
            "alternate_greetings": character.alternate_greetings,
        }),
    );
    map.insert(
        "composer".into(),
        json!({
            "text": app.chat_session.input.text,
            "cursor": app.chat_session.input.cursor,
        }),
    );
    map.insert(
        "config".into(),
        json!({
            "user_name": app.runtime.config.user_name(),
            "persona": app.runtime.config.persona_text(),
            "model": app.runtime.backend.model(),
            "source": app.runtime.backend.label(),
            "label": app.runtime.backend.label(),
        }),
    );
    map.insert(
        "tools".into(),
        json!({
            "enabled": app.tools_enabled(),
            "available": tools,
        }),
    );
    map.insert(
        "plugins".into(),
        json!({
            "active": runtime.active_plugin_count(),
            "faulted": runtime.faulted_count(),
            "gate": runtime.gate_reason(),
        }),
    );
    bridge.publish_snapshot(map);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tarpi_plugin_host::HostBridge;

    #[test]
    fn queued_operations_run_in_order_stop_on_error_and_emit_drains() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-session-ops-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(crate::services::Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let mut session = PluginSession::new(services, None);
        let chat = crate::chat::ChatState::new_empty("tarpi", "Tarpi", "ops");
        let mut app = App::for_test(serde_json::json!({}), crate::character::Character::default(), chat);

        let queued = HostBridge::call(
            &*session.bridge,
            "org.example.x",
            "ui",
            "operation.batch",
            json!({"operations":[
                {"id":"one","name":"ui.set_input","input":{"text":"first"}},
                {"id":"two","name":"ui.set_input","input":{"text":"second"}}
            ]}),
        )
        .unwrap();
        assert_eq!(queued["queued"], true);
        session.drain_commands(&mut app);
        assert_eq!(app.chat_session.input.text, "second", "ordered batch applies both in order");

        // Failure stops the batch at the failing operation; later ops do not run.
        HostBridge::call(
            &*session.bridge,
            "org.example.x",
            "ui",
            "operation.batch",
            json!({"operations":[
                {"id":"a","name":"ui.set_input","input":{"text":"kept"}},
                {"id":"b","name":"does.not.exist","input":{}},
                {"id":"c","name":"ui.set_input","input":{"text":"not-run"}}
            ]}),
        )
        .unwrap();
        session.drain_commands(&mut app);
        assert_eq!(app.chat_session.input.text, "kept");

        // Single operation queue round-trip.
        let req = HostBridge::call(
            &*session.bridge,
            "org.example.x",
            "ui",
            "operation.invoke",
            json!({"name":"ui.set_input","input":{"text":"single"}}),
        )
        .unwrap();
        assert!(req["request_id"].as_str().unwrap().starts_with("op-"));
        session.drain_commands(&mut app);
        assert_eq!(app.chat_session.input.text, "single");

        // Event emit is drained through runtime without wedging; pending effects apply.
        HostBridge::call(
            &*session.bridge,
            "org.example.x",
            "ui",
            "event.emit",
            json!({"topic":"custom.topic","payload":{"v":1}}),
        )
        .unwrap();
        HostBridge::call(
            &*session.bridge,
            "org.example.x",
            "ui",
            "ui.status",
            json!({"message":"status via bridge","error":false}),
        )
        .unwrap();
        session.drain_commands(&mut app);
        assert!(app.status_line().0.contains("status via bridge"), "status effect applied");

        // Remaining queue empty after drain.
        assert!(session.bridge.take_commands().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_sync_operation_executes_while_session_lock_is_held() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-session-lockop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(crate::services::Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let session = PluginSession::new(services.clone(), None);
        let bridge = session.bridge.clone();
        services.set_plugin_runtime(Arc::new(std::sync::Mutex::new(session)));
        let chat = crate::chat::ChatState::new_empty("tarpi", "Tarpi", "lockop");
        let mut app = App::for_test(serde_json::json!({}), crate::character::Character::default(), chat);
        HostBridge::call(
            &*bridge,
            "org.example.x",
            "ui",
            "operation.invoke",
            json!({"name":"sync.providers","input":{}}),
        )
        .unwrap();
        let rt = services.plugin_runtime().unwrap();
        let mut guard = rt.lock().unwrap();
        guard.drain_commands(&mut app);
        assert!(bridge.take_commands().is_empty());
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hooks_without_listeners_skip_snapshot_publication() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-session-nohook-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Arc::new(crate::services::Services::new_at(crate::config::StorageRoot::for_root(dir.clone())).unwrap());
        let mut session = PluginSession::new(services, None);
        let chat = crate::chat::ChatState::new_empty("tarpi", "Tarpi", "gate");
        let mut app = App::for_test(serde_json::json!({}), crate::character::Character::default(), chat);
        assert!(session.bridge.snapshot_value("app", None).is_null());
        let hr = session.run_hook_on_app(&mut app, "composer.submit.before", json!({"text": "x"}));
        assert!(matches!(hr.outcome, HookOutcome::Pass));
        assert!(session.bridge.snapshot_value("app", None).is_null());
        let d = session.run_input_hooks(
            &tarpi_plugin_protocol::InputEvent::Key {
                code: "Char".into(),
                char: Some('a'),
                modifiers: vec![],
                kind: "Press".into(),
            },
            "input.key.capture",
            &mut app,
        );
        assert!(matches!(d, tarpi_plugin_protocol::InputDecision::Pass));
        assert!(session.bridge.snapshot_value("app", None).is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }
}