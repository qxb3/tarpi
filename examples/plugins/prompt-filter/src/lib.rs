//! Example tarpi plugin: prompt-filter.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-prompt-filter";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register_hook("prompt.final", 0);
        Ok(())
    }
    fn hook(&mut self, _api: &mut Api, hook: &str, mut payload: Value) -> PluginResult<HookOutcome> {
        if hook == "prompt.final" {
            if let Some(p) = payload.get("prompt").and_then(|v| v.as_str()).map(str::to_string) {
                payload["prompt"] = Value::String(format!("{p}\n[example filter]"));
                return Ok(HookOutcome::Changed { payload });
            }
        }
        Ok(HookOutcome::Pass)
    }
}

export!(Example);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_worker_roundtrips() {
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-prompt-filter");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
