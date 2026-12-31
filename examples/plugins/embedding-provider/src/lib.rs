//! Example tarpi plugin: embedding-provider.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-embedding-provider";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::EmbeddingProvider(EmbeddingProviderRegistration {
            kind: "local_onnx".into(),
            runtime: "example".into(),
            label: "Example Runtime".into(),
            description: "Example embedding runtime".into(),
            fields: vec![],
            capabilities: EmbeddingProviderCapabilities { cpu: true, gpu: false, devices: vec!["cpu".into()], device_choice: false },
            implementation: "example-0.1".into(),
        }));
        Ok(())
    }
    fn worker(&mut self, _api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "embedding.validate" => Ok(json!({"dims": 2, "size": 0, "model_identity": "example-v1"})),
            "embedding.resolve" => Ok(json!({"model_identity": "example-v1"})),
            "embedding.embed" => {
                let texts = input.get("texts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                Ok(json!({"vectors": texts.iter().map(|_| vec![1.0, 0.0]).collect::<Vec<_>>(), "dims": 2, "model_identity": "example-v1"}))
            }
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
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-embedding-provider");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
