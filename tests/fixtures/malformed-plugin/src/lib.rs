//! Raw ABI fixture that intentionally returns malformed JSON so the host's
//! protocol validation, fault logging and quarantine paths are exercised.
use std::ffi::c_void;
use tarpi_plugin_protocol::*;

unsafe extern "C" fn create(
    _host: *const HostApi,
    _plugin_dir: *const std::ffi::c_char,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return status::BAD_REQUEST;
    }
    // Non-null opaque sentinel; destroy/free functions do not dereference it.
    unsafe { *out = 1usize as *mut c_void };
    status::OK
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

unsafe extern "C" fn dispatch(
    _instance: *mut c_void,
    opcode: u32,
    _input: *const u8,
    _input_len: usize,
    out: *mut PluginBuffer,
) -> i32 {
    if out.is_null() {
        return status::BAD_REQUEST;
    }
    unsafe { *out = PluginBuffer::empty() };
    if opcode == op::INIT {
        if env_truthy("MALFORMED_INIT") {
            unsafe { *out = PluginBuffer::from_bytes(b"{\"registrations\": [broken") };
            return status::OK;
        }
        let valid = br#"{"registrations":{"entries":[{"kind":"hook","data":{"hook":"cli.dispatch.before","priority":0}}]},"plugin_version":"0.1.0"}"#;
        unsafe { *out = PluginBuffer::from_bytes(valid) };
        return status::OK;
    }
    if opcode == op::HOOK {
        // Invalid JSON HookOutcome: host must fault/quarantine this plugin.
        unsafe { *out = PluginBuffer::from_bytes(b"{\"status\":\"pass\"") };
        return status::OK;
    }
    if opcode == op::DEACTIVATE || opcode == op::ACTIVATE || opcode == op::SHUTDOWN {
        unsafe { *out = PluginBuffer::empty() };
        return status::OK;
    }
    unsafe { *out = PluginBuffer::from_bytes(b"{}") };
    status::OK
}

unsafe extern "C" fn release(_instance: *mut c_void, ptr: *mut u8, len: usize) {
    unsafe { free_bytes(ptr, len) }
}

unsafe extern "C" fn destroy(_instance: *mut c_void) {}

static ID: &[u8] = b"org.example.malformed\0";
static VERSION: &[u8] = b"0.1.0\0";
static DESC: PluginDescriptor = PluginDescriptor {
    abi_major: ABI_MAJOR,
    abi_minor: ABI_MINOR,
    id: ID.as_ptr() as *const std::ffi::c_char,
    version: VERSION.as_ptr() as *const std::ffi::c_char,
    create,
    dispatch,
    release,
    destroy,
};

#[no_mangle]
pub extern "C" fn tarpi_plugin_v1() -> *const PluginDescriptor {
    &DESC
}
