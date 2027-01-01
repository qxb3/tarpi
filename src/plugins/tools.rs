//! Core tool registry integration: plugin-registered tool definitions, hooks,
//! and plugin worker-op execution (start/resume/cancel). Production core has
//! no built-in tool implementations; tool behavior is owned by plugins.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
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

#[cfg(test)]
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
    let _permit = services
        .lanes
        .acquire(crate::services::Lane::Tool, &services.stats)
        .await;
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

#[cfg(test)]
pub fn legacy_fallback_available(services: &Arc<crate::services::Services>) -> bool {
    no_plugin_tools(services)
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

#[cfg(test)]
mod host_plugin_tests {
    use super::*;
    use crate::conn::Connection;
    use crate::prompt::ChatMsg;
    use tarpi_plugin_host::{
        clone_plugin_repo, install_cloned_plugin, InstallOptions, RepoManifestInfo,
    };

    fn plugin_worker(services: &Arc<crate::services::Services>, call: &ToolCall, args: &Value, context: &Value) -> Value {
        let rt = services.plugin_runtime().expect("plugin runtime");
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        let (idx, _) = g.runtime.find_tool(&call.name).expect("registered plugin tool");
        let plugin_id = g.runtime.slot_at(idx).unwrap().entry.id.clone();
        let payload = json!({
            "call": {"id": call.id, "name": call.name, "arguments": args},
            "args": args,
            "call_id": call.id,
            "round": 0,
            "remaining_budget": 4,
            "max_result_chars": 20000,
            "context": context,
        });
        g.runtime
            .worker_call(&plugin_id, "tool.start", payload, Some(30_000))
            .expect("tool.start worker op")
    }

    #[test]
    #[ignore = "builds and installs the real tarpi-tool-call plugin; run explicitly"]
    fn real_tarpi_tool_call_plugin_matches_legacy_definitions_and_results_across_formats() {
        let temp = std::env::temp_dir().join(format!(
            "tarpi-toolcall-integration-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        let services = Arc::new(crate::services::Services::new_at(crate::config::StorageRoot::for_root(temp.clone())).unwrap());
        let plugins_dir = services.plugins.dir().to_path_buf();

        let local = std::env::var("TARPI_TOOLCALL_REPO").ok().or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| format!("{h}/Dev/projects/tarpi-plugins"))
                .filter(|p| std::path::Path::new(p).exists())
        });
        let repo = match local {
            Some(path) => format!("file://{path}"),
            None => "https://github.com/qxb3/tarpi-plugins".to_string(),
        };
        let opts = InstallOptions { repo, rev: None, disabled: false, replace: false, prebuilt: false };
        let cloned = clone_plugin_repo(&plugins_dir, &opts, &mut |_| {})
            .expect("clone tarpi-plugins collection");
        let members = match cloned.manifest() {
            RepoManifestInfo::Group { members, .. } => members.clone(),
            RepoManifestInfo::Plugin(_) => panic!("expected grouped repository"),
        };
        let member = members
            .iter()
            .find(|m| m.path == "tarpi-tool-call")
            .expect("tarpi-tool-call member");
        let outcome = install_cloned_plugin(
            &cloned,
            Some(&member.path),
            &member.manifest,
            &opts,
            &mut |_| {},
        )
        .expect("install real tarpi-tool-call plugin");
        assert_eq!(outcome.id, "dev.qxb3.tarpi-tool-call");
        assert_eq!(load_plugin_runtime(&services), ());

        // Definitions match the legacy specs exactly and originate from the real plugin.
        let defs = active_tool_defs(&services);
        let legacy = crate::tools::specs();
        assert_eq!(defs.len(), 8, "eight plugin tools: {defs:?}");
        assert_eq!(legacy.len(), 8);
        for l in &legacy {
            let p = defs.iter().find(|d| d.name == l.name).unwrap_or_else(|| panic!("plugin missing tool {}", l.name));
            assert_eq!(p.origin.as_deref(), Some("dev.qxb3.tarpi-tool-call"));
            assert_eq!(p.description, l.description);
            assert_eq!(p.parameters, l.parameters);
            assert_eq!(p.input_capable, l.name == crate::tools::ASK);
        }
        let specs: Vec<ToolSpec> = legacy
            .iter()
            .map(|l| defs.iter().find(|d| d.name == l.name).unwrap().to_spec())
            .collect();

        let mut character = crate::character::Character::default();
        character.name = "Tarpi".into();
        character.description = "A // comment\nfriend".into();
        character.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [
                {"keys": ["dragon"], "content": "Dragons hoard gold.", "comment": "Dragon lore"},
                {"keys": ["gold"], "content": "Gold is shiny.", "comment": "Gold lore"}
            ]}
        }));
        let history = vec![
            crate::chat::user_message("Bob", "Tell me about the dragon"),
            crate::chat::assistant_message("Tarpi", "It guards gold", "m", "t", "t"),
        ];
        let legacy_ctx = crate::tools::ToolContext::new("Bob", &character, &history);
        let plugin_ctx = json!({
            "character": {
                "name": "Tarpi",
                "description": "A // comment\nfriend",
                "alternate_greetings": []
            },
            "history": [
                {"name": "Bob", "is_user": true, "mes": "Tell me about the dragon"},
                {"name": "Tarpi", "is_user": false, "mes": "It guards gold"}
            ],
            "lorebooks": [{"source": "card", "entries": [
                {"title": "Dragon lore", "keys": ["dragon"], "secondary": [], "content": "Dragons hoard gold."},
                {"title": "Gold lore", "keys": ["gold"], "secondary": [], "content": "Gold is shiny."}
            ]}],
            "user_name": "Bob"
        });

        let cases: Vec<(&str, Value)> = vec![
            ("roll_dice", json!({"formula":"1d1"})),
            ("random_choice", json!({"options":["only"],"count":1})),
            ("tarot_draw", json!({"count":1,"allow_reversed":false})),
            ("search_chat", json!({"query":"dragon","limit":5})),
            ("search_lorebook", json!({"query":"gold","limit":5})),
            ("character_info", json!({"field":"description"})),
            ("get_time", json!({})),
        ];
        let mut plugin_results: Vec<(String, Value)> = Vec::new();
        for (name, args) in &cases {
            let call = ToolCall::new(format!("call_{name}"), *name, args.to_string());
            let legacy_res = crate::tools::execute(&call, &legacy_ctx);
            let plugin_val = plugin_worker(&services, &call, args, &plugin_ctx);
            assert_eq!(plugin_val.get("step").and_then(|v| v.as_str()), Some("done"), "{name}: {plugin_val}");
            let plugin_content = match plugin_val.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            let plugin_err = plugin_val.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
            assert_eq!(plugin_err, legacy_res.is_error, "{name}");
            match *name {
                "roll_dice" | "random_choice" | "character_info" => {
                    assert_eq!(plugin_content, legacy_res.content, "exact legacy parity for {name}");
                }
                "search_chat" | "search_lorebook" => {
                    // Compare normalized JSON result sets (order/source metadata may differ).
                    let pv: Value = serde_json::from_str(&plugin_content).unwrap();
                    let lv: Value = serde_json::from_str(&legacy_res.content).unwrap();
                    let pm = pv["matches"].as_array().unwrap();
                    let lm = lv["matches"].as_array().unwrap();
                    assert!(!pm.is_empty() && !lm.is_empty(), "{name}: plugin={pm:?} legacy={lm:?} raw_plugin={plugin_content} raw_legacy={}", legacy_res.content);
                    for (p, l) in pm.iter().zip(lm.iter()) {
                        if name == &"search_chat" {
                            assert_eq!(p["speaker"], l["speaker"], "{name}: {p} vs {l}");
                            assert_eq!(p["message_index"], l["message_index"]);
                        } else {
                            assert_eq!(p["title"], l["title"]);
                            assert_eq!(p["content"], l["content"]);
                        }
                    }
                }
                "tarot_draw" => {
                    let pv: Value = serde_json::from_str(&plugin_content).unwrap();
                    let lv: Value = serde_json::from_str(&legacy_res.content).unwrap();
                    assert_eq!(pv["cards"].as_array().unwrap().len(), 1);
                    assert_eq!(lv["cards"].as_array().unwrap().len(), 1);
                    assert!(pv["cards"][0]["orientation"].is_string());
                }
                "get_time" => {
                    let pv: Value = serde_json::from_str(&plugin_content).unwrap();
                    let lv: Value = serde_json::from_str(&legacy_res.content).unwrap();
                    for k in ["utc", "local", "unix"] {
                        assert!(pv.get(k).is_some(), "plugin get_time key {k}: {pv}");
                        assert!(lv.get(k).is_some(), "legacy get_time key {k}: {lv}");
                    }
                }
                _ => {}
            }
            plugin_results.push(((*name).to_string(), plugin_val));
        }
        // Interactive ask: legacy parse matches plugin input step, and resume returns the answer.
        let ask_call = ToolCall::new("call_ask", crate::tools::ASK, json!({
            "title":"Pick","question":"Which?","choices":["A","B"],"allow_custom":true
        }).to_string());
        let legacy_ask = crate::tools::execute(&ask_call, &legacy_ctx);
        assert!(legacy_ask.is_error);
        assert!(crate::tools::parse_ask_request(&ask_call).is_ok());
        let ask = plugin_worker(&services, &ask_call, &json!({"title":"Pick","question":"Which?","choices":["A","B"],"allow_custom":true}), &plugin_ctx);
        assert_eq!(ask["step"], "input");
        let token = ask["token"].as_str().unwrap().to_string();
        {
            let rt = services.plugin_runtime().unwrap();
            let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
            let resumed = g.runtime.worker_call(
                "dev.qxb3.tarpi-tool-call",
                "tool.resume",
                json!({"token":token,"answer":"B","custom":false}),
                Some(10_000),
            ).unwrap();
            assert_eq!(resumed["step"], "done");
            assert_eq!(resumed["is_error"], false);
            assert!(resumed["content"].as_str().unwrap().contains('B'));
        }

        // Definitions and results encode cleanly through all three provider formats.
        let mut c_openai = Connection::new("openai_cloud", "t").unwrap();
        c_openai.url = "https://example.invalid/v1".into();
        c_openai.api_key = "k".into();
        c_openai.set("model", json!("m"));
        let mut c_anth = Connection::new("anthropic", "t").unwrap();
        c_anth.url = "https://example.invalid/v1".into();
        c_anth.api_key = "k".into();
        c_anth.set("model", json!("m"));
        let mut c_gem = Connection::new("gemini", "t").unwrap();
        c_gem.url = "https://example.invalid/v1".into();
        c_gem.api_key = "k".into();
        c_gem.set("model", json!("m"));
        let sample_msgs = vec![
            ChatMsg { role: "user".into(), content: "go".into(), name: None, tool_calls: vec![], tool_call_id: None, tool_name: None, tool_error: false, attachments: vec![], local_media_trusted: false },
            ChatMsg { role: "assistant".into(), content: String::new(), name: None, tool_calls: vec![ToolCall::new("c1", "roll_dice", r#"{"formula":"1d1"}"#)], tool_call_id: None, tool_name: None, tool_error: false, attachments: vec![], local_media_trusted: false },
            ChatMsg { role: "tool".into(), content: plugin_results[0].1["content"].as_str().unwrap().to_string(), name: None, tool_calls: vec![], tool_call_id: Some("c1".into()), tool_name: Some("roll_dice".into()), tool_error: false, attachments: vec![], local_media_trusted: false },
        ];
        // Every plugin result also encodes/parses under all three providers.
        for (name, val) in &plugin_results {
            let content = val["content"].as_str().unwrap().to_string();
            let args = cases.iter().find(|(n, _)| n == name).unwrap().1.clone();
            let call = ToolCall::new("cx", name.clone(), args.to_string());
            let msgs = vec![
                ChatMsg { role: "user".into(), content: "go".into(), name: None, tool_calls: vec![], tool_call_id: None, tool_name: None, tool_error: false, attachments: vec![], local_media_trusted: false },
                ChatMsg { role: "assistant".into(), content: String::new(), name: None, tool_calls: vec![call.clone()], tool_call_id: None, tool_name: None, tool_error: false, attachments: vec![], local_media_trusted: false },
                ChatMsg { role: "tool".into(), content: content.clone(), name: None, tool_calls: vec![], tool_call_id: Some("cx".into()), tool_name: Some(name.clone()), tool_error: false, attachments: vec![], local_media_trusted: false },
            ];
            let req = crate::conn::build_request_with_tools(&c_openai, "", &msgs, &[], &specs).unwrap();
            assert!(req.body["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool" && m["content"].as_str() == Some(content.as_str())), "openai result {name}");
            let req = crate::conn::build_request_with_tools(&c_anth, "", &msgs, &[], &specs).unwrap();
            assert!(req.body["messages"].as_array().unwrap().iter().flat_map(|m| m["content"].as_array().cloned().unwrap_or_default()).any(|b| b["type"] == "tool_result" && b["content"].as_str() == Some(content.as_str())), "anthropic result {name}");
            let req = crate::conn::build_request_with_tools(&c_gem, "", &msgs, &[], &specs).unwrap();
            assert!(req.body["contents"].as_array().unwrap().iter().flat_map(|c| c["parts"].as_array().cloned().unwrap_or_default()).any(|p| p.get("functionResponse").is_some()), "gemini result {name}");
            // Provider parsers round-trip the plugin call shape.
            let parsed = crate::tools::parse_openai_tool_calls(&json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"cx","type":"function","function":{"name":name,"arguments":args.to_string()}}]}}]}));
            assert_eq!(parsed.len(), 1);
        }
        let open = crate::conn::build_request_with_tools(&c_openai, "", &sample_msgs, &[], &specs).unwrap();
        assert_eq!(open.body["tools"].as_array().unwrap().len(), 8);
        assert_eq!(open.body["tools"][0]["function"]["name"], "roll_dice");
        assert!(open.body["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool" && m["content"].as_str().unwrap().contains("\"total\"")));
        let anth = crate::conn::build_request_with_tools(&c_anth, "", &sample_msgs, &[], &specs).unwrap();
        assert_eq!(anth.body["tools"].as_array().unwrap().len(), 8);
        assert_eq!(anth.body["tools"][0]["name"], "roll_dice");
        let gem = crate::conn::build_request_with_tools(&c_gem, "", &sample_msgs, &[], &specs).unwrap();
        assert_eq!(gem.body["tools"][0]["functionDeclarations"].as_array().unwrap().len(), 8);
        assert_eq!(gem.body["tools"][0]["functionDeclarations"][0]["name"], "roll_dice");
        for (name, _res) in &cases {
            let _ = name;
        }
        // Drop runtime before removing temp dir.
        if let Some(rt) = services.plugin_runtime() {
            rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    fn load_plugin_runtime(services: &Arc<crate::services::Services>) -> () {
        let ps = Arc::new(std::sync::Mutex::new(
            crate::plugins::session::PluginSession::new(services.clone(), None),
        ));
        services.set_plugin_runtime(ps);
        let rt = services.plugin_runtime().unwrap();
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(g.runtime.active_plugin_count(), 1, "real plugin loaded: {:?}", g.runtime.load_errors());
        assert!(g.runtime.load_errors().is_empty(), "{:?}", g.runtime.load_errors());
    }
}
