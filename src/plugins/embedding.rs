//! Embedding provider SPI host side: dynamic availability, provider identity,
//! and worker ops (`validate`, `resolve`, `embed`).

use serde_json::{json, Value};
use std::sync::Arc;
use tarpi_plugin_protocol::{
    error_code, EmbedBatchRequest, EmbedBatchResponse, EmbedResolveRequest, EmbedResolveResponse,
    EmbedText, EmbedValidateRequest, EmbedValidateResponse, PluginError,
};

use crate::embeddings::{ConnectionKind, OnnxDevice, OnnxRuntime};
use crate::services::Services;

#[derive(Clone, Debug)]
pub struct ProviderHandle {
    pub plugin_id: String,
    pub kind: String,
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

pub fn runtime_from_wire(s: &str) -> Option<OnnxRuntime> {
    match s {
        "tract" => Some(OnnxRuntime::Tract),
        "ort" => Some(OnnxRuntime::Ort),
        _ => None,
    }
}

pub fn provider_hint(kind: ConnectionKind, runtime: OnnxRuntime) -> &'static str {
    match (kind, runtime) {
        (ConnectionKind::LocalOnnx, OnnxRuntime::Tract) => "dev.qxb3.tarpi-tract-embed",
        (ConnectionKind::LocalOnnx, OnnxRuntime::Ort) => "dev.qxb3.tarpi-onnx-embed",
        (ConnectionKind::LocalM2v, _) => "dev.qxb3.tarpi-m2v-embed",
        _ => "",
    }
}

#[derive(Clone, Debug)]
pub struct ActiveProvider {
    pub plugin_id: String,
    pub plugin_version: String,
    pub kind: String,
    pub runtime: String,
    pub label: String,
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
                label: reg.label,
                implementation: reg.implementation,
                capabilities: reg.capabilities,
            });
        }
    }
    out
}

pub fn find_provider(
    services: &Services,
    kind: ConnectionKind,
    runtime: Option<OnnxRuntime>,
) -> Option<ActiveProvider> {
    if kind == ConnectionKind::Api {
        return None;
    }
    let kw = kind_wire(kind);
    let rw = runtime.map(runtime_wire).unwrap_or("");
    active_providers(services).into_iter().find(|p| {
        p.kind == kw
            && (kind != ConnectionKind::LocalOnnx || p.runtime == rw)
            && (kind != ConnectionKind::LocalM2v || p.runtime.is_empty() || p.runtime == "m2v")
    })
}

pub fn kind_available(services: &Services, kind: ConnectionKind) -> bool {
    kind == ConnectionKind::Api || !active_providers(services).is_empty() && {
        let kw = kind_wire(kind);
        active_providers(services).iter().any(|p| p.kind == kw)
    }
}

pub fn available_runtimes(services: &Services) -> Vec<OnnxRuntime> {
    let providers = active_providers(services);
    let mut out = Vec::new();
    for rt in [OnnxRuntime::Tract, OnnxRuntime::Ort] {
        if providers
            .iter()
            .any(|p| p.kind == "local_onnx" && p.runtime == runtime_wire(rt))
        {
            out.push(rt);
        }
    }
    out
}

/// Why a saved local connection is unavailable (its provider/runtime plugin
/// is absent or disabled), naming the missing plugin.
pub fn missing_reason(services: &Services, c: &crate::embeddings::EmbeddingConnection) -> Option<String> {
    match c.kind {
        ConnectionKind::Api => None,
        ConnectionKind::LocalM2v => {
            if find_provider(services, c.kind, None).is_some() {
                None
            } else {
                Some(format!(
                    "LocalM2v provider is not loaded: install and enable plugin {}",
                    provider_hint(c.kind, OnnxRuntime::Tract)
                ))
            }
        }
        ConnectionKind::LocalOnnx => {
            if find_provider(services, c.kind, Some(c.runtime)).is_some() {
                None
            } else {
                let hint = provider_hint(c.kind, c.runtime);
                let active = active_providers(services);
                let loaded: Vec<&str> = active
                    .iter()
                    .filter(|p| p.kind == "local_onnx")
                    .map(|p| p.runtime.as_str())
                    .collect();
                let extra = if loaded.is_empty() {
                    String::new()
                } else {
                    format!(" (loaded runtimes: {})", loaded.join(", "))
                };
                Some(format!(
                    "LocalOnnx runtime {} is not loaded: install and enable plugin {hint}{extra}",
                    runtime_wire(c.runtime)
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

pub async fn validate_async(
    services: &Services,
    c: &crate::embeddings::EmbeddingConnection,
) -> Result<(usize, u64, String), String> {
    let provider = find_provider(services, c.kind, Some(c.runtime))
        .ok_or_else(|| missing_reason(services, c).unwrap_or_else(|| "embedding provider missing".into()))?;
    let req = EmbedValidateRequest {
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
        "embedding.validate",
        serde_json::to_value(req).unwrap_or(Value::Null),
        30_000,
    )
    .await?;
    let resp: EmbedValidateResponse =
        serde_json::from_value(val).map_err(|e| format!("embedding validate reply: {e}"))?;
    Ok((resp.dims, resp.size, resp.model_identity))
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
        kind: provider.kind,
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

/// Availability summary used by `/embedding` and operations.
pub fn describe_providers(services: &Services) -> Value {
    let providers: Vec<Value> = active_providers(services)
        .into_iter()
        .map(|p| {
            json!({
                "plugin_id": p.plugin_id,
                "kind": p.kind,
                "runtime": p.runtime,
                "label": p.label,
                "implementation": p.implementation,
                "identity": p.identity(),
                "capabilities": p.capabilities,
            })
        })
        .collect();
    json!({"builtin": ["api"], "providers": providers})
}

pub fn ensure_provider_error(_e: PluginError) -> String {
    _e.message
}
