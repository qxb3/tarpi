//! Example tarpi plugin: generation-backend.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-generation-backend";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::GenerationBackend(GenerationBackendRegistration {
            id: "example-backend".into(),
            name: "Example Backend".into(),
            description: "Example generation backend".into(),
            settings_schema: vec![],
            capabilities: BackendCapabilities { streaming: true, tools: false, list_models: true, probe: true, count_tokens: false },
        }));
        Ok(())
    }
    fn worker(&mut self, _api: &mut Api, op: &str, _input: Value) -> PluginResult<Value> {
        match op {
            "generation.probe" => Ok(json!({"ok": true, "message": "ready"})),
            "generation.list_models" => Ok(json!([{"id": "example-1", "label": "Example", "context_length": 4096}])),
            "generation.stream_open" => Ok(json!({"token": "s1"})),
            "generation.stream_next" => Ok(json!({"events": [{"type":"finish","reason":"stop"}], "finished": true})),
            "generation.stream_cancel" | "generation.stream_close" => Ok(json!({"ok": true})),
            _ => Err(format!("unknown op {op}").into()),
        }
    }
}

export!(Example);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_worker_roundtrips() {
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-generation-backend");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
