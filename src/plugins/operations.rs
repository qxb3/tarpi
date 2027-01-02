//! Universal operation registry: every built-in action that changes tarpi
//! state is a named operation with a schema, an `operation.<name>.before` /
//! `operation.<name>.after` hook pair, input/output validation, and queued
//! call support.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use tarpi_plugin_host::PluginRuntime;
use tarpi_plugin_protocol::{
    error_code, HookOutcome, OperationResult, PluginError, OPERATION_SPECS,
};

use crate::app::App;
use crate::plugins::adapter::AppBridge;
use crate::plugins::session::publish_app_snapshot;

#[derive(Clone, Debug)]
pub struct OperationDef {
    pub builtin: bool,
}

pub struct OperationRegistry {
    defs: HashMap<String, OperationDef>,
}

impl Default for OperationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl OperationRegistry {
    pub fn new() -> Self {
        let mut defs = HashMap::new();
        for spec in OPERATION_SPECS {
            defs.insert(
                spec.name.to_string(),
                OperationDef { builtin: true },
            );
        }
        Self { defs }
    }

    pub fn shared() -> &'static Self {
        static REGISTRY: OnceLock<OperationRegistry> = OnceLock::new();
        REGISTRY.get_or_init(Self::new)
    }

    pub fn get(&self, name: &str) -> Option<&OperationDef> {
        self.defs.get(name)
    }

    /// Validate an operation input shape. Hooks cannot bypass this: their
    /// rewritten payload is validated again before dispatch.
    pub fn validate_input(&self, name: &str, input: &Value) -> Result<Value, PluginError> {
        let Some(def) = self.defs.get(name) else {
            return Err(PluginError::new(
                error_code::NOT_FOUND,
                format!("unknown operation `{name}`"),
            ));
        };
        if !def.builtin {
            return Ok(input.clone());
        }
        validate_builtin_input(name, input)
    }

    pub fn validate_output(&self, name: &str, result: &Value) -> Result<(), PluginError> {
        let _ = (name, result);
        Ok(())
    }
}

fn invalid(msg: impl Into<String>) -> PluginError {
    PluginError::new(error_code::INVALID_REQUEST, msg)
}

fn as_obj(input: &Value) -> Result<Map<String, Value>, PluginError> {
    match input {
        Value::Null => Ok(Map::new()),
        Value::Object(m) => Ok(m.clone()),
        _ => Err(invalid("operation input must be a JSON object")),
    }
}

fn req_str(obj: &Map<String, Value>, key: &str) -> Result<String, PluginError> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| invalid(format!("missing string field `{key}`")))
}

fn opt_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn req_usize(obj: &Map<String, Value>, key: &str) -> Result<usize, PluginError> {
    obj.get(key)
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .ok_or_else(|| invalid(format!("missing integer field `{key}`")))
}

fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> bool {
    obj.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn validate_builtin_input(name: &str, input: &Value) -> Result<Value, PluginError> {
    if input.is_null() {
        return Ok(json!({}));
    }
    let obj = as_obj(input)?;
    match name {
        "ui.status" => {
            if opt_str(&obj, "message").is_none() && opt_str(&obj, "text").is_none() {
                return Err(invalid("ui.status requires `message` or `text`"));
            }
        }
        "ui.set_input" | "composer.edit" => {
            if opt_str(&obj, "text").is_none() {
                return Err(invalid(format!("{name} requires `text`")));
            }
        }
        "ui.effect" => {
            req_str(&obj, "kind")?;
        }
        "ui.open_screen" => {
            require_screen_name(&req_str(&obj, "screen")?)?;
        }
        "ui.open_modal" => {
            req_str(&obj, "modal")?;
        }
        "chat.open" => {
            if opt_str(&obj, "file").is_none() && opt_str(&obj, "id").is_none() {
                return Err(invalid("chat.open requires `file` or `id`"));
            }
        }
        "message.insert" => {
            if obj.get("message").is_none() && obj.get("value").is_none() {
                return Err(invalid("message.insert requires `message`"));
            }
            if !obj.get("message").map(|v| v.is_object()).unwrap_or(false)
                && !obj.get("value").map(|v| v.is_object()).unwrap_or(false)
            {
                return Err(invalid("message.insert `message` must be an object"));
            }
        }
        "message.update" => {
            req_usize(&obj, "index")?;
            if obj.get("fields").is_none() && obj.get("value").is_none() && obj.get("patch").is_none()
            {
                return Err(invalid("message.update requires `fields` or `value`"));
            }
        }
        "message.delete" | "message.edit" | "message.swipe_next" | "message.swipe_prev"
        | "message.swipe_add" | "message.swipe_delete" => {
            if name == "message.delete" || name == "message.edit" {
                req_usize(&obj, "index")?;
            }
            if name == "message.edit" && opt_str(&obj, "text").is_none() {
                return Err(invalid("message.edit requires `text`"));
            }
        }
        "chat.set_one_shot" => {
            if !obj.get("enabled").is_some_and(|v| v.is_boolean()) && !obj.get("value").is_some_and(|v| v.is_boolean()) {
                return Err(invalid("chat.set_one_shot requires boolean `enabled`"));
            }
        }
        "character.read" | "character.update" | "character.delete" | "character.export" => {
            if opt_str(&obj, "avatar").is_none() && opt_str(&obj, "id").is_none() {
                return Err(invalid(format!("{name} requires `avatar`")));
            }
        }
        "character.switch" => {
            if opt_str(&obj, "avatar").is_none() && opt_str(&obj, "id").is_none() {
                return Err(invalid("character.switch requires `avatar`"));
            }
        }
        "lore.read" | "lore.delete" => {
            if opt_str(&obj, "id").is_none() && opt_str(&obj, "name").is_none() {
                return Err(invalid(format!("{name} requires `id` or `name`")));
            }
        }
        "lore.update" | "lore.create" => {
            if obj.get("lorebook").is_none() && obj.get("id").is_none() && obj.get("name").is_none()
            {
                return Err(invalid(format!("{name} requires `lorebook` or `id`")));
            }
        }
        "preset.select" | "preset.delete" => {
            req_str(&obj, "id")?;
        }
        "preset.save" => {
            if obj.get("preset").is_none() && obj.get("value").is_none() {
                return Err(invalid("preset.save requires `preset`"));
            }
        }
        "persona.select" | "persona.delete" => {
            req_str(&obj, "id")?;
        }
        "persona.save" => {
            if obj.get("persona").is_none() && obj.get("value").is_none() && opt_str(&obj, "id").is_none() {
                return Err(invalid("persona.save requires `persona` or `id`"));
            }
        }
        "system.write" => {
            if obj.get("text").is_none() && obj.get("prompt").is_none() && obj.get("value").is_none() {
                return Err(invalid("system.write requires `text`"));
            }
        }
        "config.write" | "formatting.write" | "keybind.write" | "theme.write"
        | "embedding.config.write" | "connection.create" | "connection.update"
        | "greeting.add" => {
            if obj.is_empty() {
                return Err(invalid(format!("{name} requires a non-empty object")));
            }
        }
        "connection.read" | "connection.delete" | "connection.select" => {
            req_str(&obj, "id")?;
        }
        "connection.probe" => {
            if opt_str(&obj, "id").is_none() && obj.get("connection").is_none() {
                return Err(invalid("connection.probe requires `id` or `connection`"));
            }
        }
        "embedding.embed" => {
            let kind = req_str(&obj, "kind")?;
            if kind.trim().is_empty() {
                return Err(invalid("embedding.embed requires a non-empty `kind`"));
            }
        }
        "tool.call" => {
            if opt_str(&obj, "name").is_none() {
                return Err(invalid("tool.call requires `name`"));
            }
        }
        "plugin.settings.get" | "plugin.settings.set" => {
            opt_str(&obj, "plugin_id").ok_or_else(|| invalid("requires `plugin_id`"))?;
            let _ = req_str(&obj, "key")?;
            if name == "plugin.settings.set" && obj.get("value").is_none() {
                return Err(invalid("plugin.settings.set requires `value`"));
            }
        }
        "generation.deliver" => {
            if opt_str(&obj, "job_token").is_none() && opt_str(&obj, "token").is_none() {
                return Err(invalid("generation.deliver requires `job_token`"));
            }
        }
        _ => {}
    }
    Ok(Value::Object(obj))
}

fn require_screen_name(name: &str) -> Result<(), PluginError> {
    if matches!(
        name,
        "api" | "formatting" | "lore" | "embedding" | "presets" | "char" | "pick" | "note"
            | "memory" | "summarize_prompt" | "config" | "models"
    ) {
        Ok(())
    } else if name == "plugins" {
        Err(PluginError::new(
            error_code::DENIED,
            "the /plugins screen is host-only and cannot be opened by plugins",
        ))
    } else {
        Err(invalid(format!("unknown built-in screen `{name}`")))
    }
}

pub fn operation_hook_names(name: &str) -> (String, String) {
    (
        format!("operation.{name}.before"),
        format!("operation.{name}.after"),
    )
}

/// Domain hook pair associated with a built-in operation (section 3.1
/// families). `None` when the operation uses its own more specific hooks.
pub fn domain_hook_names(name: &str) -> Option<(&'static str, &'static str)> {
    let pair = match name {
        "chat.open" => ("chat.open.before", "chat.open.after"),
        "chat.create" => ("chat.create.before", "chat.create.after"),
        "chat.delete" => ("chat.delete.before", "chat.delete.after"),
        "chat.save" => ("chat.save.before", "chat.save.after"),
        "chat.summary" => ("summary.before", "summary.after"),
        "message.insert" => ("message.before", "message.after"),
        "message.update" | "message.edit" => ("message.edit.before", "message.edit.after"),
        "message.delete" => ("message.delete.before", "message.delete.after"),
        "message.swipe_next" | "message.swipe_prev" | "message.swipe_add"
        | "message.swipe_delete" => ("swipe.before", "swipe.after"),
        "message.branch" => ("branch.before", "branch.after"),
        "character.create" => ("character.create.before", "character.create.after"),
        "character.update" => ("character.update.before", "character.update.after"),
        "character.delete" => ("character.delete.before", "character.delete.after"),
        "character.switch" => ("character.switch.before", "character.switch.after"),
        "character.import" => ("import.before", "import.after"),
        "greeting.add" | "greeting.select" | "greeting.delete" => {
            ("greeting.before", "greeting.after")
        }
        "lore.create" => ("lore.create.before", "lore.create.after"),
        "lore.update" => ("lore.update.before", "lore.update.after"),
        "lore.delete" => ("lore.delete.before", "lore.delete.after"),
        "lore.import" => ("import.before", "import.after"),
        "preset.select" | "preset.save" | "preset.delete" => ("preset.before", "preset.after"),
        "persona.select" | "persona.save" | "persona.delete" => ("persona.before", "persona.after"),
        "system.write" => ("system.before", "system.after"),
        "formatting.write" => ("formatting.before", "formatting.after"),
        "config.write" => ("config.before", "config.after"),
        "keybind.write" => ("keybind.before", "keybind.after"),
        "connection.create" | "connection.update" | "connection.delete"
        | "connection.select" => ("connection.before", "connection.after"),
        "connection.probe" => ("connection.probe", "connection.probe"),
        "embedding.test" => ("embedding.connection.test", "embedding.connection.test"),
        "embedding.embed" => ("embedding.embed.before", "embedding.embed.after"),
        "memory.update" => ("memory.before", "memory.after"),
        "tool.call" => ("tool.call.before", "tool.result"),
        "import.start" => ("import.before", "import.after"),
        "sync.trigger" | "sync.set_items" => ("sync.round.before", "sync.round.after"),
        "generation.start" | "generation.regenerate" | "generation.swipe"
        | "generation.continue" | "generation.impersonate" => {
            ("generation.before", "generation.request.after")
        }
        "generation.cancel" => ("generation.stop", "generation.cancelled"),
        "generation.deliver" => ("generation.deliver", "generation.response.before_finish"),
        _ => return None,
    };
    Some(pair)
}

/// Execute one operation with its hooks, validation, and built-in handler.
/// Returns `(result, request_id)` completion is emitted by the session.
pub fn execute_operation(
    runtime: &mut PluginRuntime,
    bridge: &AppBridge,
    app: &mut App,
    name: &str,
    input: Value,
    _request_id: Option<&str>,
) -> Result<Value, PluginError> {
    let registry = OperationRegistry::shared();
    let builtin_def = registry.get(name).cloned();
    let plugin_op_idx = runtime.find_plugin_operation(name).map(|(idx, _)| idx);
    if builtin_def.is_none() && plugin_op_idx.is_none() {
        return Err(PluginError::new(
            error_code::NOT_FOUND,
            format!("unknown operation `{name}`"),
        ));
    }
    let mut effective = match &builtin_def {
        Some(_) => registry.validate_input(name, &input)?,
        None => as_obj(&input).map(Value::Object)?,
    };
    let (before_hook, after_hook) = operation_hook_names(name);
    let domain = domain_hook_names(name);
    let before_snapshot_needed = runtime.has_hook(&before_hook)
        || domain.is_some_and(|(before, _)| runtime.has_hook(before));
    if before_snapshot_needed {
        publish_app_snapshot(bridge, app, runtime);
    }
    let ctx = runtime.context();
    let mut short_circuit: Option<Value> = None;
    if runtime.has_hook(&before_hook) {
        let hr = runtime.run_hook(&before_hook, effective.clone(), &ctx);
        match hr.outcome {
            HookOutcome::Cancel { reason } => {
                return Err(PluginError::new(error_code::CANCELLED, reason));
            }
            HookOutcome::Handled { result } => {
                short_circuit = Some(result);
            }
            HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
                effective = if builtin_def.is_some() {
                    registry.validate_input(name, &payload)?
                } else {
                    as_obj(&payload).map(Value::Object)?
                };
            }
            HookOutcome::Consume | HookOutcome::Drop { .. } | HookOutcome::Pass => {}
        }
    }
    if short_circuit.is_none() {
        if let Some((before, _)) = domain {
            if runtime.has_hook(before) {
                let hr = runtime.run_hook(before, effective.clone(), &ctx);
                match hr.outcome {
                    HookOutcome::Cancel { reason } => {
                        return Err(PluginError::new(error_code::CANCELLED, reason));
                    }
                    HookOutcome::Handled { result } => {
                        short_circuit = Some(result);
                    }
                    HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
                        effective = if builtin_def.is_some() {
                            registry.validate_input(name, &payload)?
                        } else {
                            as_obj(&payload).map(Value::Object)?
                        };
                    }
                    _ => {}
                }
            }
        }
    }
    let mut result = match short_circuit {
        Some(v) => v,
        None => match builtin_def {
            Some(_) => apply_builtin(runtime, bridge, app, name, &effective)?,
            None => {
                let idx = plugin_op_idx.ok_or_else(|| {
                    PluginError::new(error_code::UNAVAILABLE, "plugin operation owner absent")
                })?;
                let owner = runtime
                    .slot_at(idx)
                    .map(|s| s.entry.id.clone())
                    .ok_or_else(|| {
                        PluginError::new(error_code::UNAVAILABLE, "plugin operation owner absent")
                    })?;
                runtime.worker_call(
                    &owner,
                    "operation.call",
                    json!({"name": name, "input": effective}),
                    Some(5000),
                )?
            }
        },
    };
    let after_snapshot_needed = runtime.has_hook(&after_hook)
        || domain.is_some_and(|(_, after)| runtime.has_hook(after));
    if after_snapshot_needed {
        publish_app_snapshot(bridge, app, runtime);
    }
    if let Some((_, after_domain)) = domain {
        if runtime.has_hook(after_domain) {
            let hr = runtime.run_hook(
                after_domain,
                json!({"input": effective.clone(), "result": result.clone()}),
                &ctx,
            );
            match hr.outcome {
                HookOutcome::Changed { payload } => {
                    if let Some(r) = payload.get("result") {
                        result = r.clone();
                    } else {
                        result = payload;
                    }
                }
                HookOutcome::Replace { payload } => result = payload,
                HookOutcome::Handled { result: r } => result = r,
                HookOutcome::Cancel { reason } => {
                    return Err(PluginError::new(error_code::CANCELLED, reason));
                }
                _ => {}
            }
        }
    }
    if runtime.has_hook(&after_hook) {
        let payload = json!({"input": effective.clone(), "result": result.clone()});
        let hr = runtime.run_hook(&after_hook, payload, &ctx);
        match hr.outcome {
            HookOutcome::Cancel { reason } => {
                return Err(PluginError::new(error_code::CANCELLED, reason));
            }
            HookOutcome::Changed { payload } => {
                if let Some(r) = payload.get("result") {
                    result = r.clone();
                } else {
                    result = payload;
                }
            }
            HookOutcome::Replace { payload } => result = payload,
            HookOutcome::Handled { result: r } => result = r,
            _ => {}
        }
    }
    if builtin_def.is_some() {
        registry.validate_output(name, &result)?;
    }
    Ok(result)
}

fn ok() -> Result<Value, PluginError> {
    Ok(json!({"ok": true}))
}

fn mark_dirty(app: &mut App) {
    app.mark_dirty();
    app.runtime.plugin_save_pending = true;
}

fn apply_builtin(
    runtime: &mut PluginRuntime,
    bridge: &AppBridge,
    app: &mut App,
    name: &str,
    input: &Value,
) -> Result<Value, PluginError> {
    let obj = as_obj(input)?;
    match name {
        "ui.status" => {
            let message = opt_str(&obj, "message")
                .or_else(|| opt_str(&obj, "text"))
                .unwrap_or_default();
            let error = opt_bool(&obj, "error", false);
            app.show_status(message, error);
            ok()
        }
        "ui.redraw" => {
            ok()
        }
        "ui.effect" => {
            let kind = req_str(&obj, "kind")?;
            match kind.as_str() {
                "status" => {
                    app.show_status(
                        opt_str(&obj, "message").unwrap_or_default(),
                        opt_bool(&obj, "error", false),
                    );
                }
                "clipboard" | "copy_clipboard" => {
                    app.runtime
                        .effects
                        .push(crate::services::Effect::CopyClipboard(
                            opt_str(&obj, "text").unwrap_or_default(),
                        ));
                }
                "clear" | "clear_screen" => {
                    app.runtime.effects.push(crate::services::Effect::ClearScreen);
                }
                "mouse" | "set_mouse" => {
                    app.runtime
                        .effects
                        .push(crate::services::Effect::SetMouse(opt_bool(&obj, "on", true)));
                }
                "write_bytes" => {
                    let bytes: Vec<u8> = obj
                        .get("bytes")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_u64().map(|n| n as u8))
                                .collect()
                        })
                        .unwrap_or_default();
                    app.runtime
                        .effects
                        .push(crate::services::Effect::WriteBytes(bytes));
                }
                "redraw" => {}
                other => {
                    return Err(invalid(format!("unknown effect kind `{other}`")));
                }
            }
            ok()
        }
        "ui.open_screen" => {
            let screen = req_str(&obj, "screen")?;
            match screen.as_str() {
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
                _ => return Err(invalid(format!("screen `{screen}` cannot be opened by operation"))),
            }
            ok()
        }
        "ui.close_screen" => ok(),
        "ui.open_modal" => {
            let modal = req_str(&obj, "modal")?;
            open_builtin_modal(app, &modal)?;
            ok()
        }
        "ui.close_modal" => {
            close_builtin_modal(app);
            ok()
        }
        "ui.set_input" | "composer.edit" => {
            let text = req_str(&obj, "text")?;
            app.set_input_text(&text);
            ok()
        }
        "ui.set_mouse" => {
            app.runtime
                .effects
                .push(crate::services::Effect::SetMouse(opt_bool(&obj, "on", true)));
            ok()
        }
        "composer.submit" => {
            if let Some(text) = opt_str(&obj, "text") {
                app.set_input_text(&text);
            }
            app.runtime.plugin_submit_pending = true;
            Ok(json!({"queued": true}))
        }
        "chat.open" => {
            let file = opt_str(&obj, "file").or_else(|| opt_str(&obj, "id"));
            Ok(json!({
                "deferred": true,
                "file": file,
                "avatar": opt_str(&obj, "avatar").unwrap_or_else(|| app.chat_session.character.name.clone()),
            }))
        }
        "chat.create" => {
            app.runtime.plugin_submit_pending = false;
            Ok(json!({"deferred": true, "character": app.chat_session.character.name}))
        }
        "chat.delete" => Ok(json!({"deferred": true})),
        "chat.rename" => {
            if let Some(title) = opt_str(&obj, "title").or_else(|| opt_str(&obj, "name")) {
                if let Some(meta) = app.chat_session.chat.header_mut().to_value().get("chat_metadata") {
                    let _ = meta;
                }
                app.chat_session.chat.header_mut().set_str("title", &title);
                mark_dirty(app);
                ok()
            } else {
                Err(invalid("chat.rename requires `title`"))
            }
        }
        "chat.save" => {
            mark_dirty(app);
            app.runtime.plugin_save_pending = true;
            ok()
        }
        "chat.set_one_shot" => {
            let on = obj
                .get("enabled")
                .or_else(|| obj.get("value"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            app.chat_session.chat.header_mut().set_bool("tarpi_one_shot", on);
            mark_dirty(app);
            ok()
        }
        "chat.snapshot" => {
            let offset = obj.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = obj.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            let messages = app.chat_session.chat.messages();
            let slice: Vec<Value> = messages
                .iter()
                .skip(offset)
                .take(limit)
                .map(|m| m.value().clone())
                .collect();
            Ok(json!({
                "avatar": app.chat_session.chat.avatar(),
                "file": app.chat_session.chat.file(),
                "character": app.chat_session.chat.char_name(),
                "count": messages.len(),
                "offset": offset,
                "messages": slice,
                "header": app.chat_session.chat.header().to_value(),
            }))
        }
        "message.insert" => {
            let index = obj
                .get("index")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(app.chat_session.chat.messages().len());
            let value = obj
                .get("message")
                .or_else(|| obj.get("value"))
                .cloned()
                .ok_or_else(|| invalid("message.insert requires `message`"))?;
            let n = app.chat_session.chat.messages().len();
            let at = index.min(n);
            let msg = crate::chat::Message::from_value(value);
            let mut msgs = app.chat_session.chat.messages().to_vec();
            msgs.insert(at, msg);
            app.chat_session.chat.set_messages(msgs);
            mark_dirty(app);
            Ok(json!({"index": at}))
        }
        "message.update" => {
            let index = req_usize(&obj, "index")?;
            let msg = app
                .chat_session
                .chat
                .message_mut(index)
                .ok_or_else(|| invalid(format!("message index {index} out of range")))?;
            if let Some(obj_patch) = obj.get("value").and_then(|v| v.as_object()) {
                *msg.value_mut() = Value::Object(obj_patch.clone());
            } else if let Some(fields) = obj.get("fields").or_else(|| obj.get("patch")).and_then(|v| v.as_object()) {
                if let Some(m) = msg.value_mut().as_object_mut() {
                    for (k, v) in fields {
                        m.insert(k.clone(), v.clone());
                    }
                }
            }
            mark_dirty(app);
            ok()
        }
        "message.delete" => {
            let index = req_usize(&obj, "index")?;
            let mut msgs = app.chat_session.chat.messages().to_vec();
            if index >= msgs.len() {
                return Err(invalid(format!("message index {index} out of range")));
            }
            let removed = msgs.remove(index);
            app.chat_session.chat.set_messages(msgs);
            mark_dirty(app);
            Ok(json!({"removed": removed.value().clone()}))
        }
        "message.edit" => {
            let index = req_usize(&obj, "index")?;
            let text = req_str(&obj, "text")?;
            let msg = app
                .chat_session
                .chat
                .message_mut(index)
                .ok_or_else(|| invalid(format!("message index {index} out of range")))?;
            crate::chat::set_text(msg, &text);
            mark_dirty(app);
            ok()
        }
        "message.swipe_next" | "message.swipe_prev" => {
            let msgs = app.chat_session.chat.messages();
            let index = obj
                .get("index")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or_else(|| msgs.len().saturating_sub(1));
            let msg = app
                .chat_session
                .chat
                .message_mut(index)
                .ok_or_else(|| invalid(format!("message index {index} out of range")))?;
            let Some((pos, len)) = crate::chat::swipe_pos(msg) else {
                return Err(invalid("message has no swipes"));
            };
            let new_pos = if name == "message.swipe_next" {
                (pos + 1) % len
            } else {
                (pos + len - 1) % len
            };
            crate::chat::set_swipe(msg, new_pos);
            mark_dirty(app);
            Ok(json!({"index": index, "pos": new_pos, "len": len}))
        }
        "message.swipe_add" => {
            let msgs = app.chat_session.chat.messages();
            let index = obj
                .get("index")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or_else(|| msgs.len().saturating_sub(1));
            let text = req_str(&obj, "text")?;
            let now = crate::chat::now_iso();
            let msg = app
                .chat_session
                .chat
                .message_mut(index)
                .ok_or_else(|| invalid(format!("message index {index} out of range")))?;
            crate::chat::add_swipe(msg, &text, "", &now, &now);
            mark_dirty(app);
            ok()
        }
        "message.swipe_delete" => {
            let msgs = app.chat_session.chat.messages();
            let index = obj
                .get("index")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or_else(|| msgs.len().saturating_sub(1));
            let msg = app
                .chat_session
                .chat
                .message_mut(index)
                .ok_or_else(|| invalid(format!("message index {index} out of range")))?;
            let Some((pos, len)) = crate::chat::swipe_pos(msg) else {
                return Err(invalid("message has no swipes"));
            };
            if len <= 1 {
                return Err(invalid("cannot delete the only swipe"));
            }
            if let Some(swipes) = msg.get_mut("swipes").and_then(|v| v.as_array_mut()) {
                swipes.remove(pos);
            }
            let new_pos = pos.min(len - 2);
            crate::chat::set_swipe(msg, new_pos);
            mark_dirty(app);
            Ok(json!({"index": index, "pos": new_pos}))
        }
        "message.branch" => {
            let dir = obj.get("dir").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
            let changed = app.chat_session.chat.switch_branch(dir);
            if changed {
                mark_dirty(app);
            }
            Ok(json!({"changed": changed}))
        }
        "message.undo" => {
            let count = obj.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
            let len = app.chat_session.chat.messages().len();
            let keep = len.saturating_sub(count);
            app.chat_session.chat.truncate_messages(keep);
            mark_dirty(app);
            Ok(json!({"remaining": keep}))
        }
        "character.list" => {
            let root = app.runtime.services.root();
            let (cards, errors) = crate::charstore::list_reporting_in(&root);
            let list: Vec<Value> = cards
                .iter()
                .map(|c| json!({"avatar": c.avatar(), "name": c.name()}))
                .collect();
            Ok(json!({"characters": list, "errors": errors}))
        }
        "character.read" => {
            let avatar = opt_str(&obj, "avatar")
                .or_else(|| opt_str(&obj, "id"))
                .unwrap_or_else(|| app.chat_session.character.name.clone());
            let root = app.runtime.services.root();
            let card = crate::charstore::get_in(&root, &avatar).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("character {avatar}: {e:#}"))
            })?;
            Ok(json!({"avatar": card.avatar(), "card": card.to_value()}))
        }
        "character.update" => {
            let avatar = opt_str(&obj, "avatar")
                .or_else(|| opt_str(&obj, "id"))
                .unwrap_or_else(|| app.chat_session.character.name.clone());
            let fields = obj
                .get("fields")
                .or_else(|| obj.get("value"))
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let root = app.runtime.services.root();
            let mut card = crate::charstore::get_in(&root, &avatar).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("character {avatar}: {e:#}"))
            })?;
            for (k, v) in fields {
                card.set_field(&k, &v);
            }
            crate::charstore::write_card_in(&root, &card).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("write card: {e:#}"))
            })?;
            Ok(json!({"avatar": card.avatar(), "card": card.to_value()}))
        }
        "character.delete" => {
            let avatar = opt_str(&obj, "avatar")
                .or_else(|| opt_str(&obj, "id"))
                .ok_or_else(|| invalid("character.delete requires avatar"))?;
            let root = app.runtime.services.root();
            crate::charstore::delete_in(&root, &avatar).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("delete character: {e:#}"))
            })?;
            ok()
        }
        "character.switch" => Ok(json!({
            "deferred": true,
            "avatar": opt_str(&obj, "avatar").or_else(|| opt_str(&obj, "id")),
        })),
        "character.import" => Ok(json!({"deferred": true, "path": opt_str(&obj, "path")})),
        "character.export" => {
            let avatar = opt_str(&obj, "avatar")
                .or_else(|| opt_str(&obj, "id"))
                .unwrap_or_else(|| app.chat_session.character.name.clone());
            let root = app.runtime.services.root();
            let card = crate::charstore::get_in(&root, &avatar).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("character {avatar}: {e:#}"))
            })?;
            Ok(json!({"avatar": card.avatar(), "card": card.to_value()}))
        }
        "greeting.add" => {
            let text = req_str(&obj, "text")?;
            app.chat_session.character.add_alternate_greeting(text);
            Ok(json!({"greetings": app.chat_session.character.alternate_greetings}))
        }
        "greeting.select" => {
            let idx = req_usize(&obj, "index")?;
            let greeting = app
                .chat_session
                .character
                .alternate_greetings
                .get(idx)
                .cloned()
                .ok_or_else(|| invalid("greeting index out of range"))?;
            app.chat_session.chat.push_message(crate::chat::Message::from_value(
                json!({"name": app.chat_session.character.name, "is_user": false, "mes": greeting}),
            ));
            mark_dirty(app);
            ok()
        }
        "greeting.delete" => {
            let idx = req_usize(&obj, "index")?;
            app.chat_session.character.remove_alternate_greeting(idx);
            Ok(json!({"greetings": app.chat_session.character.alternate_greetings}))
        }
        "lore.list" => {
            let root = app.runtime.services.root();
            let dir = root.lorebooks_dir();
            let mut books = Vec::new();
            if let Some(dir) = dir {
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for ent in rd.flatten() {
                        if ent.path().extension().and_then(|e| e.to_str()) == Some("json") {
                            books.push(json!({
                                "name": ent.file_name().to_string_lossy(),
                                "path": ent.path().display().to_string()
                            }));
                        }
                    }
                }
            }
            Ok(json!({"lorebooks": books}))
        }
        "lore.read" => {
            let name = opt_str(&obj, "id")
                .or_else(|| opt_str(&obj, "name"))
                .ok_or_else(|| invalid("lore.read requires id or name"))?;
            let root = app.runtime.services.root();
            let dir = root
                .lorebooks_dir()
                .ok_or_else(|| invalid("no lorebooks directory"))?;
            let file = if name.ends_with(".json") {
                dir.join(&name)
            } else {
                dir.join(format!("{name}.json"))
            };
            let text = std::fs::read_to_string(&file).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("lorebook {name}: {e}"))
            })?;
            let value: Value = serde_json::from_str(&text).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("parse lorebook: {e}"))
            })?;
            Ok(json!({"name": name, "lorebook": value}))
        }
        "lore.create" | "lore.update" => {
            let name = opt_str(&obj, "name")
                .or_else(|| opt_str(&obj, "id"))
                .ok_or_else(|| invalid(format!("{name} requires `name`")))?;
            let value = obj
                .get("lorebook")
                .or_else(|| obj.get("value"))
                .cloned()
                .ok_or_else(|| invalid(format!("{name} requires `lorebook`")))?;
            let root = app.runtime.services.root();
            let dir = root
                .lorebooks_dir()
                .ok_or_else(|| invalid("no lorebooks directory"))?;
            std::fs::create_dir_all(&dir).ok();
            let file = dir.join(format!("{}.json", name.trim_end_matches(".json")));
            let bytes = serde_json::to_vec_pretty(&value)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            tarpi_plugin_host::atomic_write(&file, &bytes)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            Ok(json!({"name": name}))
        }
        "lore.delete" => {
            let name = opt_str(&obj, "id")
                .or_else(|| opt_str(&obj, "name"))
                .ok_or_else(|| invalid("lore.delete requires id or name"))?;
            let root = app.runtime.services.root();
            let dir = root
                .lorebooks_dir()
                .ok_or_else(|| invalid("no lorebooks directory"))?;
            let file = if name.ends_with(".json") {
                dir.join(&name)
            } else {
                dir.join(format!("{name}.json"))
            };
            std::fs::remove_file(&file).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("lorebook {name}: {e}"))
            })?;
            ok()
        }
        "lore.import" => Ok(json!({"deferred": true})),
        "preset.list" => {
            let root = app.runtime.services.root();
            let mut names = Vec::new();
            if let Some(dir) = root.presets_dir() {
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for ent in rd.flatten() {
                        names.push(json!({
                            "id": ent.path().file_stem().map(|s| s.to_string_lossy().to_string()),
                            "path": ent.path().display().to_string(),
                        }));
                    }
                }
            }
            Ok(json!({"presets": names}))
        }
        "preset.select" | "preset.save" | "preset.delete" => {
            let id = opt_str(&obj, "id").ok_or_else(|| invalid(format!("{name} requires id")))?;
            let root = app.runtime.services.root();
            let dir = root
                .presets_dir()
                .ok_or_else(|| invalid("no presets directory"))?;
            if name == "preset.delete" {
                let file = dir.join(format!("{}.json", id));
                std::fs::remove_file(&file).map_err(|e| {
                    PluginError::new(error_code::NOT_FOUND, format!("preset {id}: {e}"))
                })?;
                return ok();
            }
            if name == "preset.save" {
                if let Some(value) = obj.get("preset").or_else(|| obj.get("value")) {
                    std::fs::create_dir_all(&dir).ok();
                    let file = dir.join(format!("{}.json", id));
                    let bytes = serde_json::to_vec_pretty(value)
                        .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
                    tarpi_plugin_host::atomic_write(&file, &bytes)
                        .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
                    return ok();
                }
            }
            Ok(json!({"deferred": true, "id": id}))
        }
        "persona.list" => {
            let root = app.runtime.services.root();
            let dir = root.persona_dir();
            let mut personas = Vec::new();
            if let Some(dir) = dir {
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for ent in rd.flatten() {
                        personas.push(json!({
                            "id": ent.path().file_stem().map(|s| s.to_string_lossy().to_string()),
                            "path": ent.path().display().to_string(),
                        }));
                    }
                }
            }
            Ok(json!({"personas": personas}))
        }
        "persona.select" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let dir = root.persona_dir().ok_or_else(|| invalid("no persona dir"))?;
            crate::store::ActivePointer::new(dir.join("active"))
                .write(&id)
                .map_err(|e| {
                    PluginError::new(error_code::PLUGIN_ERROR, format!("select persona: {e:#}"))
                })?;
            Ok(json!({"deferred": true, "id": id}))
        }
        "persona.save" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let value = obj
                .get("persona")
                .or_else(|| obj.get("value"))
                .cloned()
                .unwrap_or_else(|| Value::Object(obj.clone()));
            let dir = root
                .persona_dir()
                .ok_or_else(|| invalid("no persona directory"))?;
            std::fs::create_dir_all(&dir).ok();
            let file = dir.join(format!("{id}.json"));
            let bytes = serde_json::to_vec_pretty(&value)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            tarpi_plugin_host::atomic_write(&file, &bytes)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            ok()
        }
        "persona.delete" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let dir = root
                .persona_dir()
                .ok_or_else(|| invalid("no persona directory"))?;
            std::fs::remove_file(dir.join(format!("{id}.json"))).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("persona {id}: {e}"))
            })?;
            ok()
        }
        "system.read" => {
            let root = app.runtime.services.root();
            let sys = crate::sysprompt::current_in(&root);
            Ok(json!({"system": sys}))
        }
        "system.write" => {
            let root = app.runtime.services.root();
            let text = opt_str(&obj, "text")
                .or_else(|| opt_str(&obj, "prompt"))
                .or_else(|| opt_str(&obj, "value"))
                .ok_or_else(|| invalid("system.write requires text"))?;
            let path = root
                .sysprompt_path()
                .ok_or_else(|| invalid("no system prompt path"))?;
            let value = json!({"prompt": text});
            let mut line = serde_json::to_string(&value)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            line.push('\n');
            tarpi_plugin_host::atomic_write(&path, line.as_bytes())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            ok()
        }
        "formatting.read" => {
            let root = app.runtime.services.root();
            let fmt = crate::formatting::Formatting::load_in(&root)
                .ok()
                .flatten()
                .map(|f| serde_json::to_value(&f).unwrap_or(Value::Null))
                .unwrap_or(Value::Null);
            let _ = &root.formatting_path();
            Ok(json!({"formatting": fmt}))
        }
        "formatting.write" => {
            let root = app.runtime.services.root();
            let path = root
                .formatting_path()
                .ok_or_else(|| invalid("no formatting path"))?;
            let yaml = opt_str(&obj, "yaml")
                .or_else(|| opt_str(&obj, "text"))
                .unwrap_or_else(|| serde_json::to_string_pretty(&obj).unwrap_or_default());
            tarpi_plugin_host::atomic_write(&path, yaml.as_bytes())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            ok()
        }
        "config.read" => {
            let root = app.runtime.services.root();
            let path = root.config_path().ok_or_else(|| invalid("no config path"))?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            Ok(json!({"yaml": text, "path": path.display().to_string()}))
        }
        "config.write" => {
            let root = app.runtime.services.root();
            let path = root.config_path().ok_or_else(|| invalid("no config path"))?;
            let yaml = opt_str(&obj, "yaml")
                .or_else(|| opt_str(&obj, "text"))
                .ok_or_else(|| invalid("config.write requires `yaml`"))?;
            tarpi_plugin_host::atomic_write(&path, yaml.as_bytes())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            Ok(json!({"path": path.display().to_string()}))
        }
        "keybind.read" => {
            let root = app.runtime.services.root();
            let path = root.config_path().ok_or_else(|| invalid("no config path"))?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let value: Value = serde_yaml::from_str(&text).unwrap_or(json!({}));
            Ok(json!({"keybinds": value.get("keybinds").cloned().unwrap_or(json!({}))}))
        }
        "keybind.write" => {
            let root = app.runtime.services.root();
            let path = root.config_path().ok_or_else(|| invalid("no config path"))?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut value: Value = serde_yaml::from_str(&text).unwrap_or_else(|_| json!({}));
            if !value.is_object() {
                value = json!({});
            }
            if let Some(keybinds) = obj.get("keybinds") {
                if let Some(m) = value.as_object_mut() {
                    m.insert("keybinds".into(), keybinds.clone());
                }
            }
            let yaml = serde_yaml::to_string(&value)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            tarpi_plugin_host::atomic_write(&path, yaml.as_bytes())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            ok()
        }
        "theme.read" => {
            let overrides = runtime.theme_overrides();
            let list: Vec<Value> = overrides
                .iter()
                .map(|(idx, t)| {
                    json!({
                        "plugin": runtime.slot_at(*idx).map(|s| s.entry.id.clone()),
                        "token": t.token,
                        "value": t.value,
                    })
                })
                .collect();
            Ok(json!({"overrides": list}))
        }
        "theme.write" => {
            // Theme overrides are host-owned; plugins register overrides in
            // init. Persisting a user/plugin override goes through config.
            Ok(json!({"accepted": true, "note": "theme overrides are registered in Plugin::init"}))
        }
        "connection.list" => {
            let root = app.runtime.services.root();
            let store = crate::conn::Store::load_in(&root).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("load connections: {e:#}"))
            })?;
            let list: Vec<Value> = store
                .connections
                .iter()
                .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
                .collect();
            Ok(json!({"connections": list, "active": store.active}))
        }
        "connection.read" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let store = crate::conn::Store::load_in(&root)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let conn = store
                .connections
                .iter()
                .find(|c| c.name == id)
                .cloned()
                .ok_or_else(|| PluginError::new(error_code::NOT_FOUND, format!("connection {id}")))?;
            Ok(json!({"connection": serde_json::to_value(conn).unwrap_or(Value::Null)}))
        }
        "connection.create" | "connection.update" => {
            let conn_value = obj.get("connection").cloned().unwrap_or_else(|| Value::Object(obj.clone()));
            let mut conn: crate::conn::Connection = serde_json::from_value(conn_value).map_err(|e| {
                PluginError::new(error_code::INVALID_REQUEST, format!("invalid connection: {e}"))
            })?;
            let root = app.runtime.services.root();
            let mut store = crate::conn::Store::load_in(&root)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            if conn.id.trim().is_empty() {
                conn.id = store
                    .connections
                    .iter()
                    .find(|c| c.name == conn.name)
                    .map(|c| c.id.clone())
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_else(crate::conn::Connection::new_id);
            }
            if let Some(existing) = store.connections.iter_mut().find(|c| c.name == conn.name) {
                *existing = conn.clone();
            } else {
                store.connections.push(conn.clone());
            }
            store.save_in(&root).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("save connections: {e:#}"))
            })?;
            Ok(json!({"connection": conn}))
        }
        "connection.delete" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let mut store = crate::conn::Store::load_in(&root)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let before = store.connections.len();
            store.connections.retain(|c| c.name != id);
            if store.connections.len() == before {
                return Err(PluginError::new(error_code::NOT_FOUND, format!("connection {id}")));
            }
            store.save_in(&root).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, e.to_string())
            })?;
            ok()
        }
        "connection.select" => {
            let id = req_str(&obj, "id")?;
            let root = app.runtime.services.root();
            let mut store = crate::conn::Store::load_in(&root)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let name = store
                .connections
                .iter()
                .find(|c| c.name == id)
                .map(|c| c.name.clone())
                .ok_or_else(|| PluginError::new(error_code::NOT_FOUND, format!("connection {id}")))?;
            store.active = name.clone();
            store.save_in(&root).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, e.to_string())
            })?;
            Ok(json!({"active": name, "deferred": true}))
        }
        "connection.probe" => {
            let root = app.runtime.services.root();
            let store = crate::conn::Store::load_in(&root)
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let id = opt_str(&obj, "id");
            let conn = if let Some(conn_value) = obj.get("connection") {
                serde_json::from_value::<crate::conn::Connection>(conn_value.clone()).ok()
            } else if let Some(id) = id {
                store.connections.iter().find(|c| c.name == id).cloned()
            } else {
                store.active_connection()
            };
            let Some(conn) = conn else {
                return Err(PluginError::new(error_code::NOT_FOUND, "connection not found"));
            };
            if conn.kind == "plugin" {
                let (backend, settings) = crate::plugins::backend::plugin_connection_parts(&conn)
                    .map_err(|e| PluginError::new(error_code::INVALID_REQUEST, e))?;
                crate::plugins::backend::probe_sync_with_runtime(runtime, &backend, settings)
                    .map(|info| json!({"connection": conn.name, "info": info}))
                    .map_err(|e| PluginError::new(error_code::UNAVAILABLE, e))
            } else {
                Ok(json!({"deferred": true, "connection": conn.name}))
            }
        }
        "embedding.config.read" => {
            let root = app.runtime.services.root();
            let cfg = crate::embeddings::load_config_in(&root);
            Ok(json!({"config": serde_json::to_value(&cfg).unwrap_or(Value::Null)}))
        }
        "embedding.config.write" => {
            let root = app.runtime.services.root();
            let value = obj.get("config").cloned().unwrap_or_else(|| Value::Object(obj.clone()));
            let mut cfg: crate::embeddings::EmbeddingConfig = serde_json::from_value(value)
                .map_err(|e| invalid(format!("invalid embedding config: {e}")))?;
            crate::embeddings::save_config_in(&root, &mut cfg).map_err(|e| {
                PluginError::new(error_code::PLUGIN_ERROR, format!("save embeddings: {e:#}"))
            })?;
            ok()
        }
        "embedding.test" => Ok(json!({"deferred": true})),
        "embedding.embed" => {
            let texts: Vec<String> = obj
                .get("texts")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let kind = req_str(&obj, "kind")?;
            let runtime_name = opt_str(&obj, "runtime").unwrap_or_default();
            let (idx, _) = runtime
                .find_embedding_provider(&kind, &runtime_name)
                .ok_or_else(|| {
                    let provider = if runtime_name.is_empty() {
                        kind.clone()
                    } else {
                        format!("{kind}/{runtime_name}")
                    };
                    PluginError::new(
                        error_code::UNAVAILABLE,
                        format!("embedding provider `{provider}` is not active"),
                    )
                })?;
            let owner = runtime.slot_at(idx).map(|s| s.entry.id.clone()).unwrap_or_default();
            let embed_texts: Vec<Value> = texts
                .into_iter()
                .map(|t| json!({"text": t, "role": "query"}))
                .collect();
            let res = runtime.worker_call(
                &owner,
                "embedding.embed",
                json!({
                    "model_path": opt_str(&obj, "model_path").unwrap_or_default(),
                    "runtime": opt_str(&obj, "runtime").unwrap_or(runtime_name),
                    "device": opt_str(&obj, "device").unwrap_or_else(|| "cpu".into()),
                    "texts": embed_texts,
                }),
                Some(30_000),
            )?;
            Ok(res)
        }
        "tool.list" => {
            let tools = runtime.tools();
            let list: Vec<Value> = tools
                .iter()
                .map(|(_, t)| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                        "input_capable": t.input_capable,
                    })
                })
                .collect();
            Ok(json!({"tools": list}))
        }
        "tool.call" => {
            let tool_name = req_str(&obj, "name")?;
            let (idx, _) = runtime.find_tool(&tool_name).ok_or_else(|| {
                PluginError::new(error_code::NOT_FOUND, format!("unknown tool `{tool_name}`"))
            })?;
            let owner = runtime.slot_at(idx).map(|s| s.entry.id.clone()).unwrap_or_default();
            let args = obj
                .get("arguments")
                .or_else(|| obj.get("args"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            runtime.worker_call(
                &owner,
                "tool.start",
                json!({
                    "call": {"id": opt_str(&obj, "id").unwrap_or_else(|| "call".into()), "name": tool_name, "arguments": args},
                    "args": args,
                    "round": 0,
                    "max_result_chars": 8000,
                    "context": {
                        "character": {"name": app.chat_session.character.name, "description": app.chat_session.character.description},
                        "user_name": app.runtime.config.user_name(),
                    }
                }),
                Some(30_000),
            )
        }
        "store.read" => {
            let root = app.runtime.services.root();
            let path = opt_str(&obj, "path").ok_or_else(|| invalid("store.read requires path"))?;
            let domain = opt_str(&obj, "domain").unwrap_or_else(|| "store".into());
            let base = match domain.as_str() {
                "data" => root.data_root(),
                "local" => root.local_dir(),
                _ => root.data_root(),
            }
            .ok_or_else(|| invalid("no storage root"))?;
            let rel = path.trim_start_matches('/');
            if rel.contains("..") {
                return Err(PluginError::new(error_code::DENIED, "path escapes store root"));
            }
            let full = base.join(rel);
            let text = std::fs::read_to_string(&full).map_err(|e| {
                PluginError::new(error_code::NOT_FOUND, format!("read {}: {e}", full.display()))
            })?;
            Ok(json!({"path": rel, "text": text}))
        }
        "store.write" => {
            let root = app.runtime.services.root();
            let path = opt_str(&obj, "path").ok_or_else(|| invalid("store.write requires path"))?;
            let domain = opt_str(&obj, "domain").unwrap_or_else(|| "store".into());
            let base = match domain.as_str() {
                "data" => root.data_root(),
                "local" => root.local_dir(),
                _ => root.data_root(),
            }
            .ok_or_else(|| invalid("no storage root"))?;
            let rel = path.trim_start_matches('/');
            if rel.contains("..") || rel.starts_with("plugins") {
                return Err(PluginError::new(error_code::DENIED, "path escapes store root"));
            }
            let text = opt_str(&obj, "text")
                .or_else(|| opt_str(&obj, "content"))
                .ok_or_else(|| invalid("store.write requires text"))?;
            let full = base.join(rel);
            tarpi_plugin_host::atomic_write(&full, text.as_bytes())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            Ok(json!({"path": rel, "written": text.len()}))
        }
        "import.start" => Ok(json!({"deferred": true, "source": opt_str(&obj, "source")})),
        "memory.update" => Ok(json!({"deferred": true})),
        "chat.summary" => Ok(json!({"deferred": true})),
        "generation.start"
        | "generation.regenerate"
        | "generation.swipe"
        | "generation.continue"
        | "generation.impersonate"
        | "generation.cancel" => Ok(json!({"deferred": true, "operation": name})),
        "generation.deliver" => {
            let token = opt_str(&obj, "job_token")
                .or_else(|| opt_str(&obj, "token"))
                .unwrap_or_default();
            let chunks = obj
                .get("chunks")
                .cloned()
                .or_else(|| obj.get("text").cloned().map(|t| json!([t])))
                .unwrap_or(json!([]));
            let reasoning = opt_str(&obj, "reasoning");
            let end = obj.get("end").or_else(|| obj.get("finish"));
            app.plugin_deliver(&token, &chunks, reasoning.as_deref(), end)
        }
        "prompt.build" | "prompt.preview" => {
            Ok(json!({
                "deferred": true,
                "file": app.chat_session.chat.file(),
                "messages": app.chat_session.chat.messages().len(),
            }))
        }
        "plugin.settings.get" => {
            let plugin_id = req_str(&obj, "plugin_id")?;
            let key = req_str(&obj, "key")?;
            let schema = bridge.schema_for(&plugin_id);
            let value = bridge
                .settings
                .get(&plugin_id, schema.as_ref(), &key)?;
            Ok(json!({"value": value}))
        }
        "plugin.settings.set" => {
            let plugin_id = req_str(&obj, "plugin_id")?;
            let key = req_str(&obj, "key")?;
            let value = obj.get("value").cloned().unwrap_or(Value::Null);
            let schema = bridge.schema_for(&plugin_id);
            let stored = bridge.settings.set(&plugin_id, schema.as_ref(), &key, value)?;
            runtime.settings_changed(&plugin_id, &key, stored.clone());
            runtime.deliver_event(tarpi_plugin_protocol::PluginEvent {
                topic: "settings.changed".into(),
                plugin_id: Some(plugin_id),
                payload: json!({"key": key, "value": stored.clone()}),
                request_id: None,
            });
            Ok(json!({"value": stored}))
        }
        "plugin.settings.read" => {
            let schemas: Vec<Value> = runtime
                .all_settings_schemas()
                .into_iter()
                .map(|s| {
                    json!({
                        "plugin_id": s.plugin_id,
                        "schema": s,
                        "values": bridge.settings.masked_values(&s.plugin_id, Some(&s)),
                    })
                })
                .collect();
            Ok(json!({"schemas": schemas}))
        }
        "serve.manifest" => Ok(json!({"protocol": 3, "items": app.runtime.services.root().local_dir().map(|p| p.display().to_string())})),
        "sync.providers" => {
            let mut srt = crate::plugins::sync::SyncRuntime::borrowed(&app.runtime.services, runtime);
            Ok(json!({"providers": crate::plugins::sync::providers_json_with(&mut srt)}))
        }
        "sync.status" => {
            let cfg = crate::config::load_in(&app.runtime.services.root())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let provider = opt_str(&obj, "provider");
            let mut srt = crate::plugins::sync::SyncRuntime::borrowed(&app.runtime.services, runtime);
            Ok(crate::plugins::sync::status_json_with(
                &app.runtime.services,
                &mut srt,
                &cfg,
                provider.as_deref(),
            ))
        }
        "sync.scope" => {
            let cfg = crate::config::load_in(&app.runtime.services.root())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let provider = opt_str(&obj, "provider").unwrap_or_else(|| cfg.sync().use_provider.clone());
            let mut srt = crate::plugins::sync::SyncRuntime::borrowed(&app.runtime.services, runtime);
            let scope = crate::plugins::sync::status_json_with(
                &app.runtime.services,
                &mut srt,
                &cfg,
                Some(&provider),
            );
            Ok(json!({"provider": provider, "scope": scope}))
        }
        "sync.trigger" => {
            let cfg = crate::config::load_in(&app.runtime.services.root())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let provider = opt_str(&obj, "provider")
                .unwrap_or_else(|| cfg.sync().use_provider.clone());
            let mode = match opt_str(&obj, "mode").as_deref() {
                Some("pull") => crate::plugins::sync::SyncMode::Pull,
                Some("push") => crate::plugins::sync::SyncMode::Push,
                _ => crate::plugins::sync::SyncMode::Once,
            };
            let mut srt = crate::plugins::sync::SyncRuntime::borrowed(&app.runtime.services, runtime);
            let stats = crate::plugins::sync::sync_round(
                &app.runtime.services,
                &mut srt,
                &cfg,
                &provider,
                mode,
                None,
                "sync",
                None,
            )
            .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e))?;
            Ok(json!({
                "provider": provider,
                "pulled": stats.pulled,
                "pushed": stats.pushed,
                "deleted": stats.deleted,
                "conflicts": stats.conflicts,
                "revision": stats.revision,
                "warnings": stats.warnings,
            }))
        }
        "sync.set_items" => {
            let cfg = crate::config::load_in(&app.runtime.services.root())
                .map_err(|e| PluginError::new(error_code::PLUGIN_ERROR, e.to_string()))?;
            let provider = opt_str(&obj, "provider")
                .unwrap_or_else(|| cfg.sync().use_provider.clone());
            let names: Vec<String> = match obj.get("items") {
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                Some(Value::String(s)) => s
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            let mut srt = crate::plugins::sync::SyncRuntime::borrowed(&app.runtime.services, runtime);
            let saved = crate::plugins::sync::set_items(
                &app.runtime.services,
                &mut srt,
                &cfg,
                &provider,
                &names,
            )
            .map_err(|e| PluginError::new(error_code::INVALID_REQUEST, e))?;
            Ok(json!({"provider": provider, "items": saved}))
        }
        "session.quit" => {
            app.runtime.should_quit = true;
            ok()
        }
        "session.tick" => {
            ok()
        }
        _ => Err(PluginError::new(
            error_code::UNAVAILABLE,
            format!("operation `{name}` is not implemented in this mode"),
        )),
    }
}

fn open_builtin_modal(app: &mut App, modal: &str) -> Result<(), PluginError> {
    match modal {
        "help" => {
            app.ui.windows.set_show_help(true);
            Ok(())
        }
        "note_edit" => {
            app.ui.windows.set_note_edit(true);
            Ok(())
        }
        "vector_edit" => {
            app.ui.windows.set_vector_edit(true);
            Ok(())
        }
        "config_edit" => {
            app.ui.windows.set_config_edit(true);
            Ok(())
        }
        "search" => {
            app.ui.windows.set_search(Some(crate::search::ChatSearch::new(String::new())));
            Ok(())
        }
        other => Err(invalid(format!(
            "modal `{other}` cannot be opened by operation in this context"
        ))),
    }
}

fn close_builtin_modal(app: &mut App) {
    if app.ui.windows.show_help() {
        app.ui.windows.set_show_help(false);
    }
    app.ui.windows.set_note_edit(false);
    app.ui.windows.set_vector_edit(false);
    app.ui.windows.set_config_edit(false);
    app.ui.windows.set_search(None);
}

pub fn batch_completion_for(
    batch_id: &str,
    applied: usize,
    failed_at: Option<usize>,
    results: Vec<OperationResult>,
) -> Value {
    json!({
        "id": batch_id,
        "applied": applied,
        "failed_at": failed_at,
        "results": results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tarpi_plugin_protocol::operation_schema;

    #[test]
    fn every_builtin_operation_is_registered_and_has_before_after_hooks() {
        let reg = OperationRegistry::new();
        assert_eq!(reg.defs.len(), OPERATION_SPECS.len());
        for spec in OPERATION_SPECS {
            let def = reg.get(spec.name).expect("catalog operation registered");
            assert!(def.builtin);
            assert!(!spec.description.is_empty());
            assert!(operation_schema(spec).is_object());
            let (before, after) = operation_hook_names(spec.name);
            assert_eq!(before, format!("operation.{}.before", spec.name));
            assert_eq!(after, format!("operation.{}.after", spec.name));
            // Validation is defined for every operation; specific required
            // fields are checked when inputs are provided.
            let _ = reg.validate_input(spec.name, &json!({}));
        }
    }

    #[test]
    fn embedding_embed_requires_an_explicit_provider_instead_of_a_builtin_default() {
        let reg = OperationRegistry::new();
        let err = reg
            .validate_input("embedding.embed", &json!({"texts": ["hello"]}))
            .unwrap_err();
        assert!(err.message.contains("kind"), "{err:?}");
        let ok = reg
            .validate_input(
                "embedding.embed",
                &json!({"kind": "custom_embed", "runtime": "custom_rt", "texts": ["hello"]}),
            )
            .unwrap();
        assert_eq!(ok["kind"], "custom_embed");
    }
}
