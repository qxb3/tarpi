//! Shared protocol types for the tarpi native plugin ABI.
//!
//! This crate contains only serializable wire types, constants, and validation
//! helpers. Both the host and the author-facing SDK depend on it. No tarpi
//! application internals or Rust ABI types live here.
//!
//! The ABI is a stable C ABI (`tarpi_plugin_v1`). v1 payloads are JSON encoded
//! using the serde types in this crate. Unknown fields are ignored on both
//! sides for forward compatibility; additive hooks and operations bump the
//! ABI minor, semantic breaks bump the major and the SDK release tag.

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod docs;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// Major ABI version. Embedded in the exported symbol name `tarpi_plugin_v1`.
pub const ABI_MAJOR: u32 = 1;
/// Minor ABI version negotiated during `init`. Additive changes bump this.
pub const ABI_MINOR: u32 = 2;
/// Documentation tag authors pin in plugin `Cargo.toml` files.
pub const SDK_TAG: &str = "plugin-sdk-v1.1.0";
/// Registry file schema version.
pub const REGISTRY_VERSION: u32 = 2;
/// Prebuilt release metadata (`prebuilt.json`) schema version.
pub const PREBUILT_SCHEMA: u32 = 1;
/// Archive `build.json` metadata schema version (implicit in `build.json`).
pub const PREBUILT_ARCHIVE_VERSION: u32 = 1;
/// Maximum nested hook waves originating from one event.
pub const HOOK_DEPTH_CAP: usize = 64;
/// Maximum queued operations in one batch / per callback wave.
pub const OPERATION_BATCH_CAP: usize = 256;
/// Default worker deadline in milliseconds (callers may shorten it).
pub const DEFAULT_WORKER_DEADLINE_MS: u64 = 30_000;

/// Dispatch opcodes used for host -> plugin calls (stable).
pub mod op {
    pub const INIT: u32 = 1;
    pub const HOOK: u32 = 2;
    pub const COMMAND: u32 = 3;
    pub const INPUT: u32 = 4;
    pub const KEY_ACTION: u32 = 5;
    pub const SURFACE: u32 = 6;
    pub const WORKER: u32 = 7;
    pub const EVENT: u32 = 8;
    pub const TICK: u32 = 9;
    pub const DEACTIVATE: u32 = 10;
    pub const ACTIVATE: u32 = 11;
    pub const SHUTDOWN: u32 = 12;
    pub const SERVICE: u32 = 13;
    pub const CLI: u32 = 14;
    pub const SETTINGS_CHANGED: u32 = 15;
}

/// Host-call opcodes used for plugin -> host calls. All data is JSON.
pub mod host_op {
    /// Synchronous method call (reads and queued mutations). See `host_method`.
    pub const CALL: u32 = 1;
    /// Log a diagnostic line (allowed from both lanes and raw threads).
    pub const LOG: u32 = 2;
    /// Request a redraw / wake the UI loop.
    pub const WAKE: u32 = 3;
}

/// Transport status codes returned by C ABI entry points.
pub mod status {
    pub const OK: i32 = 0;
    pub const PLUGIN_ERROR: i32 = 1;
    pub const PANIC: i32 = 2;
    pub const BAD_REQUEST: i32 = 3;
    pub const BUSY: i32 = 4;
}

/// Error codes carried in [`PluginError::code`].
pub mod error_code {
    pub const INVALID_MANIFEST: &str = "invalid_manifest";
    pub const MISSING_ARTIFACT: &str = "missing_artifact";
    pub const CHECKSUM_MISMATCH: &str = "checksum_mismatch";
    pub const ABI_MISMATCH: &str = "abi_mismatch";
    pub const MISSING_SYMBOL: &str = "missing_symbol";
    pub const LOAD_FAILED: &str = "load_failed";
    pub const MALFORMED_REGISTRY: &str = "malformed_registry";
    pub const UNKNOWN_HOOK: &str = "unknown_hook";
    pub const UNKNOWN_METHOD: &str = "unknown_method";
    pub const INVALID_REQUEST: &str = "invalid_request";
    pub const DENIED: &str = "denied";
    pub const WRONG_THREAD: &str = "wrong_thread";
    pub const UNAVAILABLE: &str = "unavailable";
    pub const TIMEOUT: &str = "timeout";
    pub const CANCELLED: &str = "cancelled";
    pub const ABANDONED: &str = "abandoned";
    pub const QUARANTINED: &str = "quarantined";
    pub const PLUGIN_FAULT: &str = "plugin_fault";
    pub const PLUGIN_ERROR: &str = "plugin_error";
    pub const PANIC: &str = "panic";
    pub const CONFLICT: &str = "conflict";
    pub const NOT_FOUND: &str = "not_found";
    pub const ALREADY_REGISTERED: &str = "already_registered";
    pub const BUSY: &str = "busy";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginError {
    pub code: String,
    pub message: String,
}

impl PluginError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PluginError {}

// ------------------------------------------------------------------ C ABI

/// Owned byte buffer crossing the C ABI. The producing side allocates and the
/// receiving side releases it through the producing side's release function.
#[repr(C)]
#[derive(Debug)]
pub struct PluginBuffer {
    ptr: *mut u8,
    len: usize,
}

impl PluginBuffer {
    pub fn empty() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
        }
    }

    /// Allocate a buffer from bytes. Release with [`free_bytes`] (or the
    /// plugin descriptor's `release` function).
    pub fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self::empty();
        }
        let boxed: Box<[u8]> = bytes.to_vec().into_boxed_slice();
        let len = boxed.len();
        let ptr = Box::into_raw(boxed) as *mut u8;
        Self { ptr, len }
    }

    /// Take ownership of an existing byte vector without copying its contents.
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        if bytes.is_empty() {
            return Self::empty();
        }
        let boxed: Box<[u8]> = bytes.into_boxed_slice();
        let len = boxed.len();
        let ptr = Box::into_raw(boxed) as *mut u8;
        Self { ptr, len }
    }

    pub fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            // SAFETY: produced by `from_bytes` / `from_vec` or a matching FFI
            // allocator with this length.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrow the raw parts for passing to the owning side's release callback.
    pub fn raw_parts(&self) -> (*mut u8, usize) {
        (self.ptr, self.len)
    }
}

/// Free a buffer allocated by [`PluginBuffer::from_bytes`].
///
/// # Safety
/// `ptr` and `len` must come from a matching `from_bytes` allocation that has
/// not been freed yet.
pub unsafe fn free_bytes(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        // SAFETY: allocated as Box<[u8]> with this len.
        let slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
        drop(unsafe { Box::from_raw(slice) });
    }
}

/// Host API table passed to the plugin at creation. Function pointers use only
/// C types; `context` is opaque and valid until the plugin is destroyed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApi {
    pub context: *mut std::ffi::c_void,
    pub abi_minor: u32,
    /// `call(context, opcode, input_ptr, input_len, out) -> status`
    pub call: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        u32,
        *const u8,
        usize,
        *mut PluginBuffer,
    ) -> i32,
    /// Release a buffer the *host* returned through `call`/`post_event`.
    pub release: unsafe extern "C" fn(*mut std::ffi::c_void, *mut u8, usize),
    /// Post an event from any thread (thread-safe). `bytes` is borrowed for
    /// the duration of the call.
    pub post_event: unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize) -> i32,
}

pub type PluginCreateFn = unsafe extern "C" fn(
    host: *const HostApi,
    plugin_dir: *const std::ffi::c_char,
    out_instance: *mut *mut std::ffi::c_void,
) -> i32;
pub type PluginDispatchFn = unsafe extern "C" fn(
    instance: *mut std::ffi::c_void,
    opcode: u32,
    input: *const u8,
    input_len: usize,
    out: *mut PluginBuffer,
) -> i32;
pub type PluginReleaseFn =
    unsafe extern "C" fn(instance: *mut std::ffi::c_void, ptr: *mut u8, len: usize);
pub type PluginDestroyFn = unsafe extern "C" fn(instance: *mut std::ffi::c_void);

/// Exported descriptor returned by `tarpi_plugin_v1()`.
#[repr(C)]
pub struct PluginDescriptor {
    pub abi_major: u32,
    pub abi_minor: u32,
    pub id: *const std::ffi::c_char,
    pub version: *const std::ffi::c_char,
    pub create: PluginCreateFn,
    pub dispatch: PluginDispatchFn,
    pub release: PluginReleaseFn,
    pub destroy: PluginDestroyFn,
}

// SAFETY: a descriptor is static metadata: pointers refer to static C strings
// and stateless C ABI functions.
unsafe impl Send for PluginDescriptor {}
unsafe impl Sync for PluginDescriptor {}

// ------------------------------------------------------------- manifest

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    pub plugin: PluginManifest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub abi: u32,
    #[serde(default)]
    pub description: String,
    /// Optional Cargo package name when the repository is a workspace.
    #[serde(default, rename = "crate")]
    pub crate_name: Option<String>,
    /// Optional soft load-order hints. Missing entries never block loading.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Optional supporting files/dirs packaged beside the cdylib under `lib/`.
    #[serde(default)]
    pub assets: Vec<String>,
}

/// Validate a plugin id: lowercase ASCII letters, digits, `.`, `_`, `-`,
/// non-empty, no leading/trailing separator, max 128 chars, no `..`.
pub fn validate_plugin_id(id: &str) -> Result<(), PluginError> {
    if id.is_empty() || id.len() > 128 {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            "plugin id must be 1..=128 characters",
        ));
    }
    if id.starts_with('.') || id.ends_with('.') || id.starts_with('-') || id.ends_with('-') {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("plugin id `{id}` may not start or end with a separator"),
        ));
    }
    if id.contains("..") || id.contains('/') || id.contains('\\') {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("plugin id `{id}` contains a path separator or `..`"),
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("plugin id `{id}` may only use lowercase letters, digits, '.', '_' and '-'"),
        ));
    }
    Ok(())
}

/// Validate a semver-like version (MAJOR.MINOR.PATCH with optional suffix).
pub fn validate_version(version: &str) -> Result<(), PluginError> {
    let core = version.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("plugin version `{version}` must be semver MAJOR.MINOR.PATCH"),
        ));
    }
    Ok(())
}

/// Validate a relative asset path (no absolute paths, no `..`, no symlink
/// syntax, only normalized path components).
pub fn validate_relative_path(path: &str) -> Result<(), PluginError> {
    if path.is_empty() || path.len() > 512 {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            "relative path must be 1..=512 characters",
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("path `{path}` must be relative"),
        ));
    }
    if path.chars().any(|c| c.is_control()) {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("path `{path}` contains control characters"),
        ));
    }
    for comp in path.split(['/', '\\']) {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("path `{path}` contains an invalid path component"),
            ));
        }
    }
    Ok(())
}

/// Repository-level marker for a repository containing several plugins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginGroupManifest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: String,
    pub paths: Vec<String>,
}

impl PluginGroupManifest {
    pub fn validate(&self) -> Result<(), PluginError> {
        let bad = |msg: String| Err(PluginError::new(error_code::INVALID_MANIFEST, msg));
        if self.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
            return bad("group name must not be empty".into());
        }
        if self.paths.is_empty() {
            return bad("group manifest needs at least one plugin path".into());
        }
        if self.paths.len() > 128 {
            return bad("group manifest has too many plugin paths".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for path in &self.paths {
            validate_relative_path(path)?;
            let normalized = path.replace('\\', "/");
            let trimmed = normalized.trim_end_matches('/');
            if trimmed.is_empty()
                || trimmed == "."
                || trimmed
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
            {
                return bad(format!("invalid group member path `{path}`"));
            }
            if !seen.insert(trimmed.to_string()) {
                return bad(format!("duplicate group member path `{path}`"));
            }
        }
        Ok(())
    }
}

/// Root `tarpi-plugin.toml`: either one plugin or a group of plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoManifest {
    Plugin(PluginManifest),
    Group(PluginGroupManifest),
}

impl RepoManifest {
    pub fn parse_toml(text: &str) -> Result<Self, PluginError> {
        let mut sections = parse_toml_sections(text)?;
        if sections.len() != 1 {
            let names = sections.keys().cloned().collect::<Vec<_>>().join(", ");
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("manifest must contain exactly one [plugin] or [group] section (found: {names})"),
            ));
        }
        if let Some(section) = sections.remove("plugin") {
            return Ok(RepoManifest::Plugin(parse_plugin_section(section)?));
        }
        if let Some(section) = sections.remove("group") {
            let group = parse_group_section(section)?;
            group.validate()?;
            return Ok(RepoManifest::Group(group));
        }
        let name = sections.keys().next().cloned().unwrap_or_default();
        Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("unknown manifest section `[{name}]`"),
        ))
    }
}

impl PluginManifest {
    pub fn validate(&self) -> Result<(), PluginError> {
        validate_plugin_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "plugin name is required",
            ));
        }
        validate_version(&self.version)?;
        if self.abi != ABI_MAJOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "manifest declares ABI {} but this host supports ABI {}",
                    self.abi, ABI_MAJOR
                ),
            ));
        }
        if let Some(c) = &self.crate_name {
            if c.trim().is_empty()
                || !c
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
            {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("invalid crate name `{c}`"),
                ));
            }
        }
        for r in &self.requires {
            validate_plugin_id(r)?;
            if r == &self.id {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    "a plugin may not require itself",
                ));
            }
        }
        if self.assets.len() > 128 {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "too many declared assets",
            ));
        }
        for a in &self.assets {
            validate_relative_path(a)?;
            let normalized = a.replace('\\', "/");
            if matches!(
                normalized.as_str(),
                "manifest.json" | "build.json" | "Cargo.lock" | "plugin.so" | "plugin.dylib" | "plugin.dll"
            ) {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("asset `{a}` collides with host metadata"),
                ));
            }
        }
        Ok(())
    }

    pub fn parse_toml(text: &str) -> Result<PluginManifest, PluginError> {
        let mut sections = parse_toml_sections(text)?;
        if sections.len() == 1 {
            if let Some(section) = sections.remove("plugin") {
                return parse_plugin_section(section);
            }
        }
        if sections.len() == 1 {
            let name = sections.keys().next().cloned().unwrap_or_default();
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("unknown manifest section `[{name}]`"),
            ));
        }
        if sections.is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "manifest is missing the [plugin] section",
            ));
        }
        Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            "manifest must contain exactly one [plugin] section",
        ))
    }
}

fn parse_toml_sections(
    text: &str,
) -> Result<BTreeMap<String, BTreeMap<String, Value>>, PluginError> {
    let mut current = String::new();
    let mut map: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("malformed manifest section: {line}"),
                ));
            }
            current = line[1..line.len() - 1].trim().to_string();
            if current.is_empty() {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    "empty manifest section",
                ));
            }
            if map.contains_key(&current) {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("duplicate manifest section `[{current}]`"),
                ));
            }
            map.insert(current.clone(), BTreeMap::new());
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("malformed manifest line: {line}"),
            ));
        };
        if current.is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "manifest keys must appear under a section",
            ));
        }
        let key = k.trim().strip_prefix("r#").unwrap_or(k.trim()).to_string();
        let mut val = v.trim().to_string();
        while val.starts_with('[') && !brackets_balanced(&val) {
            let Some(next) = lines.next() else {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("unterminated array for `{key}`"),
                ));
            };
            val.push(' ');
            val.push_str(strip_comment(next).trim());
        }
        let parsed = parse_toml_value(&val).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("invalid value for `{key}`: {e}"),
            )
        })?;
        if map
            .entry(current.clone())
            .or_default()
            .insert(key.clone(), parsed)
            .is_some()
        {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("duplicate manifest field `{key}` in `[{current}]`"),
            ));
        }
    }
    Ok(map)
}

fn toml_get_str(
    section: &BTreeMap<String, Value>,
    key: &str,
) -> Result<Option<String>, PluginError> {
    match section.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("manifest field `{key}` must be a string"),
        )),
    }
}

fn toml_get_arr(
    section: &BTreeMap<String, Value>,
    key: &str,
) -> Result<Vec<String>, PluginError> {
    match section.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for v in a {
                match v {
                    Value::String(s) => out.push(s.clone()),
                    _ => {
                        return Err(PluginError::new(
                            error_code::INVALID_MANIFEST,
                            format!("manifest field `{key}` must be an array of strings"),
                        ))
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("manifest field `{key}` must be an array"),
        )),
    }
}

fn parse_plugin_section(
    section: BTreeMap<String, Value>,
) -> Result<PluginManifest, PluginError> {
    let get_str = |k: &str| toml_get_str(&section, k);
    let required = |k: &str| -> Result<String, PluginError> {
        get_str(k)?.ok_or_else(|| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("manifest is missing required field `{k}`"),
            )
        })
    };
    let abi_val = section.get("abi").ok_or_else(|| {
        PluginError::new(
            error_code::INVALID_MANIFEST,
            "manifest is missing required field `abi`",
        )
    })?;
    let abi = match abi_val {
        Value::Number(n) => {
            let raw = n.as_u64().ok_or_else(|| {
                PluginError::new(error_code::INVALID_MANIFEST, "manifest `abi` must be an integer")
            })?;
            u32::try_from(raw).map_err(|_| {
                PluginError::new(
                    error_code::ABI_MISMATCH,
                    format!("manifest `abi` value {raw} is out of range"),
                )
            })?
        }
        _ => {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "manifest `abi` must be an integer",
            ))
        }
    };
    for k in section.keys() {
        if !matches!(
            k.as_str(),
            "id" | "name" | "version" | "abi" | "description" | "crate" | "requires" | "assets"
        ) {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("unknown manifest field `{k}`"),
            ));
        }
    }
    let manifest = PluginManifest {
        id: required("id")?,
        name: required("name")?,
        version: required("version")?,
        abi,
        description: get_str("description")?.unwrap_or_default(),
        crate_name: get_str("crate")?,
        requires: toml_get_arr(&section, "requires")?,
        assets: toml_get_arr(&section, "assets")?,
    };
    manifest.validate()?;
    Ok(manifest)
}

fn parse_group_section(
    section: BTreeMap<String, Value>,
) -> Result<PluginGroupManifest, PluginError> {
    for k in section.keys() {
        if !matches!(
            k.as_str(),
            "name" | "description" | "paths" | "plugins" | "members"
        ) {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("unknown group manifest field `{k}`"),
            ));
        }
    }
    let name = toml_get_str(&section, "name")?;
    let description = toml_get_str(&section, "description")?.unwrap_or_default();
    let candidates = ["paths", "plugins", "members"];
    let present: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|k| section.contains_key(*k))
        .collect();
    if present.len() != 1 {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            "group manifest requires exactly one of `paths`, `plugins` or `members`".to_string(),
        ));
    }
    let paths = toml_get_arr(&section, present[0])?;
    Ok(PluginGroupManifest {
        name,
        description,
        paths,
    })
}

fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                }
            }
            _ => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c == '#' {
                    return &line[..i];
                }
            }
        }
    }
    line
}

fn brackets_balanced(v: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in v.chars() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                }
            }
            _ => match c {
                '"' | '\'' => quote = Some(c),
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                }
                _ => {}
            },
        }
    }
    quote.is_none() && depth == 0
}

fn parse_toml_value(v: &str) -> Result<Value, String> {
    let v = v.trim();
    if v.starts_with('"') && v.ends_with('"') && v.len() >= 2 {
        let s: String = serde_json::from_str(v).map_err(|e| e.to_string())?;
        return Ok(Value::String(s));
    }
    if v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2 {
        return Ok(Value::String(v[1..v.len() - 1].to_string()));
    }
    if v.starts_with('[') && v.ends_with(']') {
        let inner = v[1..v.len() - 1].trim();
        let mut out = Vec::new();
        if !inner.is_empty() {
            for part in split_array(inner) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                out.push(parse_toml_value(part)?);
            }
        }
        return Ok(Value::Array(out));
    }
    if let Ok(n) = v.parse::<i64>() {
        return Ok(Value::Number(n.into()));
    }
    if v == "true" || v == "false" {
        return Ok(Value::Bool(v == "true"));
    }
    Err(format!("unsupported TOML value `{v}`"))
}

fn split_array(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in inner.char_indices() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                }
            }
            _ => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c == ',' {
                    out.push(&inner[start..i]);
                    start = i + 1;
                }
            }
        }
    }
    out.push(&inner[start..]);
    out
}

// ------------------------------------------------------------- registry

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginRegistry {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub plugins: BTreeMap<String, InstalledPlugin>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self {
            enabled: true,
            plugins: BTreeMap::new(),
            updated_at: None,
        }
    }
}

/// Validate a lowercase/uppercase hex SHA-256 digest.
pub fn validate_sha256_hex(value: &str) -> Result<(), PluginError> {
    if value.len() != 64 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("`{value}` is not a 64-character hex sha256 digest"),
        ));
    }
    Ok(())
}

/// Validate a full Git commit SHA (40 hex characters, or 64 for SHA-256 repos).
pub fn validate_source_commit(value: &str) -> Result<(), PluginError> {
    if !(40..=64).contains(&value.len()) || !value.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("`{value}` is not a full git commit sha"),
        ));
    }
    Ok(())
}

/// Validate a target triple used in release metadata and archives.
pub fn validate_target_triple(target: &str) -> Result<(), PluginError> {
    if target.is_empty()
        || target.len() > 128
        || target.contains('/')
        || target.contains('\\')
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
        || !target
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("invalid target triple `{target}`"),
        ));
    }
    Ok(())
}

/// Derive the GitHub Release tag for a plugin version.
///
/// Single-plugin repositories use `v<version>`. Grouped repository members use
/// `<member-dir>-v<version>`; nested member paths join with `-`.
pub fn prebuilt_release_tag(
    version: &str,
    member_path: Option<&str>,
) -> Result<String, PluginError> {
    validate_version(version)?;
    let tag = match member_path
        .map(|p| p.replace('\\', "/").trim_matches('/').to_string())
        .filter(|p| !p.is_empty())
    {
        Some(member) => format!("{}-v{version}", member.replace('/', "-")),
        None => format!("v{version}"),
    };
    if tag.chars().any(|c| {
        !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    }) {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            format!("invalid release tag `{tag}`"),
        ));
    }
    Ok(tag)
}

/// Combined release metadata published as `prebuilt.json` next to the release
/// artifacts. One file describes every plugin/target available in that release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrebuiltMetadata {
    pub schema: u32,
    pub source_commit: String,
    pub plugins: BTreeMap<String, PrebuiltPluginEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrebuiltPluginEntry {
    pub version: String,
    pub abi: u32,
    pub artifacts: BTreeMap<String, PrebuiltArtifact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrebuiltArtifact {
    /// Relative to the release download base URL.
    pub file: String,
    pub sha256: String,
    pub size: u64,
    pub abi_minor: u32,
    pub sdk_tag: String,
    pub manifest_sha256: String,
}

impl PrebuiltMetadata {
    pub fn parse_json(text: &str) -> Result<Self, PluginError> {
        let meta: Self = serde_json::from_str(text).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("malformed prebuilt.json: {e}"),
            )
        })?;
        meta.validate()?;
        Ok(meta)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        if self.schema != PREBUILT_SCHEMA {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "unsupported prebuilt.json schema {} (expected {PREBUILT_SCHEMA})",
                    self.schema
                ),
            ));
        }
        validate_source_commit(&self.source_commit)?;
        if self.plugins.is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "prebuilt.json has no plugins",
            ));
        }
        let mut seen_files = std::collections::BTreeSet::new();
        for (id, plugin) in &self.plugins {
            validate_plugin_id(id)?;
            validate_version(&plugin.version)?;
            if plugin.abi != ABI_MAJOR {
                return Err(PluginError::new(
                    error_code::ABI_MISMATCH,
                    format!(
                        "prebuilt plugin `{id}` declares ABI {} (host ABI {ABI_MAJOR})",
                        plugin.abi
                    ),
                ));
            }
            if plugin.artifacts.is_empty() {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("prebuilt plugin `{id}` has no artifacts"),
                ));
            }
            for (target, art) in &plugin.artifacts {
                validate_target_triple(target)?;
                validate_relative_path(&art.file).map_err(|e| {
                    PluginError::new(
                        error_code::INVALID_MANIFEST,
                        format!("prebuilt plugin `{id}` artifact `{}`: {}", art.file, e.message),
                    )
                })?;
                if !art.file.ends_with(".tar.gz") {
                    return Err(PluginError::new(
                        error_code::INVALID_MANIFEST,
                        format!("prebuilt plugin `{id}` artifact `{}` must end in .tar.gz", art.file),
                    ));
                }
                if !seen_files.insert(art.file.clone()) {
                    return Err(PluginError::new(
                        error_code::INVALID_MANIFEST,
                        format!("prebuilt.json references duplicate artifact file `{}`", art.file),
                    ));
                }
                validate_sha256_hex(&art.sha256)?;
                validate_sha256_hex(&art.manifest_sha256)?;
                if art.size == 0 {
                    return Err(PluginError::new(
                        error_code::INVALID_MANIFEST,
                        format!("prebuilt plugin `{id}` artifact for `{target}` has zero size"),
                    ));
                }
                if art.sdk_tag.trim().is_empty() {
                    return Err(PluginError::new(
                        error_code::INVALID_MANIFEST,
                        format!("prebuilt plugin `{id}` artifact for `{target}` has empty sdk_tag"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Select one plugin/version/target artifact with actionable errors listing
    /// available plugin entries and targets.
    pub fn select(
        &self,
        plugin_id: &str,
        version: &str,
        target: &str,
    ) -> Result<(&PrebuiltPluginEntry, &PrebuiltArtifact), PluginError> {
        let plugin = match self.plugins.get(plugin_id) {
            Some(p) => p,
            None => {
                let available = self.plugins.keys().cloned().collect::<Vec<_>>().join(", ");
                return Err(PluginError::new(
                    error_code::NOT_FOUND,
                    format!(
                        "plugin `{plugin_id}` is not in prebuilt.json (available entries: {available})"
                    ),
                ));
            }
        };
        if plugin.version != version {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "prebuilt.json has plugin `{plugin_id}` version `{}` but source manifest is `{version}`",
                    plugin.version
                ),
            ));
        }
        let art = match plugin.artifacts.get(target) {
            Some(a) => a,
            None => {
                let available = plugin
                    .artifacts
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(PluginError::new(
                    error_code::NOT_FOUND,
                    format!(
                        "no prebuilt artifact for plugin `{plugin_id}` on target `{target}` (available targets: {available})"
                    ),
                ));
            }
        };
        if art.abi_minor > ABI_MINOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "prebuilt plugin `{plugin_id}` requires ABI minor {} (host supports {ABI_MINOR})",
                    art.abi_minor
                ),
            ));
        }
        Ok((plugin, art))
    }
}

/// Metadata stored as `build.json` in every prebuilt archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveBuildMeta {
    #[serde(default)]
    pub source_commit: String,
    pub target: String,
    pub abi_minor: u32,
    pub sdk_tag: String,
    pub built_at: String,
}

impl ArchiveBuildMeta {
    pub fn parse_json(text: &str) -> Result<Self, PluginError> {
        let meta: Self = serde_json::from_str(text).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("malformed build.json: {e}"),
            )
        })?;
        meta.validate()?;
        Ok(meta)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        if !self.source_commit.is_empty() {
            validate_source_commit(&self.source_commit)?;
        }
        validate_target_triple(&self.target)?;
        if self.abi_minor > ABI_MINOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "archive requires ABI minor {} (host supports {ABI_MINOR})",
                    self.abi_minor
                ),
            ));
        }
        if self.sdk_tag.trim().is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "build.json has empty sdk_tag",
            ));
        }
        if self.built_at.trim().is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "build.json has empty built_at",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetRecord {
    /// Relative to the install directory, e.g. `lib/libonnxruntime.so`.
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledPlugin {
    pub id: String,
    pub version: String,
    pub abi: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub source: String,
    /// Optional plugin directory inside a grouped repository.
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub requested_ref: Option<String>,
    pub commit: String,
    /// Relative to the plugins root, e.g. `store/<id>/<version>-<commit>/plugin.so`.
    pub artifact: String,
    pub artifact_sha256: String,
    #[serde(default)]
    pub assets: Vec<AssetRecord>,
    /// Relative to the plugins root.
    pub install_dir: String,
    pub installed_at: String,
    pub manifest: PluginManifest,
    #[serde(default)]
    pub build: BuildMeta,
    /// Present when the plugin was installed from a prebuilt archive (release
    /// asset or offline local archive). `None` means installed from source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prebuilt: Option<PrebuiltOrigin>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Provenance and verification metadata for a prebuilt install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrebuiltOrigin {
    /// GitHub Release tag, or `None` for an offline local archive.
    #[serde(default)]
    pub release_tag: Option<String>,
    pub target: String,
    /// Archive filename as stored in the release (or local archive filename).
    pub archive: String,
    pub archive_sha256: String,
    pub sdk_tag: String,
    pub abi_minor: u32,
    #[serde(default)]
    pub source_commit: Option<String>,
    #[serde(default)]
    pub offline: bool,
}

impl PrebuiltOrigin {
    pub fn validate(&self) -> Result<(), PluginError> {
        validate_target_triple(&self.target)?;
        validate_relative_path(&self.archive).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("prebuilt archive path `{}`: {}", self.archive, e.message),
            )
        })?;
        validate_sha256_hex(&self.archive_sha256)?;
        if self.sdk_tag.trim().is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "prebuilt metadata has empty sdk_tag",
            ));
        }
        if self.abi_minor > ABI_MINOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "prebuilt plugin requires ABI minor {} (host supports {ABI_MINOR})",
                    self.abi_minor
                ),
            ));
        }
        if let Some(commit) = &self.source_commit {
            validate_source_commit(commit)?;
        }
        if let Some(tag) = &self.release_tag {
            if tag.is_empty()
                || tag.chars().any(|c| {
                    !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
                })
            {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("invalid prebuilt release tag `{tag}`"),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildMeta {
    pub target: String,
    pub profile: String,
    #[serde(default)]
    pub cargo_version: Option<String>,
    #[serde(default)]
    pub rustc_version: Option<String>,
    #[serde(default)]
    pub built_at: String,
    #[serde(default)]
    pub log_path: Option<String>,
    #[serde(default)]
    pub cargo_lock: Option<String>,
}

impl InstalledPlugin {
    /// Stable workspace key / cache identity for the artifact.
    pub fn short_commit(&self) -> &str {
        self.commit.get(..12).unwrap_or(&self.commit)
    }

    /// `prebuilt` or `source` install origin.
    pub fn origin(&self) -> &'static str {
        if self.prebuilt.is_some() { "prebuilt" } else { "source" }
    }
}

/// Health as displayed by CLI and `/plugins`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Ok,
    Disabled,
    MissingArtifact,
    ChecksumMismatch,
    IncompatibleAbi,
    InvalidManifest,
}

impl Health {
    pub fn label(self) -> &'static str {
        match self {
            Health::Ok => "ok",
            Health::Disabled => "disabled",
            Health::MissingArtifact => "missing artifact",
            Health::ChecksumMismatch => "checksum mismatch",
            Health::IncompatibleAbi => "incompatible abi",
            Health::InvalidManifest => "invalid manifest",
        }
    }
}

// ------------------------------------------------------------- dispatch

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CallContext {
    pub plugin_id: String,
    /// Logical process mode: `chat`, `manager`, `serve`, `connect`, `git-sync`,
    /// `import-st`, `cli`, `headless`.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub surface: Option<String>,
    #[serde(default)]
    pub headless: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InitRequest {
    pub plugin_id: String,
    pub plugin_dir: String,
    pub host_abi_minor: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InitResponse {
    pub registrations: Registrations,
    #[serde(default)]
    pub plugin_version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookRequest {
    pub hook: String,
    pub payload: Value,
    #[serde(default)]
    pub context: CallContext,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HookOutcome {
    Pass,
    Changed { payload: Value },
    Replace { payload: Value },
    Cancel { reason: String },
    Handled { result: Value },
    Drop { action: Value },
    Consume,
}

impl HookOutcome {
    pub fn is_pass(&self) -> bool {
        matches!(self, HookOutcome::Pass)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandRequest {
    pub name: String,
    pub args: Value,
    #[serde(default)]
    pub context: CallContext,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputRequest {
    pub event: InputEvent,
    #[serde(default)]
    pub context: CallContext,
}

/// Result of an input hook: pass, consume, or replace the event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InputDecision {
    Pass,
    Consume,
    Replace { event: InputEvent },
}

/// Result of a provider registration or hook registration check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OkResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<PluginError>,
}

// ---------------------------------------------------------- registrations

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Registrations {
    #[serde(default)]
    pub entries: Vec<Registration>,
}

impl Registrations {
    pub fn push(&mut self, r: Registration) {
        self.entries.push(r);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Registration {
    Hook(HookRegistration),
    Command(CommandRegistration),
    KeyAction(KeyActionRegistration),
    Layer(LayerRegistration),
    Slot(SlotRegistration),
    Screen(ScreenRegistration),
    Modal(ModalRegistration),
    Tool(ToolRegistration),
    EmbeddingProvider(EmbeddingProviderRegistration),
    GenerationBackend(GenerationBackendRegistration),
    SyncProvider(SyncProviderRegistration),
    SyncCategory(SyncCategoryRegistration),
    CliCommand(CliCommandRegistration),
    Service(ServiceRegistration),
    SettingsSchema(SettingsSchema),
    ThemeOverride(ThemeOverrideRegistration),
    Operation(OperationRegistration),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookRegistration {
    /// Hook name or prefix ending with `*` (family registration).
    pub hook: String,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandRegistration {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub usage: Option<String>,
    #[serde(default)]
    pub args_schema: Value,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyActionRegistration {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub default_keys: Vec<String>,
    /// `global`, `chat`, `screen:<id>`, or `modal:<id>`.
    #[serde(default = "default_global_ctx")]
    pub context: String,
}

fn default_global_ctx() -> String {
    "global".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolRegistration {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default)]
    pub input_capable: bool,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingsSchema {
    pub plugin_id: String,
    #[serde(default)]
    pub fields: Vec<SettingField>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub kind: SettingKind,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub fields: Vec<SettingField>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    String,
    Text,
    Bool,
    Integer,
    Number,
    Enum,
    Path,
    Secret,
    List,
    Map,
    Group,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeOverrideRegistration {
    pub token: String,
    pub value: Style,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationRegistration {
    pub name: String,
    #[serde(default)]
    pub mutating: bool,
    #[serde(default)]
    pub schema: Value,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LayerRegistration {
    pub id: String,
    #[serde(default)]
    pub band: LayerBand,
    #[serde(default)]
    pub z_index: i32,
    #[serde(default)]
    pub anchor: Anchor,
    #[serde(default)]
    pub clip: Option<Rect>,
    #[serde(default)]
    pub width: Option<Constraint>,
    #[serde(default)]
    pub height: Option<Constraint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SlotRegistration {
    /// Slot name, e.g. `chat.after_message`, `title.left`.
    pub slot: String,
    /// Optional message index for per-message slots.
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScreenRegistration {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub key_hints: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModalRegistration {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbeddingProviderRegistration {
    /// Provider kind id (for example a host embedding connection kind).
    pub kind: String,
    /// Optional runtime variant id, or empty for no runtime variant.
    #[serde(default)]
    pub runtime: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub fields: Vec<SettingField>,
    #[serde(default)]
    pub capabilities: EmbeddingProviderCapabilities,
    #[serde(default)]
    pub implementation: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmbeddingProviderCapabilities {
    #[serde(default)]
    pub cpu: bool,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub device_choice: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenerationBackendRegistration {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub settings_schema: Vec<SettingField>,
    #[serde(default)]
    pub capabilities: BackendCapabilities,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BackendCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub list_models: bool,
    #[serde(default)]
    pub probe: bool,
    #[serde(default)]
    pub count_tokens: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncProviderRegistration {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: SyncCapabilities,
    #[serde(default)]
    pub config_keys: Value,
    /// Top-level CLI aliases backed by the host sync engine, e.g.
    /// `["git-sync"]` behaves like `tarpi sync --provider <id>`.
    #[serde(default)]
    pub cli_aliases: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCapabilities {
    #[serde(default)]
    pub set_scope: bool,
    #[serde(default)]
    pub status: bool,
    #[serde(default)]
    pub pull: bool,
    #[serde(default)]
    pub push: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncCategoryRegistration {
    /// Subcategory name; full item is `x.<plugin-id>.<category>`.
    pub category: String,
    pub label: String,
    #[serde(default)]
    pub clean: bool,
    #[serde(default)]
    pub merge: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliCommandRegistration {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub summary: String,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub args: Vec<CliArgSpec>,
    #[serde(default)]
    pub globals: Vec<CliArgSpec>,
    #[serde(default)]
    pub passthrough: bool,
    #[serde(default)]
    pub interactive: bool,
    /// Nested subcommand names (e.g. `sync status`). Each subcommand may
    /// declare its own args through the plugin CLI handler; the host matches
    /// the first non-flag token against this list.
    #[serde(default)]
    pub subcommands: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliArgSpec {
    pub name: String,
    #[serde(default)]
    pub short: Option<char>,
    #[serde(default)]
    pub long: Option<String>,
    #[serde(default)]
    pub takes_value: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub positional: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceRegistration {
    /// Service name; full name exposed as `<plugin-id>/<name>`.
    pub name: String,
    #[serde(default)]
    pub methods: Vec<ServiceMethodSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceMethodSpec {
    pub name: String,
    #[serde(default)]
    pub request_schema: Value,
    #[serde(default)]
    pub response_schema: Value,
    #[serde(default)]
    pub description: String,
}

// ----------------------------------------------------------- operations

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationRequest {
    /// Caller-chosen or host-assigned id for correlating completion events.
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub input: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationResult {
    pub name: String,
    #[serde(default)]
    pub request_id: Option<String>,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub error: Option<PluginError>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationBatch {
    #[serde(default)]
    pub id: Option<String>,
    pub operations: Vec<OperationRequest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationBatchResult {
    #[serde(default)]
    pub id: Option<String>,
    pub applied: usize,
    #[serde(default)]
    pub failed_at: Option<usize>,
    pub results: Vec<OperationResult>,
}

// --------------------------------------------------------------- events

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginEvent {
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub request_id: Option<String>,
}

// -------------------------------------------------------------- workers

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerRequest {
    pub op: String,
    #[serde(default)]
    pub payload: Value,
    pub deadline_ms: u64,
    pub cancel_token: u64,
    #[serde(default)]
    pub context: CallContext,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerResponse {
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub error: Option<PluginError>,
}

// ------------------------------------------------------- generation types

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendProbeRequest {
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub models_url: Option<String>,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelEntry {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub context_length: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendListModelsRequest {
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStreamOpenRequest {
    pub settings: Value,
    /// Normalized provider request: URL, headers, JSON body, streaming flag.
    pub request: Value,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStreamOpenResponse {
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStreamNextRequest {
    pub token: String,
    pub max_events: usize,
    pub deadline_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStreamBatch {
    #[serde(default)]
    pub events: Vec<GenEvent>,
    #[serde(default)]
    pub finished: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStreamTokenRequest {
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendCountTokensRequest {
    pub settings: Value,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendCountTokensResponse {
    pub tokens: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GenEvent {
    Text { text: String },
    Reasoning { text: String },
    ToolCall { call: Value },
    Usage { input: Option<u64>, output: Option<u64> },
    Finish { reason: String },
    Error { message: String },
}

// ------------------------------------------------------- embedding types

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedValidateRequest {
    pub model_path: String,
    pub runtime: String,
    pub device: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedValidateResponse {
    pub dims: usize,
    pub size: u64,
    #[serde(default)]
    pub model_identity: String,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedResolveRequest {
    pub model_path: String,
    pub runtime: String,
    pub device: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedResolveResponse {
    pub model_identity: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedText {
    pub text: String,
    /// `query` or `document` role already selected by the host.
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedBatchRequest {
    pub model_path: String,
    pub runtime: String,
    pub device: String,
    pub texts: Vec<EmbedText>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmbedBatchResponse {
    pub vectors: Vec<Vec<f32>>,
    pub dims: usize,
    #[serde(default)]
    pub model_identity: String,
}

// -------------------------------------------------------------- sync types

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default)]
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPrepRequest {
    /// Raw provider section (`sync.<id>`), untouched by core validation.
    pub config: Value,
    #[serde(default)]
    pub paths: BTreeMap<String, String>,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreparedProvider {
    pub workspace_key: String,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub writable_scope: Option<Vec<String>>,
    /// Optional provider repository identity (remote/branch/path). The host
    /// clears its persisted base when the identity changes.
    #[serde(default)]
    pub identity: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncOpenRequest {
    pub config: Value,
    pub workspace_key: String,
    #[serde(default)]
    pub scope: Option<Vec<String>>,
    #[serde(default)]
    pub purpose: String,
    /// Host-resolved local paths: `local`, `data_root`, `workspace`.
    #[serde(default)]
    pub paths: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncSession {
    pub session_token: String,
    pub capabilities: SyncCapabilities,
    #[serde(default)]
    pub interval_secs: Option<u64>,
    #[serde(default)]
    pub clean_api_keys: Option<bool>,
    /// Absolute cache/state dir inside the local config root where the host
    /// engine stores its base state (defaults to the workspace dir).
    #[serde(default)]
    pub state_dir: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncHeadRequest {
    pub session_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteHead {
    pub revision: String,
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub unreadable: Vec<String>,
    #[serde(default)]
    pub scope: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncFetchRequest {
    pub session_token: String,
    pub revision: String,
    #[serde(default)]
    pub paths: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FetchedBlob {
    pub path: String,
    pub bytes: Vec<u8>,
    #[serde(default)]
    pub mtime: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPut {
    pub path: String,
    pub bytes: Vec<u8>,
    #[serde(default)]
    pub mtime: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncCommitRequest {
    pub session_token: String,
    pub expected_revision: String,
    #[serde(default)]
    pub puts: Vec<SyncPut>,
    #[serde(default)]
    pub deletes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CommitOutcome {
    Committed { revision: Option<String> },
    Conflict { revision: Option<String> },
    Failed { retryable: bool, message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncSetScopeRequest {
    pub session_token: String,
    pub scope: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncStatusRequest {
    pub session_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderStatus {
    pub lines: Vec<String>,
    #[serde(default)]
    pub details: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncCloseRequest {
    pub session_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncCleanRequest {
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMergeRequest {
    pub local: Vec<u8>,
    pub remote: Vec<u8>,
    pub base: Option<Vec<u8>>,
    pub clean: bool,
}

// ---------------------------------------------------------------- CLI/SVC

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliInvokeRequest {
    pub command: String,
    #[serde(default)]
    pub subcommand: Option<String>,
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
    #[serde(default)]
    pub flags: BTreeMap<String, Value>,
    #[serde(default)]
    pub positional: Vec<String>,
    #[serde(default)]
    pub passthrough: Vec<String>,
    #[serde(default)]
    pub context: CallContext,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliInvokeResponse {
    pub exit_code: i32,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub launch_tui: bool,
    /// Optional plugin-registered screen id to open in the host terminal
    /// session when `launch_tui` is true. When absent the host uses a screen
    /// matching the command name, then the plugin's first registered screen.
    #[serde(default)]
    pub tui_surface: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceCallRequest {
    pub request_id: String,
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceCallResponse {
    pub request_id: String,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub error: Option<PluginError>,
}

// ---------------------------------------------------------- hook catalog

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    Filter,
    Notification,
    Input,
    Provider,
}

#[derive(Clone, Copy, Debug)]
pub struct HookSpec {
    pub name: &'static str,
    pub kind: HookKind,
    pub cancelable: bool,
    pub description: &'static str,
}

macro_rules! hooks {
    ($(($name:expr, $kind:ident, $cancel:expr, $desc:expr)),* $(,)?) => {
        pub static HOOK_SPECS: &[HookSpec] = &[
            $(HookSpec { name: $name, kind: HookKind::$kind, cancelable: $cancel, description: $desc }),*
        ];
    };
}

hooks![
    ("app.start.before", Filter, true, "Before plugin runtime initialization completes; may observe startup context."),
    ("app.start.after", Notification, false, "After plugin runtime initialization."),
    ("app.ready", Notification, false, "The UI is ready for input."),
    ("app.tick", Notification, false, "Periodic UI tick with monotonic time and elapsed interval."),
    ("app.quit.before", Filter, true, "Before the process exits; may cancel exit."),
    ("app.quit.after", Notification, false, "During shutdown after callbacks stop."),
    ("session.open.before", Filter, true, "Before a chat session opens."),
    ("session.open.after", Notification, false, "After a chat session opens."),
    ("session.close.before", Filter, true, "Before a chat session closes."),
    ("session.close.after", Notification, false, "After a chat session closes."),
    ("mode.change", Notification, false, "Process mode or screen changed."),
    ("job.start", Notification, false, "A background job started."),
    ("job.finish", Notification, false, "A background job finished."),
    ("timer.fire", Notification, false, "A plugin timer fired."),
    ("input.key.capture", Input, true, "Capture a key event before the host handler."),
    ("input.key.bubble", Notification, false, "Observe a key event the host did not consume."),
    ("input.mouse.capture", Input, true, "Capture a mouse event before the host handler."),
    ("input.mouse.bubble", Notification, false, "Observe a mouse event the host did not consume."),
    ("input.paste.capture", Input, true, "Capture a paste event before the host handler."),
    ("input.paste.bubble", Notification, false, "Observe a paste event the host did not consume."),
    ("input.hover", Input, true, "Mouse hover event."),
    ("input.drag", Input, true, "Mouse drag event."),
    ("input.release", Input, true, "Mouse release event."),
    ("input.focus", Input, true, "Focus changed."),
    ("input.resize", Notification, false, "Terminal resized; geometry regenerated."),
    ("action.before", Filter, true, "Before a built-in or plugin key action runs."),
    ("action.after", Notification, false, "After an action runs."),
    ("command.before", Filter, true, "Before a slash command dispatches; may rewrite, cancel, or handle."),
    ("command.after", Notification, false, "After a slash command runs."),
    ("composer.edit.before", Filter, false, "Filter draft text edits."),
    ("composer.submit.before", Filter, true, "Filter a submitted draft before dispatch."),
    ("composer.submit.after", Notification, false, "After a draft is submitted."),
    ("theme.resolve", Filter, false, "Resolve a theme token color/modifier."),
    ("theme.changed", Notification, false, "Active theme changed."),
    ("settings.changed", Notification, false, "A plugin setting changed."),
    ("character.list", Filter, false, "Observe/filter listed characters."),
    ("character.read", Filter, false, "Observe/filter a character card read."),
    ("character.create.before", Filter, true, "Before a character is created."),
    ("character.create.after", Notification, false, "After a character is created."),
    ("character.update.before", Filter, true, "Before a character card update."),
    ("character.update.after", Notification, false, "After a character card update."),
    ("character.delete.before", Filter, true, "Before a character is deleted."),
    ("character.delete.after", Notification, false, "After a character is deleted."),
    ("character.switch.before", Filter, true, "Before switching active character."),
    ("character.switch.after", Notification, false, "After switching active character."),
    ("greeting.before", Filter, true, "Before a greeting is added or selected."),
    ("greeting.after", Notification, false, "After a greeting changes."),
    ("import.before", Filter, true, "Before an import operation."),
    ("import.after", Notification, false, "After an import operation."),
    ("avatar.load", Filter, false, "Observe/filter a character avatar load."),
    ("chat.open.before", Filter, true, "Before a chat opens."),
    ("chat.open.after", Notification, false, "After a chat opens."),
    ("chat.create.before", Filter, true, "Before a chat is created."),
    ("chat.create.after", Notification, false, "After a chat is created."),
    ("chat.delete.before", Filter, true, "Before a chat is deleted."),
    ("chat.delete.after", Notification, false, "After a chat is deleted."),
    ("chat.save.before", Filter, true, "Before a chat snapshot is saved."),
    ("chat.save.after", Notification, false, "After a chat snapshot is saved."),
    ("chat.change", Notification, false, "Chat metadata or message list changed."),
    ("chat.summary.before", Filter, true, "Before a summary is applied."),
    ("chat.summary.after", Notification, false, "After a summary is applied."),
    ("message.before", Filter, true, "Before a message is inserted or updated."),
    ("message.after", Notification, false, "After a message is inserted or updated."),
    ("message.insert.before", Filter, true, "Before a message is inserted into a chat."),
    ("message.insert.after", Notification, false, "After a message is inserted into a chat."),
    ("message.edit.before", Filter, true, "Before a message edit is committed."),
    ("message.edit.after", Notification, false, "After a message edit is committed."),
    ("message.delete.before", Filter, true, "Before a message is deleted."),
    ("message.delete.after", Notification, false, "After a message is deleted."),
    ("swipe.before", Filter, true, "Before a swipe is created, selected, or deleted."),
    ("swipe.after", Notification, false, "After a swipe changes."),
    ("branch.before", Filter, true, "Before a branch is created or selected."),
    ("branch.after", Notification, false, "After a branch changes."),
    ("search.before", Filter, true, "Before a chat search runs."),
    ("search.after", Notification, false, "After a chat search runs."),
    ("generation.before", Filter, true, "Generation intent filter: kind, nudge, prompt snapshot, connection, flags."),
    ("generation.request.before", Filter, true, "Before a provider HTTP request is sent; may rewrite or cancel."),
    ("generation.request.after", Notification, false, "After a provider request is dispatched."),
    ("generation.stream.chunk", Filter, false, "Filter each streamed text delta before display, leak guards, and persistence."),
    ("generation.stream.reasoning", Filter, false, "Filter each streamed reasoning delta."),
    ("generation.stream.end", Notification, false, "The provider stream ended."),
    ("generation.response.before_finish", Filter, false, "Before assembled text/reasoning/tool calls commit."),
    ("generation.deliver", Filter, true, "Synthetic streamed delivery for the current job token."),
    ("generation.finish", Filter, false, "Rewrite the final result before message insertion and save."),
    ("generation.complete", Notification, false, "Generation committed."),
    ("generation.error", Notification, false, "Generation failed."),
    ("generation.cancelled", Notification, false, "Generation cancelled."),
    ("generation.stop", Notification, false, "Stop requested."),
    ("generation.retry", Notification, false, "Retry requested."),
    ("prompt.build.before", Filter, true, "Before prompt assembly."),
    ("prompt.section.system", Filter, false, "Filter the system prompt section."),
    ("prompt.section.persona", Filter, false, "Filter the persona section."),
    ("prompt.section.world_info", Filter, false, "Filter the world-info section."),
    ("prompt.section.examples", Filter, false, "Filter the examples section."),
    ("prompt.section.chat_history", Filter, false, "Filter the chat history section."),
    ("prompt.section.tools", Filter, false, "Filter the tool definitions section."),
    ("prompt.section.post_history", Filter, false, "Filter the post-history section."),
    ("prompt.lore.select", Filter, false, "Observe/filter selected lore entries and insertion order."),
    ("prompt.history.select", Filter, false, "Observe/filter included/trimmed history."),
    ("prompt.format", Filter, false, "Filter instruct/story formatting."),
    ("prompt.final", Filter, false, "Filter the complete built prompt/request."),
    ("lore.list", Filter, false, "Observe/filter lorebook list."),
    ("lore.read", Filter, false, "Observe/filter a lorebook read."),
    ("lore.create.before", Filter, true, "Before lorebook creation."),
    ("lore.create.after", Notification, false, "After lorebook creation."),
    ("lore.update.before", Filter, true, "Before lorebook entry update."),
    ("lore.update.after", Notification, false, "After lorebook entry update."),
    ("lore.delete.before", Filter, true, "Before lorebook deletion."),
    ("lore.delete.after", Notification, false, "After lorebook deletion."),
    ("lore.select", Filter, false, "Lore entry activation selection."),
    ("memory.before", Filter, true, "Before vector memory recall/update."),
    ("memory.after", Notification, false, "After vector memory changes."),
    ("embedding.validate.before", Filter, true, "Before embedding model validation."),
    ("embedding.validate.after", Notification, false, "After embedding model validation."),
    ("embedding.embed.before", Filter, true, "Before an embedding batch runs."),
    ("embedding.embed.after", Notification, false, "After an embedding batch runs."),
    ("embedding.connection.test", Notification, false, "Embedding connection test."),
    ("summary.before", Filter, true, "Before a summary pass."),
    ("summary.after", Notification, false, "After a summary pass."),
    ("persona.before", Filter, true, "Before a persona mutation."),
    ("persona.after", Notification, false, "After a persona mutation."),
    ("system.before", Filter, true, "Before a system prompt mutation."),
    ("system.after", Notification, false, "After a system prompt mutation."),
    ("formatting.before", Filter, true, "Before a formatting mutation."),
    ("formatting.after", Notification, false, "After a formatting mutation."),
    ("preset.before", Filter, true, "Before a preset mutation/activation."),
    ("preset.after", Notification, false, "After a preset mutation/activation."),
    ("regex.before", Filter, true, "Before regex script execution."),
    ("regex.after", Notification, false, "After regex script execution."),
    ("config.before", Filter, true, "Before config mutation."),
    ("config.after", Notification, false, "After config mutation."),
    ("keybind.before", Filter, true, "Before keybinding mutation."),
    ("keybind.after", Notification, false, "After keybinding mutation."),
    ("connection.before", Filter, true, "Before API connection mutation."),
    ("connection.after", Notification, false, "After API connection mutation."),
    ("connection.probe", Notification, false, "Connection probe completed."),
    ("store.before", Filter, true, "Before a storage write."),
    ("store.after", Notification, false, "After a storage write."),
    ("save.before", Filter, true, "Before a file save."),
    ("save.after", Notification, false, "After a file save."),
    ("serve.request.before", Filter, true, "Before a serve request is handled."),
    ("serve.request.after", Notification, false, "After a serve request is handled."),
    ("serve.manifest", Notification, false, "Serve manifest response."),
    ("connect.before", Filter, true, "Before connect starts."),
    ("connect.after", Notification, false, "After connect completes."),
    ("import_st.before", Filter, true, "Before an import-st request."),
    ("import_st.after", Notification, false, "After an import-st request."),
    ("sync.session.before", Filter, true, "Before a sync session starts (worker lane)."),
    ("sync.session.after", Notification, false, "After a sync session ends (worker lane)."),
    ("sync.round.before", Filter, true, "Before a sync round (worker lane)."),
    ("sync.round.after", Notification, false, "After a sync round (worker lane)."),
    ("sync.plan", Filter, true, "Observe or drop planned sync actions (worker lane)."),
    ("sync.pull.before", Filter, true, "Before pulling remote entries."),
    ("sync.pull.after", Notification, false, "After pulling remote entries."),
    ("sync.push.before", Filter, true, "Before pushing local entries."),
    ("sync.push.after", Notification, false, "After pushing local entries."),
    ("sync.delete.before", Filter, true, "Before deleting a remote entry."),
    ("sync.delete.after", Notification, false, "After deleting a remote entry."),
    ("sync.conflict", Notification, false, "A sync conflict was detected."),
    ("sync.scope.changed", Notification, false, "Sync scope changed."),
    ("sync.error", Notification, false, "A sync round failed."),
    ("tool.definitions", Filter, false, "Filter provider tool definitions per request."),
    ("tool.call.before", Filter, true, "Intercept/rewrite/reject a model tool call before dispatch."),
    ("tool.call.after", Notification, false, "After a model tool call completes."),
    ("tool.result", Filter, false, "Rewrite a tool result before recording/capping."),
    ("ask.before", Filter, true, "Before an interactive tool ask is shown."),
    ("ask.after", Notification, false, "After an interactive tool ask is answered."),
    ("surface.open.before", Filter, true, "Before a screen/modal opens."),
    ("surface.open.after", Notification, false, "After a screen/modal opens."),
    ("surface.close.before", Filter, true, "Before a screen/modal closes."),
    ("surface.close.after", Notification, false, "After a screen/modal closes."),
    ("surface.render.before", Filter, false, "Filter the semantic render model of a surface."),
    ("chat.render.before", Filter, false, "Filter the semantic chat render model."),
    ("surface.focus", Notification, false, "Focus changed between surfaces/layers."),
    ("ui.redraw", Notification, false, "A plugin requested a redraw."),
    ("cli.dispatch.before", Filter, true, "Before a plugin CLI command handler runs."),
    ("cli.dispatch.after", Notification, false, "After a plugin CLI command handler runs."),
    ("service.call.before", Filter, true, "Before a named service call."),
    ("service.call.after", Notification, false, "After a named service call."),
    ("bus.emit", Notification, false, "A plugin event was emitted."),
];

pub fn hook_spec(name: &str) -> Option<&'static HookSpec> {
    HOOK_SPECS.iter().find(|h| h.name == name)
}

/// Match a registered hook pattern (`*` suffix supported) against a hook name.
pub fn hook_pattern_matches(pattern: &str, hook: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        hook.starts_with(prefix)
    } else {
        pattern == hook
    }
}

// ---------------------------------------------------------- operation catalog

#[derive(Clone, Copy, Debug)]
pub struct OperationSpec {
    pub name: &'static str,
    pub domain: &'static str,
    pub mutating: bool,
    pub description: &'static str,
}

macro_rules! ops {
    ($(($name:expr, $domain:expr, $mut:expr, $desc:expr)),* $(,)?) => {
        pub static OPERATION_SPECS: &[OperationSpec] = &[
            $(OperationSpec { name: $name, domain: $domain, mutating: $mut, description: $desc }),*
        ];
    };
}

ops![
    ("ui.status", "ui", true, "Set a transient status line."),
    ("ui.redraw", "ui", true, "Request a redraw."),
    ("ui.effect", "ui", true, "Queue a host effect (clipboard, mouse, clear, bytes)."),
    ("ui.open_screen", "ui", true, "Open a built-in manager screen."),
    ("ui.close_screen", "ui", true, "Close the current manager screen."),
    ("ui.open_modal", "ui", true, "Open a built-in modal."),
    ("ui.close_modal", "ui", true, "Close the active modal."),
    ("ui.set_input", "composer", true, "Replace the composer draft."),
    ("ui.set_mouse", "ui", true, "Enable/disable mouse reporting."),
    ("composer.submit", "composer", true, "Submit the current draft."),
    ("composer.edit", "composer", true, "Edit the composer draft."),
    ("chat.open", "chat", true, "Open a chat by file id."),
    ("chat.create", "chat", true, "Create a new chat for a character."),
    ("chat.delete", "chat", true, "Delete a chat."),
    ("chat.rename", "chat", true, "Rename a chat."),
    ("chat.save", "chat", true, "Save the current chat through the writer path."),
    ("chat.set_one_shot", "chat", true, "Set the one-shot mode flag."),
    ("chat.snapshot", "chat", false, "Read a paginated chat/message snapshot."),
    ("message.insert", "message", true, "Insert a message at an index."),
    ("message.update", "message", true, "Update message fields."),
    ("message.delete", "message", true, "Delete a message."),
    ("message.edit", "message", true, "Commit an edit to a message."),
    ("message.swipe_next", "swipe", true, "Select the next swipe."),
    ("message.swipe_prev", "swipe", true, "Select the previous swipe."),
    ("message.swipe_add", "swipe", true, "Add a swipe."),
    ("message.swipe_delete", "swipe", true, "Delete a swipe."),
    ("message.branch", "branch", true, "Create or select a branch."),
    ("message.undo", "message", true, "Delete the last message(s)."),
    ("chat.summary", "summary", true, "Run a summary pass."),
    ("memory.update", "memory", true, "Update vector memory state."),
    ("generation.start", "generation", true, "Start a generation request."),
    ("generation.regenerate", "generation", true, "Regenerate the last reply."),
    ("generation.swipe", "generation", true, "Generate a new swipe."),
    ("generation.continue", "generation", true, "Continue the last reply."),
    ("generation.impersonate", "generation", true, "Generate the user's next message."),
    ("generation.cancel", "generation", true, "Stop the current generation."),
    ("generation.deliver", "generation", true, "Deliver a synthetic stream to a job."),
    ("prompt.build", "prompt", true, "Build the prompt for the current chat."),
    ("prompt.preview", "prompt", false, "Read the built prompt preview."),
    ("character.list", "character", false, "List character cards."),
    ("character.read", "character", false, "Read a character card."),
    ("character.create", "character", true, "Create a character card."),
    ("character.update", "character", true, "Update a character card."),
    ("character.delete", "character", true, "Delete a character card."),
    ("character.switch", "character", true, "Switch active character."),
    ("character.import", "character", true, "Import a character card."),
    ("character.export", "character", false, "Export a character card."),
    ("greeting.add", "greeting", true, "Add an alternate greeting."),
    ("greeting.select", "greeting", true, "Select a greeting."),
    ("greeting.delete", "greeting", true, "Delete a greeting."),
    ("lore.list", "lore", false, "List lorebooks."),
    ("lore.read", "lore", false, "Read a lorebook."),
    ("lore.create", "lore", true, "Create a lorebook."),
    ("lore.update", "lore", true, "Update a lorebook or entry."),
    ("lore.delete", "lore", true, "Delete a lorebook or entry."),
    ("lore.import", "lore", true, "Import a lorebook."),
    ("preset.list", "preset", false, "List presets."),
    ("preset.select", "preset", true, "Activate a preset."),
    ("preset.save", "preset", true, "Save a preset."),
    ("preset.delete", "preset", true, "Delete a preset."),
    ("persona.list", "persona", false, "List personas."),
    ("persona.select", "persona", true, "Select the active persona."),
    ("persona.save", "persona", true, "Save a persona."),
    ("persona.delete", "persona", true, "Delete a persona."),
    ("system.read", "system", false, "Read the system prompt."),
    ("system.write", "system", true, "Write the system prompt."),
    ("formatting.read", "formatting", false, "Read formatting settings."),
    ("formatting.write", "formatting", true, "Write formatting settings."),
    ("config.read", "config", false, "Read config.yaml."),
    ("config.write", "config", true, "Write config.yaml."),
    ("keybind.read", "keybind", false, "Read keybinding overrides."),
    ("keybind.write", "keybind", true, "Write keybinding overrides."),
    ("theme.read", "theme", false, "Read active theme tokens."),
    ("theme.write", "theme", true, "Set theme overrides."),
    ("connection.list", "connection", false, "List API connections."),
    ("connection.read", "connection", false, "Read an API connection."),
    ("connection.create", "connection", true, "Create an API connection."),
    ("connection.update", "connection", true, "Update an API connection."),
    ("connection.delete", "connection", true, "Delete an API connection."),
    ("connection.select", "connection", true, "Select the active connection."),
    ("connection.probe", "connection", true, "Probe a connection."),
    ("embedding.config.read", "embedding", false, "Read embeddings.yaml."),
    ("embedding.config.write", "embedding", true, "Write embeddings.yaml."),
    ("embedding.test", "embedding", true, "Test an embedding connection."),
    ("embedding.embed", "embedding", true, "Embed texts through the provider registry."),
    ("tool.list", "tool", false, "List available model tools."),
    ("tool.call", "tool", true, "Invoke a model tool."),
    ("store.read", "store", false, "Read a domain store value through the host."),
    ("store.write", "store", true, "Write a domain store value through the writer path."),
    ("import.start", "import", true, "Start a character/lorebook/preset import."),
    ("sync.providers", "sync", false, "List sync providers."),
    ("sync.status", "sync", false, "Read sync status."),
    ("sync.scope", "sync", false, "Read sync scope."),
    ("sync.trigger", "sync", true, "Trigger a sync round."),
    ("sync.set_items", "sync", true, "Set sync items."),
    ("plugin.settings.get", "settings", false, "Read plugin settings."),
    ("plugin.settings.set", "settings", true, "Write plugin settings."),
    ("plugin.settings.read", "settings", false, "Read all declared settings schemas."),
    ("serve.manifest", "serve", false, "Read the serve manifest."),
    ("session.quit", "lifecycle", true, "Request process quit."),
    ("session.tick", "lifecycle", true, "Advance the UI tick."),
];

pub fn operation_spec(name: &str) -> Option<&'static OperationSpec> {
    OPERATION_SPECS.iter().find(|o| o.name == name)
}

/// JSON schema for an operation, derived from the catalog. Built-ins refine
/// this with specific validation in the host registry.
pub fn operation_schema(spec: &OperationSpec) -> Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": spec.name,
        "description": spec.description,
        "type": "object",
        "additionalProperties": true
    })
}

/// Reserved surface ids that plugins may not replace or open.
pub const RESERVED_SURFACES: &[&str] = &["plugins"];

/// Built-in screen ids (section 3.4).
pub const BUILTIN_SCREENS: &[&str] = &[
    "chat",
    "startup_pick",
    "api",
    "formatting",
    "lore",
    "embedding",
    "presets",
    "char",
    "pick",
    "note",
    "memory",
    "summarize_prompt",
    "config",
    "models",
    "plugins",
];

/// Built-in modal ids (section 3.4).
pub const BUILTIN_MODALS: &[&str] = &[
    "import_ask",
    "lore_ask",
    "greet_ask",
    "greet_edit",
    "image_modal",
    "card_modal",
    "pos_edit",
    "picker",
    "search",
    "prompt_view",
    "help",
    "persona_edit",
    "sys_edit",
    "note_edit",
    "vector_edit",
    "config_edit",
    "ask",
];

/// Named built-in slots (section 3.4).
pub const BUILTIN_SLOTS: &[&str] = &[
    "title.left",
    "title.right",
    "status.left",
    "status.right",
    "chat.before_messages",
    "chat.after_messages",
    "chat.before_message",
    "chat.after_message",
    "chat.before_composer",
    "chat.after_composer",
    "menu.footer",
    "screen.before_content",
    "screen.after_content",
];

/// Reserved top-level CLI names that plugins cannot register.
pub const RESERVED_CLI_NAMES: &[&str] = &[
    "import-st", "serve", "s", "connect", "c", "plugin", "sync", "help",
];

/// Reserved built-in action ids.
pub const RESERVED_ACTION_IDS: &[&str] = &[
    "quit", "submit", "cancel", "stop", "back", "help", "newline", "tab", "up", "down",
    "left", "right",
];

// ----------------------------------------------------------- UI wire types

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Default,
    Rgb(u8, u8, u8),
    Indexed(u8),
}

impl Default for Color {
    fn default() -> Self {
        Color::Default
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub dim: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub reversed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    #[serde(default)]
    pub fg: Color,
    #[serde(default)]
    pub bg: Color,
    #[serde(default)]
    pub modifiers: Modifiers,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    #[serde(default)]
    pub symbol: String,
    #[serde(default)]
    pub style: Style,
    /// Transparent cell: leave the host cell untouched.
    #[serde(default)]
    pub transparent: bool,
}

impl Cell {
    pub fn text(s: impl Into<String>, style: Style) -> Self {
        Self {
            symbol: s.into(),
            style,
            transparent: false,
        }
    }
    pub fn transparent() -> Self {
        Self {
            symbol: String::new(),
            style: Style::default(),
            transparent: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.width)
            && y < self.y.saturating_add(self.height)
    }
    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self
            .x
            .saturating_add(self.width)
            .min(other.x.saturating_add(other.width));
        let y2 = self
            .y
            .saturating_add(self.height)
            .min(other.y.saturating_add(other.height));
        if x2 > x1 && y2 > y1 {
            Some(Rect::new(x1, y1, x2 - x1, y2 - y1))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Constraint {
    Fixed(u16),
    Percent(u16),
    Min(u16),
    Max(u16),
    Fill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerBand {
    Overlay,
    Hud,
    PluginModal,
    Tooltip,
}

impl Default for LayerBand {
    fn default() -> Self {
        LayerBand::Overlay
    }
}

impl LayerBand {
    pub fn order(self) -> u8 {
        match self {
            LayerBand::Overlay => 0,
            LayerBand::Hud => 1,
            LayerBand::PluginModal => 2,
            LayerBand::Tooltip => 3,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    Screen,
    Content,
    ChatViewport,
    Title,
    Status,
    Composer,
    Menu,
    Modal { id: String },
    ScreenId { id: String },
    Message { index: usize },
    AfterMessage { index: usize },
    MessageLine { index: usize, line: usize },
    BeforeComposer,
    AfterComposer,
    ScrollIndicator,
    Absolute { x: i32, y: i32 },
    Relative { base: Box<Anchor>, dx: i32, dy: i32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAnchor {
    pub rect: Rect,
    pub found: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeometrySnapshot {
    pub screen: Rect,
    pub content: Rect,
    pub title: Rect,
    pub status: Rect,
    pub chat_viewport: Rect,
    pub composer: Rect,
    #[serde(default)]
    pub menu: Option<Rect>,
    #[serde(default)]
    pub modal: Option<(String, Rect)>,
    #[serde(default)]
    pub messages: BTreeMap<usize, Rect>,
    #[serde(default)]
    pub slots: BTreeMap<String, Rect>,
    pub active_surface: String,
    #[serde(default)]
    pub layers: Vec<(String, String, Rect)>, // (plugin id, layer id, resolved rect)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SurfaceOp {
    SetCell { x: u16, y: u16, cell: Cell },
    Text { x: u16, y: u16, text: String, style: Style },
    Fill { rect: Rect, cell: Cell },
    Clear { rect: Rect },
    Box { rect: Rect, style: Style },
    HLine { x: u16, y: u16, width: u16, style: Style },
    VLine { x: u16, y: u16, height: u16, style: Style },
    Paragraph { rect: Rect, text: String, style: Style, wrap: bool },
    Canvas { rect: Rect, rows: Vec<Vec<Cell>> },
    Image { rect: Rect, key: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DrawRequest {
    pub plugin_id: String,
    pub layer_id: String,
    pub surface_id: String,
    pub rect: Rect,
    #[serde(default)]
    pub geometry: GeometrySnapshot,
    #[serde(default)]
    pub content: Vec<Vec<Cell>>,
    #[serde(default)]
    pub tick: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DrawResponse {
    #[serde(default)]
    pub ops: Vec<SurfaceOp>,
    #[serde(default)]
    pub hits: Vec<HitRegion>,
    #[serde(default)]
    pub cursor: Option<CursorRequest>,
    #[serde(default)]
    pub redraw: bool,
    #[serde(default)]
    pub animation_frame: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitRegion {
    pub id: String,
    pub rect: Rect,
    #[serde(default)]
    pub cursor: bool,
    #[serde(default)]
    pub hover: bool,
    #[serde(default)]
    pub click: bool,
    #[serde(default)]
    pub drag: bool,
    #[serde(default)]
    pub scroll: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorRequest {
    pub x: u16,
    pub y: u16,
    #[serde(default)]
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotMeasureRequest {
    pub plugin_id: String,
    pub slot: String,
    pub index: Option<usize>,
    pub rect: Rect,
    pub axis: SlotAxis,
    pub max: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotAxis {
    Rows,
    Cols,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SlotMeasureResponse {
    pub size: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Key {
        code: String,
        #[serde(default)]
        char: Option<char>,
        #[serde(default)]
        modifiers: Vec<String>,
        #[serde(default)]
        kind: String,
    },
    Mouse {
        kind: String, // down/up/drag/scroll_up/scroll_down/moved
        x: u16,
        y: u16,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    Paste {
        text: String,
    },
    Resize {
        width: u16,
        height: u16,
    },
    Focus {
        focused: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputReply {
    pub decision: InputDecision,
    #[serde(default)]
    pub redraw: bool,
    #[serde(default)]
    pub effects: Vec<EffectRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectRequest {
    Status { message: String, error: bool },
    Clipboard { text: String },
    ClearScreen,
    SetMouse { on: bool },
    WriteBytes { bytes: Vec<u8> },
    Redraw,
    Image { rect: Rect, key: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurfaceRequest {
    /// `open`, `close`, `render`, `event`, or `tick`.
    pub action: String,
    pub surface: String,
    #[serde(default)]
    pub event: Option<InputEvent>,
    #[serde(default)]
    pub rect: Rect,
    #[serde(default)]
    pub geometry: GeometrySnapshot,
    #[serde(default)]
    pub tick: u64,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SurfaceResponse {
    #[serde(default)]
    pub cancel: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub ops: Vec<SurfaceOp>,
    #[serde(default)]
    pub hits: Vec<HitRegion>,
    #[serde(default)]
    pub cursor: Option<CursorRequest>,
    #[serde(default)]
    pub redraw: bool,
    #[serde(default)]
    pub animation_frame: bool,
    #[serde(default)]
    pub close: bool,
    /// Measured contribution for an action `"measure"` request (rows/cols).
    #[serde(default)]
    pub slot_size: u16,
    #[serde(default)]
    pub result: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_round_trip_and_validation() {
        let toml = r#"
[plugin]
id = "org.example.sprite"
name = "Sprite"
version = "0.1.0"
abi = 1
description = "Draws a character."
requires = ["org.example.core"]
assets = ["lib/libfoo.so"]
"#;
        let m = PluginManifest::parse_toml(toml).unwrap();
        assert_eq!(m.id, "org.example.sprite");
        assert_eq!(m.requires, vec!["org.example.core"]);
        assert_eq!(m.assets, vec!["lib/libfoo.so"]);
        let json = serde_json::to_string(&m).unwrap();
        let back: PluginManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(m, back);
    }

    #[test]
    fn manifest_rejects_bad_ids_paths_and_permissions() {
        for bad in ["", ".x", "x/../y", "Upper", "a b"] {
            assert!(validate_plugin_id(bad).is_err(), "{bad}");
        }
        assert!(validate_relative_path("../escape").is_err());
        assert!(validate_relative_path("a/../b").is_err());
        assert!(validate_relative_path("a/b/../../c").is_err());
        assert!(validate_relative_path("./manifest.json").is_err());
        assert!(validate_relative_path("a//b").is_err());
        assert!(validate_relative_path("lib/\u{0}.so").is_err());
        assert!(validate_relative_path("/abs").is_err());
        assert!(validate_relative_path("lib/ok.so").is_ok());
        let toml = r#"
[plugin]
id = "org.example.x"
name = "X"
version = "0.1.0"
abi = 1
permissions = ["fs"]
"#;
        assert!(PluginManifest::parse_toml(toml).is_err());
    }

    #[test]
    fn toml_parser_handles_single_quoted_strings_and_comments() {
        let manifest = RepoManifest::parse_toml(
            "[group]\ndescription = 'a # b' # real comment\npaths = ['one', 'a,b', \"c#d\"]\n",
        )
        .unwrap();
        match manifest {
            RepoManifest::Group(g) => {
                assert_eq!(g.description, "a # b");
                assert_eq!(g.paths, vec!["one", "a,b", "c#d"]);
            }
            RepoManifest::Plugin(_) => panic!("expected group"),
        }
    }

    #[test]
    fn toml_parser_preserves_literal_values_and_handles_array_brackets_in_strings() {
        let manifest = RepoManifest::parse_toml(
            "[group]\ndescription = \"see r#crate docs\"\npaths = [\n  \"one]\",\n  \"two\"\n]\n",
        )
        .unwrap();
        match manifest {
            RepoManifest::Group(g) => {
                assert_eq!(g.description, "see r#crate docs");
                assert_eq!(g.paths, vec!["one]", "two"]);
            }
            RepoManifest::Plugin(_) => panic!("expected group"),
        }
        assert!(PluginManifest::parse_toml("[plugin]\nid=\"x\"\nname=\"X\"\nversion=\"0.1.0\"\nabi=4294967297\n").is_err());
        assert!(validate_relative_path("a\\..\\b").is_err());
    }

    #[test]
    fn repo_manifest_supports_plugin_and_group() {
        let plugin = RepoManifest::parse_toml(r#"
[plugin]
id = "org.example.one"
name = "One"
version = "0.1.0"
abi = 1
"#)
        .unwrap();
        assert!(matches!(plugin, RepoManifest::Plugin(_)));

        for key in ["paths", "plugins", "members"] {
            let group = RepoManifest::parse_toml(&format!(r#"
[group]
name = "Collection"
description = "Several plugins"
{key} = ["one", "nested/two"]
"#))
            .unwrap();
            match group {
                RepoManifest::Group(g) => {
                    assert_eq!(g.name.as_deref(), Some("Collection"));
                    assert_eq!(g.description, "Several plugins");
                    assert_eq!(g.paths, vec!["one", "nested/two"]);
                }
                RepoManifest::Plugin(_) => panic!("expected group"),
            }
        }
        assert!(RepoManifest::parse_toml("[group]\npaths = []\n").is_err());
        assert!(RepoManifest::parse_toml("[group]\npaths = [\"a\", \"a\"]\n").is_err());
        assert!(RepoManifest::parse_toml("[group]\npaths = [\"../escape\"]\n").is_err());
        let multiline = RepoManifest::parse_toml(
            "[group]\npaths = [\n  \"one\",\n  \"two\",\n]\n",
        )
        .unwrap();
        match multiline {
            RepoManifest::Group(g) => assert_eq!(g.paths, vec!["one", "two"]),
            RepoManifest::Plugin(_) => panic!("expected group"),
        }
        assert!(RepoManifest::parse_toml("[group]\npaths = [\"a\"]\nplugins = [\"b\"]\n").is_err());
        assert!(RepoManifest::parse_toml("[group]\npaths = [\"a\"]\nextra = 1\n").is_err());
        assert!(RepoManifest::parse_toml("[plugin]\nid = \"x\"\nname = \"X\"\nversion = \"0.1.0\"\nabi = 1\n[group]\npaths = [\"a\"]\n").is_err());
    }

    #[test]
    fn hook_and_operation_catalogs_have_unique_names_and_valid_specs() {
        let mut hooks: Vec<&str> = HOOK_SPECS.iter().map(|h| h.name).collect();
        hooks.sort();
        let before = hooks.len();
        hooks.dedup();
        assert_eq!(before, hooks.len(), "duplicate hook names");
        let mut ops: Vec<&str> = OPERATION_SPECS.iter().map(|o| o.name).collect();
        ops.sort();
        let before = ops.len();
        ops.dedup();
        assert_eq!(before, ops.len(), "duplicate operation names");
        for h in HOOK_SPECS {
            assert!(!h.description.is_empty(), "{}", h.name);
        }
        for o in OPERATION_SPECS {
            assert!(!o.description.is_empty(), "{}", o.name);
            assert!(operation_schema(o).is_object());
        }
    }

    #[test]
    fn plugin_abi_structs_have_stable_c_layout() {
        use std::mem::size_of;
        assert_eq!(size_of::<PluginBuffer>(), size_of::<usize>() * 2);
        let b = PluginBuffer::from_bytes(b"hello");
        assert_eq!(b.as_slice(), b"hello");
        let (ptr, len) = b.raw_parts();
        unsafe { free_bytes(ptr, len) };
        let e = PluginBuffer::empty();
        assert!(e.as_slice().is_empty());
    }

    #[test]
    fn wire_types_round_trip() {
        let r = Registration::Command(CommandRegistration {
            name: "go".into(),
            aliases: vec!["g".into()],
            description: "go".into(),
            usage: None,
            args_schema: serde_json::json!({"type":"object"}),
            hidden: false,
        });
        let s = serde_json::to_string(&r).unwrap();
        let back: Registration = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Registration::Command(_)));
        let o = HookOutcome::Changed {
            payload: serde_json::json!({"text":"x"}),
        };
        let s = serde_json::to_string(&o).unwrap();
        assert!(s.contains("changed"));
        let e = InputEvent::Key {
            code: "Char".into(),
            char: Some('a'),
            modifiers: vec!["CTRL".into()],
            kind: "Press".into(),
        };
        let back: InputEvent = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(e, back);
        let a = Anchor::Relative {
            base: Box::new(Anchor::AfterMessage { index: 12 }),
            dx: 2,
            dy: -1,
        };
        let back: Anchor = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(a, back);
    }

    #[test]
    fn builtin_surface_lists_are_consistent() {
        assert!(BUILTIN_SCREENS.contains(&"plugins"));
        assert!(RESERVED_SURFACES.contains(&"plugins"));
        assert!(BUILTIN_MODALS.contains(&"ask"));
        for s in BUILTIN_SLOTS {
            assert!(s.contains('.'), "{s}");
        }
    }

    fn sample_prebuilt_metadata() -> PrebuiltMetadata {
        PrebuiltMetadata {
            schema: PREBUILT_SCHEMA,
            source_commit: "a".repeat(40),
            plugins: BTreeMap::from([(
                "org.example.one".to_string(),
                PrebuiltPluginEntry {
                    version: "0.1.0".into(),
                    abi: ABI_MAJOR,
                    artifacts: BTreeMap::from([
                        (
                            "x86_64-unknown-linux-gnu".into(),
                            PrebuiltArtifact {
                                file: "one-0.1.0-x86_64-unknown-linux-gnu.tar.gz".into(),
                                sha256: "b".repeat(64),
                                size: 123,
                                abi_minor: ABI_MINOR,
                                sdk_tag: SDK_TAG.into(),
                                manifest_sha256: "c".repeat(64),
                            },
                        ),
                        (
                            "aarch64-linux-android".into(),
                            PrebuiltArtifact {
                                file: "one-0.1.0-aarch64-linux-android.tar.gz".into(),
                                sha256: "d".repeat(64),
                                size: 124,
                                abi_minor: 1,
                                sdk_tag: "plugin-sdk-v1.0.0".into(),
                                manifest_sha256: "e".repeat(64),
                            },
                        ),
                    ]),
                },
            )]),
        }
    }

    #[test]
    fn prebuilt_tag_conventions_single_and_grouped() {
        assert_eq!(prebuilt_release_tag("0.1.0", None).unwrap(), "v0.1.0");
        assert_eq!(
            prebuilt_release_tag("0.1.0", Some("plugin-one")).unwrap(),
            "plugin-one-v0.1.0"
        );
        assert_eq!(
            prebuilt_release_tag("1.2.3", Some("nested/member")).unwrap(),
            "nested-member-v1.2.3"
        );
        assert!(prebuilt_release_tag("bad", None).is_err());
    }

    #[test]
    fn prebuilt_metadata_validation_and_selection() {
        let meta = sample_prebuilt_metadata();
        meta.validate().unwrap();
        let json = serde_json::to_string(&meta).unwrap();
        let parsed = PrebuiltMetadata::parse_json(&json).unwrap();
        assert_eq!(parsed, meta);

        let (_, art) = meta
            .select("org.example.one", "0.1.0", "aarch64-linux-android")
            .unwrap();
        assert_eq!(art.size, 124);

        let err = meta
            .select("org.example.missing", "0.1.0", "x86_64-unknown-linux-gnu")
            .unwrap_err();
        assert!(err.message.contains("org.example.one"), "{}", err.message);
        let err = meta
            .select("org.example.one", "0.2.0", "x86_64-unknown-linux-gnu")
            .unwrap_err();
        assert!(err.message.contains("0.1.0"), "{}", err.message);
        let err = meta
            .select("org.example.one", "0.1.0", "armv7-linux-androideabi")
            .unwrap_err();
        assert!(err.message.contains("aarch64-linux-android"), "{}", err.message);
        assert!(err.message.contains("x86_64-unknown-linux-gnu"), "{}", err.message);

        let mut bad = meta.clone();
        bad.schema = 99;
        assert!(bad.validate().is_err());
        let mut bad = meta.clone();
        bad.source_commit = "abc".into();
        assert!(bad.validate().is_err());
        let mut bad = meta.clone();
        bad.plugins
            .get_mut("org.example.one")
            .unwrap()
            .artifacts
            .get_mut("x86_64-unknown-linux-gnu")
            .unwrap()
            .sha256 = "xyz".into();
        assert!(bad.validate().is_err());
        let mut bad = meta.clone();
        bad.plugins
            .get_mut("org.example.one")
            .unwrap()
            .artifacts
            .get_mut("x86_64-unknown-linux-gnu")
            .unwrap()
            .file = "../escape.tar.gz".into();
        assert!(bad.validate().is_err());
        // Validation accepts a future minor in metadata, but selection rejects
        // artifacts the host cannot negotiate.
        let mut future_minor = meta.clone();
        future_minor
            .plugins
            .get_mut("org.example.one")
            .unwrap()
            .artifacts
            .get_mut("x86_64-unknown-linux-gnu")
            .unwrap()
            .abi_minor = ABI_MINOR + 1;
        assert!(future_minor.validate().is_ok());
        let err = future_minor
            .select("org.example.one", "0.1.0", "x86_64-unknown-linux-gnu")
            .unwrap_err();
        assert_eq!(err.code, error_code::ABI_MISMATCH);
    }

    #[test]
    fn archive_build_meta_and_origin_validation() {
        let build = ArchiveBuildMeta {
            source_commit: "a".repeat(40),
            target: "x86_64-unknown-linux-gnu".into(),
            abi_minor: 2,
            sdk_tag: SDK_TAG.into(),
            built_at: "1700000000".into(),
        };
        build.validate().unwrap();
        let parsed = ArchiveBuildMeta::parse_json(&serde_json::to_string(&build).unwrap()).unwrap();
        assert_eq!(parsed, build);
        let offline = ArchiveBuildMeta {
            source_commit: String::new(),
            ..build.clone()
        };
        offline.validate().unwrap();
        assert!(ArchiveBuildMeta::parse_json("{\"source_commit\":\"x\"}").is_err());
        let mut bad = build.clone();
        bad.target = "../bad".into();
        assert!(bad.validate().is_err());
        let mut bad = build.clone();
        bad.built_at.clear();
        assert!(bad.validate().is_err());

        let origin = PrebuiltOrigin {
            release_tag: Some("v0.1.0".into()),
            target: "x86_64-unknown-linux-gnu".into(),
            archive: "one.tar.gz".into(),
            archive_sha256: "f".repeat(64),
            sdk_tag: SDK_TAG.into(),
            abi_minor: 2,
            source_commit: Some("a".repeat(40)),
            offline: false,
        };
        origin.validate().unwrap();
        let mut bad = origin.clone();
        bad.release_tag = Some("bad/tag".into());
        assert!(bad.validate().is_err());
    }

}
