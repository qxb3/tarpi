//! Author-facing SDK for tarpi native plugins.
//!
//! A plugin is a Rust `cdylib` crate implementing [`Plugin`] and invoking
//! [`export!`] once. The macro emits the stable C ABI symbol
//! `tarpi_plugin_v1` and wraps every callback in `catch_unwind` so a Rust panic
//! becomes a structured error instead of unwinding across FFI.
//!
//! # Quick start
//!
//! ```ignore
//! use tarpi_plugin::*;
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     const ID: &'static str = "org.example.hello";
//!     const VERSION: &'static str = "0.1.0";
//!     fn new() -> Self { Self }
//!
//!     fn init(&mut self, api: &mut Api) -> Result<(), String> {
//!         api.register_command(CommandRegistration {
//!             name: "hello".into(),
//!             aliases: vec![],
//!             description: "Say hello".into(),
//!             usage: None,
//!             args_schema: json!({}),
//!             hidden: false,
//!         });
//!         Ok(())
//!     }
//!
//!     fn command(&mut self, _api: &mut Api, name: &str, _args: Value)
//!         -> Result<Value, String>
//!     {
//!         Ok(json!({ "message": format!("hello from {name}") }))
//!     }
//! }
//!
//! export!(Hello);
//! ```
//!
//! # Lanes
//!
//! UI callbacks (`hook`, `command`, `input`, `surface`, `key_action`, `tick`,
//! `event`) run on the UI thread and may call stateful host methods. Worker
//! callbacks (`worker`) run on host worker lanes and receive a serialized
//! request; they must not call stateful host methods (the host returns
//! `wrong_thread`) and must cooperate with deadlines/cancellation.
//!
//! # Trust model
//!
//! There are no permissions or sandbox. A loaded plugin has full user access.
//! See `docs/plugins/TRUST.md`.

pub use serde_json::{json, Map, Value};
pub mod widgets;
pub use widgets::*;
pub use tarpi_plugin_protocol as protocol;
pub use tarpi_plugin_protocol::*;

use std::any::TypeId;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Mutex, OnceLock};

/// Result type used by plugin callbacks.
pub type PluginResult<T> = Result<T, String>;

/// The author-facing plugin trait. All methods have defaults so a plugin only
/// overrides the callbacks it needs.
///
/// `Plugin: Send` is required because host worker lanes may call `worker`.
/// UI-only state can still live in the plugin value; SDK serializes calls to
/// one instance through a mutex and returns `BUSY` to the UI if a worker is
/// running, keeping the UI loop responsive.
pub trait Plugin: Send + 'static {
    /// Stable reverse-DNS plugin id; must match `tarpi-plugin.toml`.
    const ID: &'static str;
    /// Semver version; must match `tarpi-plugin.toml`.
    const VERSION: &'static str;

    fn new() -> Self
    where
        Self: Sized;

    /// Register the plugin's hooks, commands, providers, settings, etc.
    fn init(&mut self, _api: &mut Api) -> PluginResult<()> {
        Ok(())
    }

    /// Observe/filter a hook payload. `hook` is the exact host hook name.
    fn hook(&mut self, _api: &mut Api, _hook: &str, _payload: Value) -> PluginResult<HookOutcome> {
        Ok(HookOutcome::Pass)
    }

    /// Handle a registered slash command.
    fn command(&mut self, _api: &mut Api, _name: &str, _args: Value) -> PluginResult<Value> {
        Err("command not implemented".into())
    }

    /// Handle a registered namespaced key action (`<plugin-id>:<action>`).
    fn key_action(&mut self, _api: &mut Api, _action: &str) -> PluginResult<HookOutcome> {
        Ok(HookOutcome::Pass)
    }

    /// Raw input capture/bubble callback.
    fn input(&mut self, _api: &mut Api, _event: InputEvent) -> PluginResult<InputDecision> {
        Ok(InputDecision::Pass)
    }

    /// Screen/modal lifecycle, render, event, and tick callbacks.
    fn surface(&mut self, _api: &mut Api, _request: SurfaceRequest) -> PluginResult<SurfaceResponse> {
        Ok(SurfaceResponse::default())
    }

    /// Worker-lane operation (tools, embeddings, generation backend, sync,
    /// CLI headless handlers, named services, custom operations).
    fn worker(&mut self, _api: &mut Api, _op: &str, _input: Value) -> PluginResult<Value> {
        Err("worker op not implemented".into())
    }

    /// Fire-and-forget event from the host bus or another plugin.
    fn event(&mut self, _api: &mut Api, _event: PluginEvent) -> PluginResult<()> {
        Ok(())
    }

    /// Periodic tick with monotonic host time in milliseconds.
    fn tick(&mut self, _api: &mut Api, _now_ms: u64, _elapsed_ms: u64) -> PluginResult<()> {
        Ok(())
    }

    /// A plugin setting changed through the host (or `/plugins` form).
    fn settings_changed(&mut self, _api: &mut Api, _key: &str, _value: Value) -> PluginResult<()> {
        Ok(())
    }

    /// Disabled at runtime: release caches/model handles. In-flight worker ops
    /// may still return and must remain memory-safe.
    fn deactivate(&mut self, _api: &mut Api) -> PluginResult<()> {
        Ok(())
    }

    /// Re-enabled at runtime (for a library loaded at startup).
    fn activate(&mut self, _api: &mut Api) -> PluginResult<()> {
        Ok(())
    }

    /// Process shutdown.
    fn shutdown(&mut self, _api: &mut Api) -> PluginResult<()> {
        Ok(())
    }
}

#[derive(serde::Deserialize)]
struct HostCallResponse {
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<PluginError>,
}

/// Object-safe internal view of [`Plugin`] used by the ABI wrapper.
trait PluginObj: Send {
    fn init_dyn(&mut self, api: &mut Api) -> PluginResult<()>;
    fn hook_dyn(&mut self, api: &mut Api, hook: &str, payload: Value) -> PluginResult<HookOutcome>;
    fn command_dyn(&mut self, api: &mut Api, name: &str, args: Value) -> PluginResult<Value>;
    fn key_action_dyn(&mut self, api: &mut Api, action: &str) -> PluginResult<HookOutcome>;
    fn input_dyn(&mut self, api: &mut Api, event: InputEvent) -> PluginResult<InputDecision>;
    fn surface_dyn(&mut self, api: &mut Api, request: SurfaceRequest) -> PluginResult<SurfaceResponse>;
    fn worker_dyn(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value>;
    fn event_dyn(&mut self, api: &mut Api, event: PluginEvent) -> PluginResult<()>;
    fn tick_dyn(&mut self, api: &mut Api, now_ms: u64, elapsed_ms: u64) -> PluginResult<()>;
    fn settings_changed_dyn(&mut self, api: &mut Api, key: &str, value: Value) -> PluginResult<()>;
    fn deactivate_dyn(&mut self, api: &mut Api) -> PluginResult<()>;
    fn activate_dyn(&mut self, api: &mut Api) -> PluginResult<()>;
    fn shutdown_dyn(&mut self, api: &mut Api) -> PluginResult<()>;
}

impl<T: Plugin> PluginObj for T {
    fn init_dyn(&mut self, api: &mut Api) -> PluginResult<()> { self.init(api) }
    fn hook_dyn(&mut self, api: &mut Api, hook: &str, payload: Value) -> PluginResult<HookOutcome> { self.hook(api, hook, payload) }
    fn command_dyn(&mut self, api: &mut Api, name: &str, args: Value) -> PluginResult<Value> { self.command(api, name, args) }
    fn key_action_dyn(&mut self, api: &mut Api, action: &str) -> PluginResult<HookOutcome> { self.key_action(api, action) }
    fn input_dyn(&mut self, api: &mut Api, event: InputEvent) -> PluginResult<InputDecision> { self.input(api, event) }
    fn surface_dyn(&mut self, api: &mut Api, request: SurfaceRequest) -> PluginResult<SurfaceResponse> { self.surface(api, request) }
    fn worker_dyn(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> { self.worker(api, op, input) }
    fn event_dyn(&mut self, api: &mut Api, event: PluginEvent) -> PluginResult<()> { self.event(api, event) }
    fn tick_dyn(&mut self, api: &mut Api, now_ms: u64, elapsed_ms: u64) -> PluginResult<()> { self.tick(api, now_ms, elapsed_ms) }
    fn settings_changed_dyn(&mut self, api: &mut Api, key: &str, value: Value) -> PluginResult<()> { self.settings_changed(api, key, value) }
    fn deactivate_dyn(&mut self, api: &mut Api) -> PluginResult<()> { self.deactivate(api) }
    fn activate_dyn(&mut self, api: &mut Api) -> PluginResult<()> { self.activate(api) }
    fn shutdown_dyn(&mut self, api: &mut Api) -> PluginResult<()> { self.shutdown(api) }
}

/// Host bridge used by [`Api`]. Wraps the C `HostApi` table and owns
/// registrations collected during `init`.
pub struct Api {
    host: *const HostApi,
    mode: ApiMode,
    registrations: Vec<Registration>,
    plugin_id: String,
    worker_cancel_token: u64,
    worker_deadline_ms: u64,
}

enum ApiMode {
    Ui,
    Worker,
}

impl Api {
    /// Construct an API handle for the current callback (SDK internal).
    ///
    /// # Safety
    /// `host` must be null or point to a valid `HostApi` table that stays
    /// alive for every callback made through this handle.
    pub unsafe fn from_host(host: *const HostApi, plugin_id: &str, worker: bool) -> Api {
        Api {
            host,
            mode: if worker {
                ApiMode::Worker
            } else {
                ApiMode::Ui
            },
            registrations: Vec::new(),
            plugin_id: plugin_id.to_string(),
            worker_cancel_token: 0,
            worker_deadline_ms: 0,
        }
    }

    /// The host-chosen deadline for the current worker op, in milliseconds
    /// (0 on the UI lane).
    pub fn deadline_ms(&self) -> u64 {
        self.worker_deadline_ms
    }

    /// The cancellation token for the current worker op (0 on the UI lane).
    pub fn cancel_token(&self) -> u64 {
        self.worker_cancel_token
    }

    /// True when the current worker invocation has been cancelled, timed out
    /// or abandoned by the host. Always false on the UI lane.
    pub fn cancelled(&mut self) -> bool {
        if self.worker_cancel_token == 0 {
            return false;
        }
        let token = self.worker_cancel_token;
        self.is_cancelled(token)
    }

    /// True when this callback runs on a worker lane.
    pub fn is_worker(&self) -> bool {
        matches!(self.mode, ApiMode::Worker)
    }

    /// The plugin id of the calling plugin.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// Register something during `init`. Registration is ignored outside
    /// init by the host.
    pub fn register(&mut self, registration: Registration) {
        self.registrations.push(registration);
    }

    /// Register a hook (or family pattern ending in `*`).
    pub fn register_hook(&mut self, hook: &str, priority: i32) {
        self.register(Registration::Hook(HookRegistration {
            hook: hook.to_string(),
            priority,
        }));
    }

    /// Register the settings schema for this plugin.
    pub fn register_settings(&mut self, fields: Vec<SettingField>) {
        self.register(Registration::SettingsSchema(SettingsSchema {
            plugin_id: self.plugin_id.clone(),
            fields,
        }));
    }

    /// Register a command.
    pub fn register_command(&mut self, command: CommandRegistration) {
        self.register(Registration::Command(command));
    }

    /// Register a namespaced key action (`<plugin-id>:<action>`).
    pub fn register_key_action(&mut self, action: KeyActionRegistration) {
        self.register(Registration::KeyAction(action));
    }

    /// Register a draw layer.
    pub fn register_layer(&mut self, layer: LayerRegistration) {
        self.register(Registration::Layer(layer));
    }

    /// Register a layout slot contribution.
    pub fn register_slot(&mut self, slot: SlotRegistration) {
        self.register(Registration::Slot(slot));
    }

    /// Call a host method synchronously. Stateful methods are only available
    /// from UI callbacks; worker calls receive `wrong_thread`.
    pub fn host_call(&mut self, method: &str, params: Value) -> Result<Value, PluginError> {
        let host = self.host;
        if host.is_null() {
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                "host API is not available",
            ));
        }
        let req = serde_json::json!({
            "method": method,
            "params": params,
            "plugin_id": self.plugin_id,
            "lane": if self.is_worker() { "worker" } else { "ui" },
        });
        let bytes = serde_json::to_vec(&req).map_err(|e| {
            PluginError::new(error_code::INVALID_REQUEST, format!("encode request: {e}"))
        })?;
        unsafe {
            let h = &*host;
            let mut out = PluginBuffer::empty();
            let status = (h.call)(h.context, host_op::CALL, bytes.as_ptr(), bytes.len(), &mut out);
            let parsed = if out.is_empty() {
                Err(PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("host call `{method}` returned no body (status {status})"),
                ))
            } else if status != status::OK {
                match serde_json::from_slice::<HostCallResponse>(out.as_slice()) {
                    Ok(resp) => Err(resp.error.unwrap_or_else(|| {
                        PluginError::new(error_code::PLUGIN_FAULT, format!("host call `{method}` status {status}"))
                    })),
                    Err(e) => Err(PluginError::new(
                        error_code::PLUGIN_FAULT,
                        format!("host call `{method}` failed (status {status}); invalid error body: {e}"),
                    )),
                }
            } else {
                serde_json::from_slice::<HostCallResponse>(out.as_slice())
                    .map_err(|e| {
                        PluginError::new(
                            error_code::INVALID_REQUEST,
                            format!("decode host response: {e}"),
                        )
                    })
                    .and_then(|resp| {
                        if resp.ok {
                            Ok(resp.result.unwrap_or(Value::Null))
                        } else {
                            Err(resp.error.unwrap_or_else(|| {
                                PluginError::new(error_code::PLUGIN_FAULT, format!("status {status}"))
                            }))
                        }
                    })
            };
            let (ptr, len) = out.raw_parts();
            if !ptr.is_null() {
                (h.release)(h.context, ptr, len);
            }
            parsed
        }
    }

    /// Queue an operation call through the host operation registry. The
    /// returned value is the queue acknowledgement, not the result; completion
    /// arrives as an event.
    pub fn queue_operation(&mut self, name: &str, input: Value) -> Result<Value, PluginError> {
        self.host_call("operation.queue", json!({ "name": name, "input": input }))
    }

    /// Queue an ordered batch of operations; returns the batch request id.
    pub fn queue_batch(&mut self, operations: Vec<OperationRequest>) -> Result<Value, PluginError> {
        self.host_call("operation.batch", json!({ "operations": operations }))
    }

    /// Read a typed domain snapshot (read-only host method).
    pub fn read(&mut self, domain: &str, params: Value) -> Result<Value, PluginError> {
        self.host_call("read", json!({ "domain": domain, "params": params }))
    }

    /// Emit a fire-and-forget event on the host bus.
    pub fn emit(&mut self, topic: &str, payload: Value) -> Result<Value, PluginError> {
        self.host_call("event.emit", json!({ "topic": topic, "payload": payload }))
    }

    /// Read a plugin setting by key.
    pub fn settings_get(&mut self, key: &str) -> Result<Value, PluginError> {
        self.host_call("settings.get", json!({ "key": key }))
    }

    /// Write a plugin setting by key (validated against the schema).
    pub fn settings_set(&mut self, key: &str, value: Value) -> Result<Value, PluginError> {
        self.host_call("settings.set", json!({ "key": key, "value": value }))
    }

    /// Log a diagnostic line. Allowed from both lanes and raw threads.
    pub fn log(&mut self, level: &str, message: &str, fields: Value) {
        let _ = self.host_call(
            "log",
            json!({ "level": level, "message": message, "fields": fields }),
        );
    }

    /// Ask the host whether the current worker invocation has been cancelled
    /// or abandoned. Always false on the UI lane.
    pub fn is_cancelled(&mut self, cancel_token: u64) -> bool {
        self.host_call("worker.cancelled", json!({ "token": cancel_token }))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Obtain a `Send + Sync` handle that can post events to the UI thread
    /// from arbitrary plugin threads.
    pub fn post_handle(&self) -> PostHandle {
        PostHandle { host: self.host }
    }

    /// Post an event to the UI thread.
    pub fn post_event(&mut self, event: PluginEvent) -> Result<(), PluginError> {
        self.post_handle().post_event(event)
    }
}

/// Thread-safe event posting handle. This is the only stateful-looking entry
/// point valid from arbitrary plugin background threads.
#[derive(Clone)]
pub struct PostHandle {
    host: *const HostApi,
}

// SAFETY: the host API table and its context are process-lifetime state and
// `post_event` is documented as thread-safe by the ABI.
unsafe impl Send for PostHandle {}
unsafe impl Sync for PostHandle {}

impl PostHandle {
    pub fn post_event(&self, event: PluginEvent) -> Result<(), PluginError> {
        let host = self.host;
        if host.is_null() {
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                "host API is not available",
            ));
        }
        let bytes = serde_json::to_vec(&event).map_err(|e| {
            PluginError::new(error_code::INVALID_REQUEST, format!("encode event: {e}"))
        })?;
        unsafe {
            let h = &*host;
            let status = (h.post_event)(h.context, bytes.as_ptr(), bytes.len());
            if status == status::OK {
                Ok(())
            } else {
                Err(PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("post_event failed (status {status})"),
                ))
            }
        }
    }
}

// ------------------------------------------------------------ FFI wrapper

struct Instance {
    plugin: Mutex<Box<dyn PluginObj>>,
    host: *const HostApi,
    plugin_id: String,
    version: String,
}

// SAFETY: `host` is the process-lifetime host API table; callbacks access the
// plugin only through the mutex.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

fn write_out(out: *mut PluginBuffer, value: &impl serde::Serialize) {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|e| {
        serde_json::to_vec(&PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("serialize response: {e}"),
        ))
        .unwrap_or_default()
    });
    unsafe {
        *out = PluginBuffer::from_vec(bytes);
    }
}

fn decode_input<T: serde::de::DeserializeOwned>(ptr: *const u8, len: usize) -> Result<T, PluginError> {
    if ptr.is_null() && len > 0 {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "null input pointer with non-zero length",
        ));
    }
    let slice = if len == 0 {
        b"null".as_slice()
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len) }
    };
    serde_json::from_slice(slice).map_err(|e| {
        PluginError::new(error_code::INVALID_REQUEST, format!("decode input: {e}"))
    })
}

pub mod ffi {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    pub unsafe extern "C" fn create<T: Plugin>(
        host: *const HostApi,
        plugin_dir: *const std::ffi::c_char,
        out_instance: *mut *mut std::ffi::c_void,
    ) -> i32 {
        if !out_instance.is_null() {
            unsafe { *out_instance = std::ptr::null_mut() };
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            if host.is_null() || out_instance.is_null() {
                return status::BAD_REQUEST;
            }
            let dir = if plugin_dir.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(plugin_dir) }
                    .to_string_lossy()
                    .into_owned()
            };
            let _ = dir;
            let plugin: Box<dyn PluginObj> = Box::new(T::new());
            let inst = Box::new(Instance {
                plugin: Mutex::new(plugin),
                host,
                plugin_id: T::ID.to_string(),
                version: T::VERSION.to_string(),
            });
            unsafe {
                *out_instance = Box::into_raw(inst) as *mut std::ffi::c_void;
            }
            status::OK
        }));
        result.unwrap_or(status::PANIC)
    }

    pub unsafe extern "C" fn dispatch(
        instance: *mut std::ffi::c_void,
        opcode: u32,
        input: *const u8,
        input_len: usize,
        out: *mut PluginBuffer,
    ) -> i32 {
        if out.is_null() {
            return status::BAD_REQUEST;
        }
        *out = PluginBuffer::empty();
        if instance.is_null() {
            write_out(
                out,
                &PluginError::new(error_code::PLUGIN_FAULT, "null plugin instance"),
            );
            return status::BAD_REQUEST;
        }
        let inst = unsafe { &*(instance as *const Instance) };
        let is_worker = opcode == op::WORKER;
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            if is_worker {
                let mut guard = match inst.plugin.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                dispatch_inner(inst, &mut **guard, opcode, input, input_len, true)
            } else {
                let mut guard = match inst.plugin.try_lock() {
                    Ok(g) => g,
                    Err(std::sync::TryLockError::WouldBlock) => {
                        return Err((
                            status::BUSY,
                            PluginError::new(
                                error_code::BUSY,
                                "plugin is busy in a worker operation",
                            ),
                        ));
                    }
                    Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
                };
                dispatch_inner(inst, &mut **guard, opcode, input, input_len, false)
            }
        }));
        match outcome {
            Ok(Ok(value)) => {
                write_out(out, &value);
                status::OK
            }
            Ok(Err((st, mut err))) => {
                if st == status::PLUGIN_ERROR && err.code == error_code::PLUGIN_FAULT {
                    err.code = error_code::PLUGIN_ERROR.to_string();
                }
                write_out(out, &err);
                st
            }
            Err(_) => {
                write_out(
                    out,
                    &PluginError::new(
                        error_code::PANIC,
                        format!("plugin panicked while handling opcode {opcode}"),
                    ),
                );
                status::PANIC
            }
        }
    }

    fn dispatch_inner(
        inst: &Instance,
        plugin: &mut dyn PluginObj,
        opcode: u32,
        input: *const u8,
        input_len: usize,
        worker: bool,
    ) -> Result<Value, (i32, PluginError)> {
        let mut api = unsafe { Api::from_host(inst.host, &inst.plugin_id, worker) };
        let mk_err = |st: i32, e: PluginError| (st, e);
        let result: Result<Value, PluginError> = match opcode {
            op::INIT => {
                let req: InitRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                api.plugin_id = req.plugin_id.clone();
                if req.host_abi_minor < ABI_MINOR {
                    Err(PluginError::new(
                        error_code::ABI_MISMATCH,
                        format!(
                            "plugin requires ABI minor {ABI_MINOR}, host offers {}",
                            req.host_abi_minor
                        ),
                    ))
                } else {
                    plugin.init_dyn(&mut api)
                        .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                        .map(|_| {
                            serde_json::to_value(InitResponse {
                                registrations: Registrations {
                                    entries: std::mem::take(&mut api.registrations),
                                },
                                plugin_version: Some(inst.version.clone()),
                            })
                            .unwrap_or(Value::Null)
                        })
                }
            }
            op::HOOK => {
                let req: HookRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                plugin.hook_dyn(&mut api, &req.hook, req.payload)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .and_then(|o| serde_json::to_value(o).map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string())))
            }
            op::COMMAND => {
                let req: CommandRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                plugin.command_dyn(&mut api, &req.name, req.args)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
            }
            op::KEY_ACTION => {
                let req: Value = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                let action = req.get("action").and_then(Value::as_str).ok_or_else(|| {
                    mk_err(
                        status::BAD_REQUEST,
                        PluginError::new(error_code::INVALID_REQUEST, "key action requires `action`"),
                    )
                })?;
                plugin.key_action_dyn(&mut api, action)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .and_then(|o| serde_json::to_value(o).map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string())))
            }
            op::INPUT => {
                let req: InputRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                plugin.input_dyn(&mut api, req.event)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .and_then(|d| serde_json::to_value(d).map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string())))
            }
            op::SURFACE => {
                let req: SurfaceRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                plugin.surface_dyn(&mut api, req)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .and_then(|r| serde_json::to_value(r).map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string())))
            }
            op::WORKER => {
                let req: WorkerRequest = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                api.worker_cancel_token = req.cancel_token;
                api.worker_deadline_ms = req.deadline_ms;
                plugin.worker_dyn(&mut api, &req.op, req.payload)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
            }
            op::EVENT => {
                let ev: PluginEvent = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                plugin.event_dyn(&mut api, ev)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .map(|_| Value::Null)
            }
            op::TICK => {
                let req: Value = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                let now = req.get("now_ms").and_then(Value::as_u64).ok_or_else(|| {
                    mk_err(
                        status::BAD_REQUEST,
                        PluginError::new(error_code::INVALID_REQUEST, "tick requires integer `now_ms`"),
                    )
                })?;
                let elapsed = req.get("elapsed_ms").and_then(Value::as_u64).ok_or_else(|| {
                    mk_err(
                        status::BAD_REQUEST,
                        PluginError::new(error_code::INVALID_REQUEST, "tick requires integer `elapsed_ms`"),
                    )
                })?;
                plugin.tick_dyn(&mut api, now, elapsed)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .map(|_| Value::Null)
            }
            op::SETTINGS_CHANGED => {
                let mut req: Map<String, Value> = decode_input(input, input_len).map_err(|e| mk_err(status::BAD_REQUEST, e))?;
                let key = req.get("key").and_then(Value::as_str).ok_or_else(|| {
                    mk_err(
                        status::BAD_REQUEST,
                        PluginError::new(error_code::INVALID_REQUEST, "settings_changed requires `key`"),
                    )
                })?.to_string();
                let value = req.remove("value").unwrap_or(Value::Null);
                plugin.settings_changed_dyn(&mut api, &key, value)
                    .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                    .map(|_| Value::Null)
            }
            op::DEACTIVATE => plugin.deactivate_dyn(&mut api)
                .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                .map(|_| Value::Null),
            op::ACTIVATE => plugin.activate_dyn(&mut api)
                .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                .map(|_| Value::Null),
            op::SHUTDOWN => plugin.shutdown_dyn(&mut api)
                .map_err(|m| PluginError::new(error_code::PLUGIN_FAULT, m))
                .map(|_| Value::Null),
            other => Err(PluginError::new(
                error_code::INVALID_REQUEST,
                format!("unknown opcode {other}"),
            )),
        };
        match result {
            Ok(v) => Ok(v),
            Err(e) => {
                let st = if e.code == error_code::INVALID_REQUEST || e.code == error_code::ABI_MISMATCH {
                    status::BAD_REQUEST
                } else {
                    status::PLUGIN_ERROR
                };
                Err((st, e))
            }
        }
    }

    pub unsafe extern "C" fn release(
        _instance: *mut std::ffi::c_void,
        ptr: *mut u8,
        len: usize,
    ) {
        unsafe { free_bytes(ptr, len) }
    }

    pub unsafe extern "C" fn destroy(instance: *mut std::ffi::c_void) {
        if instance.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(instance as *mut Instance));
        }));
    }

}

#[doc(hidden)]
pub mod __private {
    pub use crate::ffi;
}

struct DescriptorSlot {
    cell: OnceLock<PluginDescriptor>,
    id: OnceLock<CString>,
    version: OnceLock<CString>,
}

/// Return the static descriptor for plugin type `T`. Called by [`export!`].
pub fn descriptor_for<T: Plugin>() -> *const PluginDescriptor {
    static SLOTS: OnceLock<Mutex<HashMap<TypeId, &'static DescriptorSlot>>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let slot: &'static DescriptorSlot = {
        let mut map = slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = map.get(&TypeId::of::<T>()) {
            *slot
        } else {
            let slot: &'static DescriptorSlot = Box::leak(Box::new(DescriptorSlot {
                cell: OnceLock::new(),
                id: OnceLock::new(),
                version: OnceLock::new(),
            }));
            map.insert(TypeId::of::<T>(), slot);
            slot
        }
    };
    let id = slot
        .id
        .get_or_init(|| CString::new(T::ID).expect("plugin ID must not contain a NUL byte"));
    let version = slot
        .version
        .get_or_init(|| CString::new(T::VERSION).expect("plugin VERSION must not contain a NUL byte"));
    let desc = slot.cell.get_or_init(|| PluginDescriptor {
        abi_major: ABI_MAJOR,
        abi_minor: ABI_MINOR,
        id: id.as_ptr(),
        version: version.as_ptr(),
        create: ffi::create::<T>,
        dispatch: ffi::dispatch,
        release: ffi::release,
        destroy: ffi::destroy,
    });
    desc as *const PluginDescriptor
}

/// Export the plugin C ABI symbol `tarpi_plugin_v1`.
///
/// Invoke exactly once at crate root:
/// ```ignore
/// tarpi_plugin::export!(MyPlugin);
/// ```
#[macro_export]
macro_rules! export {
    ($ty:ty) => {
        #[no_mangle]
        pub extern "C" fn tarpi_plugin_v1() -> *const $crate::protocol::PluginDescriptor {
            $crate::descriptor_for::<$ty>()
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    struct A;
    struct B;
    struct PanicOnNew;

    impl Plugin for A {
        const ID: &'static str = "org.example.a";
        const VERSION: &'static str = "0.1.0";
        fn new() -> Self { Self }
    }
    impl Plugin for B {
        const ID: &'static str = "org.example.b";
        const VERSION: &'static str = "0.2.0";
        fn new() -> Self { Self }
    }
    impl Plugin for PanicOnNew {
        const ID: &'static str = "org.example.panic";
        const VERSION: &'static str = "0.1.0";
        fn new() -> Self { panic!("boom") }
    }

    unsafe extern "C" fn dummy_call(
        _ctx: *mut c_void,
        _op: u32,
        _input: *const u8,
        _len: usize,
        _out: *mut PluginBuffer,
    ) -> i32 { status::OK }
    unsafe extern "C" fn dummy_release(_ctx: *mut c_void, _ptr: *mut u8, _len: usize) {}
    unsafe extern "C" fn dummy_post(_ctx: *mut c_void, _bytes: *const u8, _len: usize) -> i32 { status::OK }

    #[test]
    fn descriptor_is_per_plugin_type_and_create_clears_out_on_error() {
        let a = descriptor_for::<A>();
        let b = descriptor_for::<B>();
        assert_ne!(a, b);
        unsafe {
            assert_eq!(CStr::from_ptr((*a).id).to_str().unwrap(), "org.example.a");
            assert_eq!(CStr::from_ptr((*b).id).to_str().unwrap(), "org.example.b");
        }
        let host = HostApi {
            context: std::ptr::null_mut(),
            abi_minor: ABI_MINOR,
            call: dummy_call,
            release: dummy_release,
            post_event: dummy_post,
        };
        let mut out = 1usize as *mut c_void;
        let st = unsafe { ffi::create::<PanicOnNew>(&host, std::ptr::null(), &mut out) };
        assert_eq!(st, status::PANIC);
        assert!(out.is_null(), "create must null out_instance on panic");
        let mut out2 = 1usize as *mut c_void;
        let st = unsafe { ffi::create::<A>(std::ptr::null(), std::ptr::null(), &mut out2) };
        assert_eq!(st, status::BAD_REQUEST);
        assert!(out2.is_null());
    }

    #[test]
    fn null_input_with_nonzero_len_is_rejected() {
        let err = decode_input::<Value>(std::ptr::null(), 3).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_REQUEST);
        let ok = decode_input::<Option<Value>>(std::ptr::null(), 0).unwrap();
        assert!(ok.is_none());
    }
}
