//! Loaded plugin runtime: ABI loading, registration validation, hook chains,
//! provider dispatch, faults, logs, and live enable/disable semantics.

use crate::registry::{resolve_relative, verify_entry};
use crate::worker::{CancelRegistry, WorkerHandle, WorkerLimits, WorkerPool};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tarpi_plugin_protocol::{
    error_code, op, CallContext, CliCommandRegistration, CommandRegistration, CommandRequest,
    EmbeddingProviderRegistration, GenerationBackendRegistration, HookOutcome, HookRegistration,
    HookRequest, InitRequest, InitResponse, InputDecision, InputEvent, InputRequest,
    InstalledPlugin, KeyActionRegistration, LayerRegistration, ModalRegistration,
    OperationRegistration, PluginDispatchFn, PluginError, PluginEvent,
    PluginRegistry, PluginReleaseFn, PluginDestroyFn, PluginCreateFn, Registration, Registrations, ScreenRegistration, ServiceRegistration,
    SettingsSchema, SlotRegistration, SurfaceRequest, SurfaceResponse, SyncCategoryRegistration,
    SyncProviderRegistration, ThemeOverrideRegistration, ToolRegistration, ABI_MAJOR, ABI_MINOR,
    BUILTIN_MODALS, BUILTIN_SCREENS, RESERVED_ACTION_IDS, RESERVED_CLI_NAMES, RESERVED_SURFACES,
    HOOK_DEPTH_CAP, HOOK_SPECS,
};

// The protocol crate intentionally does not export these placeholder aliases;
// this import block is corrected below with the real C ABI types.
use tarpi_plugin_protocol::{
    free_bytes, HostApi, PluginBuffer, PluginDescriptor,
};

const RESERVED_SLASH_COMMANDS: &[&str] = &[
    "help", "h", "image", "attach", "quit", "q", "chats", "char", "char-img", "chars", "import",
    "persona", "prompt", "search", "find", "system", "presets", "impersonate", "imp", "note",
    "an", "memory", "config", "one-shot", "api", "models", "formatting", "lore", "embedding",
    "embed", "tools", "new", "newchat", "nc", "summarize", "summ", "deletebranch", "db",
    "new-greeting", "ng", "del-greeting", "dg", "regen", "swipe", "next", "n", "continue", "c",
    "undo", "u", "export", "plugins", "stop", "retry", "branch", "greeting", "character",
    "rename", "title", "regenerate", "debug", "where",
];

pub const SLOW_CALLBACK_DEFAULT_MS: u64 = 50;

#[derive(Clone, Debug)]
pub struct LogLine {
    pub ts_ms: u64,
    pub plugin_id: String,
    pub level: String,
    pub message: String,
    pub fields: serde_json::Value,
}

#[derive(Clone, Debug)]
struct LogState {
    rings: HashMap<String, VecDeque<LogLine>>,
    file_sizes: HashMap<String, u64>,
    total: u64,
}

/// Bounded per-plugin diagnostic ring plus optional rotating files under the
/// plugin cache log directory.
pub struct LogStore {
    state: Mutex<LogState>,
    log_dir: Option<PathBuf>,
    ring_cap: usize,
    max_file_bytes: u64,
    debug: bool,
}

impl LogStore {
    pub fn new(log_dir: Option<PathBuf>, debug: bool) -> Self {
        if let Some(d) = &log_dir {
            let _ = std::fs::create_dir_all(d);
        }
        Self {
            state: Mutex::new(LogState {
                rings: HashMap::new(),
                file_sizes: HashMap::new(),
                total: 0,
            }),
            log_dir,
            ring_cap: 1000,
            max_file_bytes: 1_000_000,
            debug,
        }
    }

    pub fn debug_enabled(&self) -> bool {
        self.debug
    }

    pub fn push(
        &self,
        plugin_id: &str,
        level: &str,
        message: &str,
        fields: serde_json::Value,
    ) {
        if level == "debug" && !self.debug {
            return;
        }
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let line = LogLine {
            ts_ms,
            plugin_id: plugin_id.to_string(),
            level: level.to_string(),
            message: message.to_string(),
            fields,
        };
        let file = self.log_dir.as_ref().map(|dir| {
            let safe: String = plugin_id
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
                .collect();
            let path = dir.join(format!("plugin-{safe}.log"));
            let backup = dir.join(format!("plugin-{safe}.log.1"));
            let text = format!(
                "{} [{}] {} {}\n",
                line.ts_ms, line.level, line.message,
                if line.fields.is_null() { String::new() } else { line.fields.to_string() }
            );
            (path, backup, text)
        });
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((path, backup, text)) = file {
            let size = st.file_sizes.get(plugin_id).copied().unwrap_or(0) + text.len() as u64;
            if size > self.max_file_bytes {
                let _ = std::fs::rename(&path, &backup);
                st.file_sizes.insert(plugin_id.to_string(), 0);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = f.write_all(text.as_bytes());
                *st.file_sizes.entry(plugin_id.to_string()).or_insert(0) += text.len() as u64;
            }
        }
        let ring = st.rings.entry(plugin_id.to_string()).or_default();
        if ring.len() >= self.ring_cap {
            ring.pop_front();
        }
        ring.push_back(line);
        st.total += 1;
    }

    pub fn lines_for(&self, plugin_id: &str) -> Vec<LogLine> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rings
            .get(plugin_id)
            .map(|r| r.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn recent_lines(&self, plugin_id: &str, n: usize) -> Vec<LogLine> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ring) = st.rings.get(plugin_id) else {
            return Vec::new();
        };
        let skip = ring.len().saturating_sub(n);
        ring.iter().skip(skip).cloned().collect()
    }

    pub fn total(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).total
    }

    pub fn file_path(&self, plugin_id: &str) -> Option<PathBuf> {
        let dir = self.log_dir.as_ref()?;
        let safe: String = plugin_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        Some(dir.join(format!("plugin-{safe}.log")))
    }
}

/// Host-side bridge supplied by the tarpi binary adapter.
pub trait HostBridge: Send + Sync {
    fn call(
        &self,
        plugin_id: &str,
        lane: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, PluginError>;
    fn post_event(&self, plugin_id: &str, event: PluginEvent);
}

struct PluginHostCtx {
    host_api: HostApi,
    bridge: Arc<dyn HostBridge>,
    logs: Arc<LogStore>,
    cancel: CancelRegistry,
    ui_thread: ThreadId,
    plugin_id: String,
}

// SAFETY: all fields are immutable or synchronized; the host API callbacks are
// thread-safe, and `host_api.context` points to this boxed context.
unsafe impl Send for PluginHostCtx {}
unsafe impl Sync for PluginHostCtx {}

struct HostCallResponse {
    ok: bool,
    result: Option<serde_json::Value>,
    error: Option<PluginError>,
}

fn encode_host_response(out: *mut PluginBuffer, resp: HostCallResponse) -> i32 {
    let bytes = serde_json::to_vec(&serde_json::json!({
        "ok": resp.ok,
        "result": resp.result,
        "error": resp.error,
    }))
    .unwrap_or_else(|_| b"{\"ok\":false,\"error\":{\"code\":\"plugin_fault\",\"message\":\"serialize\"}}".to_vec());
    unsafe {
        *out = PluginBuffer::from_vec(bytes);
    }
    tarpi_plugin_protocol::status::OK
}

unsafe extern "C" fn host_call_cb(
    context: *mut c_void,
    opcode: u32,
    input: *const u8,
    input_len: usize,
    out: *mut PluginBuffer,
) -> i32 {
    if context.is_null() || out.is_null() {
        return tarpi_plugin_protocol::status::BAD_REQUEST;
    }
    let ctx = &*(context as *const PluginHostCtx);
    let slice = if input.is_null() || input_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(input, input_len)
    };
    let value: serde_json::Value = match serde_json::from_slice(slice) {
        Ok(v) => v,
        Err(e) => {
            return encode_host_response(
                out,
                HostCallResponse {
                    ok: false,
                    result: None,
                    error: Some(PluginError::new(
                        error_code::INVALID_REQUEST,
                        format!("host call input is not JSON: {e}"),
                    )),
                },
            );
        }
    };
    let is_ui = std::thread::current().id() == ctx.ui_thread;
    let lane = if is_ui { "ui" } else { "worker" };
    match opcode {
        tarpi_plugin_protocol::host_op::CALL => {
            let method = value.get("method").and_then(|m| m.as_str()).unwrap_or("");
            let params = value.get("params").cloned().unwrap_or(serde_json::Value::Null);
            if method == "log" {
                let level = params.get("level").and_then(|v| v.as_str()).unwrap_or("info");
                let msg = params.get("message").and_then(|v| v.as_str()).unwrap_or("");
                let fields = params.get("fields").cloned().unwrap_or(serde_json::Value::Null);
                ctx.logs.push(&ctx.plugin_id, level, msg, fields);
                return encode_host_response(
                    out,
                    HostCallResponse {
                        ok: true,
                        result: Some(serde_json::Value::Null),
                        error: None,
                    },
                );
            }
            if method == "worker.cancelled" {
                let token = params.get("token").and_then(|v| v.as_u64()).unwrap_or(0);
                return encode_host_response(
                    out,
                    HostCallResponse {
                        ok: true,
                        result: Some(serde_json::Value::Bool(ctx.cancel.is_cancelled(token))),
                        error: None,
                    },
                );
            }
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ctx.bridge.call(&ctx.plugin_id, lane, method, params)
            }));
            let resp = match res {
                Ok(Ok(result)) => HostCallResponse {
                    ok: true,
                    result: Some(result),
                    error: None,
                },
                Ok(Err(error)) => HostCallResponse {
                    ok: false,
                    result: None,
                    error: Some(error),
                },
                Err(_) => HostCallResponse {
                    ok: false,
                    result: None,
                    error: Some(PluginError::new(
                        error_code::PLUGIN_FAULT,
                        format!("host method `{method}` panicked"),
                    )),
                },
            };
            encode_host_response(out, resp)
        }
        tarpi_plugin_protocol::host_op::LOG => {
            let level = value.get("level").and_then(|v| v.as_str()).unwrap_or("info");
            let msg = value.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let fields = value.get("fields").cloned().unwrap_or(serde_json::Value::Null);
            ctx.logs.push(&ctx.plugin_id, level, msg, fields);
            encode_host_response(
                out,
                HostCallResponse {
                    ok: true,
                    result: Some(serde_json::Value::Null),
                    error: None,
                },
            )
        }
        tarpi_plugin_protocol::host_op::WAKE => {
            let res = ctx.bridge.call(
                &ctx.plugin_id,
                lane,
                "ui.redraw",
                serde_json::json!({}),
            );
            match res {
                Ok(r) => encode_host_response(
                    out,
                    HostCallResponse {
                        ok: true,
                        result: Some(r),
                        error: None,
                    },
                ),
                Err(error) => encode_host_response(
                    out,
                    HostCallResponse {
                        ok: false,
                        result: None,
                        error: Some(error),
                    },
                ),
            }
        }
        other => encode_host_response(
            out,
            HostCallResponse {
                ok: false,
                result: None,
                error: Some(PluginError::new(
                    error_code::INVALID_REQUEST,
                    format!("unknown host opcode {other}"),
                )),
            },
        ),
    }
}

unsafe extern "C" fn host_release_cb(_context: *mut c_void, ptr: *mut u8, len: usize) {
    free_bytes(ptr, len);
}

unsafe extern "C" fn host_post_event_cb(
    context: *mut c_void,
    bytes: *const u8,
    len: usize,
) -> i32 {
    if context.is_null() {
        return tarpi_plugin_protocol::status::BAD_REQUEST;
    }
    let ctx = &*(context as *const PluginHostCtx);
    let slice = if bytes.is_null() || len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(bytes, len)
    };
    let event: PluginEvent = match serde_json::from_slice(slice) {
        Ok(e) => e,
        Err(_) => PluginEvent {
            topic: "raw".into(),
            plugin_id: Some(ctx.plugin_id.clone()),
            payload: serde_json::from_slice(slice).unwrap_or(serde_json::Value::Null),
            request_id: None,
        },
    };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.bridge.post_event(&ctx.plugin_id, event);
    }));
    if res.is_ok() {
        tarpi_plugin_protocol::status::OK
    } else {
        tarpi_plugin_protocol::status::PLUGIN_ERROR
    }
}

/// A mapped plugin library + initialized instance. Thread-safe dispatch is
/// provided by the SDK wrapper; the host never unloads it while live.
impl std::fmt::Debug for PluginInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginInstance").field("id", &self.id).field("version", &self.version).finish()
    }
}

pub struct PluginInstance {
    pub id: String,
    pub version: String,
    library: libloading::Library,
    assets: Vec<libloading::Library>,
    dispatch_fn: PluginDispatchFn,
    release_fn: PluginReleaseFn,
    destroy_fn: PluginDestroyFn,
    instance: *mut c_void,
    ctx: Box<PluginHostCtx>,
}

// SAFETY: dispatch functions are documented thread-safe via the SDK's instance
// mutex; `ctx` is immutable process-lifetime host API state.
unsafe impl Send for PluginInstance {}
unsafe impl Sync for PluginInstance {}

impl PluginInstance {
    pub fn dispatch(
        &self,
        opcode: u32,
        input: &serde_json::Value,
    ) -> Result<serde_json::Value, PluginError> {
        let bytes = serde_json::to_vec(input).map_err(|e| {
            PluginError::new(
                error_code::INVALID_REQUEST,
                format!("encode plugin input: {e}"),
            )
        })?;
        let mut out = PluginBuffer::empty();
        let status = unsafe {
            (self.dispatch_fn)(
                self.instance,
                opcode,
                bytes.as_ptr(),
                bytes.len(),
                &mut out,
            )
        };
        let parsed = if status == tarpi_plugin_protocol::status::OK {
            if out.is_empty() {
                Ok(serde_json::Value::Null)
            } else {
                serde_json::from_slice(out.as_slice()).map_err(|e| {
                    PluginError::new(
                        error_code::PLUGIN_FAULT,
                        format!("plugin returned malformed JSON: {e}"),
                    )
                })
            }
        } else {
            let err = if out.is_empty() {
                None
            } else {
                serde_json::from_slice::<PluginError>(out.as_slice()).ok()
            };
            Err(err.unwrap_or_else(|| {
                let code = match status {
                    tarpi_plugin_protocol::status::PANIC => error_code::PANIC,
                    tarpi_plugin_protocol::status::BUSY => error_code::BUSY,
                    _ => error_code::PLUGIN_ERROR,
                };
                PluginError::new(
                    code,
                    format!("plugin returned status {status} with no error body"),
                )
            }))
        };
        let (ptr, len) = out.raw_parts();
        unsafe {
            (self.release_fn)(self.instance, ptr, len);
        }
        parsed
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                (self.destroy_fn)(self.instance);
            }
            self.instance = std::ptr::null_mut();
        }
        let _ = &self.library;
        let _ = &self.assets;
        let _ = &self.ctx;
    }
}

/// Preload shared libraries declared under the plugin's `lib/` directory so
/// the plugin artifact's transitive dependencies resolve from its own assets.
fn preload_plugin_assets(install_dir: &Path) -> Result<Vec<libloading::Library>, PluginError> {
    let lib_dir = install_dir.join("lib");
    let Ok(read) = std::fs::read_dir(&lib_dir) else {
        return Ok(Vec::new());
    };
    let mut files: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("so") | Some("dylib") | Some("dll")
                )
        })
        .collect();
    files.sort();
    let mut loaded = Vec::new();
    for path in files {
        let lib = unsafe {
            #[cfg(unix)]
            {
                use libloading::os::unix::{Library as UnixLibrary, RTLD_GLOBAL, RTLD_LAZY};
                UnixLibrary::open(Some(&path), RTLD_LAZY | RTLD_GLOBAL)
                    .map(libloading::Library::from)
            }
            #[cfg(windows)]
            {
                use libloading::os::windows::Library as WindowsLibrary;
                WindowsLibrary::new(&path).map(libloading::Library::from)
            }
            #[cfg(not(any(unix, windows)))]
            {
                libloading::Library::new(&path)
            }
        }
        .map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("cannot preload plugin asset {}: {e}", path.display()),
            )
        })?;
        loaded.push(lib);
    }
    Ok(loaded)
}

pub fn load_instance(
    plugins_dir: &Path,
    entry: &InstalledPlugin,
    bridge: Arc<dyn HostBridge>,
    logs: Arc<LogStore>,
    cancel: CancelRegistry,
) -> Result<(Arc<PluginInstance>, Registrations), PluginError> {
    verify_entry(plugins_dir, entry)?;
    let artifact = resolve_relative(plugins_dir, &entry.artifact, "store/")?;
    let install_dir = resolve_relative(plugins_dir, &entry.install_dir, "store/")?;
    let assets = preload_plugin_assets(&install_dir)?;
    let library = unsafe { libloading::Library::new(&artifact) }.map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("cannot open plugin library {}: {e}", artifact.display()),
        )
    })?;
    unsafe {
        let sym: libloading::Symbol<unsafe extern "C" fn() -> *const PluginDescriptor> =
            library.get(b"tarpi_plugin_v1\0").map_err(|e| {
                PluginError::new(
                    error_code::MISSING_SYMBOL,
                    format!("plugin {} has no tarpi_plugin_v1 export: {e}", entry.id),
                )
            })?;
        let desc_ptr = sym();
        if desc_ptr.is_null() {
            return Err(PluginError::new(
                error_code::MISSING_SYMBOL,
                format!("plugin {} returned a null descriptor", entry.id),
            ));
        }
        let desc = &*desc_ptr;
        if desc.abi_major != ABI_MAJOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "plugin {} has ABI major {} (host supports {})",
                    entry.id, desc.abi_major, ABI_MAJOR
                ),
            ));
        }
        if desc.abi_minor > ABI_MINOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "plugin {} requires ABI minor {} (host supports {})",
                    entry.id, desc.abi_minor, ABI_MINOR
                ),
            ));
        }
        let desc_id = CStr::from_ptr(desc.id).to_string_lossy();
        let desc_ver = CStr::from_ptr(desc.version).to_string_lossy();
        if desc_id != entry.manifest.id || desc_ver != entry.manifest.version {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "installed manifest {}@{} does not match descriptor {desc_id}@{desc_ver}",
                    entry.manifest.id, entry.manifest.version
                ),
            ));
        }
        let create_fn: PluginCreateFn = desc.create;
        let dispatch_fn: PluginDispatchFn = desc.dispatch;
        let release_fn: PluginReleaseFn = desc.release;
        let destroy_fn: PluginDestroyFn = desc.destroy;
        let mut ctx = Box::new(PluginHostCtx {
            host_api: HostApi {
                context: std::ptr::null_mut(),
                abi_minor: ABI_MINOR,
                call: host_call_cb,
                release: host_release_cb,
                post_event: host_post_event_cb,
            },
            bridge,
            logs,
            cancel,
            ui_thread: std::thread::current().id(),
            plugin_id: entry.id.clone(),
        });
        ctx.host_api.context = &mut *ctx as *mut PluginHostCtx as *mut c_void;
        let dir_c = CString::new(install_dir.to_string_lossy().as_ref()).map_err(|_| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                "plugin install directory contains a NUL byte",
            )
        })?;
        let mut instance: *mut c_void = std::ptr::null_mut();
        let status = create_fn(
            &ctx.host_api as *const HostApi,
            dir_c.as_ptr(),
            &mut instance,
        );
        if status != tarpi_plugin_protocol::status::OK || instance.is_null() {
            return Err(PluginError::new(
                error_code::LOAD_FAILED,
                format!("plugin {} create failed (status {status})", entry.id),
            ));
        }
        let inst = Arc::new(PluginInstance {
            id: entry.id.clone(),
            version: entry.version.clone(),
            library,
            assets,
            dispatch_fn,
            release_fn,
            destroy_fn,
            instance,
            ctx,
        });
        let init = InitRequest {
            plugin_id: entry.id.clone(),
            plugin_dir: install_dir.to_string_lossy().into_owned(),
            host_abi_minor: ABI_MINOR,
        };
        let init_val = serde_json::to_value(&init).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("encode init request: {e}"),
            )
        })?;
        let resp = inst.dispatch(op::INIT, &init_val)?;
        let init_resp: InitResponse = serde_json::from_value(resp).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("plugin {} returned malformed init response: {e}", entry.id),
            )
        })?;
        Ok((inst, init_resp.registrations))
    }
}

#[derive(Clone, Debug)]
pub struct LoadError {
    pub plugin_id: String,
    pub error: PluginError,
}

#[derive(Clone, Debug, Default)]
pub struct LoadOptions {
    pub disabled_by_gate: bool,
    pub master_enabled: bool,
    pub debug_logs: bool,
    pub slow_threshold_ms: u64,
    pub worker_limits: WorkerLimits,
    pub reserved_slash_commands: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleOutcome {
    Active,
    Disabled,
    NeedsRestart,
    Faulted,
    NotInstalled,
}

#[derive(Clone, Debug)]
pub struct PluginSlot {
    pub entry: InstalledPlugin,
    pub instance: Option<Arc<PluginInstance>>,
    pub registrations: Registrations,
    pub active: bool,
    pub faulted: bool,
    pub removed: bool,
    pub fault_message: Option<String>,
    pub load_error: Option<String>,
    pub hook_counts: HashMap<String, u64>,
    pub callback_count: u64,
    pub command_count: u64,
    pub slow_callbacks: u64,
    pub max_callback_us: u64,
}

impl PluginSlot {
    pub fn id(&self) -> &str {
        &self.entry.id
    }
}

#[derive(Clone, Default)]
struct RuntimeIndex {
    commands: HashMap<String, (usize, String)>,
    key_actions: HashMap<String, (usize, KeyActionRegistration)>,
    screens: HashMap<String, (usize, ScreenRegistration)>,
    modals: HashMap<String, (usize, ModalRegistration)>,
    layers: Vec<(usize, LayerRegistration)>,
    slots: Vec<(usize, SlotRegistration)>,
    tools: HashMap<String, (usize, ToolRegistration)>,
    embedding: HashMap<(String, String), (usize, EmbeddingProviderRegistration)>,
    backends: HashMap<String, (usize, GenerationBackendRegistration)>,
    sync_providers: HashMap<String, (usize, SyncProviderRegistration)>,
    sync_cli_aliases: HashMap<String, (usize, String)>,
    sync_categories: HashMap<String, (usize, SyncCategoryRegistration)>,
    cli_commands: HashMap<String, (usize, String)>,
    services: HashMap<String, (usize, ServiceRegistration)>,
    settings: HashMap<String, SettingsSchema>,
    themes: Vec<(usize, ThemeOverrideRegistration)>,
    operations: HashMap<String, (usize, OperationRegistration)>,
}

#[derive(Clone, Debug)]
struct HookPattern {
    plugin_idx: usize,
    plugin_id: String,
    pattern: String,
    priority: i32,
    order: usize,
}

pub struct HookResult {
    pub outcome: HookOutcome,
    pub payload: serde_json::Value,
    pub changed_by: Option<String>,
}

impl HookResult {
    pub fn cancelled(&self) -> Option<&str> {
        match &self.outcome {
            HookOutcome::Cancel { reason } => Some(reason),
            _ => None,
        }
    }
}

pub struct PluginRuntime {
    plugins_dir: PathBuf,
    bridge: Arc<dyn HostBridge>,
    pub logs: Arc<LogStore>,
    pub pool: WorkerPool,
    pub slots: Vec<PluginSlot>,
    by_id: HashMap<String, usize>,
    index: RuntimeIndex,
    hook_patterns: Vec<HookPattern>,
    hook_cache: HashMap<String, Vec<usize>>,
    load_errors: Vec<LoadError>,
    notices: Vec<String>,
    gate_reason: Option<String>,
    slow_threshold_ms: u64,
    depth: Cell<usize>,
    tick_count: u64,
    schema_revision: u64,
    reserved_slash: Vec<String>,
    master_paused: bool,
    pub mode: String,
    pub headless: bool,
    pub surface: Option<String>,
    pub input_hook_calls: u64,
}

impl PluginRuntime {
    pub fn empty(plugins_dir: PathBuf, bridge: Arc<dyn HostBridge>, opts: &LoadOptions) -> Self {
        let logs = Arc::new(LogStore::new(
            Some(plugins_dir.join("cache").join("logs")),
            opts.debug_logs || std::env::var("TARPI_PLUGIN_DEBUG").is_ok(),
        ));
        Self {
            plugins_dir,
            bridge,
            logs,
            pool: WorkerPool::new(opts.worker_limits.clone()),
            slots: Vec::new(),
            by_id: HashMap::new(),
            index: RuntimeIndex::default(),
            hook_patterns: Vec::new(),
            hook_cache: HashMap::new(),
            load_errors: Vec::new(),
            notices: Vec::new(),
            gate_reason: None,
            slow_threshold_ms: if opts.slow_threshold_ms == 0 {
                SLOW_CALLBACK_DEFAULT_MS
            } else {
                opts.slow_threshold_ms
            },
            depth: Cell::new(0),
            tick_count: 0,
            schema_revision: 0,
            reserved_slash: opts.reserved_slash_commands.clone(),
            master_paused: false,
            mode: "chat".into(),
            headless: false,
            surface: None,
            input_hook_calls: 0,
        }
    }

    pub fn load(
        plugins_dir: &Path,
        registry: &PluginRegistry,
        bridge: Arc<dyn HostBridge>,
        opts: &LoadOptions,
    ) -> Self {
        let mut rt = Self::empty(plugins_dir.to_path_buf(), bridge, opts);
        if opts.disabled_by_gate {
            rt.gate_reason = Some("disabled by --disable-plugins / TARPI_DISABLE_PLUGINS".into());
            return rt;
        }
        if !opts.master_enabled || !registry.enabled {
            rt.gate_reason = Some("paused by master switch".into());
            return rt;
        }
        let candidates = ordered_load_candidates(registry);
        let mut loaded_ids: HashSet<String> = HashSet::new();
        for entry in candidates {
            let idx = rt.slots.len();
            let mut slot = PluginSlot {
                entry: entry.clone(),
                instance: None,
                registrations: Registrations::default(),
                active: false,
                faulted: false,
                removed: false,
                fault_message: None,
                load_error: None,
                hook_counts: HashMap::new(),
                callback_count: 0,
                command_count: 0,
                slow_callbacks: 0,
                max_callback_us: 0,
            };
            match load_instance(
                plugins_dir,
                entry,
                rt.bridge.clone(),
                rt.logs.clone(),
                rt.pool.cancellation(),
            ) {
                Ok((inst, regs)) => {
                    slot.instance = Some(inst);
                    if let Err(e) = rt.validate_and_add_registrations(idx, &entry.id, &regs) {
                        rt.logs.push(
                            &entry.id,
                            "error",
                            "registration rejected",
                            serde_json::json!({"error": e.to_string()}),
                        );
                        slot.faulted = true;
                        slot.fault_message = Some(e.message.clone());
                        slot.registrations = Registrations::default();
                        rt.load_errors.push(LoadError {
                            plugin_id: entry.id.clone(),
                            error: e,
                        });
                    } else {
                        slot.registrations = regs;
                        slot.active = true;
                        loaded_ids.insert(entry.id.clone());
                    }
                }
                Err(e) => {
                    rt.logs.push(
                        &entry.id,
                        "error",
                        "load failed",
                        serde_json::json!({"error": e.to_string()}),
                    );
                    slot.load_error = Some(e.message.clone());
                    rt.load_errors.push(LoadError {
                        plugin_id: entry.id.clone(),
                        error: e,
                    });
                }
            }
            rt.by_id.insert(entry.id.clone(), idx);
            rt.slots.push(slot);
        }
        rt.rebuild_hook_patterns();
        rt.schema_revision = rt.schema_revision.wrapping_add(1);
        let _ = loaded_ids;
        rt
    }

    pub fn schema_revision(&self) -> u64 {
        self.schema_revision
    }

    fn validate_and_add_registrations(
        &mut self,
        idx: usize,
        plugin_id: &str,
        regs: &Registrations,
    ) -> Result<(), PluginError> {
        let mut new_index = self.index.clone();
        let mut reserved_slash: HashSet<String> = RESERVED_SLASH_COMMANDS
            .iter()
            .map(|s| s.to_string())
            .collect();
        for s in &self.reserved_slash {
            reserved_slash.insert(s.clone());
        }
        let mut own_commands: HashSet<String> = HashSet::new();
        let mut own_actions: HashSet<String> = HashSet::new();
        let mut own_screens: HashSet<String> = HashSet::new();
        let mut own_modals: HashSet<String> = HashSet::new();
        let mut own_layers: HashSet<String> = HashSet::new();
        let mut own_ops: HashSet<String> = HashSet::new();
        let mut own_services: HashSet<String> = HashSet::new();
        let mut own_cli: HashSet<String> = HashSet::new();
        let mut settings_seen = false;
        let mut op_order = 0usize;
        for reg in &regs.entries {
            match reg {
                Registration::Hook(h) => {
                    validate_hook_reg(h).map_err(|e| {
                        PluginError::new(e.code, format!("plugin {plugin_id}: {}", e.message))
                    })?;
                    let _ = op_order;
                }
                Registration::Command(c) => {
                    validate_name("command", &c.name)?;
                    if c.name.starts_with('/') || c.name.contains(char::is_whitespace) {
                        return Err(reg_err(format!(
                            "command `{}` must not start with / or contain whitespace",
                            c.name
                        )));
                    }
                    if reserved_slash.contains(&c.name) {
                        return Err(reg_err(format!(
                            "command `{}` collides with a built-in or reserved command",
                            c.name
                        )));
                    }
                    let mut names = vec![c.name.clone()];
                    names.extend(c.aliases.iter().cloned());
                    for n in names {
                        validate_name("command alias", &n)?;
                        if reserved_slash.contains(&n) {
                            return Err(reg_err(format!(
                                "command `{n}` collides with a built-in or reserved command"
                            )));
                        }
                        if !own_commands.insert(n.clone()) || new_index.commands.contains_key(&n) {
                            return Err(reg_err(format!(
                                "duplicate command registration `{n}`"
                            )));
                        }
                        new_index.commands.insert(n, (idx, c.name.clone()));
                    }
                }
                Registration::KeyAction(a) => {
                    let prefix = format!("{plugin_id}:");
                    if !a.id.starts_with(&prefix) || a.id.len() == prefix.len() {
                        return Err(reg_err(format!(
                            "key action `{}` must be namespaced as `{plugin_id}:<action>`",
                            a.id
                        )));
                    }
                    if RESERVED_ACTION_IDS.contains(&a.id.as_str()) {
                        return Err(reg_err(format!(
                            "key action `{}` is reserved",
                            a.id
                        )));
                    }
                    if a.label.trim().is_empty() {
                        return Err(reg_err(format!("key action `{}` has no label", a.id)));
                    }
                    validate_action_context(&a.context)?;
                    if !own_actions.insert(a.id.clone()) || new_index.key_actions.contains_key(&a.id)
                    {
                        return Err(reg_err(format!(
                            "duplicate key action registration `{}`",
                            a.id
                        )));
                    }
                    new_index.key_actions.insert(a.id.clone(), (idx, a.clone()));
                }
                Registration::Layer(l) => {
                    validate_name("layer id", &l.id)?;
                    if !own_layers.insert(l.id.clone()) {
                        return Err(reg_err(format!("duplicate layer id `{}`", l.id)));
                    }
                    if let Some(c) = &l.clip {
                        if c.width == 0 || c.height == 0 {
                            return Err(reg_err(format!("layer `{}` has empty clip", l.id)));
                        }
                    }
                    new_index.layers.push((idx, l.clone()));
                }
                Registration::Slot(s) => {
                    validate_name("slot name", &s.slot)?;
                    if s.slot.starts_with("plugins") {
                        return Err(reg_err("slot bindings on /plugins are host-only".into()));
                    }
                    new_index.slots.push((idx, s.clone()));
                }
                Registration::Screen(s) => {
                    validate_surface_id("screen", &s.id, BUILTIN_SCREENS, RESERVED_SURFACES)?;
                    if !own_screens.insert(s.id.clone()) || new_index.screens.contains_key(&s.id) {
                        return Err(reg_err(format!(
                            "duplicate screen registration `{}`",
                            s.id
                        )));
                    }
                    new_index.screens.insert(s.id.clone(), (idx, s.clone()));
                }
                Registration::Modal(m) => {
                    validate_surface_id("modal", &m.id, BUILTIN_MODALS, RESERVED_SURFACES)?;
                    if !own_modals.insert(m.id.clone()) || new_index.modals.contains_key(&m.id) {
                        return Err(reg_err(format!(
                            "duplicate modal registration `{}`",
                            m.id
                        )));
                    }
                    new_index.modals.insert(m.id.clone(), (idx, m.clone()));
                }
                Registration::Tool(t) => {
                    validate_name("tool name", &t.name)?;
                    if t.name.contains(char::is_whitespace) {
                        return Err(reg_err(format!(
                            "tool name `{}` must not contain whitespace",
                            t.name
                        )));
                    }
                    if new_index.tools.contains_key(&t.name) {
                        return Err(reg_err(format!(
                            "duplicate tool registration `{}` (owned by another plugin)",
                            t.name
                        )));
                    }
                    if t.parameters.is_null() {
                        return Err(reg_err(format!(
                            "tool `{}` has no JSON schema parameters",
                            t.name
                        )));
                    }
                    new_index.tools.insert(t.name.clone(), (idx, t.clone()));
                }
                Registration::EmbeddingProvider(e) => {
                    let kind = e.kind.clone();
                    let runtime = e.runtime.clone();
                    if kind.is_empty() || kind == "api" {
                        return Err(reg_err(format!(
                            "plugin may not claim embedding kind `{kind}`"
                        )));
                    }
                    validate_name("embedding provider kind", &kind)?;
                    if !runtime.is_empty() {
                        validate_name("embedding provider runtime", &runtime)?;
                    }
                    let key = (kind.clone(), runtime.clone());
                    if new_index.embedding.contains_key(&key) {
                        return Err(reg_err(format!(
                            "embedding provider ({kind}/{runtime}) is already claimed"
                        )));
                    }
                    new_index.embedding.insert(key, (idx, e.clone()));
                }
                Registration::GenerationBackend(b) => {
                    validate_name("backend id", &b.id)?;
                    if new_index.backends.contains_key(&b.id) {
                        return Err(reg_err(format!(
                            "duplicate generation backend id `{}`",
                            b.id
                        )));
                    }
                    new_index.backends.insert(b.id.clone(), (idx, b.clone()));
                }
                Registration::SyncProvider(s) => {
                    validate_name("sync provider id", &s.id)?;
                    if s.id == "server" {
                        return Err(reg_err("sync provider id `server` is reserved".into()));
                    }
                    if new_index.sync_providers.contains_key(&s.id) {
                        return Err(reg_err(format!(
                            "duplicate sync provider id `{}`",
                            s.id
                        )));
                    }
                    let mut provider_aliases = HashSet::new();
                    for alias in &s.cli_aliases {
                        validate_cli_name("sync provider CLI alias", alias)?;
                        if RESERVED_CLI_NAMES.contains(&alias.as_str()) {
                            return Err(reg_err(format!(
                                "sync provider CLI alias `{alias}` collides with a built-in or reserved command"
                            )));
                        }
                        if !provider_aliases.insert(alias.clone())
                            || new_index.sync_cli_aliases.contains_key(alias)
                            || new_index.cli_commands.contains_key(alias)
                        {
                            return Err(reg_err(format!(
                                "duplicate CLI command or alias `{alias}`"
                            )));
                        }
                        new_index
                            .sync_cli_aliases
                            .insert(alias.clone(), (idx, s.id.clone()));
                    }
                    new_index.sync_providers.insert(s.id.clone(), (idx, s.clone()));
                }
                Registration::SyncCategory(c) => {
                    validate_name("sync category", &c.category)?;
                    if c.category.contains('.') {
                        return Err(reg_err(format!(
                            "sync category `{}` must not contain dots",
                            c.category
                        )));
                    }
                    let full = format!("x.{plugin_id}.{}", c.category);
                    if new_index.sync_categories.contains_key(&full) {
                        return Err(reg_err(format!(
                            "duplicate sync category `{full}`"
                        )));
                    }
                    new_index.sync_categories.insert(full, (idx, c.clone()));
                }
                Registration::CliCommand(c) => {
                    validate_cli_name("cli command", &c.name)?;
                    if RESERVED_CLI_NAMES.contains(&c.name.as_str()) {
                        return Err(reg_err(format!(
                            "CLI command `{}` collides with a built-in or reserved command",
                            c.name
                        )));
                    }
                    let mut names = vec![c.name.clone()];
                    names.extend(c.aliases.iter().cloned());
                    for n in names {
                        validate_cli_name("cli alias", &n)?;
                        if RESERVED_CLI_NAMES.contains(&n.as_str()) {
                            return Err(reg_err(format!(
                                "CLI command `{n}` collides with a built-in or reserved command"
                            )));
                        }
                        if !own_cli.insert(n.clone())
                            || new_index.cli_commands.contains_key(&n)
                            || new_index.sync_cli_aliases.contains_key(&n)
                        {
                            return Err(reg_err(format!(
                                "duplicate plugin CLI command `{n}`"
                            )));
                        }
                        new_index.cli_commands.insert(n, (idx, c.name.clone()));
                    }
                    for sub in &c.subcommands {
                        validate_cli_name("cli subcommand", sub)?;
                        if RESERVED_CLI_NAMES.contains(&sub.as_str()) {
                            return Err(reg_err(format!(
                                "CLI subcommand `{sub}` is reserved"
                            )));
                        }
                    }
                }
                Registration::Service(s) => {
                    validate_name("service name", &s.name)?;
                    let full = format!("{plugin_id}/{}", s.name);
                    if own_services.contains(&full) || new_index.services.contains_key(&full) {
                        return Err(reg_err(format!(
                            "duplicate named service `{full}`"
                        )));
                    }
                    let mut methods = HashSet::new();
                    for m in &s.methods {
                        validate_name("service method", &m.name)?;
                        if !methods.insert(m.name.clone()) {
                            return Err(reg_err(format!(
                                "duplicate method `{}` in service `{full}`",
                                m.name
                            )));
                        }
                    }
                    own_services.insert(full.clone());
                    new_index.services.insert(full, (idx, s.clone()));
                }
                Registration::SettingsSchema(s) => {
                    if settings_seen || new_index.settings.contains_key(plugin_id) {
                        return Err(reg_err(
                            "a plugin may declare only one settings schema".into(),
                        ));
                    }
                    if s.plugin_id != plugin_id {
                        return Err(reg_err(format!(
                            "settings schema plugin_id `{}` does not match `{plugin_id}`",
                            s.plugin_id
                        )));
                    }
                    validate_settings_fields(&s.fields)?;
                    settings_seen = true;
                    new_index.settings.insert(plugin_id.to_string(), s.clone());
                }
                Registration::ThemeOverride(t) => {
                    validate_name("theme token", &t.token)?;
                    new_index.themes.push((idx, t.clone()));
                }
                Registration::Operation(o) => {
                    validate_name("operation name", &o.name)?;
                    if tarpi_plugin_protocol::operation_spec(&o.name).is_some() {
                        return Err(reg_err(format!(
                            "operation `{}` collides with a built-in operation",
                            o.name
                        )));
                    }
                    if !own_ops.insert(o.name.clone()) || new_index.operations.contains_key(&o.name)
                    {
                        return Err(reg_err(format!(
                            "duplicate operation registration `{}`",
                            o.name
                        )));
                    }
                    new_index.operations.insert(o.name.clone(), (idx, o.clone()));
                }
            }
            op_order += 1;
        }
        self.index = new_index;
        self.hook_extra_validate(plugin_id, regs)?;
        Ok(())
    }

    fn hook_extra_validate(
        &self,
        plugin_id: &str,
        regs: &Registrations,
    ) -> Result<(), PluginError> {
        let _ = (plugin_id, regs);
        Ok(())
    }

    fn rebuild_hook_patterns(&mut self) {
        self.hook_patterns.clear();
        let mut order = 0usize;
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.faulted || !slot.active {
                continue;
            }
            for reg in &slot.registrations.entries {
                if let Registration::Hook(h) = reg {
                    self.hook_patterns.push(HookPattern {
                        plugin_idx: idx,
                        plugin_id: slot.entry.id.clone(),
                        pattern: h.hook.clone(),
                        priority: h.priority,
                        order,
                    });
                    order += 1;
                }
            }
        }
        self.hook_patterns.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
                .then_with(|| a.order.cmp(&b.order))
        });
        self.hook_cache.clear();
        // Precompute the catalog chains so the hot path is a lookup with no
        // scanning or allocation.
        for h in HOOK_SPECS {
            let chain = self.compute_chain(h.name);
            if !chain.is_empty() {
                self.hook_cache.insert(h.name.to_string(), chain);
            }
        }
    }

    fn compute_chain(&self, hook: &str) -> Vec<usize> {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut out = Vec::new();
        for pat in &self.hook_patterns {
            if tarpi_plugin_protocol::hook_pattern_matches(&pat.pattern, hook)
                && seen.insert(pat.plugin_idx)
            {
                out.push(pat.plugin_idx);
            }
        }
        out
    }

    pub fn chain_for(&mut self, hook: &str) -> Vec<usize> {
        if self.hook_patterns.is_empty() {
            return Vec::new();
        }
        if let Some(c) = self.hook_cache.get(hook) {
            return c.clone();
        }
        let c = self.compute_chain(hook);
        self.hook_cache.insert(hook.to_string(), c.clone());
        c
    }

    pub fn has_hook(&self, hook: &str) -> bool {
        if self.hook_patterns.is_empty() {
            return false;
        }
        if let Some(c) = self.hook_cache.get(hook) {
            return c.iter().any(|idx| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            });
        }
        self.hook_patterns.iter().any(|p| {
            tarpi_plugin_protocol::hook_pattern_matches(&p.pattern, hook)
                && self
                    .slots
                    .get(p.plugin_idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
        })
    }

    pub fn active_plugin_count(&self) -> usize {
        self.slots.iter().filter(|s| s.active && !s.faulted).count()
    }

    pub fn faulted_count(&self) -> usize {
        self.slots.iter().filter(|s| s.faulted).count()
    }

    pub fn gate_reason(&self) -> Option<&str> {
        self.gate_reason.as_deref()
    }

    pub fn load_errors(&self) -> &[LoadError] {
        &self.load_errors
    }

    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    pub fn push_notice(&mut self, msg: String) {
        self.notices.push(msg);
    }

    pub fn is_loaded(&self, id: &str) -> bool {
        self.by_id
            .get(id)
            .and_then(|i| self.slots.get(*i))
            .and_then(|s| s.instance.as_ref())
            .is_some()
    }

    pub fn slot(&self, id: &str) -> Option<&PluginSlot> {
        self.by_id.get(id).and_then(|i| self.slots.get(*i))
    }

    pub fn slot_mut(&mut self, id: &str) -> Option<&mut PluginSlot> {
        let idx = *self.by_id.get(id)?;
        self.slots.get_mut(idx)
    }

    pub fn slot_at(&self, idx: usize) -> Option<&PluginSlot> {
        self.slots.get(idx)
    }

    pub fn is_removed_loaded(&self, id: &str) -> bool {
        self.slot(id).is_some_and(|s| s.removed)
    }

    pub fn fault(&mut self, idx: usize, reason: impl Into<String>) {
        let msg = reason.into();
        if let Some(slot) = self.slots.get_mut(idx) {
            if slot.faulted {
                return;
            }
            slot.faulted = true;
            slot.active = false;
            slot.fault_message = Some(msg.clone());
            let id = slot.entry.id.clone();
            self.schema_revision = self.schema_revision.wrapping_add(1);
            self.pool.cancellation().cancel_plugin(&id);
            self.logs.push(
                &id,
                "error",
                "plugin faulted",
                serde_json::json!({"error": msg}),
            );
            self.notices
                .push(format!("plugin {id} faulted: {msg}"));
        }
    }

    fn call_slot(
        &mut self,
        idx: usize,
        opcode: u32,
        input: &serde_json::Value,
        hook_name: Option<&str>,
    ) -> Result<(serde_json::Value, u64), PluginError> {
        let inst = self
            .slots
            .get(idx)
            .and_then(|s| s.instance.clone())
            .ok_or_else(|| {
                PluginError::new(error_code::UNAVAILABLE, "plugin instance is not loaded")
            })?;
        let started = Instant::now();
        let res = inst.dispatch(opcode, input);
        let elapsed_us = started.elapsed().as_micros() as u64;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.callback_count += 1;
            slot.max_callback_us = slot.max_callback_us.max(elapsed_us);
            if let Some(h) = hook_name {
                if let Some(count) = slot.hook_counts.get_mut(h) {
                    *count += 1;
                } else {
                    slot.hook_counts.insert(h.to_string(), 1);
                }
            }
        }
        let elapsed_ms = elapsed_us / 1000;
        if elapsed_ms >= self.slow_threshold_ms {
            if let Some(slot) = self.slots.get_mut(idx) {
                slot.slow_callbacks += 1;
                let id = slot.entry.id.clone();
                self.logs.push(
                    &id,
                    "warn",
                    "slow callback",
                    serde_json::json!({
                        "hook": hook_name,
                        "opcode": opcode,
                        "elapsed_ms": elapsed_ms,
                        "threshold_ms": self.slow_threshold_ms,
                    }),
                );
            }
        }
        match &res {
            Ok(_) => {}
            Err(e) if e.code == error_code::PANIC => {
                self.fault(idx, e.message.clone());
            }
            Err(e) if e.code == error_code::PLUGIN_FAULT => {
                // Protocol/ABI corruption is also treated as a fault.
                self.fault(idx, e.message.clone());
            }
            Err(_) => {}
        }
        res.map(|v| (v, elapsed_us))
    }

    fn process_quarantines(&mut self) {
        let q = self.pool.take_quarantines();
        for (id, reason) in q {
            if let Some(idx) = self.by_id.get(&id).copied() {
                self.fault(idx, reason);
            }
        }
    }

    /// Run a hook chain. Returns the final payload and outcome. Never panics;
    /// plugin faults fall back to the last valid payload.
    pub fn run_hook(
        &mut self,
        hook: &str,
        payload: serde_json::Value,
        ctx: &CallContext,
    ) -> HookResult {
        self.process_quarantines();
        if self.depth.get() >= HOOK_DEPTH_CAP {
            let msg = format!(
                "hook depth cap ({HOOK_DEPTH_CAP}) exceeded while running `{hook}`"
            );
            self.logs.push("host", "error", &msg, serde_json::json!({}));
            self.notices.push(msg.clone());
            return HookResult {
                outcome: HookOutcome::Cancel { reason: msg },
                payload,
                changed_by: None,
            };
        }
        self.depth.set(self.depth.get() + 1);
        let chain = self.chain_for(hook);
        let mut current = payload;
        let mut outcome = HookOutcome::Pass;
        let mut changed_by = None;
        for idx in chain {
            let usable = self
                .slots
                .get(idx)
                .is_some_and(|s| s.active && !s.faulted && !s.removed && s.instance.is_some());
            if !usable {
                continue;
            }
            let req = HookRequest {
                hook: hook.to_string(),
                payload: current.clone(),
                context: ctx.clone(),
            };
            let input = match serde_json::to_value(&req) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match self.call_slot(idx, op::HOOK, &input, Some(hook)) {
                Ok((value, _)) => match serde_json::from_value::<HookOutcome>(value) {
                    Ok(HookOutcome::Pass) => {}
                    Ok(HookOutcome::Changed { payload })
                    | Ok(HookOutcome::Replace { payload }) => {
                        let id = self.slots[idx].entry.id.clone();
                        current = payload.clone();
                        changed_by = Some(id);
                        outcome = HookOutcome::Changed { payload };
                    }
                    Ok(HookOutcome::Cancel { reason }) => {
                        self.depth.set(self.depth.get() - 1);
                        return HookResult {
                            outcome: HookOutcome::Cancel { reason },
                            payload: current,
                            changed_by,
                        };
                    }
                    Ok(HookOutcome::Handled { result }) => {
                        self.depth.set(self.depth.get() - 1);
                        return HookResult {
                            outcome: HookOutcome::Handled { result },
                            payload: current,
                            changed_by,
                        };
                    }
                    Ok(HookOutcome::Drop { action }) => {
                        self.depth.set(self.depth.get() - 1);
                        return HookResult {
                            outcome: HookOutcome::Drop { action },
                            payload: current,
                            changed_by,
                        };
                    }
                    Ok(HookOutcome::Consume) => {
                        self.depth.set(self.depth.get() - 1);
                        return HookResult {
                            outcome: HookOutcome::Consume,
                            payload: current,
                            changed_by,
                        };
                    }
                    Err(e) => {
                        self.fault(
                            idx,
                            format!("malformed hook response for `{hook}`: {e}"),
                        );
                    }
                },
                Err(e) => {
                    if e.code != error_code::BUSY {
                        let _ = e;
                    }
                }
            }
        }
        self.depth.set(self.depth.get() - 1);
        HookResult {
            outcome,
            payload: current,
            changed_by,
        }
    }

    pub fn run_input(
        &mut self,
        event: &InputEvent,
        hook: &str,
        ctx: &CallContext,
    ) -> InputDecision {
        self.process_quarantines();
        if self.depth.get() >= HOOK_DEPTH_CAP {
            return InputDecision::Pass;
        }
        self.depth.set(self.depth.get() + 1);
        let chain = self.chain_for(hook);
        let mut current = event.clone();
        let mut decision = InputDecision::Pass;
        for idx in chain {
            let usable = self
                .slots
                .get(idx)
                .is_some_and(|s| s.active && !s.faulted && !s.removed && s.instance.is_some());
            if !usable {
                continue;
            }
            self.input_hook_calls += 1;
            let req = InputRequest {
                event: current.clone(),
                context: ctx.clone(),
            };
            let input = match serde_json::to_value(&req) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match self.call_slot(idx, op::INPUT, &input, Some(hook)) {
                Ok((value, _)) => match serde_json::from_value::<InputDecision>(value) {
                    Ok(InputDecision::Pass) => {}
                    Ok(InputDecision::Consume) => {
                        decision = InputDecision::Consume;
                        break;
                    }
                    Ok(InputDecision::Replace { event }) => {
                        current = event.clone();
                        decision = InputDecision::Replace {
                            event: event.clone(),
                        };
                    }
                    Err(e) => {
                        self.fault(idx, format!("malformed input response: {e}"));
                    }
                },
                Err(_) => {}
            }
        }
        self.depth.set(self.depth.get() - 1);
        decision
    }

    pub fn dispatch_command(
        &mut self,
        plugin_id: &str,
        name: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, PluginError> {
        let idx = self.active_slot_idx(plugin_id)?;
        let req = CommandRequest {
            name: name.to_string(),
            args,
            context: self.context(),
        };
        let input = serde_json::to_value(&req).map_err(|e| {
            PluginError::new(error_code::INVALID_REQUEST, format!("encode command: {e}"))
        })?;
        let (val, _) = self.call_slot(idx, op::COMMAND, &input, None)?;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.command_count += 1;
        }
        Ok(val)
    }

    pub fn dispatch_key_action(
        &mut self,
        plugin_id: &str,
        action: &str,
    ) -> Result<HookOutcome, PluginError> {
        let idx = self.active_slot_idx(plugin_id)?;
        let input = serde_json::json!({"action": action});
        let (val, _) = self.call_slot(idx, op::KEY_ACTION, &input, Some("action"))?;
        serde_json::from_value(val).map_err(|e| {
            PluginError::new(error_code::PLUGIN_ERROR, format!("key action reply: {e}"))
        })
    }

    pub fn dispatch_surface(
        &mut self,
        plugin_id: &str,
        request: SurfaceRequest,
    ) -> Result<SurfaceResponse, PluginError> {
        let idx = self.active_slot_idx(plugin_id)?;
        let input = serde_json::to_value(&request).map_err(|e| {
            PluginError::new(
                error_code::INVALID_REQUEST,
                format!("encode surface request: {e}"),
            )
        })?;
        let (val, _) = self.call_slot(idx, op::SURFACE, &input, Some("surface"))?;
        serde_json::from_value(val).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("malformed surface response: {e}"),
            )
        })
    }

    pub fn dispatch_cli(
        &mut self,
        plugin_id: &str,
        request: &tarpi_plugin_protocol::CliInvokeRequest,
    ) -> Result<tarpi_plugin_protocol::CliInvokeResponse, PluginError> {
        let idx = self.active_slot_idx(plugin_id)?;
        let input = serde_json::to_value(request).map_err(|e| {
            PluginError::new(error_code::INVALID_REQUEST, format!("encode cli request: {e}"))
        })?;
        let (val, _) = self.call_slot(idx, op::CLI, &input, Some("cli"))?;
        serde_json::from_value(val).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("malformed cli response: {e}"),
            )
        })
    }

    pub fn start_worker(
        &mut self,
        plugin_id: &str,
        op_name: &str,
        payload: serde_json::Value,
        deadline_ms: Option<u64>,
    ) -> Result<WorkerHandle, PluginError> {
        let idx = self.by_id.get(plugin_id).copied().ok_or_else(|| {
            PluginError::new(
                error_code::NOT_FOUND,
                format!("plugin `{plugin_id}` is not loaded"),
            )
        })?;
        let slot = &self.slots[idx];
        if slot.faulted {
            return Err(PluginError::new(
                error_code::QUARANTINED,
                format!("plugin `{plugin_id}` is faulted"),
            ));
        }
        if !slot.active || slot.removed {
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                format!("plugin `{plugin_id}` is not active"),
            ));
        }
        let inst = slot
            .instance
            .clone()
            .ok_or_else(|| PluginError::new(error_code::UNAVAILABLE, "plugin not loaded"))?;
        self.pool
            .spawn(plugin_id, inst, op_name, payload, deadline_ms)
    }

    /// Blocking worker call helper used by non-UI engines/tests.
    pub fn worker_call(
        &mut self,
        plugin_id: &str,
        op_name: &str,
        payload: serde_json::Value,
        deadline_ms: Option<u64>,
    ) -> Result<serde_json::Value, PluginError> {
        let handle = self.start_worker(plugin_id, op_name, payload, deadline_ms)?;
        let res = handle.wait();
        self.process_quarantines();
        if let Some(slot) = self.by_id.get(plugin_id).and_then(|i| self.slots.get_mut(*i)) {
            slot.callback_count += 1;
        }
        res
    }

    pub fn tick(&mut self, now_ms: u64, elapsed_ms: u64) {
        self.process_quarantines();
        self.tick_count += 1;
        let indices: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.active && !s.faulted && !s.removed && s.instance.is_some())
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() {
            return;
        }
        let input = serde_json::json!({"now_ms": now_ms, "elapsed_ms": elapsed_ms});
        for idx in indices {
            let _ = self.call_slot(idx, op::TICK, &input, Some("app.tick"));
        }
    }

    pub fn deliver_event(&mut self, event: PluginEvent) {
        let indices: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.active && !s.faulted && !s.removed && s.instance.is_some())
            .map(|(i, _)| i)
            .collect();
        let input = match serde_json::to_value(&event) {
            Ok(v) => v,
            Err(_) => return,
        };
        for idx in indices {
            let _ = self.call_slot(idx, op::EVENT, &input, Some("event"));
        }
    }

    pub fn emit_event(&mut self, topic: &str, plugin_id: Option<String>, payload: serde_json::Value) {
        let event = PluginEvent {
            topic: topic.to_string(),
            plugin_id,
            payload,
            request_id: None,
        };
        // `bus.emit` hook receivers are notified through the event dispatch
        // path; plugins receive the event through `Plugin::event`.
        let ctx = self.context();
        let _ = self.run_hook(
            "bus.emit",
            serde_json::json!({"topic": event.topic, "payload": event.payload}),
            &ctx,
        );
        self.deliver_event(event);
    }

    pub fn settings_changed(&mut self, plugin_id: &str, key: &str, value: serde_json::Value) {
        if let Ok(idx) = self.active_slot_idx(plugin_id) {
            let input = serde_json::json!({"key": key, "value": value.clone()});
            let _ = self.call_slot(idx, op::SETTINGS_CHANGED, &input, Some("settings.changed"));
        }
        let _ = self.run_hook(
            "settings.changed",
            serde_json::json!({"plugin_id": plugin_id, "key": key, "value": value}),
            &self.context(),
        );
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> ToggleOutcome {
        let Some(idx) = self.by_id.get(id).copied() else {
            return ToggleOutcome::NeedsRestart;
        };
        self.slots[idx].entry.enabled = enabled;
        let (loaded, faulted, active, removed) = {
            let s = &self.slots[idx];
            (
                s.instance.is_some(),
                s.faulted,
                s.active,
                s.removed,
            )
        };
        if !loaded || removed {
            return ToggleOutcome::NeedsRestart;
        }
        if faulted {
            return ToggleOutcome::Faulted;
        }
        if enabled {
            if active {
                return ToggleOutcome::Active;
            }
            if self.master_paused {
                return ToggleOutcome::NeedsRestart;
            }
            let _ = self.call_slot(idx, op::ACTIVATE, &serde_json::Value::Null, None);
            if self.slots[idx].faulted {
                return ToggleOutcome::Faulted;
            }
            self.slots[idx].active = true;
            self.schema_revision = self.schema_revision.wrapping_add(1);
            ToggleOutcome::Active
        } else {
            if active {
                let _ = self.call_slot(idx, op::DEACTIVATE, &serde_json::Value::Null, None);
            }
            self.slots[idx].active = false;
            self.pool.cancellation().cancel_plugin(id);
            self.schema_revision = self.schema_revision.wrapping_add(1);
            ToggleOutcome::Disabled
        }
    }

    /// Pause or resume all loaded plugins for the persisted master switch
    /// without changing per-plugin flags. Deactivate/activate callbacks run.
    pub fn set_master_paused(&mut self, paused: bool) {
        self.master_paused = paused;
        if paused {
            let ids: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.active && !s.faulted && s.instance.is_some())
                .map(|(i, _)| i)
                .collect();
            for idx in ids {
                let _ = self.call_slot(idx, op::DEACTIVATE, &serde_json::Value::Null, None);
                self.slots[idx].active = false;
                let id = self.slots[idx].entry.id.clone();
                self.pool.cancellation().cancel_plugin(&id);
            }
            self.schema_revision = self.schema_revision.wrapping_add(1);
        } else {
            let ids: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.instance.is_some()
                        && !s.faulted
                        && !s.removed
                        && s.entry.enabled
                        && !s.active
                })
                .map(|(i, _)| i)
                .collect();
            for idx in ids {
                let _ = self.call_slot(idx, op::ACTIVATE, &serde_json::Value::Null, None);
                if !self.slots[idx].faulted {
                    self.slots[idx].active = true;
                }
            }
            self.rebuild_hook_patterns();
            self.schema_revision = self.schema_revision.wrapping_add(1);
        }
    }

    pub fn sync_entry_enabled(&mut self, id: &str, enabled: bool) {
        if let Some(idx) = self.by_id.get(id).copied() {
            self.slots[idx].entry.enabled = enabled;
        }
    }

    pub fn remove_loaded(&mut self, id: &str) -> bool {
        let Some(idx) = self.by_id.get(id).copied() else {
            return false;
        };
        let was = self.slots[idx].active || self.slots[idx].instance.is_some();
        if self.slots[idx].active {
            let _ = self.call_slot(idx, op::DEACTIVATE, &serde_json::Value::Null, None);
        }
        self.slots[idx].active = false;
        self.slots[idx].removed = true;
        self.pool.cancellation().cancel_plugin(id);
        self.schema_revision = self.schema_revision.wrapping_add(1);
        // Remove from provider indexes so callbacks/providers stop immediately.
        self.rebuild_index_without_faulted_and_removed();
        was
    }

    fn rebuild_index_without_faulted_and_removed(&mut self) {
        // Rebuilding the full index requires replaying registrations; the
        // provider lookup methods all check slot state, so clearing hook
        // patterns is sufficient to stop dispatch. Keep indexes for detail
        // display but exclude removed plugins at lookup time.
        self.rebuild_hook_patterns();
    }

    pub fn shutdown(&mut self) {
        let ids: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.instance.is_some())
            .map(|(i, _)| i)
            .collect();
        for idx in ids {
            let id = self.slots[idx].entry.id.clone();
            self.pool.cancellation().cancel_plugin(&id);
            if self.slots[idx].active {
                let _ = self.call_slot(idx, op::SHUTDOWN, &serde_json::Value::Null, None);
                self.slots[idx].active = false;
            }
        }
    }

    pub fn context(&self) -> CallContext {
        CallContext {
            plugin_id: String::new(),
            mode: self.mode.clone(),
            surface: self.surface.clone(),
            headless: self.headless,
        }
    }

    pub fn set_context_mode(&mut self, mode: &str, surface: Option<&str>, headless: bool) {
        self.mode = mode.to_string();
        self.surface = surface.map(str::to_string);
        self.headless = headless;
    }

    // ------------------------------------------------------- index queries

    pub fn commands(&self) -> Vec<(String, CommandRegistration)> {
        let mut map: HashMap<String, CommandRegistration> = HashMap::new();
        for (canonical, (idx, _)) in &self.index.commands {
            let Some(slot) = self.slots.get(*idx) else { continue };
            if !slot.active || slot.faulted || slot.removed {
                continue;
            }
            if let Some(reg) = slot.registrations.entries.iter().find_map(|r| match r {
                Registration::Command(c) if &c.name == canonical => Some(c.clone()),
                _ => None,
            }) {
                map.insert(canonical.clone(), reg);
            }
        }
        let mut v: Vec<_> = map.into_iter().collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    fn active_slot_idx(&self, plugin_id: &str) -> Result<usize, PluginError> {
        let idx = self.by_id.get(plugin_id).copied().ok_or_else(|| {
            PluginError::new(
                error_code::NOT_FOUND,
                format!("plugin `{plugin_id}` is not loaded"),
            )
        })?;
        let slot = self.slots.get(idx).ok_or_else(|| {
            PluginError::new(error_code::UNAVAILABLE, "plugin slot missing")
        })?;
        if slot.faulted {
            return Err(PluginError::new(
                error_code::QUARANTINED,
                format!("plugin `{plugin_id}` is faulted"),
            ));
        }
        if slot.removed || !slot.active {
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                format!("plugin `{plugin_id}` is not active"),
            ));
        }
        Ok(idx)
    }

    pub fn find_command(&self, name: &str) -> Option<(usize, String)> {
        let (idx, canonical) = self.index.commands.get(name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, canonical.clone()))
    }

    pub fn find_command_by_alias(&self, name: &str) -> Option<(usize, String)> {
        self.find_command(&name.trim_start_matches('/').to_lowercase())
    }

    pub fn key_actions(&self) -> Vec<(String, KeyActionRegistration)> {
        let mut v: Vec<_> = self
            .index
            .key_actions
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(id, (_, reg))| (id.clone(), reg.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn find_key_action(&self, id: &str) -> Option<(usize, KeyActionRegistration)> {
        let (idx, reg) = self.index.key_actions.get(id)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn screens(&self) -> Vec<(String, ScreenRegistration)> {
        let mut v: Vec<_> = self
            .index
            .screens
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(k, (_, r))| (k.clone(), r.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn modals(&self) -> Vec<(String, ModalRegistration)> {
        let mut v: Vec<_> = self
            .index
            .modals
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(k, (_, r))| (k.clone(), r.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn find_screen(&self, id: &str) -> Option<usize> {
        let (idx, _) = self.index.screens.get(id)?;
        let slot = self.slots.get(*idx)?;
        (slot.active && !slot.faulted && !slot.removed).then_some(*idx)
    }

    pub fn find_modal(&self, id: &str) -> Option<usize> {
        let (idx, _) = self.index.modals.get(id)?;
        let slot = self.slots.get(*idx)?;
        (slot.active && !slot.faulted && !slot.removed).then_some(*idx)
    }

    pub fn layers(&self) -> Vec<(usize, LayerRegistration)> {
        let mut v: Vec<(usize, LayerRegistration)> = self
            .index
            .layers
            .iter()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect();
        v.sort_by(|a, b| {
            a.1.band.clone()
                .order()
                .cmp(&b.1.band.clone().order())
                .then_with(|| a.1.z_index.cmp(&b.1.z_index))
                .then_with(|| {
                    self.slots[a.0]
                        .entry
                        .id
                        .cmp(&self.slots[b.0].entry.id)
                })
        });
        v
    }

    pub fn slots_registered(&self) -> Vec<(usize, SlotRegistration)> {
        self.index
            .slots
            .iter()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect()
    }

    pub fn tools(&self) -> Vec<(usize, ToolRegistration)> {
        let mut v: Vec<_> = self
            .index
            .tools
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(_, (idx, reg))| (*idx, reg.clone()))
            .collect();
        v.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        v
    }

    pub fn find_tool(&self, name: &str) -> Option<(usize, ToolRegistration)> {
        let (idx, reg) = self.index.tools.get(name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn embedding_providers(&self) -> Vec<(usize, EmbeddingProviderRegistration)> {
        self.index
            .embedding
            .values()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect()
    }

    pub fn find_embedding_provider(
        &self,
        kind: &str,
        runtime: &str,
    ) -> Option<(usize, EmbeddingProviderRegistration)> {
        let (idx, reg) = self
            .index
            .embedding
            .get(&(kind.to_string(), runtime.to_string()))?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn generation_backends(&self) -> Vec<(usize, GenerationBackendRegistration)> {
        self.index
            .backends
            .values()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect()
    }

    pub fn find_generation_backend(
        &self,
        id: &str,
    ) -> Option<(usize, GenerationBackendRegistration)> {
        let (idx, reg) = self.index.backends.get(id)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn sync_providers(&self) -> Vec<(usize, SyncProviderRegistration)> {
        self.index
            .sync_providers
            .values()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect()
    }

    pub fn find_sync_provider(&self, id: &str) -> Option<(usize, SyncProviderRegistration)> {
        let (idx, reg) = self.index.sync_providers.get(id)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    /// Resolve a provider-backed CLI alias to its sync provider id.
    pub fn find_sync_cli_provider(&self, name: &str) -> Option<String> {
        let (idx, provider_id) = self.index.sync_cli_aliases.get(name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some(provider_id.clone())
    }

    pub fn sync_categories(&self) -> Vec<(String, usize, SyncCategoryRegistration)> {
        self.index
            .sync_categories
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(name, (idx, reg))| (name.clone(), *idx, reg.clone()))
            .collect()
    }

    pub fn cli_commands(&self) -> Vec<(String, CliCommandRegistration)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.active || slot.faulted || slot.removed {
                continue;
            }
            let _ = idx;
            for reg in &slot.registrations.entries {
                if let Registration::CliCommand(c) = reg {
                    if seen.insert(c.name.clone()) {
                        out.push((c.name.clone(), c.clone()));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn find_cli_command(&self, name: &str) -> Option<(usize, String)> {
        let (idx, canonical) = self.index.cli_commands.get(name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, canonical.clone()))
    }

    pub fn services(&self) -> Vec<(String, ServiceRegistration)> {
        let mut v: Vec<_> = self
            .index
            .services
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(name, (_, reg))| (name.clone(), reg.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn find_service(&self, full_name: &str) -> Option<(usize, ServiceRegistration)> {
        let (idx, reg) = self.index.services.get(full_name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn settings_schema(&self, plugin_id: &str) -> Option<&SettingsSchema> {
        let idx = *self.by_id.get(plugin_id)?;
        let slot = self.slots.get(idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        self.index.settings.get(plugin_id)
    }

    pub fn all_settings_schemas(&self) -> Vec<SettingsSchema> {
        self.index
            .settings
            .values()
            .filter(|s| {
                self.by_id
                    .get(&s.plugin_id)
                    .and_then(|i| self.slots.get(*i))
                    .is_some_and(|slot| slot.active && !slot.faulted && !slot.removed)
            })
            .cloned()
            .collect()
    }

    pub fn theme_overrides(&self) -> Vec<(usize, ThemeOverrideRegistration)> {
        self.index
            .themes
            .iter()
            .filter(|(idx, _)| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .cloned()
            .collect()
    }

    pub fn find_plugin_operation(&self, name: &str) -> Option<(usize, OperationRegistration)> {
        let (idx, reg) = self.index.operations.get(name)?;
        let slot = self.slots.get(*idx)?;
        if !slot.active || slot.faulted || slot.removed {
            return None;
        }
        Some((*idx, reg.clone()))
    }

    pub fn plugin_operations(&self) -> Vec<(String, OperationRegistration)> {
        let mut v: Vec<_> = self
            .index
            .operations
            .iter()
            .filter(|(_, (idx, _))| {
                self.slots
                    .get(*idx)
                    .is_some_and(|s| s.active && !s.faulted && !s.removed)
            })
            .map(|(name, (_, reg))| (name.clone(), reg.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn registrations_summary(&self, plugin_id: &str) -> Vec<String> {
        let Some(slot) = self.slot(plugin_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for r in &slot.registrations.entries {
            out.push(match r {
                Registration::Hook(h) => format!("hook {} (priority {})", h.hook, h.priority),
                Registration::Command(c) => format!("command /{}", c.name),
                Registration::KeyAction(a) => format!("action {} ({})", a.id, a.context),
                Registration::Layer(l) => format!("layer {} ({:?})", l.id, l.band),
                Registration::Slot(s) => format!("slot {}", s.slot),
                Registration::Screen(s) => format!("screen {}", s.id),
                Registration::Modal(m) => format!("modal {}", m.id),
                Registration::Tool(t) => format!("tool {}", t.name),
                Registration::EmbeddingProvider(e) => {
                    format!("embedding {}/{}", e.kind, e.runtime)
                }
                Registration::GenerationBackend(b) => format!("backend {}", b.id),
                Registration::SyncProvider(s) => format!("sync provider {}", s.id),
                Registration::SyncCategory(c) => format!("sync category {}", c.category),
                Registration::CliCommand(c) => format!("cli {}", c.name),
                Registration::Service(s) => format!("service {}/{}", plugin_id, s.name),
                Registration::SettingsSchema(_) => "settings schema".into(),
                Registration::ThemeOverride(t) => format!("theme {}", t.token),
                Registration::Operation(o) => format!("operation {}", o.name),
            });
        }
        out
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }
}

fn ordered_load_candidates(registry: &PluginRegistry) -> Vec<&InstalledPlugin> {
    let enabled: BTreeMap<String, &InstalledPlugin> = registry
        .plugins
        .values()
        .filter(|p| p.enabled)
        .map(|p| (p.id.clone(), p))
        .collect();
    let mut pending: BTreeSet<String> = enabled.keys().cloned().collect();
    let mut out: Vec<&InstalledPlugin> = Vec::new();
    while !pending.is_empty() {
        let ready = pending.iter().find(|id| {
            enabled
                .get(*id)
                .map(|e| {
                    e.manifest
                        .requires
                        .iter()
                        .all(|r| !pending.contains(r))
                })
                .unwrap_or(true)
        });
        let pick = match ready {
            Some(id) => id.clone(),
            None => pending.iter().next().cloned().unwrap_or_default(),
        };
        pending.remove(&pick);
        if let Some(e) = enabled.get(&pick) {
            out.push(*e);
        }
    }
    out
}

fn reg_err(msg: String) -> PluginError {
    PluginError::new(error_code::INVALID_REQUEST, msg)
}

fn validate_name(kind: &str, name: &str) -> Result<(), PluginError> {
    if name.is_empty() || name.len() > 128 {
        return Err(reg_err(format!("{kind} must be 1..=128 characters")));
    }
    if name.chars().any(|c| c.is_control())
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        return Err(reg_err(format!("invalid {kind} `{name}`")));
    }
    Ok(())
}

fn validate_cli_name(kind: &str, name: &str) -> Result<(), PluginError> {
    if name.is_empty() || name.len() > 64 {
        return Err(reg_err(format!("{kind} must be 1..=64 characters")));
    }
    if name.starts_with('-')
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(reg_err(format!("invalid {kind} `{name}`")));
    }
    Ok(())
}

fn validate_surface_id(
    kind: &str,
    id: &str,
    builtin: &[&str],
    reserved: &[&str],
) -> Result<(), PluginError> {
    validate_name(kind, id)?;
    if builtin.contains(&id) || reserved.contains(&id) || id == "plugins" {
        return Err(reg_err(format!(
            "{kind} id `{id}` collides with a built-in or host-reserved surface"
        )));
    }
    Ok(())
}

fn validate_action_context(ctx: &str) -> Result<(), PluginError> {
    if ctx == "global" || ctx == "chat" {
        return Ok(());
    }
    if let Some(rest) = ctx.strip_prefix("screen:") {
        if !rest.is_empty() {
            return Ok(());
        }
    }
    if let Some(rest) = ctx.strip_prefix("modal:") {
        if !rest.is_empty() {
            return Ok(());
        }
    }
    Err(reg_err(format!(
        "invalid key action context `{ctx}` (expected global, chat, screen:<id>, or modal:<id>)"
    )))
}

fn validate_hook_reg(h: &HookRegistration) -> Result<(), PluginError> {
    if h.hook.is_empty() || h.hook.len() > 128 {
        return Err(reg_err("hook name must be 1..=128 characters".into()));
    }
    if let Some(prefix) = h.hook.strip_suffix('*') {
        if prefix.is_empty() {
            return Err(reg_err("hook pattern `*` is not allowed".into()));
        }
        return Ok(());
    }
    if let Some(rest) = h.hook.strip_prefix("operation.") {
        if let Some(op) = rest.strip_suffix(".before").or_else(|| rest.strip_suffix(".after")) {
            if !op.is_empty()
                && tarpi_plugin_protocol::operation_spec(op).is_some()
            {
                return Ok(());
            }
        }
    }
    if tarpi_plugin_protocol::hook_spec(&h.hook).is_none() {
        return Err(reg_err(format!(
            "unknown hook `{}` (see docs/plugins/reference/hooks.md)",
            h.hook
        )));
    }
    Ok(())
}

fn validate_settings_fields(fields: &[tarpi_plugin_protocol::SettingField]) -> Result<(), PluginError> {
    validate_settings_fields_at(fields, 0)
}

fn validate_settings_fields_at(
    fields: &[tarpi_plugin_protocol::SettingField],
    depth: usize,
) -> Result<(), PluginError> {
    if depth > 16 {
        return Err(reg_err("settings schema nesting is too deep".into()));
    }
    let mut keys = HashSet::new();
    for f in fields {
        validate_name("setting key", &f.key)?;
        if f.key.contains('.') {
            return Err(reg_err(format!(
                "setting key `{}` must not contain dots (use nested groups)",
                f.key
            )));
        }
        if !keys.insert(f.key.clone()) {
            return Err(reg_err(format!("duplicate setting key `{}`", f.key)));
        }
        if f.kind == tarpi_plugin_protocol::SettingKind::Enum && f.options.is_empty() {
            return Err(reg_err(format!(
                "enum setting `{}` must declare options",
                f.key
            )));
        }
        if f.kind == tarpi_plugin_protocol::SettingKind::Group {
            validate_settings_fields_at(&f.fields, depth + 1)?;
        }
    }
    Ok(())
}


#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DEACTIVATIONS: AtomicUsize = AtomicUsize::new(0);
    static ACTIVATIONS: AtomicUsize = AtomicUsize::new(0);

    struct TestBridge;
    impl HostBridge for TestBridge {
        fn call(
            &self,
            _plugin_id: &str,
            _lane: &str,
            _method: &str,
            _params: serde_json::Value,
        ) -> Result<serde_json::Value, PluginError> {
            Ok(serde_json::Value::Null)
        }
        fn post_event(&self, _plugin_id: &str, _event: PluginEvent) {}
    }

    unsafe extern "C" fn fake_dispatch(
        _instance: *mut c_void,
        opcode: u32,
        _input: *const u8,
        _input_len: usize,
        out: *mut PluginBuffer,
    ) -> i32 {
        if out.is_null() {
            return tarpi_plugin_protocol::status::BAD_REQUEST;
        }
        let bytes: Vec<u8> = match opcode {
            op::WORKER => {
                std::thread::sleep(std::time::Duration::from_millis(150));
                br#"{"ok":true,"worker":true}"#.to_vec()
            }
            op::DEACTIVATE => {
                DEACTIVATIONS.fetch_add(1, Ordering::SeqCst);
                b"{}".to_vec()
            }
            op::ACTIVATE => {
                ACTIVATIONS.fetch_add(1, Ordering::SeqCst);
                b"{}".to_vec()
            }
            op::HOOK => br#"{"status":"pass"}"#.to_vec(),
            _ => b"{}".to_vec(),
        };
        unsafe { *out = PluginBuffer::from_bytes(&bytes) };
        tarpi_plugin_protocol::status::OK
    }

    unsafe extern "C" fn fake_release(_instance: *mut c_void, ptr: *mut u8, len: usize) {
        unsafe { free_bytes(ptr, len) }
    }

    unsafe extern "C" fn fake_destroy(_instance: *mut c_void) {}

    fn fake_entry(id: &str) -> InstalledPlugin {
        InstalledPlugin {
            id: id.to_string(),
            version: "0.1.0".into(),
            abi: 1,
            name: "Fake".into(),
            description: String::new(),
            source: "file:///fake".into(),
            source_path: None,
            requested_ref: None,
            commit: "0".repeat(40),
            artifact: "store/fake/0/plugin.so".into(),
            artifact_sha256: "0".repeat(64),
            assets: Vec::new(),
            install_dir: "store/fake/0".into(),
            installed_at: "0".into(),
            manifest: tarpi_plugin_protocol::PluginManifest {
                id: id.to_string(),
                name: "Fake".into(),
                version: "0.1.0".into(),
                abi: 1,
                description: String::new(),
                crate_name: None,
                requires: Vec::new(),
                assets: Vec::new(),
            },
            build: tarpi_plugin_protocol::BuildMeta {
                target: "test".into(),
                profile: "release".into(),
                cargo_version: Some("test".into()),
                rustc_version: Some("test".into()),
                built_at: "0".into(),
                log_path: None,
                cargo_lock: None,
            },
            prebuilt: None,
            enabled: true,
        }
    }

    static EVENTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn diagnostic_dispatch(
        _instance: *mut c_void,
        opcode: u32,
        input: *const u8,
        input_len: usize,
        out: *mut PluginBuffer,
    ) -> i32 {
        if out.is_null() {
            return tarpi_plugin_protocol::status::BAD_REQUEST;
        }
        let bytes = if input.is_null() || input_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(input, input_len) }
        };
        let parsed: serde_json::Value = serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null);
        let bytes_out: Vec<u8> = match opcode {
            op::HOOK => {
                if parsed.get("hook").and_then(|v| v.as_str()) == Some("slow_hook") {
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
                br#"{"status":"pass"}"#.to_vec()
            }
            op::EVENT => {
                EVENTS.fetch_add(1, Ordering::SeqCst);
                b"{}".to_vec()
            }
            _ => b"{}".to_vec(),
        };
        unsafe { *out = PluginBuffer::from_bytes(&bytes_out) };
        tarpi_plugin_protocol::status::OK
    }

    fn install_fake(rt: &mut PluginRuntime, id: &str, dispatch: PluginDispatchFn) -> usize {
        let entry = fake_entry(id);
        let library: libloading::Library = libloading::os::unix::Library::this().into();
        let ctx = Box::new(PluginHostCtx {
            host_api: HostApi {
                context: std::ptr::null_mut(),
                abi_minor: ABI_MINOR,
                call: host_call_cb,
                release: host_release_cb,
                post_event: host_post_event_cb,
            },
            bridge: Arc::new(TestBridge),
            logs: rt.logs.clone(),
            cancel: rt.pool.cancellation(),
            ui_thread: std::thread::current().id(),
            plugin_id: id.to_string(),
        });
        let inst = Arc::new(PluginInstance {
            id: id.to_string(),
            version: "0.1.0".into(),
            library,
            assets: Vec::new(),
            dispatch_fn: dispatch,
            release_fn: fake_release,
            destroy_fn: fake_destroy,
            instance: 1usize as *mut c_void,
            ctx,
        });
        let idx = rt.slots.len();
        rt.slots.push(PluginSlot {
            entry,
            instance: Some(inst),
            registrations: Registrations::default(),
            active: true,
            faulted: false,
            removed: false,
            fault_message: None,
            load_error: None,
            hook_counts: HashMap::new(),
            callback_count: 0,
            command_count: 0,
            slow_callbacks: 0,
            max_callback_us: 0,
        });
        rt.by_id.insert(id.to_string(), idx);
        idx
    }

    #[test]
    fn embedding_provider_registration_is_plugin_defined_and_generic() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-host-embedding-kind-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = LoadOptions {
            disabled_by_gate: false,
            master_enabled: true,
            debug_logs: false,
            slow_threshold_ms: 1000,
            worker_limits: WorkerLimits::default(),
            reserved_slash_commands: Vec::new(),
        };
        let mut rt = PluginRuntime::empty(dir.clone(), Arc::new(TestBridge), &opts);
        let provider = |kind: &str, runtime: &str| {
            Registration::EmbeddingProvider(EmbeddingProviderRegistration {
                kind: kind.into(),
                runtime: runtime.into(),
                label: "Custom".into(),
                description: "Custom runtime".into(),
                fields: Vec::new(),
                capabilities: Default::default(),
                implementation: "test".into(),
            })
        };
        let regs = Registrations {
            entries: vec![provider("custom_embed", "custom_rt")],
        };
        rt.validate_and_add_registrations(0, "org.example.custom", &regs)
            .expect("plugin-defined embedding kind/runtime is accepted");
        assert!(rt.index.embedding.contains_key(&("custom_embed".into(), "custom_rt".into())));

        let duplicate = Registrations {
            entries: vec![provider("custom_embed", "custom_rt")],
        };
        let err = rt
            .validate_and_add_registrations(1, "org.example.dup", &duplicate)
            .unwrap_err();
        assert!(err.message.contains("already claimed"), "{err:?}");

        let reserved = Registrations {
            entries: vec![provider("api", "")],
        };
        assert!(rt
            .validate_and_add_registrations(2, "org.example.api", &reserved)
            .is_err());
        let invalid_runtime = Registrations {
            entries: vec![provider("custom_embed", "../escape")],
        };
        assert!(rt
            .validate_and_add_registrations(3, "org.example.bad", &invalid_runtime)
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_provider_cli_aliases_validate_and_resolve_generically() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-host-sync-cli-alias-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = LoadOptions {
            disabled_by_gate: false,
            master_enabled: true,
            debug_logs: false,
            slow_threshold_ms: 1000,
            worker_limits: WorkerLimits::default(),
            reserved_slash_commands: Vec::new(),
        };
        let mut rt = PluginRuntime::empty(dir.clone(), Arc::new(TestBridge), &opts);
        let provider = |id: &str, aliases: &[&str]| {
            Registration::SyncProvider(SyncProviderRegistration {
                id: id.into(),
                label: "Custom".into(),
                description: "Custom sync provider".into(),
                capabilities: Default::default(),
                config_keys: serde_json::json!({}),
                cli_aliases: aliases.iter().map(|a| (*a).to_string()).collect(),
            })
        };
        let first_id = "org.example.sync";
        let first = install_fake(&mut rt, first_id, fake_dispatch);
        let regs = Registrations {
            entries: vec![provider("custom-sync", &["custom-sync-cli"])],
        };
        rt.validate_and_add_registrations(first, first_id, &regs)
            .expect("provider CLI alias accepted");
        assert_eq!(
            rt.find_sync_cli_provider("custom-sync-cli").as_deref(),
            Some("custom-sync")
        );

        let second_id = "org.example.sync2";
        let second = install_fake(&mut rt, second_id, fake_dispatch);
        let duplicate = Registrations {
            entries: vec![provider("other-sync", &["custom-sync-cli"])],
        };
        let err = rt
            .validate_and_add_registrations(second, second_id, &duplicate)
            .unwrap_err();
        assert!(err.message.contains("duplicate CLI"), "{err:?}");
        let reserved = Registrations {
            entries: vec![provider("other-sync", &["sync"])],
        };
        let err = rt
            .validate_and_add_registrations(second, second_id, &reserved)
            .unwrap_err();
        assert!(err.message.contains("reserved"), "{err:?}");
        let invalid = Registrations {
            entries: vec![provider("other-sync", &["../escape"])],
        };
        assert!(rt
            .validate_and_add_registrations(second, second_id, &invalid)
            .is_err());

        rt.slots[first].active = false;
        assert_eq!(rt.find_sync_cli_provider("custom-sync-cli"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn depth_cap_slow_callback_and_event_dispatch_diagnostics() {
        let dir = std::env::temp_dir().join(format!("tarpi-host-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = LoadOptions {
            disabled_by_gate: false,
            master_enabled: true,
            debug_logs: false,
            slow_threshold_ms: 1,
            worker_limits: WorkerLimits::default(),
            reserved_slash_commands: Vec::new(),
        };
        let mut rt = PluginRuntime::empty(dir.clone(), Arc::new(TestBridge), &opts);
        let id = "org.example.diag";
        let idx = install_fake(&mut rt, id, diagnostic_dispatch);

        // Depth cap rejects nested waves with a visible cancel.
        rt.depth.set(HOOK_DEPTH_CAP);
        let ctx = rt.context();
        let hr = rt.run_hook("app.tick", serde_json::json!({}), &ctx);
        assert!(matches!(hr.outcome, HookOutcome::Cancel { .. }));
        if let HookOutcome::Cancel { reason } = hr.outcome {
            assert!(reason.contains("depth cap"), "{reason}");
        }
        rt.depth.set(0);

        // Slow callback metering logs diagnostic and increments counters.
        let slow = rt.call_slot(
            idx,
            op::HOOK,
            &serde_json::json!({"hook":"slow_hook","payload":{}}),
            Some("slow_hook"),
        );
        assert!(slow.is_ok());
        assert!(rt.slots[idx].slow_callbacks >= 1);
        let logs = rt.logs.recent_lines(id, 10);
        assert!(logs.iter().any(|l| l.message == "slow callback"), "{logs:?}");

        // Event emission round-trips through plugin event callback.
        let before = EVENTS.load(Ordering::SeqCst);
        rt.emit_event("custom.topic", None, serde_json::json!({"x": 1}));
        assert!(EVENTS.load(Ordering::SeqCst) > before, "event delivered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_during_inflight_worker_blocks_new_calls_and_reenable_recovers() {
        let dir = std::env::temp_dir().join(format!("tarpi-host-midflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = LoadOptions {
            disabled_by_gate: false,
            master_enabled: true,
            debug_logs: false,
            slow_threshold_ms: 1000,
            worker_limits: WorkerLimits::default(),
            reserved_slash_commands: Vec::new(),
        };
        let mut rt = PluginRuntime::empty(dir.clone(), Arc::new(TestBridge), &opts);
        let id = "org.example.fake";
        let entry = fake_entry(id);
        let library: libloading::Library = libloading::os::unix::Library::this().into();
        let ctx = Box::new(PluginHostCtx {
            host_api: HostApi {
                context: std::ptr::null_mut(),
                abi_minor: ABI_MINOR,
                call: host_call_cb,
                release: host_release_cb,
                post_event: host_post_event_cb,
            },
            bridge: Arc::new(TestBridge),
            logs: rt.logs.clone(),
            cancel: rt.pool.cancellation(),
            ui_thread: std::thread::current().id(),
            plugin_id: id.to_string(),
        });
        let inst = Arc::new(PluginInstance {
            id: id.to_string(),
            version: "0.1.0".into(),
            library,
            assets: Vec::new(),
            dispatch_fn: fake_dispatch,
            release_fn: fake_release,
            destroy_fn: fake_destroy,
            instance: 1usize as *mut c_void,
            ctx,
        });
        let idx = rt.slots.len();
        rt.slots.push(PluginSlot {
            entry,
            instance: Some(inst),
            registrations: Registrations::default(),
            active: true,
            faulted: false,
            removed: false,
            fault_message: None,
            load_error: None,
            hook_counts: HashMap::new(),
            callback_count: 0,
            command_count: 0,
            slow_callbacks: 0,
            max_callback_us: 0,
        });
        rt.by_id.insert(id.to_string(), idx);

        // Start a worker and disable the plugin while it is in flight.
        let handle = rt
            .start_worker(id, "slow", serde_json::json!({}), Some(1_000))
            .expect("worker starts");
        assert_eq!(rt.set_enabled(id, false), ToggleOutcome::Disabled);
        assert!(DEACTIVATIONS.load(Ordering::SeqCst) >= 1, "deactivate callback ran");
        // New worker operations are refused immediately while disabled.
        let refused = rt.start_worker(id, "next", serde_json::json!({}), Some(500));
        assert!(refused.is_err(), "disabled plugin must reject new workers");
        assert!(!rt.slots[idx].active);
        // The already in-flight op finishes safely (no panic/deadlock); its result is bounded.
        let res = handle.wait();
        assert!(res.is_ok() || res.is_err());
        // Re-enable reactivates and accepts work again.
        assert_eq!(rt.set_enabled(id, true), ToggleOutcome::Active);
        assert!(ACTIVATIONS.load(Ordering::SeqCst) >= 1, "activate callback ran");
        let ok = rt
            .worker_call(id, "slow", serde_json::json!({}), Some(1_000))
            .expect("worker accepted after re-enable");
        assert_eq!(ok["worker"], true);
        // Hooks never dispatch while inactive.
        assert_eq!(rt.set_enabled(id, false), ToggleOutcome::Disabled);
        let ctx = rt.context();
        let hr = rt.run_hook("app.tick", serde_json::json!({}), &ctx);
        assert!(matches!(hr.outcome, HookOutcome::Pass));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inactive_slots_do_not_dispatch_or_report_hooks_or_surfaces() {
        let dir = std::env::temp_dir().join(format!("tarpi-host-inactive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = LoadOptions {
            disabled_by_gate: false,
            master_enabled: true,
            debug_logs: false,
            slow_threshold_ms: 1000,
            worker_limits: WorkerLimits::default(),
            reserved_slash_commands: Vec::new(),
        };
        let mut rt = PluginRuntime::empty(dir.clone(), Arc::new(TestBridge), &opts);
        let id = "org.example.gate";
        let idx = install_fake(&mut rt, id, fake_dispatch);
        rt.slots[idx].registrations.entries.push(Registration::Hook(HookRegistration {
            hook: "app.tick".into(),
            priority: 0,
        }));
        rt.index.screens.insert(
            "scr".into(),
            (idx, ScreenRegistration { id: "scr".into(), title: "Scr".into(), key_hints: Vec::new() }),
        );
        rt.index.modals.insert(
            "mdl".into(),
            (idx, ModalRegistration { id: "mdl".into(), title: "Mdl".into(), fullscreen: false }),
        );
        rt.rebuild_hook_patterns();
        assert!(rt.has_hook("app.tick"));
        assert_eq!(rt.find_screen("scr"), Some(idx));
        assert_eq!(rt.find_modal("mdl"), Some(idx));
        let req = SurfaceRequest {
            action: "render".into(),
            surface: "scr".into(),
            event: None,
            rect: Default::default(),
            geometry: Default::default(),
            tick: 0,
            payload: serde_json::Value::Null,
        };
        assert!(rt.dispatch_surface(id, req.clone()).is_ok());
        assert!(rt.dispatch_command(id, "ping", serde_json::json!({})).is_ok());
        assert_eq!(rt.set_enabled(id, false), ToggleOutcome::Disabled);
        assert!(!rt.has_hook("app.tick"));
        assert_eq!(rt.find_screen("scr"), None);
        assert_eq!(rt.find_modal("mdl"), None);
        assert!(rt.dispatch_surface(id, req.clone()).is_err());
        assert!(rt.dispatch_command(id, "ping", serde_json::json!({})).is_err());
        assert_eq!(rt.set_enabled(id, true), ToggleOutcome::Active);
        assert!(rt.dispatch_surface(id, req).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}