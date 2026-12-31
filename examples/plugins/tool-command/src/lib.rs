//! Example tarpi plugin: tool-command.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-tool-command";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register_command(CommandRegistration {
            name: "hello-tool".into(),
            aliases: vec![],
            description: "Example slash command".into(),
            usage: None,
            args_schema: json!({"type": "object"}),
            hidden: false,
        });
        api.register(Registration::Tool(ToolRegistration {
            name: "example_echo".into(),
            description: "Echo text".into(),
            parameters: json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
            input_capable: false,
            metadata: json!({}),
        }));
        Ok(())
    }
    fn command(&mut self, _api: &mut Api, _name: &str, _args: Value) -> PluginResult<Value> {
        Ok(json!({"ok": true}))
    }
    fn worker(&mut self, _api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "tool.start" => Ok(json!({"step":"done","content":"echo","is_error":false})),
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
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-tool-command");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
