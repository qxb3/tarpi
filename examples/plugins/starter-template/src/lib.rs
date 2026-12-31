//! Starter template for a tarpi native plugin.
use serde_json::json;
use tarpi_plugin::*;

struct Starter;

impl Plugin for Starter {
    const ID: &'static str = "com.example.starter";
    const VERSION: &'static str = "0.1.0";
    fn new() -> Self { Self }
    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register_command(CommandRegistration {
            name: "starter".into(),
            aliases: vec![],
            description: "Say hello".into(),
            usage: None,
            args_schema: json!({"type": "object"}),
            hidden: false,
        });
        Ok(())
    }
    fn command(&mut self, _api: &mut Api, _name: &str, _args: Value) -> PluginResult<Value> {
        Ok(json!({"ok": true, "hello": "from starter"}))
    }
}

export!(Starter);

#[cfg(test)]
mod tests {
    #[test]
    fn id_is_stable() {
        use tarpi_plugin::Plugin;
        assert_eq!(<super::Starter as Plugin>::ID, "com.example.starter");
    }
}
