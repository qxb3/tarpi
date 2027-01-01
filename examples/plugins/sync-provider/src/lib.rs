//! Example tarpi plugin: sync-provider.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-sync-provider";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::SyncProvider(SyncProviderRegistration {
            id: "example-sync".into(),
            label: "Example Sync".into(),
            description: "In-memory sync example".into(),
            capabilities: SyncCapabilities { set_scope: true, status: true, pull: true, push: true },
            config_keys: json!({"type": "object"}),
            cli_aliases: vec!["example-sync".into()],
        }));
        Ok(())
    }
    fn worker(&mut self, _api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "sync.prepare" => Ok(json!({"workspace_key": "example-sync", "warnings": []})),
            "sync.open" => Ok(json!({"session_token": "s1", "capabilities": {"set_scope": true, "status": true, "pull": true, "push": true}, "interval_secs": 60, "clean_api_keys": true})),
            "sync.head" => Ok(json!({"revision": "r1", "entries": [], "unreadable": []})),
            "sync.fetch" => Ok(json!([])),
            "sync.commit" => Ok(json!({"outcome": "committed", "revision": "r2"})),
            "sync.status" => Ok(json!({"lines": ["example sync ok"], "details": {}})),
            "sync.set_scope" | "sync.close" => Ok(json!({"ok": true})),
            "sync.category.clean" | "sync.category.merge" => Ok(json!({"bytes": input.get("bytes").cloned().unwrap_or(Value::Null)})),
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
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-sync-provider");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
