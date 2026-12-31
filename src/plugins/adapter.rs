//! Host bridge: plugin -> host calls are validated by lane, turned into a
//! queue of host effects/operations, and applied by the UI owner after the
//! callback returns. No plugin callback mutates `App` directly.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tarpi_plugin_host::HostBridge;
use tarpi_plugin_protocol::{
    error_code, OperationRequest, PluginError, PluginEvent, SettingsSchema,
    OPERATION_BATCH_CAP,
};

use crate::plugins::settings::PluginSettingsStore;
use crate::services::UiMsg;

#[derive(Debug)]
pub(crate) enum HostEffect {
    Status { message: String, error: bool },
    SetInput(String),
    Clipboard(String),
    ClearScreen,
    SetMouse(bool),
    WriteBytes(Vec<u8>),
    OpenScreen(String),
    CloseScreen,
    OpenModal(String),
    CloseModal,
}

#[derive(Debug)]
pub(crate) enum HostCommand {
    Op {
        request_id: String,
        name: String,
        input: Value,
    },
    Batch {
        batch_id: String,
        ops: Vec<(String, OperationRequest)>,
    },
    Effect(HostEffect),
    Redraw,
    SettingsChanged {
        plugin_id: String,
        key: String,
        value: Value,
    },
    Emit {
        topic: String,
        plugin_id: Option<String>,
        payload: Value,
    },
    ServiceCall {
        request_id: String,
        plugin_id: String,
        service: String,
        method: String,
        params: Value,
    },
}

pub(crate) struct AppBridge {
    pub plugins_dir: PathBuf,
    pub settings: Arc<PluginSettingsStore>,
    commands: Mutex<Vec<HostCommand>>,
    schemas: RwLock<HashMap<String, SettingsSchema>>,
    snapshot: RwLock<Map<String, Value>>,
    inbox: Mutex<Option<tokio::sync::mpsc::Sender<UiMsg>>>,
    posted: Mutex<Vec<PluginEvent>>,
    seq: AtomicU64,
    headless: RwLock<bool>,
}

impl AppBridge {
    pub fn new(plugins_dir: PathBuf, settings: Arc<PluginSettingsStore>) -> Self {
        Self {
            plugins_dir,
            settings,
            commands: Mutex::new(Vec::new()),
            schemas: RwLock::new(HashMap::new()),
            snapshot: RwLock::new(Map::new()),
            inbox: Mutex::new(None),
            posted: Mutex::new(Vec::new()),
            seq: AtomicU64::new(1),
            headless: RwLock::new(false),
        }
    }

    pub fn set_inbox(&self, tx: tokio::sync::mpsc::Sender<UiMsg>) {
        *self.inbox.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn set_headless(&self, headless: bool) {
        *self.headless.write().unwrap_or_else(|e| e.into_inner()) = headless;
    }

    pub fn update_schemas(&self, schemas: Vec<SettingsSchema>) {
        let mut map = self.schemas.write().unwrap_or_else(|e| e.into_inner());
        map.clear();
        for s in schemas {
            map.insert(s.plugin_id.clone(), s);
        }
    }

    pub fn schema_for(&self, plugin_id: &str) -> Option<SettingsSchema> {
        self.schemas
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .cloned()
    }

    pub fn publish_snapshot(&self, map: Map<String, Value>) {
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = map;
    }

    pub fn snapshot_value(&self, domain: &str, path: Option<&str>) -> Value {
        let guard = self.snapshot.read().unwrap_or_else(|e| e.into_inner());
        let mut v = guard.get(domain).cloned().unwrap_or(Value::Null);
        if let Some(path) = path {
            for part in path.split('.').filter(|p| !p.is_empty()) {
                let next = if let Ok(i) = part.parse::<usize>() {
                    v.get(i).cloned()
                } else {
                    v.get(part).cloned()
                };
                match next {
                    Some(n) => v = n,
                    None => return Value::Null,
                }
            }
        }
        v
    }

    pub fn take_commands(&self) -> Vec<HostCommand> {
        std::mem::take(&mut *self.commands.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn take_posted(&self) -> Vec<PluginEvent> {
        std::mem::take(&mut *self.posted.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn wake_ui(&self) {
        if let Some(tx) = self
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.try_send(UiMsg::Plugin(crate::plugins::PluginUiMsg::Redraw));
        }
    }

    fn next_id(&self, prefix: &str) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{n}")
    }

    fn push(&self, cmd: HostCommand) {
        self.commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cmd);
    }

    fn wrong_thread(&self, lane: &str, method: &str) -> PluginError {
        PluginError::new(
            error_code::WRONG_THREAD,
            format!(
                "host method `{method}` is not available from the {lane} lane; use a UI callback, a worker op, or post_event"
            ),
        )
    }
}

impl HostBridge for AppBridge {
    fn call(
        &self,
        plugin_id: &str,
        lane: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginError> {
        // Worker ops and arbitrary background threads may only ask for
        // asynchronous service calls; every stateful/read/queue/UI call is
        // rejected with a typed wrong_thread error.
        if lane != "ui" && method != "service.call" && method != "log" {
            return Err(self.wrong_thread(lane, method));
        }
        if method.starts_with("ui.")
            && *self.headless.read().unwrap_or_else(|e| e.into_inner())
        {
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                format!("host method `{method}` is unavailable in headless mode"),
            ));
        }
        match method {
            "log" => Ok(Value::Null),
            "read" => {
                let domain = params
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("app");
                let path = params
                    .get("params")
                    .and_then(|p| p.get("path"))
                    .and_then(|v| v.as_str());
                Ok(self.snapshot_value(domain, path))
            }
            "operation.queue" | "operation.invoke" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    return Err(PluginError::new(
                        error_code::INVALID_REQUEST,
                        "operation name is required",
                    ));
                }
                let input = params.get("input").cloned().unwrap_or(Value::Null);
                let request_id = self.next_id("op");
                self.push(HostCommand::Op {
                    request_id: request_id.clone(),
                    name,
                    input,
                });
                self.wake_ui();
                Ok(json!({"request_id": request_id, "queued": true}))
            }
            "operation.batch" => {
                let ops: Vec<OperationRequest> =
                    serde_json::from_value(params.get("operations").cloned().unwrap_or(json!([])))
                        .map_err(|e| {
                            PluginError::new(
                                error_code::INVALID_REQUEST,
                                format!("invalid operation batch: {e}"),
                            )
                        })?;
                if ops.len() > OPERATION_BATCH_CAP {
                    return Err(PluginError::new(
                        error_code::INVALID_REQUEST,
                        format!("operation batch exceeds {OPERATION_BATCH_CAP} entries"),
                    ));
                }
                let batch_id = self.next_id("batch");
                let ops = ops
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut op)| {
                        if op.id.is_none() {
                            op.id = Some(format!("{batch_id}-{i}"));
                        }
                        (op.id.clone().unwrap_or_else(|| format!("{batch_id}-{i}")), op)
                    })
                    .collect();
                self.push(HostCommand::Batch {
                    batch_id: batch_id.clone(),
                    ops,
                });
                self.wake_ui();
                Ok(json!({"request_id": batch_id, "queued": true}))
            }
            "event.emit" => {
                let topic = params
                    .get("topic")
                    .and_then(|v| v.as_str())
                    .unwrap_or("plugin.event")
                    .to_string();
                let payload = params.get("payload").cloned().unwrap_or(Value::Null);
                self.push(HostCommand::Emit {
                    topic,
                    plugin_id: Some(plugin_id.to_string()),
                    payload,
                });
                Ok(json!({"queued": true}))
            }
            "settings.get" => {
                let key = params
                    .get("key")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        PluginError::new(error_code::INVALID_REQUEST, "setting key is required")
                    })?;
                let schema = self.schema_for(plugin_id);
                self.settings
                    .get(plugin_id, schema.as_ref(), key)
                    .map_err(|e| e)
            }
            "settings.set" => {
                let key = params
                    .get("key")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        PluginError::new(error_code::INVALID_REQUEST, "setting key is required")
                    })?
                    .to_string();
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                let schema = self.schema_for(plugin_id);
                let stored = self.settings.set(plugin_id, schema.as_ref(), &key, value)?;
                self.push(HostCommand::SettingsChanged {
                    plugin_id: plugin_id.to_string(),
                    key,
                    value: stored.clone(),
                });
                self.wake_ui();
                Ok(stored)
            }
            "ui.redraw" => {
                self.push(HostCommand::Redraw);
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.status" => {
                let message = params
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let error = params
                    .get("error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.push(HostCommand::Effect(HostEffect::Status { message, error }));
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.set_input" => {
                let text = params
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.push(HostCommand::Effect(HostEffect::SetInput(text)));
                Ok(json!({"queued": true}))
            }
            "ui.effect" => {
                let kind = params.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let effect = match kind {
                    "status" => HostEffect::Status {
                        message: params
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        error: params
                            .get("error")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    },
                    "clipboard" | "copy_clipboard" => HostEffect::Clipboard(
                        params
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "clear" | "clear_screen" => HostEffect::ClearScreen,
                    "mouse" | "set_mouse" => HostEffect::SetMouse(
                        params.get("on").and_then(|v| v.as_bool()).unwrap_or(true),
                    ),
                    "write_bytes" => HostEffect::WriteBytes(
                        params
                            .get("bytes")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_u64().map(|n| n as u8))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    ),
                    "redraw" => {
                        self.push(HostCommand::Redraw);
                        self.wake_ui();
                        return Ok(json!({"queued": true}));
                    }
                    "open_screen" => HostEffect::OpenScreen(
                        params
                            .get("screen")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "close_screen" => HostEffect::CloseScreen,
                    "open_modal" => HostEffect::OpenModal(
                        params
                            .get("modal")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "close_modal" => HostEffect::CloseModal,
                    other => {
                        return Err(PluginError::new(
                            error_code::INVALID_REQUEST,
                            format!("unknown effect `{other}`"),
                        ))
                    }
                };
                self.push(HostCommand::Effect(effect));
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.open_screen" => {
                let screen = params
                    .get("screen")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.push(HostCommand::Effect(HostEffect::OpenScreen(screen)));
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.close_screen" => {
                self.push(HostCommand::Effect(HostEffect::CloseScreen));
                Ok(json!({"queued": true}))
            }
            "ui.open_modal" => {
                let modal = params
                    .get("modal")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.push(HostCommand::Effect(HostEffect::OpenModal(modal)));
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.close_modal" => {
                self.push(HostCommand::Effect(HostEffect::CloseModal));
                self.wake_ui();
                Ok(json!({"queued": true}))
            }
            "ui.set_mouse" => {
                let on = params.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
                self.push(HostCommand::Effect(HostEffect::SetMouse(on)));
                Ok(json!({"queued": true}))
            }
            "service.call" => {
                let service = params
                    .get("service")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let method = params
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let call_params = params.get("params").cloned().unwrap_or(Value::Null);
                let request_id = self.next_id("svc");
                self.push(HostCommand::ServiceCall {
                    request_id: request_id.clone(),
                    plugin_id: plugin_id.to_string(),
                    service,
                    method,
                    params: call_params,
                });
                Ok(json!({"request_id": request_id, "queued": true}))
            }
            "stateful_ping" => Ok(json!({"pong": true})),
            other => Err(PluginError::new(
                error_code::UNKNOWN_METHOD,
                format!("unknown host method `{other}`"),
            )),
        }
    }

    fn post_event(&self, plugin_id: &str, mut event: PluginEvent) {
        if event.plugin_id.is_none() {
            event.plugin_id = Some(plugin_id.to_string());
        }
        let sent = if let Some(tx) = self
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            tx.try_send(UiMsg::Plugin(crate::plugins::PluginUiMsg::Event(event.clone())))
                .is_ok()
        } else {
            false
        };
        if !sent {
            self.posted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(event);
            self.wake_ui();
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> (Arc<AppBridge>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-adapter-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(PluginSettingsStore::new(dir.clone()));
        (Arc::new(AppBridge::new(dir.clone(), settings)), dir)
    }

    #[test]
    fn wrong_thread_headless_and_host_command_queue_contract() {
        let (b, dir) = bridge();
        // Worker lane may log but not call stateful UI/read/queue methods.
        assert!(b.call("org.example.x", "worker", "log", json!({"message":"x"})).is_ok());
        let err = b
            .call("org.example.x", "worker", "ui.status", json!({"message":"no"}))
            .unwrap_err();
        assert_eq!(err.code, error_code::WRONG_THREAD);
        let err = b
            .call("org.example.x", "worker", "read", json!({"domain":"app"}))
            .unwrap_err();
        assert_eq!(err.code, error_code::WRONG_THREAD);

        // UI lane queues ordered host commands and returns request ids.
        let queued = b
            .call(
                "org.example.x",
                "ui",
                "operation.batch",
                json!({"operations":[
                    {"id":"a","name":"ui.set_input","input":{"text":"one"}},
                    {"id":"b","name":"ui.set_input","input":{"text":"two"}}
                ]}),
            )
            .unwrap();
        assert_eq!(queued["queued"], true);
        let cmds = b.take_commands();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            HostCommand::Batch { ops, .. } => {
                assert_eq!(ops.len(), 2);
                assert_eq!(ops[0].1.name, "ui.set_input");
                assert_eq!(ops[1].0, "b");
            }
            other => panic!("expected batch, got {other:?}"),
        }
        let one = b
            .call("org.example.x", "ui", "operation.invoke", json!({"name":"ui.status","input":{"message":"ok"}}))
            .unwrap();
        assert!(one["request_id"].as_str().unwrap().starts_with("op-"));
        assert!(matches!(b.take_commands().as_slice(), [HostCommand::Op { .. }]));

        // Event emit and service call queue through the bridge.
        b.call("org.example.x", "ui", "event.emit", json!({"topic":"t","payload":{"v":1}})).unwrap();
        assert!(matches!(b.take_commands().as_slice(), [HostCommand::Emit { topic, .. }] if topic == "t"));
        b.call(
            "org.example.x",
            "ui",
            "service.call",
            json!({"service":"echo","method":"echo","params":{"a":1}}),
        )
        .unwrap();
        assert!(matches!(b.take_commands().as_slice(), [HostCommand::ServiceCall { .. }]));

        // Headless sessions reject UI effects with unavailable.
        b.set_headless(true);
        let err = b
            .call("org.example.x", "ui", "ui.redraw", json!({}))
            .unwrap_err();
        assert_eq!(err.code, error_code::UNAVAILABLE);
        b.set_headless(false);

        // Thread-safe posted events drain without loss/order changes.
        for i in 0..3 {
            b.post_event(
                "org.example.x",
                PluginEvent {
                    topic: "posted".into(),
                    plugin_id: Some("org.example.x".into()),
                    payload: json!(i),
                    request_id: None,
                },
            );
        }
        let posted = b.take_posted();
        assert_eq!(posted.len(), 3);
        assert_eq!(posted[0].payload, json!(0));
        assert_eq!(posted[2].payload, json!(2));

        // Settings round-trip via schema validation + mask.
        let schema = SettingsSchema {
            plugin_id: "org.example.x".into(),
            fields: vec![tarpi_plugin_protocol::SettingField {
                key: "secret".into(),
                label: "Secret".into(),
                description: String::new(),
                kind: tarpi_plugin_protocol::SettingKind::Secret,
                default: json!(""),
                secret: true,
                options: vec![],
                fields: vec![],
            }],
        };
        b.update_schemas(vec![schema]);
        b.call("org.example.x", "ui", "settings.set", json!({"key":"secret","value":"tok"})).unwrap();
        assert_eq!(b.call("org.example.x", "ui", "settings.get", json!({"key":"secret"})).unwrap(), json!("tok"));
        assert!(matches!(b.take_commands().as_slice(), [HostCommand::SettingsChanged { .. }]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
