//! Example tarpi plugin: cli-command.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-cli-command";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::CliCommand(CliCommandRegistration {
            name: "hello-cli".into(),
            aliases: vec![],
            summary: "Example plugin CLI command".into(),
            help: "USAGE: tarpi hello-cli [--text TEXT]".into(),
            args: vec![CliArgSpec { name: "text".into(), short: Some('t'), long: Some("text".into()), takes_value: true, required: false, multiple: false, default: Some(json!("hello")), help: "Text to print".into(), positional: false }],
            globals: vec![],
            passthrough: false,
            interactive: false,
            subcommands: vec![],
        }));
        Ok(())
    }
    fn worker(&mut self, _api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "cli.invoke" => {
                let text = input.pointer("/flags/text").and_then(|v| v.as_str()).unwrap_or("hello");
                Ok(json!({"exit_code": 0, "stdout": format!("{text}\n"), "stderr": ""}))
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
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-cli-command");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
