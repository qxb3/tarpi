//! Core tool registry integration: provider tool definitions, hooks, and
//! plugin worker-op execution (start/resume/cancel). Production core has no
//! built-in tool implementations; `tarpi-tool-call` provides the legacy set.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tarpi_plugin_protocol::{error_code, PluginError as ProtoError};

use crate::app::App;
use crate::tools::{AskRequest, ToolCall, ToolResult, ToolSpec};
use crate::tools::ASK_MAX_CHOICES;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default)]
    pub input_capable: bool,
    #[serde(default)]
    pub origin: Option<String>,
}

impl ToolDef {
    pub fn to_spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
        }
    }
}

pub fn active_tool_defs(services: &Arc<crate::services::Services>) -> Vec<ToolDef> {
    let Some(rt) = services.plugin_runtime() else {
        return Vec::new();
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (idx, reg) in g.runtime.tools() {
        let origin = g
            .runtime
            .slot_at(idx)
            .map(|s| s.entry.id.clone());
        out.push(ToolDef {
            name: reg.name,
            description: reg.description,
            parameters: reg.parameters,
            input_capable: reg.input_capable,
            origin,
        });
    }
    #[cfg(test)]
    if out.is_empty() {
        for t in crate::tools::specs() {
            out.push(ToolDef {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: t.parameters.clone(),
                input_capable: t.name == crate::tools::ASK,
                origin: Some("test-fixture".into()),
            });
        }
    }
    out
}

pub fn active_tool_specs(services: &Arc<crate::services::Services>) -> Vec<ToolSpec> {
    active_tool_defs(services)
        .iter()
        .map(ToolDef::to_spec)
        .collect()
}

pub fn no_plugin_tools(services: &Arc<crate::services::Services>) -> bool {
    let Some(rt) = services.plugin_runtime() else {
        return true;
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    g.runtime.tools().is_empty()
}

/// Definitions for one request after the `tool.definitions` filter hook.
pub fn definitions_for_request(app: &mut App) -> Vec<ToolSpec> {
    let base: Vec<ToolDef> = active_tool_defs(&app.runtime.services);
    if base.is_empty() {
        return Vec::new();
    }
    let defs_json: Vec<Value> = base
        .iter()
        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
        .collect();
    let Some(rt) = app.runtime.services.plugin_runtime() else {
        return base.iter().map(ToolDef::to_spec).collect();
    };
    let has = {
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime.has_hook("tool.definitions")
    };
    if !has {
        return base.iter().map(ToolDef::to_spec).collect();
    }
    let services = app.runtime.services.clone();
    let Some(hr) = crate::plugins::hooks::with_session_public(&services, |session| {
        session.run_hook_on_app(
            app,
            "tool.definitions",
            json!({"definitions": defs_json}),
        )
    }) else {
        return base.iter().map(ToolDef::to_spec).collect();
    };
    let filtered = match &hr.outcome {
        tarpi_plugin_protocol::HookOutcome::Changed { payload }
        | tarpi_plugin_protocol::HookOutcome::Replace { payload } => payload
            .get("definitions")
            .cloned()
            .or_else(|| payload.is_array().then(|| payload.clone())),
        tarpi_plugin_protocol::HookOutcome::Handled { result } => result
            .get("definitions")
            .cloned()
            .or_else(|| result.is_array().then(|| result.clone())),
        tarpi_plugin_protocol::HookOutcome::Cancel { .. }
        | tarpi_plugin_protocol::HookOutcome::Consume => Some(json!([])),
        _ => None,
    };
    let Some(filtered) = filtered else {
        return base.iter().map(ToolDef::to_spec).collect();
    };
    let mut out = Vec::new();
    if let Some(arr) = filtered.as_array() {
        for v in arr {
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let description = v
                .get("description")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let parameters = v
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object"}));
            out.push(ToolSpec {
                name: name.to_string(),
                description,
                parameters,
            });
        }
    }
    out
}

pub fn tool_is_input_capable(services: &Arc<crate::services::Services>, name: &str) -> bool {
    #[cfg(test)]
    if no_plugin_tools(services) {
        return name == crate::tools::ASK;
    }
    let Some(rt) = services.plugin_runtime() else {
        return false;
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    g.runtime
        .find_tool(name)
        .map(|(_, reg)| reg.input_capable)
        .unwrap_or(false)
}

async fn start_worker_and_wait(
    services: &Arc<crate::services::Services>,
    plugin_id: &str,
    op: &str,
    payload: Value,
    deadline_ms: u64,
) -> Result<Value, ProtoError> {
    let rt = services.plugin_runtime().ok_or_else(|| {
        ProtoError::new(error_code::UNAVAILABLE, "plugin runtime is not available")
    })?;
    let handle = {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime
            .start_worker(plugin_id, op, payload, Some(deadline_ms))?
    };
    tokio::task::spawn_blocking(move || handle.wait())
        .await
        .map_err(|e| ProtoError::new(error_code::PLUGIN_FAULT, format!("worker join: {e}")))?
}

pub enum ToolOutcome {
    Done(ToolResult),
    Input {
        plugin_id: String,
        token: String,
        request: AskRequest,
    },
}

fn parse_step(
    call: &ToolCall,
    plugin_id: &str,
    value: &Value,
) -> Result<ToolOutcome, String> {
    let step = value.get("step").and_then(|v| v.as_str()).unwrap_or("done");
    match step {
        "input" | "ask" | "paused" => {
            let request_val = value.get("request").cloned().unwrap_or_else(|| value.clone());
            let title = request_val
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Tool input")
                .to_string();
            let question = request_val
                .get("question")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("question").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            let mut choices: Vec<String> = request_val
                .get("choices")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if choices.len() > ASK_MAX_CHOICES {
                choices.truncate(ASK_MAX_CHOICES);
            }
            let allow_custom = request_val
                .get("allow_custom")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if choices.is_empty() && !allow_custom {
                return Err("interactive tool returned no choices and no custom answer".into());
            }
            let token = value
                .get("token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if token.is_empty() {
                return Err("interactive tool returned no invocation token".into());
            }
            Ok(ToolOutcome::Input {
                plugin_id: plugin_id.to_string(),
                token,
                request: AskRequest {
                    title,
                    question,
                    choices,
                    allow_custom,
                },
            })
        }
        _ => {
            let content = match value.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => {
                    if let Some(s) = value.as_str() {
                        s.to_string()
                    } else {
                        value.to_string()
                    }
                }
            };
            let is_error = value
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(ToolOutcome::Done(ToolResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content,
                is_error,
            }))
        }
    }
}

fn finalize_result(
    app: &mut App,
    call: &ToolCall,
    mut result: ToolResult,
    max_result_chars: usize,
) -> ToolResult {
    let (content, is_error) = crate::plugins::hooks::tool_result_filter(
        app,
        call,
        result.content,
        result.is_error,
    );
    result.content = content;
    result.is_error = is_error;
    crate::plugins::hooks::tool_call_after(app, call, &result.content, result.is_error);
    crate::tools::cap_result(&mut result.content, max_result_chars);
    result
}

fn error_result(call: &ToolCall, msg: impl Into<String>) -> ToolResult {
    ToolResult {
        tool_call_id: call.id.clone(),
        name: call.name.clone(),
        content: msg.into(),
        is_error: true,
    }
}

pub fn legacy_fallback_available(services: &Arc<crate::services::Services>) -> bool {
    #[cfg(test)]
    {
        return no_plugin_tools(services);
    }
    #[cfg(not(test))]
    {
        let _ = services;
        false
    }
}

/// Execute one model tool call through the plugin worker lane.
pub async fn execute_tool_call_async(
    app: &mut App,
    call: &ToolCall,
    context: &Value,
    round: usize,
    max_result_chars: usize,
) -> ToolOutcome {
    let before = crate::plugins::hooks::tool_call_before(app, call, context);
    let call = match before {
        crate::plugins::hooks::ToolBefore::Call(c) => c,
        crate::plugins::hooks::ToolBefore::Result(r) => {
            let result = finalize_result(app, call, r, max_result_chars);
            return ToolOutcome::Done(result);
        }
    };
    let found = match app.runtime.services.plugin_runtime() {
        Some(rt) => {
            let g = rt.lock().unwrap_or_else(|e| e.into_inner());
            g.runtime.find_tool(&call.name).and_then(|(idx, _reg)| {
                g.runtime
                    .slot_at(idx)
                    .map(|s| s.entry.id.clone())
            })
        }
        None => None,
    };
    let Some(plugin_id) = found else {
        let result = error_result(
            &call,
            format!(
                "error: unknown tool '{}' (no tool provider is registered; install/enable the plugin that provides it)",
                call.name
            ),
        );
        let result = finalize_result(app, &call, result, max_result_chars);
        return ToolOutcome::Done(result);
    };
    let args = match call.parsed_arguments() {
        Ok(a) => a,
        Err(e) => {
            let result = error_result(&call, format!("error: {e}"));
            let result = finalize_result(app, &call, result, max_result_chars);
            return ToolOutcome::Done(result);
        }
    };
    let payload = json!({
        "call": {"id": call.id, "name": call.name, "arguments": args},
        "args": args,
        "call_id": call.id,
        "round": round,
        "remaining_budget": app.chat_session.tools.max_rounds,
        "max_result_chars": max_result_chars,
        "context": context,
    });
    match start_worker_and_wait(
        &app.runtime.services,
        &plugin_id,
        "tool.start",
        payload,
        30_000,
    )
    .await
    {
        Ok(val) => match parse_step(&call, &plugin_id, &val) {
            Ok(ToolOutcome::Done(r)) => {
                ToolOutcome::Done(finalize_result(app, &call, r, max_result_chars))
            }
            Ok(input @ ToolOutcome::Input { .. }) => input,
            Err(e) => {
                let r = error_result(&call, format!("error: {e}"));
                ToolOutcome::Done(finalize_result(app, &call, r, max_result_chars))
            }
        },
        Err(e) => {
            let r = error_result(&call, format!("error: tool failed: {}", e.message));
            ToolOutcome::Done(finalize_result(app, &call, r, max_result_chars))
        }
    }
}

/// Resume an interactive plugin tool after the user answered.
pub async fn resume_tool_call_async(
    app: &mut App,
    call: &ToolCall,
    plugin_id: &str,
    token: &str,
    answer: &str,
    custom: bool,
    context: &Value,
    max_result_chars: usize,
) -> ToolOutcome {
    let payload = json!({
        "token": token,
        "call": {"id": call.id, "name": call.name},
        "answer": answer,
        "custom": custom,
        "context": context,
    });
    match start_worker_and_wait(
        &app.runtime.services,
        plugin_id,
        "tool.resume",
        payload,
        30_000,
    )
    .await
    {
        Ok(val) => match parse_step(call, plugin_id, &val) {
            Ok(ToolOutcome::Done(r)) => {
                ToolOutcome::Done(finalize_result(app, call, r, max_result_chars))
            }
            Ok(input @ ToolOutcome::Input { .. }) => input,
            Err(e) => {
                let r = error_result(call, format!("error: {e}"));
                ToolOutcome::Done(finalize_result(app, call, r, max_result_chars))
            }
        },
        Err(e) => {
            let r = error_result(call, format!("error: tool resume failed: {}", e.message));
            ToolOutcome::Done(finalize_result(app, call, r, max_result_chars))
        }
    }
}

/// Fire-and-forget cancellation for an interactive plugin tool.
pub fn cancel_plugin_tool(
    services: &Arc<crate::services::Services>,
    plugin_id: &str,
    token: &str,
) {
    let Some(rt) = services.plugin_runtime() else {
        return;
    };
    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let _ = g
        .runtime
        .start_worker(plugin_id, "tool.cancel", json!({"token": token}), Some(5_000));
}
