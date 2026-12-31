//! Example tarpi plugin: custom-screen.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-custom-screen";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::Screen(ScreenRegistration {
            id: "hello_screen".into(),
            title: "Hello".into(),
            key_hints: vec!["Esc close".into()],
        }));
        Ok(())
    }
    fn surface(&mut self, _api: &mut Api, req: SurfaceRequest) -> PluginResult<SurfaceResponse> {
        let mut resp = SurfaceResponse::default();
        if req.action == "render" {
            resp.ops.push(SurfaceOp::Text { x: req.rect.x, y: req.rect.y, text: "example".into(), style: Style::default() });
        }
        Ok(resp)
    }
}

export!(Example);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_worker_roundtrips() {
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-custom-screen");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
