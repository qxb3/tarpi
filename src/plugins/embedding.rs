//! Embedding provider SPI host side: dynamic availability, provider identity,
//! and worker ops (`validate`, `resolve`, `embed`).

use serde_json::Value;
use tarpi_plugin_protocol::{
    EmbedBatchRequest, EmbedBatchResponse, EmbedResolveRequest, EmbedResolveResponse, EmbedText,
};

use crate::embeddings::{ConnectionKind, OnnxDevice, OnnxRuntime};
use crate::services::Services;

#[derive(Clone, Debug)]
pub struct ProviderHandle {
    pub plugin_id: String,
    pub runtime: String,
    pub provider_identity: String,
    pub model_identity: String,
    pub canonical_path: String,
    pub version: u64,
}

pub fn kind_wire(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::Api => "api",
        ConnectionKind::LocalM2v => "local_m2v",
        ConnectionKind::LocalOnnx => "local_onnx",
    }
}

pub fn runtime_wire(rt: OnnxRuntime) -> &'static str {
    match rt {
        OnnxRuntime::Tract => "tract",
        OnnxRuntime::Ort => "ort",
    }
}

#[derive(Clone, Debug)]
pub struct ActiveProvider {
    pub plugin_id: String,
    pub plugin_version: String,
    pub kind: String,
    pub runtime: String,
    pub implementation: String,
    pub capabilities: tarpi_plugin_protocol::EmbeddingProviderCapabilities,
}

impl ActiveProvider {
    pub fn identity(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.plugin_id, self.plugin_version, self.kind, self.runtime, self.implementation
        )
    }
}

pub fn active_providers(services: &Services) -> Vec<ActiveProvider> {
    let Some(rt) = services.plugin_runtime() else {
        return Vec::new();
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (idx, reg) in g.runtime.embedding_providers() {
        if let Some(slot) = g.runtime.slot_at(idx) {
            out.push(ActiveProvider {
                plugin_id: slot.entry.id.clone(),
                plugin_version: slot.entry.version.clone(),
                kind: reg.kind,
                runtime: reg.runtime,
                implementation: reg.implementation,
                capabilities: reg.capabilities,
            });
        }
    }
    out
}

/// Match a registered provider against a connection kind and optional
/// runtime. An empty provider runtime acts as a wildcard so single-runtime
/// kinds (for example LocalM2v) need not invent a runtime variant.
fn provider_matches(p: &ActiveProvider, kind: ConnectionKind, runtime: Option<OnnxRuntime>) -> bool {
    if p.kind != kind_wire(kind) {
        return false;
    }
    match runtime {
        None => true,
        Some(rt) => p.runtime.is_empty() || p.runtime == runtime_wire(rt),
    }
}

pub fn find_provider(
    services: &Services,
    kind: ConnectionKind,
    runtime: Option<OnnxRuntime>,
) -> Option<ActiveProvider> {
    if kind == ConnectionKind::Api {
        return None;
    }
    active_providers(services)
        .into_iter()
        .find(|p| provider_matches(p, kind, runtime))
}

pub fn kind_available(services: &Services, kind: ConnectionKind) -> bool {
    if kind == ConnectionKind::Api {
        return true;
    }
    let kw = kind_wire(kind);
    active_providers(services).iter().any(|p| p.kind == kw)
}

pub fn available_runtimes(services: &Services) -> Vec<OnnxRuntime> {
    let providers = active_providers(services);
    let mut out = Vec::new();
    for rt in [OnnxRuntime::Tract, OnnxRuntime::Ort] {
        if providers
            .iter()
            .any(|p| p.kind == kind_wire(ConnectionKind::LocalOnnx) && p.runtime == runtime_wire(rt))
        {
            out.push(rt);
        }
    }
    out
}

/// Why a saved local connection is unavailable (its provider/runtime plugin
/// is absent or disabled). Guidance stays plugin-agnostic: any plugin may
/// register the capability.
pub fn missing_reason(services: &Services, c: &crate::embeddings::EmbeddingConnection) -> Option<String> {
    match c.kind {
        ConnectionKind::Api => None,
        ConnectionKind::LocalM2v => {
            let active = active_providers(services);
            let kind = kind_wire(c.kind);
            if active.iter().any(|p| p.kind == kind) {
                None
            } else {
                Some(format!(
                    "LocalM2v provider is not loaded: install and enable a plugin that registers embedding provider kind `{kind}` (see /plugins)"
                ))
            }
        }
        ConnectionKind::LocalOnnx => {
            let active = active_providers(services);
            let kind = kind_wire(c.kind);
            let wanted = runtime_wire(c.runtime);
            if active.iter().any(|p| p.kind == kind && p.runtime == wanted) {
                None
            } else {
                let loaded: Vec<&str> = active
                    .iter()
                    .filter(|p| p.kind == kind)
                    .map(|p| p.runtime.as_str())
                    .collect();
                let extra = if loaded.is_empty() {
                    String::new()
                } else {
                    format!(" (loaded runtimes: {})", loaded.join(", "))
                };
                Some(format!(
                    "LocalOnnx runtime {wanted} is not loaded: install and enable a plugin that registers embedding provider kind `{kind}` runtime `{wanted}` (see /plugins){extra}"
                ))
            }
        }
    }
}

async fn call_worker(
    services: &Services,
    plugin_id: &str,
    op: &str,
    payload: Value,
    deadline_ms: u64,
) -> Result<Value, String> {
    let rt = services
        .plugin_runtime()
        .ok_or_else(|| "plugin runtime is not available".to_string())?;
    let handle = {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime
            .start_worker(plugin_id, op, payload, Some(deadline_ms))
            .map_err(|e| e.message)?
    };
    tokio::task::spawn_blocking(move || handle.wait())
        .await
        .map_err(|e| format!("embedding worker join: {e}"))?
        .map_err(|e| e.message)
}

fn device_wire(d: OnnxDevice) -> &'static str {
    match d {
        OnnxDevice::Cpu => "cpu",
        OnnxDevice::Gpu => "gpu",
    }
}

pub async fn resolve_async(
    services: &Services,
    c: &crate::embeddings::EmbeddingConnection,
) -> Result<ProviderHandle, String> {
    let provider = find_provider(services, c.kind, Some(c.runtime))
        .ok_or_else(|| missing_reason(services, c).unwrap_or_else(|| "embedding provider missing".into()))?;
    let req = EmbedResolveRequest {
        model_path: c.model_path.clone(),
        runtime: if c.kind == ConnectionKind::LocalOnnx {
            runtime_wire(c.runtime).to_string()
        } else {
            String::new()
        },
        device: device_wire(c.onnx_device).to_string(),
    };
    let val = call_worker(
        services,
        &provider.plugin_id,
        "embedding.resolve",
        serde_json::to_value(req).unwrap_or(Value::Null),
        30_000,
    )
    .await?;
    let resp: EmbedResolveResponse =
        serde_json::from_value(val).map_err(|e| format!("embedding resolve reply: {e}"))?;
    let canonical_path = std::fs::canonicalize(&c.model_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| c.model_path.clone());
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in provider
        .identity()
        .bytes()
        .chain(resp.model_identity.bytes())
        .chain(device_wire(c.onnx_device).bytes())
    {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let identity = provider.identity();
    Ok(ProviderHandle {
        plugin_id: provider.plugin_id,
        runtime: provider.runtime,
        provider_identity: identity,
        model_identity: resp.model_identity,
        canonical_path,
        version: hash,
    })
}

pub async fn embed_async(
    services: &Services,
    handle: &ProviderHandle,
    texts: Vec<(String, String)>, // (text, role)
    model_path: &str,
    device: OnnxDevice,
) -> Result<Vec<Vec<f32>>, String> {
    let req = EmbedBatchRequest {
        model_path: model_path.to_string(),
        runtime: handle.runtime.clone(),
        device: device_wire(device).to_string(),
        texts: texts
            .into_iter()
            .map(|(text, role)| EmbedText { text, role })
            .collect(),
    };
    let val = call_worker(
        services,
        &handle.plugin_id,
        "embedding.embed",
        serde_json::to_value(&req).unwrap_or(Value::Null),
        120_000,
    )
    .await?;
    let resp: EmbedBatchResponse =
        serde_json::from_value(val).map_err(|e| format!("embedding embed reply: {e}"))?;
    Ok(resp.vectors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StorageRoot;
    use crate::embeddings::EmbeddingConnection;

    fn provider(kind: &str, runtime: &str) -> ActiveProvider {
        ActiveProvider {
            plugin_id: "org.example.embed".into(),
            plugin_version: "0.1.0".into(),
            kind: kind.into(),
            runtime: runtime.into(),
            implementation: "test".into(),
            capabilities: Default::default(),
        }
    }

    #[test]
    fn provider_matching_uses_kind_and_wildcard_or_explicit_runtime() {
        let m2v = provider("local_m2v", "");
        assert!(provider_matches(&m2v, ConnectionKind::LocalM2v, None));
        assert!(provider_matches(&m2v, ConnectionKind::LocalM2v, Some(OnnxRuntime::Tract)));
        let onnx_tract = provider("local_onnx", "tract");
        assert!(provider_matches(
            &onnx_tract,
            ConnectionKind::LocalOnnx,
            Some(OnnxRuntime::Tract)
        ));
        assert!(!provider_matches(
            &onnx_tract,
            ConnectionKind::LocalOnnx,
            Some(OnnxRuntime::Ort)
        ));
        assert!(!provider_matches(
            &onnx_tract,
            ConnectionKind::LocalM2v,
            None
        ));
        let custom = provider("custom_embed", "custom_rt");
        assert_eq!(custom.kind, "custom_embed");
        assert!(!provider_matches(&custom, ConnectionKind::LocalOnnx, None));
    }

    #[test]
    fn missing_reason_names_capability_without_hardcoded_plugin_packages() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-embedding-guidance-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let services = Services::new_at(StorageRoot::for_root(dir.clone())).unwrap();

        let mut onnx = EmbeddingConnection::default();
        onnx.kind = ConnectionKind::LocalOnnx;
        onnx.runtime = OnnxRuntime::Tract;
        onnx.model_path = "/tmp/model".into();
        let msg = missing_reason(&services, &onnx).expect("provider missing");
        assert!(msg.contains("local_onnx"), "{msg}");
        assert!(msg.contains("tract"), "{msg}");
        assert!(msg.contains("plugin"), "{msg}");
        assert!(!msg.contains("qxb3") && !msg.contains("tarpi-"), "{msg}");

        let mut m2v = EmbeddingConnection::default();
        m2v.kind = ConnectionKind::LocalM2v;
        m2v.model_path = "/tmp/model.m2v".into();
        let msg = missing_reason(&services, &m2v).expect("provider missing");
        assert!(msg.contains("local_m2v"), "{msg}");
        assert!(msg.contains("plugin"), "{msg}");
        assert!(!msg.contains("qxb3") && !msg.contains("tarpi-"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
