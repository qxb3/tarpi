//! Built-in placeholder provider profile for plugin generation backends.
//! Requests and stream events for `kind: plugin` are driven by the plugin
//! backend SPI (`src/plugins/backend.rs`), not by the HTTP provider loop.

use super::{Info, ParamDef, ParamKind, Piece, Provider};
use serde_json::{json, Map, Value};

pub struct PluginBackend;

impl Provider for PluginBackend {
    fn kind(&self) -> &'static str {
        "plugin"
    }
    fn label(&self) -> &'static str {
        "Plugin backend (native plugin)"
    }
    fn default_url(&self) -> &'static str {
        ""
    }
    fn textgen_type(&self) -> &'static str {
        crate::textgen::CHAT_TYPE
    }
    fn params(&self) -> Vec<ParamDef> {
        vec![
            ParamDef {
                key: "backend",
                label: "Plugin backend id",
                group: "Plugin backend",
                help: "Generation backend provider id registered by an enabled plugin",
                kind: ParamKind::Text { default: "" },
            },
            ParamDef {
                key: "model",
                label: "Model",
                group: "Plugin backend",
                help: "Model id sent to the plugin backend",
                kind: ParamKind::Text { default: "" },
            },
            ParamDef {
                key: "max_context",
                label: "Context size",
                group: "Plugin backend",
                help: "Maximum context tokens used when trimming history",
                kind: ParamKind::Number { default: 4096 },
            },
            ParamDef {
                key: "amount_gen",
                label: "Reply tokens",
                group: "Plugin backend",
                help: "Maximum reply tokens",
                kind: ParamKind::Number { default: 512 },
            },
        ]
    }
    fn limits(&self, params: &Map<String, Value>) -> (i64, i64) {
        let get = |k: &str, d: i64| params.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        (get("max_context", 4096).max(256), get("amount_gen", 512).max(1))
    }
    fn streaming(&self, _params: &Map<String, Value>) -> bool {
        true
    }
    fn generate_path(&self) -> &'static str {
        ""
    }
    fn uses_chat_messages(&self) -> bool {
        true
    }
    fn supports_tools(&self) -> bool {
        true
    }
    fn build_body(&self, _params: &Map<String, Value>, prompt: &str, stop: &[String]) -> Value {
        json!({"prompt": prompt, "stop": stop})
    }
    fn build_chat_body(
        &self,
        _params: &Map<String, Value>,
        messages: &[crate::prompt::ChatMsg],
        stop: &[String],
    ) -> Value {
        let msgs: Vec<Value> = messages
            .iter()
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        json!({"messages": msgs, "stop": stop})
    }
    fn parse_stream_line(&self, _line: &str) -> Piece {
        Piece::Skip
    }
    fn parse_full(&self, _body: &Value) -> Option<String> {
        None
    }
    fn error_in(&self, body: &Value) -> Option<String> {
        body.get("error")
            .and_then(|e| e.as_str().or_else(|| e.get("message").and_then(|m| m.as_str())))
            .map(str::to_string)
    }
    fn info_paths(&self) -> &'static [&'static str] {
        &[]
    }
    fn parse_info(&self, _body: &Value, params: &Map<String, Value>) -> Info {
        Info {
            model: params
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            n_ctx: params.get("max_context").and_then(|v| v.as_i64()),
        }
    }
    fn tokenize_request(&self, text: &str) -> (&'static str, Value) {
        ("", json!({"text": text}))
    }
    fn parse_token_count(&self, _body: &Value) -> Option<usize> {
        None
    }
    fn tokenizes(&self, _params: &Map<String, Value>) -> bool {
        false
    }
}
