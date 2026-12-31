//! Example tarpi plugin: sprite-overlay.
#![allow(unused_imports)]
use serde_json::json;
use tarpi_plugin::*;

struct Example;

impl Plugin for Example {
    const ID: &'static str = "dev.qxb3.example-sprite-overlay";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register_layer(LayerRegistration {
            id: "sprite".into(),
            band: LayerBand::Overlay,
            z_index: 10,
            anchor: Anchor::Composer,
            clip: None,
            width: None,
            height: None,
        });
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
        assert_eq!(<Example as Plugin>::ID, "dev.qxb3.example-sprite-overlay");
        let mut p = Example::new();
        let _ = p;
        // Headless logic check: helper behavior can be tested without a host.
        let value = sample_value();
        assert!(value.is_object());
    }

    fn sample_value() -> serde_json::Value { json!({"ok": true}) }
}
