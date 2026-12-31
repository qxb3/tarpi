//! Generation backend provider execution: probe/list models worker ops and
//! pull-based stream loop mapped into the core generation pipeline.

use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tarpi_plugin_protocol::{
    error_code, BackendCountTokensRequest, BackendCountTokensResponse, BackendListModelsRequest,
    BackendProbeRequest, BackendStreamBatch, BackendStreamNextRequest, BackendStreamOpenRequest,
    BackendStreamOpenResponse, GenEvent,
    GenerationBackendRegistration, ModelEntry, PluginError as ProtoError,
};

use crate::gen::GenEvent as CoreGenEvent;
use crate::services::Services;

fn provider_for(
    services: &Services,
    backend_id: &str,
) -> Result<(String, GenerationBackendRegistration), String> {
    let rt = services
        .plugin_runtime()
        .ok_or_else(|| "plugin runtime is not available".to_string())?;
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    provider_for_runtime(&g.runtime, backend_id)
}

fn provider_for_runtime(
    runtime: &tarpi_plugin_host::PluginRuntime,
    backend_id: &str,
) -> Result<(String, GenerationBackendRegistration), String> {
    let (idx, reg) = runtime
        .find_generation_backend(backend_id)
        .ok_or_else(|| {
            format!(
                "generation backend `{backend_id}` is unavailable (install/enable its plugin; it is a plugin extension)"
            )
        })?;
    let plugin_id = runtime
        .slot_at(idx)
        .map(|s| s.entry.id.clone())
        .unwrap_or_default();
    Ok((plugin_id, reg))
}

fn worker_call_sync(
    services: &Services,
    plugin_id: &str,
    op: &str,
    payload: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, ProtoError> {
    let rt = services.plugin_runtime().ok_or_else(|| {
        ProtoError::new(error_code::UNAVAILABLE, "plugin runtime is not available")
    })?;
    let handle = {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime.start_worker(plugin_id, op, payload, timeout_ms)?
    };
    handle.wait()
}

/// Async worker call on a plugin generation backend.
async fn call_backend_worker(
    services: &Arc<Services>,
    plugin_id: &str,
    op: &str,
    payload: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, ProtoError> {
    let rt = services.plugin_runtime().ok_or_else(|| {
        ProtoError::new(error_code::UNAVAILABLE, "plugin runtime is not available")
    })?;
    let handle = {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.runtime
            .start_worker(plugin_id, op, payload, timeout_ms)?
    };
    tokio::task::spawn_blocking(move || handle.wait())
        .await
        .map_err(|e| {
            ProtoError::new(
                error_code::PLUGIN_FAULT,
                format!("worker join failed: {e}"),
            )
        })?
}

pub fn probe_sync(
    services: &Services,
    backend_id: &str,
    settings: Value,
) -> Result<Value, String> {
    let (plugin_id, _) = provider_for(services, backend_id)?;
    let req = BackendProbeRequest { settings };
    worker_call_sync(
        services,
        &plugin_id,
        "generation.probe",
        serde_json::to_value(req).unwrap_or(Value::Null),
        Some(30_000),
    )
    .map_err(|e| e.message)
}

pub fn probe_sync_with_runtime(
    runtime: &mut tarpi_plugin_host::PluginRuntime,
    backend_id: &str,
    settings: Value,
) -> Result<Value, String> {
    let (plugin_id, _) = provider_for_runtime(runtime, backend_id)?;
    let req = BackendProbeRequest { settings };
    runtime
        .worker_call(
            &plugin_id,
            "generation.probe",
            serde_json::to_value(req).unwrap_or(Value::Null),
            Some(30_000),
        )
        .map_err(|e| e.message)
}

pub fn list_models_sync(
    services: &Services,
    backend_id: &str,
    settings: Value,
) -> Result<Vec<ModelEntry>, String> {
    let (plugin_id, _) = provider_for(services, backend_id)?;
    let req = BackendListModelsRequest { settings };
    let val = worker_call_sync(
        services,
        &plugin_id,
        "generation.list_models",
        serde_json::to_value(req).unwrap_or(Value::Null),
        Some(30_000),
    )
    .map_err(|e| e.message)?;
    serde_json::from_value(val).map_err(|e| format!("backend list_models reply: {e}"))
}

pub fn count_tokens_sync(
    services: &Services,
    backend_id: &str,
    settings: Value,
    text: &str,
) -> Result<usize, String> {
    let (plugin_id, reg) = provider_for(services, backend_id)?;
    if !reg.capabilities.count_tokens {
        return Err(format!("backend `{backend_id}` does not implement count_tokens"));
    }
    let req = BackendCountTokensRequest {
        settings,
        text: text.to_string(),
    };
    let val = worker_call_sync(
        services,
        &plugin_id,
        "generation.count_tokens",
        serde_json::to_value(req).unwrap_or(Value::Null),
        Some(5_000),
    )
    .map_err(|e| e.message)?;
    let resp: BackendCountTokensResponse =
        serde_json::from_value(val).map_err(|e| format!("count_tokens reply: {e}"))?;
    Ok(resp.tokens)
}

struct StreamCleanup {
    services: Arc<Services>,
    plugin_id: String,
    token: String,
    active: bool,
}

impl Drop for StreamCleanup {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let svc = self.services.clone();
        let plugin_id = self.plugin_id.clone();
        let token = self.token.clone();
        self.services.spawn_service(async move {
            let _ = call_backend_worker(
                &svc,
                &plugin_id,
                "generation.stream_cancel",
                json!({"token": token}),
                Some(5_000),
            )
            .await;
            let _ = call_backend_worker(
                &svc,
                &plugin_id,
                "generation.stream_close",
                json!({"token": token}),
                Some(5_000),
            )
            .await;
        });
    }
}

async fn send(
    tx: &tokio::sync::mpsc::Sender<crate::gen::GenMsg>,
    id: u64,
    ev: CoreGenEvent,
) -> bool {
    match tx.try_send((id, ev)) {
        Ok(()) => true,
        Err(tokio::sync::mpsc::error::TrySendError::Full(item)) => {
            // Preserve the event across temporary backpressure; only a closed
            // channel cancels the stream.
            tx.send(item).await.is_ok()
        }
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => false,
    }
}

/// Pull-based stream loop. Each crossing is a deadline-bound worker op; the
/// result feeds the normal core pipeline (stream transforms, display throttle,
/// tool loop, persistence, stamps).
pub async fn run_plugin_backend_stream(
    services: Arc<Services>,
    backend: String,
    settings: Value,
    request: Value,
    job_id: u64,
    tx: tokio::sync::mpsc::Sender<crate::gen::GenMsg>,
) {
    if backend.is_empty() {
        let _ = tx
            .send((
                job_id,
                CoreGenEvent::Error("plugin connection has no backend id".into()),
            ))
            .await;
        return;
    }
    let (plugin_id, _reg) = match provider_for(&services, &backend) {
        Ok(p) => p,
        Err(e) => {
            let _ = tx.send((job_id, CoreGenEvent::Error(e))).await;
            return;
        }
    };
    let open_req = BackendStreamOpenRequest {
        settings: settings.clone(),
        request,
        stream: true,
    };
    let open = match call_backend_worker(
        &services,
        &plugin_id,
        "generation.stream_open",
        serde_json::to_value(&open_req).unwrap_or(Value::Null),
        Some(30_000),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            let _ = tx
                .send((job_id, CoreGenEvent::Error(e.message)))
                .await;
            return;
        }
    };
    let token = match serde_json::from_value::<BackendStreamOpenResponse>(open) {
        Ok(r) => r.token,
        Err(e) => {
            let _ = tx
                .send((
                    job_id,
                    CoreGenEvent::Error(format!("backend stream_open reply: {e}")),
                ))
                .await;
            return;
        }
    };
    let mut cleanup = StreamCleanup {
        services: services.clone(),
        plugin_id: plugin_id.clone(),
        token: token.clone(),
        active: true,
    };
    loop {
        if tx.is_closed() {
            cleanup.active = true;
            return;
        }
        let next_req = BackendStreamNextRequest {
            token: token.clone(),
            max_events: 16,
            deadline_ms: 30_000,
        };
        let batch_val = match call_backend_worker(
            &services,
            &plugin_id,
            "generation.stream_next",
            serde_json::to_value(&next_req).unwrap_or(Value::Null),
            Some(31_000),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => {
                let _ = tx
                    .send((job_id, CoreGenEvent::Error(e.message)))
                    .await;
                return;
            }
        };
        let batch: BackendStreamBatch = match serde_json::from_value(batch_val) {
            Ok(b) => b,
            Err(e) => {
                let _ = tx
                    .send((
                        job_id,
                        CoreGenEvent::Error(format!("backend stream_next reply: {e}")),
                    ))
                    .await;
                return;
            }
        };
        let had_events = !batch.events.is_empty();
        for ev in batch.events {
            match ev {
                GenEvent::Text { text } => {
                    let tokens = text.split_whitespace().count().max(1);
                    if !send(&tx, job_id, CoreGenEvent::Chunk(text, tokens)).await {
                        return;
                    }
                }
                GenEvent::Reasoning { text } => {
                    if !send(&tx, job_id, CoreGenEvent::Reason(text)).await {
                        return;
                    }
                }
                GenEvent::ToolCall { call } => {
                    if let Some(tc) = crate::tools::ToolCall::from_wire_value(&call) {
                        if !send(&tx, job_id, CoreGenEvent::ToolCall(tc)).await {
                            return;
                        }
                    }
                }
                GenEvent::Usage { input, output } => {
                    let u = crate::conn::Usage::new(
                        input.unwrap_or(0) as usize,
                        output.unwrap_or(0) as usize,
                    );
                    if !send(&tx, job_id, CoreGenEvent::Usage(u)).await {
                        return;
                    }
                }
                GenEvent::Finish { .. } => {}
                GenEvent::Error { message } => {
                    let _ = tx.send((job_id, CoreGenEvent::Error(message))).await;
                    cleanup.active = true;
                    let _ = call_backend_worker(
                        &services,
                        &plugin_id,
                        "generation.stream_close",
                        json!({"token": token}),
                        Some(5_000),
                    )
                    .await;
                    cleanup.active = false;
                    return;
                }
            }
        }
        if batch.finished {
            let _ = call_backend_worker(
                &services,
                &plugin_id,
                "generation.stream_close",
                json!({"token": token}),
                Some(5_000),
            )
            .await;
            cleanup.active = false;
            let _ = tx.send((job_id, CoreGenEvent::Done)).await;
            return;
        }
        if !had_events {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

pub fn plugin_connection_parts(
    conn: &crate::conn::Connection,
) -> Result<(String, Value), String> {
    if conn.kind != "plugin" {
        return Err("not a plugin connection".into());
    }
    let backend = if conn.backend.is_empty() {
        conn.params
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        conn.backend.clone()
    };
    let mut settings = conn.params.clone();
    if !conn.api_key.is_empty() {
        settings.insert("api_key".into(), Value::String(conn.api_key.clone()));
    }
    Ok((backend, Value::Object(settings)))
}

/// Probe a plugin connection (used by operations and `/api` integration).
pub fn probe_connection_sync(
    services: &Services,
    conn: &crate::conn::Connection,
) -> Result<Value, String> {
    let (backend, settings) = plugin_connection_parts(conn)?;
    probe_sync(services, &backend, settings)
}

/// Count tokens for a plugin connection through its backend provider.
pub fn count_tokens_connection_sync(
    services: &Services,
    conn: &crate::conn::Connection,
    text: &str,
) -> Result<usize, String> {
    let (backend, settings) = plugin_connection_parts(conn)?;
    count_tokens_sync(services, &backend, settings, text)
}
