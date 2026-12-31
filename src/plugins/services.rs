//! Named cross-plugin request/response services. Calls run on worker ops with
//! a deadline, return through request ids/events, and never block the UI in
//! the async path.

use serde_json::{json, Value};
use tarpi_plugin_protocol::{error_code, PluginError};
use crate::services::Services;

pub fn call_service_blocking(
    services: &Services,
    full_service: &str,
    method: &str,
    params: Value,
    deadline_ms: Option<u64>,
) -> Result<Value, PluginError> {
    let rt = services.plugin_runtime().ok_or_else(|| {
        PluginError::new(error_code::UNAVAILABLE, "plugin runtime is not available")
    })?;
    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let (idx, reg) = g.runtime.find_service(full_service).ok_or_else(|| {
        PluginError::new(
            error_code::NOT_FOUND,
            format!("named service `{full_service}` is not available"),
        )
    })?;
    if !reg.methods.iter().any(|m| m.name == method) {
        return Err(PluginError::new(
            error_code::NOT_FOUND,
            format!("service `{full_service}` has no method `{method}`"),
        ));
    }
    let plugin_id = g
        .runtime
        .slot_at(idx)
        .map(|s| s.entry.id.clone())
        .ok_or_else(|| PluginError::new(error_code::UNAVAILABLE, "service provider absent"))?;
    let short = full_service
        .split_once('/')
        .map(|(_, s)| s.to_string())
        .unwrap_or_else(|| full_service.to_string());
    g.runtime.worker_call(
        &plugin_id,
        "service.call",
        json!({"service": short, "method": method, "params": params}),
        deadline_ms.or(Some(30_000)),
    )
}

pub fn discover_services(services: &Services) -> Vec<Value> {
    let Some(rt) = services.plugin_runtime() else {
        return Vec::new();
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    g.runtime
        .services()
        .into_iter()
        .map(|(name, reg)| {
            json!({
                "name": name,
                "methods": reg.methods.iter().map(|m| json!({
                    "name": m.name,
                    "description": m.description,
                    "request_schema": m.request_schema,
                    "response_schema": m.response_schema,
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}
