//! What `tarpi serve` and `tarpi connect` have in common: which files are
//! shared, how they are listed and compared, and the rule that decides what to
//! do with each one.
//!
//! The shared files are the ones in `~/.config/tarpi/` that hold your data,
//! grouped into the `sync.server.items` categories a serving machine chooses
//! between (see [`Scope`]): `chat` (`characters/`, `chats/`, `persona/`,
//! `lorebooks/`), `api` (`api.yaml`), `formatting` (`formatting.yaml`),
//! `system` (`system-prompt.jsonl`, `vector-memory.yaml`, `embeddings.yaml`,
//! `summarize-prompt.yaml`),
//! `config` (`config.yaml`), `preset` (`presets/*.json`; the `presets/active`
//! pointer stays on each machine) and `command_hist` (`command_history`).
//! Only the serving machine's list counts: a device syncs what the server
//! offers and cannot ask for more. Left out (the default), a server shares
//! nothing until items are listed. `dictionary.txt` and
//! `serve-token` belong to the machine and are never shared.
//!
//! Files are identified by a path relative to that folder, always written with
//! `/`, and compared by a content hash (FNV-1a, 64 bit: this finds changes, it
//! is not a security measure).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Version of the serve / connect protocol (the `hello` request, see `wire`).
/// 1 was HTTP; 2 is the persistent TCP link; 3 is the current protocol
/// (the server advertises the items it shares).
pub const PROTO: u32 = 3;
/// Port `tarpi serve` listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 7878;

/// Folders that are shared, whole (all of them the `chat` category).
const DIRS: &[&str] = &["characters", "chats", "persona", "lorebooks"];
/// Single files that can be shared, each in its own category (see [`Scope`]).
const FILES: &[&str] = &[
    "system-prompt.jsonl",
    "vector-memory.yaml",
    "embeddings.yaml",
    "summarize-prompt.yaml",
    "api.yaml",
    "formatting.yaml",
    "config.yaml",
    "command_history",
];
/// What a shared path belongs to: one of the `sync.server.items` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    Chat,
    Api,
    Formatting,
    System,
    Config,
    Preset,
    CommandHist,
}

fn category_of(path: &str) -> Option<Category> {
    let first = path.split('/').next().unwrap_or("");
    match first {
        "characters" | "chats" | "lorebooks" | "persona" => Some(Category::Chat),
        "api.yaml" => Some(Category::Api),
        "formatting.yaml" => Some(Category::Formatting),
        "system-prompt.jsonl"
        | "vector-memory.yaml"
        | "embeddings.yaml"
        | "summarize-prompt.yaml" => Some(Category::System),
        "config.yaml" => Some(Category::Config),
        "presets" => Some(Category::Preset),
        "command_history" => Some(Category::CommandHist),
        _ => None,
    }
}

/// Which of the seven kinds of shared files are being shared: the serving
/// machine's `sync.server.items` list (`tarpi serve` offers these, `tarpi connect`
/// syncs exactly these). The names, in the order they are written and
/// announced: `chat` (chats, characters, lorebooks and personas together),
/// `api`, `formatting`, `system`, `config`, `preset` and `command_hist`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub chat: bool,
    pub api: bool,
    pub formatting: bool,
    pub system: bool,
    pub config: bool,
    pub preset: bool,
    pub command_hist: bool,
}

impl Scope {
    /// Every category (test helper: production builds pick explicit scopes).
    #[cfg(test)]
    pub const ALL: Scope = Scope {
        chat: true,
        api: true,
        formatting: true,
        system: true,
        config: true,
        preset: true,
        command_hist: true,
    };

    /// The scope named by `items` (case-insensitive; repeats are harmless).
    /// An unknown name is refused, so a typo does not silently share less
    /// (or more) than was meant.
    pub fn parse(items: &[String]) -> std::result::Result<Scope, String> {
        let mut s = Scope::default();
        for raw in items {
            match raw.trim().to_lowercase().as_str() {
                "chat" => s.chat = true,
                "api" => s.api = true,
                "formatting" => s.formatting = true,
                "system" => s.system = true,
                "config" => s.config = true,
                "preset" => s.preset = true,
                "command_hist" => s.command_hist = true,
                other => {
                    if other.starts_with("x.") {
                        tarpi_sync_core::Scope::parse(&[raw.clone()]).map_err(|e| e)?;
                    } else {
                        return Err(format!(
                        "unknown sync item '{}' (valid: chat, api, formatting, system, config, preset, command_hist, or x.<plugin-id>.<category>)",
                        other
                    ));
                    }
                }
            }
        }
        Ok(s)
    }

    /// The names in this scope, in canonical order.
    pub fn names(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.chat {
            out.push("chat");
        }
        if self.api {
            out.push("api");
        }
        if self.formatting {
            out.push("formatting");
        }
        if self.system {
            out.push("system");
        }
        if self.config {
            out.push("config");
        }
        if self.preset {
            out.push("preset");
        }
        if self.command_hist {
            out.push("command_hist");
        }
        out
    }

    /// Whether `path` (a file, or a folder written `chats/Tarpi/`) is one of
    /// the shared files in this scope.
    pub fn includes(&self, path: &str) -> bool {
        match category_of(path) {
            Some(Category::Chat) => self.chat,
            Some(Category::Api) => self.api,
            Some(Category::Formatting) => self.formatting,
            Some(Category::System) => self.system,
            Some(Category::Config) => self.config,
            Some(Category::Preset) => self.preset,
            Some(Category::CommandHist) => self.command_hist,
            None => false,
        }
    }
}

/// One file in a listing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative path, `/` separated (`chats/Tarpi/Tarpi01.jsonl`).
    pub path: String,
    pub size: u64,
    /// Modification time, ms since the epoch.
    pub mtime: u64,
    pub hash: String,
}

/// The answer to `GET /v1/manifest`.
#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub files: Vec<Entry>,
    /// Files (and folders, written with a trailing `/`) that exist on the
    /// serving side but could not be read when the list was made. They are
    /// missing from `files`, but that does not mean they were deleted: the
    /// other side must leave them alone (see [`is_skipped`]). Left out of the
    /// message when empty, and optional when reading it, so an older tarpi
    /// that does not know the field still understands the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<String>,
}

/// FNV-1a over the bytes, as 16 hex digits.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:016x}", h)
}

/// Deterministic identity for a connection from an older file that has no
/// `id`: every device with the same pre-id connection derives the same value
/// before a rename is synced.
pub fn legacy_connection_id(kind: &str, backend: &str, name: &str, url: &str) -> String {
    let key = format!("{kind}\0{backend}\0{name}\0{url}");
    format!("c-{}", hash_bytes(key.as_bytes()))
}

/// Files tarpi (or this sync) is in the middle of writing, and the copies a
/// conflict leaves behind. Never listed, never shared.
fn is_temp_name(name: &str) -> bool {
    name.ends_with(".tmp") || name.ends_with(".tmp-sync") || name.contains(".conflict-")
}

/// Is `p` a path that may be shared? This is what keeps a client from
/// reading or writing anything outside the shared files (no `..`, no
/// absolute paths, no other top-level names).
pub fn valid_path(p: &str) -> bool {
    if p.is_empty() || p.len() > 400 || p.contains(['\\', '\0']) {
        return false;
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 {
        return false;
    }
    if parts
        .iter()
        .any(|c| c.is_empty() || *c == "." || *c == ".." || c.chars().any(char::is_control))
    {
        return false;
    }
    if is_temp_name(parts[parts.len() - 1]) {
        return false;
    }
    if parts[0] == "presets" {
        // Preset files only: the `active` pointer is per-machine.
        return parts.len() == 2 && parts[1] != "active" && parts[1].ends_with(".json");
    }
    if parts.len() == 1 {
        FILES.contains(&parts[0])
    } else {
        DIRS.contains(&parts[0])
    }
}

/// A short plain description of a shared file for the logs (`tarpi serve`
/// prints what the devices do): `chats/Tarpi/Tarpi03.jsonl` is "chat Tarpi03
/// with Tarpi", `characters/Tarpi.png` is "character Tarpi".
pub fn describe(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let stem = |f: &str| f.rsplit_once('.').map(|(a, _)| a).unwrap_or(f).to_string();
    match parts.as_slice() {
        ["chats", who, .., file] => format!("chat {} with {}", stem(file), who),
        ["characters", .., file] => format!("character {}", stem(file)),
        ["persona", .., file] => format!("persona {}", stem(file)),
        ["lorebooks", .., file] => format!("lorebook {}", stem(file)),
        ["system-prompt.jsonl"] => "the system prompts".to_string(),
        ["vector-memory.yaml"] => "the vector memory settings".to_string(),
        ["summarize-prompt.yaml"] => "the summarize prompt".to_string(),
        ["embeddings.yaml"] => "the embedding settings".to_string(),
        ["api.yaml"] => "the API connections".to_string(),
        ["formatting.yaml"] => "the formatting".to_string(),
        ["config.yaml"] => "the configuration".to_string(),
        ["command_history"] => "the command history".to_string(),
        ["presets", file] => format!("rp preset {}", stem(file)),
        _ => path.to_string(),
    }
}

/// The file a validated relative path stands for under `root`.
pub fn to_fs(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/') {
        p.push(part);
    }
    p
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Shared YAML files that carry API key fields (`api.yaml` connections and
/// `embeddings.yaml` API connections).
pub fn is_api_key_file(rel: &str) -> bool {
    rel == "api.yaml" || rel == "embeddings.yaml"
}

/// Remove API key values from a shared YAML file (every `api_key` /
/// `*_api_key` field becomes an empty string), preserving the rest of the
/// configuration. If the YAML cannot be parsed, redact obvious API-key fields
/// line-wise instead of leaking them unchanged.
pub fn clean_api_keys_bytes(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_yaml::from_slice::<serde_yaml::Value>(bytes) else {
        return redact_unparseable_api_keys(bytes);
    };
    clean_api_keys_value(&mut value);
    serde_yaml::to_string(&value)
        .map(String::into_bytes)
        .unwrap_or_else(|_| redact_unparseable_api_keys(bytes))
}

/// `config.yaml` can be synced, but a device's own `sync:` provider block is
/// machine-local: the shared copy never contains or replaces it.
pub fn config_without_sync_bytes(bytes: &[u8]) -> Vec<u8> {
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t,
        Err(_) => return bytes.to_vec(),
    };
    let Ok(mut value) = serde_yaml::from_str::<serde_yaml::Value>(text) else {
        return bytes.to_vec();
    };
    if let serde_yaml::Value::Mapping(map) = &mut value {
        map.remove(serde_yaml::Value::String("sync".to_string()));
        if let Ok(out) = serde_yaml::to_string(&value) {
            return out.into_bytes();
        }
    }
    bytes.to_vec()
}

/// Put this device's local `sync:` block back into a pulled shared config.
pub fn merge_config_sync_bytes(local: Option<&[u8]>, remote: &[u8]) -> Vec<u8> {
    let local_sync = local
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|t| serde_yaml::from_str::<serde_yaml::Value>(t).ok())
        .and_then(|v| match v {
            serde_yaml::Value::Mapping(map) => {
                map.get(serde_yaml::Value::String("sync".to_string())).cloned()
            }
            _ => None,
        });
    let Some(sync) = local_sync else {
        return remote.to_vec();
    };
    let Ok(mut value) =
        serde_yaml::from_str::<serde_yaml::Value>(std::str::from_utf8(remote).unwrap_or(""))
    else {
        return remote.to_vec();
    };
    if let serde_yaml::Value::Mapping(map) = &mut value {
        map.insert(serde_yaml::Value::String("sync".to_string()), sync);
        if let Ok(out) = serde_yaml::to_string(&value) {
            return out.into_bytes();
        }
    }
    remote.to_vec()
}

/// Whether `rel` has a sync view different from its local bytes.
/// `config.yaml` always strips the device-local `sync:` block,
/// `embeddings.yaml` always strips device-local model paths and device choice;
/// API keys are also stripped when `clean_api_keys` is on.
pub fn is_sync_cleaned_file(rel: &str, clean_api_keys: bool) -> bool {
    rel == "config.yaml"
        || rel == "embeddings.yaml"
        || (clean_api_keys && is_api_key_file(rel))
}

/// Cleaned bytes for a shared file, used for syncing, hashing and upload.
pub fn clean_sync_bytes(rel: &str, bytes: &[u8], clean_api_keys: bool) -> Vec<u8> {
    match rel {
        "config.yaml" => config_without_sync_bytes(bytes),
        "embeddings.yaml" => clean_embeddings_bytes(bytes, clean_api_keys),
        "api.yaml" if clean_api_keys => clean_api_keys_bytes(bytes),
        _ => bytes.to_vec(),
    }
}

/// Merge local-only fields back into a pulled shared file.
pub fn merge_sync_bytes(
    rel: &str,
    local: Option<&[u8]>,
    remote: &[u8],
    clean_api_keys: bool,
) -> Vec<u8> {
    match rel {
        "config.yaml" => merge_config_sync_bytes(local, remote),
        "embeddings.yaml" => merge_embeddings_bytes(local, remote, clean_api_keys),
        "api.yaml" if clean_api_keys => merge_api_keys(local, remote),
        _ => remote.to_vec(),
    }
}

/// Find the byte index of a `:` after `field` on a line, allowing JSON-style
/// quotes around the key.
fn field_colon(line: &str, field: &str) -> Option<usize> {
    for (idx, _) in line.match_indices(field) {
        let before = line[..idx].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        let mut pos = idx + field.len();
        while line[pos..].starts_with([' ', '\t']) {
            pos += 1;
        }
        if let Some(rest) = line[pos..].strip_prefix(['"', '\'']) {
            pos = line.len() - rest.len();
            while line[pos..].starts_with([' ', '\t']) {
                pos += 1;
            }
        }
        if line[pos..].starts_with(':') {
            return Some(pos);
        }
    }
    None
}

fn redact_unparseable_field(bytes: &[u8], field: &str, replacement: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut block_indent: Option<usize> = None;
    for raw in text.split_inclusive('\n') {
        let nl = if raw.ends_with("\r\n") {
            "\r\n"
        } else if raw.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let line = raw.strip_suffix(nl).unwrap_or(raw);
        let leading = line.len() - line.trim_start().len();
        if let Some(indent) = block_indent {
            if leading > indent {
                continue;
            }
            block_indent = None;
        }
        let Some(colon) = field_colon(line, field) else {
            out.push_str(raw);
            continue;
        };
        let after = line[colon + 1..].trim_start();
        let block = after.starts_with('|') || after.starts_with('>');
        out.push_str(&line[..=colon]);
        out.push(' ');
        out.push_str(replacement);
        out.push_str(nl);
        if block && !nl.is_empty() {
            block_indent = Some(leading);
        }
    }
    out.into_bytes()
}

fn redact_unparseable_embeddings(bytes: &[u8], clean_api_keys: bool) -> Vec<u8> {
    let bytes = if clean_api_keys {
        redact_unparseable_api_keys(bytes)
    } else {
        bytes.to_vec()
    };
    let bytes = redact_unparseable_field(&bytes, "model_path", "''");
    redact_unparseable_field(&bytes, "onnx_device", "cpu")
}

fn strip_embedding_local_fields(value: &mut serde_yaml::Value) {
    let Some(conns) = value
        .as_mapping_mut()
        .and_then(|map| map.get_mut(serde_yaml::Value::String("connections".to_string())))
        .and_then(|v| v.as_sequence_mut())
    else {
        return;
    };
    for conn in conns {
        let Some(map) = conn.as_mapping_mut() else {
            continue;
        };
        map.remove(serde_yaml::Value::String("model_path".to_string()));
        map.remove(serde_yaml::Value::String("onnx_device".to_string()));
    }
}

/// Synced view of `embeddings.yaml`: connection entries and `runtime` stay,
/// while API keys (when enabled), per-device model paths and device choices
/// are stripped.
pub fn clean_embeddings_bytes(bytes: &[u8], clean_api_keys: bool) -> Vec<u8> {
    let Ok(mut value) = serde_yaml::from_slice::<serde_yaml::Value>(bytes) else {
        return redact_unparseable_embeddings(bytes, clean_api_keys);
    };
    if clean_api_keys {
        clean_api_keys_value(&mut value);
    }
    strip_embedding_local_fields(&mut value);
    serde_yaml::to_string(&value)
        .map(String::into_bytes)
        .unwrap_or_else(|_| redact_unparseable_embeddings(bytes, clean_api_keys))
}

/// Find the byte index of a `:` after an `api_key` / `*_api_key` field on a
/// line, allowing JSON-style quotes around the key.
fn api_key_colon(line: &str) -> Option<usize> {
    for (idx, _) in line.match_indices("api_key") {
        let before = line[..idx].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        let mut pos = idx + "api_key".len();
        while line[pos..].starts_with([' ', '\t']) {
            pos += 1;
        }
        if let Some(rest) = line[pos..].strip_prefix(['"', '\'']) {
            pos = line.len() - rest.len();
            while line[pos..].starts_with([' ', '\t']) {
                pos += 1;
            }
        }
        if line[pos..].starts_with(':') {
            return Some(pos);
        }
    }
    None
}

fn redact_unparseable_api_keys(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut block_indent: Option<usize> = None;
    for raw in text.split_inclusive('\n') {
        let nl = if raw.ends_with("\r\n") {
            "\r\n"
        } else if raw.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let line = raw.strip_suffix(nl).unwrap_or(raw);
        let leading = line.len() - line.trim_start().len();
        if let Some(indent) = block_indent {
            if leading > indent {
                continue;
            }
            block_indent = None;
        }
        let Some(colon) = api_key_colon(line) else {
            out.push_str(raw);
            continue;
        };
        let after = line[colon + 1..].trim_start();
        let block = after.starts_with('|') || after.starts_with('>');
        out.push_str(&line[..=colon]);
        out.push_str(" ''");
        out.push_str(nl);
        if block && !nl.is_empty() {
            block_indent = Some(leading);
        }
    }
    out.into_bytes()
}

fn clean_api_keys_value(value: &mut serde_yaml::Value) {
    match value {
        serde_yaml::Value::Mapping(map) => {
            let keys: Vec<serde_yaml::Value> = map.keys().cloned().collect();
            for key in keys {
                let is_key = key.as_str().is_some_and(is_api_key_field);
                if is_key {
                    if let Some(v) = map.get_mut(&key) {
                        *v = serde_yaml::Value::String(String::new());
                    }
                } else if let Some(v) = map.get_mut(&key) {
                    clean_api_keys_value(v);
                }
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            for item in seq {
                clean_api_keys_value(item);
            }
        }
        _ => {}
    }
}

fn is_api_key_field(k: &str) -> bool {
    k == "api_key" || k.ends_with("_api_key")
}

#[derive(Default)]
struct ConnectionFields {
    by_id: HashMap<String, HashMap<String, serde_yaml::Value>>,
    by_name: HashMap<String, HashMap<String, serde_yaml::Value>>,
}

fn connection_field_value(map: &serde_yaml::Mapping, key: &str) -> Option<String> {
    map.get(serde_yaml::Value::String(key.to_string()))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn connection_identity(cmap: &serde_yaml::Mapping) -> Option<String> {
    if let Some(id) = connection_field_value(cmap, "id") {
        return Some(id);
    }
    let name = connection_field_value(cmap, "name")?;
    let kind = connection_field_value(cmap, "kind").unwrap_or_default();
    let backend = connection_field_value(cmap, "backend").unwrap_or_default();
    let url = connection_field_value(cmap, "url").unwrap_or_default();
    Some(legacy_connection_id(&kind, &backend, &name, &url))
}

fn connection_fields(
    v: &serde_yaml::Value,
    include: impl Fn(&str, &serde_yaml::Value) -> bool,
) -> ConnectionFields {
    let mut fields = ConnectionFields::default();
    let Some(map) = v.as_mapping() else {
        return fields;
    };
    let Some(conns) = map
        .get(serde_yaml::Value::String("connections".to_string()))
        .and_then(|v| v.as_sequence())
    else {
        return fields;
    };
    for conn in conns {
        let Some(cmap) = conn.as_mapping() else {
            continue;
        };
        let id = connection_identity(cmap);
        let name = connection_field_value(cmap, "name");
        if id.is_none() && name.is_none() {
            continue;
        }
        let mut picked = HashMap::new();
        for (k, val) in cmap {
            let Some(ks) = k.as_str() else { continue };
            if include(ks, val) {
                picked.insert(ks.to_string(), val.clone());
            }
        }
        if let Some(id) = id {
            fields.by_id.insert(id, picked.clone());
        }
        if let Some(name) = name {
            fields.by_name.insert(name, picked);
        }
    }
    fields
}

fn connection_api_keys(v: &serde_yaml::Value) -> ConnectionFields {
    connection_fields(v, |key, val| {
        is_api_key_field(key) && val.as_str().is_some_and(|s| !s.is_empty())
    })
}

fn connection_embedding_local_fields(v: &serde_yaml::Value) -> ConnectionFields {
    connection_fields(v, |key, _| matches!(key, "model_path" | "onnx_device"))
}

fn overlay_connection_fields(remote: &mut serde_yaml::Value, fields: &ConnectionFields) {
    if fields.by_id.is_empty() && fields.by_name.is_empty() {
        return;
    }
    let Some(conns) = remote
        .as_mapping_mut()
        .and_then(|m| m.get_mut(serde_yaml::Value::String("connections".to_string())))
        .and_then(|v| v.as_sequence_mut())
    else {
        return;
    };
    for conn in conns {
        // The id is the stable identity; names can be edited or swapped
        // between connections. Older files without an id derive the same
        // deterministic id on both sides. Only fall back to the name when
        // the id has no matching local connection (independently created
        // same-named connections).
        let id = conn.as_mapping().and_then(connection_identity);
        let name = conn
            .as_mapping()
            .and_then(|map| connection_field_value(map, "name"));
        let picked = id
            .as_deref()
            .and_then(|id| fields.by_id.get(id))
            .or_else(|| name.as_deref().and_then(|name| fields.by_name.get(name)));
        let Some(picked) = picked else {
            continue;
        };
        let Some(cmap) = conn.as_mapping_mut() else {
            continue;
        };
        for (field, value) in picked {
            cmap.insert(serde_yaml::Value::String(field.clone()), value.clone());
        }
    }
}

/// Build the synced (cleaned) view of `remote` and merge local API keys back
/// for matching connections, so pulling a cleaned config never erases this
/// device's keys and pushing never sends them. Remote key fields are always
/// stripped first.
pub fn merge_api_keys(local: Option<&[u8]>, remote: &[u8]) -> Vec<u8> {
    let Ok(mut remote_val) = serde_yaml::from_slice::<serde_yaml::Value>(remote) else {
        return clean_api_keys_bytes(remote);
    };
    clean_api_keys_value(&mut remote_val);
    let local_val = local.and_then(|b| serde_yaml::from_slice::<serde_yaml::Value>(b).ok());
    let local_keys = local_val
        .as_ref()
        .map(connection_api_keys)
        .unwrap_or_default();
    overlay_connection_fields(&mut remote_val, &local_keys);
    serde_yaml::to_string(&remote_val)
        .map(String::into_bytes)
        .unwrap_or_else(|_| remote.to_vec())
}

/// Build the synced view of `embeddings.yaml` and merge this device's model
/// paths and device choices back for matching connections. API keys are also
/// merged when `clean_api_keys` is on.
pub fn merge_embeddings_bytes(
    local: Option<&[u8]>,
    remote: &[u8],
    clean_api_keys: bool,
) -> Vec<u8> {
    let Ok(mut remote_val) = serde_yaml::from_slice::<serde_yaml::Value>(remote) else {
        return clean_embeddings_bytes(remote, clean_api_keys);
    };
    if clean_api_keys {
        clean_api_keys_value(&mut remote_val);
    }
    strip_embedding_local_fields(&mut remote_val);
    let local_val = local.and_then(|b| serde_yaml::from_slice::<serde_yaml::Value>(b).ok());
    if let Some(lv) = local_val.as_ref() {
        let local_fields = connection_embedding_local_fields(lv);
        overlay_connection_fields(&mut remote_val, &local_fields);
        if clean_api_keys {
            let local_keys = connection_api_keys(lv);
            overlay_connection_fields(&mut remote_val, &local_keys);
        }
    }
    serde_yaml::to_string(&remote_val)
        .map(String::into_bytes)
        .unwrap_or_else(|_| clean_embeddings_bytes(remote, clean_api_keys))
}

/// Is the file at `path` still what the last listing saw (`scanned` is its
/// FNV content hash there; `None`: the listing found no such file)? Checked
/// right before a sync step replaces or deletes a local copy, because the
/// chat screen may have saved the file since the listing was made. A file
/// that cannot be read now counts as changed.
#[cfg(test)]
pub fn copy_unchanged(path: &Path, scanned: Option<&str>) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => scanned.is_some_and(|h| h == hash_bytes(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => scanned.is_none(),
        Err(_) => false,
    }
}

/// Like [`copy_unchanged`], but when `clean_api` applies to `rel` the current
/// bytes are cleaned the same way the listing hashed them.
#[cfg(test)]
pub fn copy_unchanged_for(path: &Path, rel: &str, scanned: Option<&str>, clean_api: bool) -> bool {
    match std::fs::read(path) {
        Ok(raw) => {
            let bytes = if is_sync_cleaned_file(rel, clean_api) {
                clean_sync_bytes(rel, &raw, clean_api)
            } else {
                raw
            };
            scanned.is_some_and(|h| h == hash_bytes(&bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => scanned.is_none(),
        Err(_) => false,
    }
}

/// Path for a conflict copy next to `path`: `<file>.conflict-<time>` (with a
/// numeric suffix only if that exact name already exists).
pub fn conflict_path(path: &Path) -> std::path::PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let stamp = now_ms();
    let mut candidate = path.with_file_name(format!("{}.conflict-{}", name, stamp));
    let mut n = 1u32;
    while candidate.exists() {
        candidate = path.with_file_name(format!("{}.conflict-{}-{}", name, stamp, n));
        n += 1;
    }
    candidate
}

/// Copy a local file aside before a sync replaces it; returns the copy's path.
pub fn backup_to_conflict(path: &Path) -> Result<std::path::PathBuf> {
    let copy = conflict_path(path);
    std::fs::copy(path, &copy)
        .with_context(|| format!("keeping a copy of {} before replacing it", path.display()))?;
    Ok(copy)
}

fn existing_conflict_copy(path: &Path, bytes: &[u8]) -> Option<std::path::PathBuf> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let prefix = format!("{name}.conflict-");
    for entry in std::fs::read_dir(parent).ok()?.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !file_name.starts_with(&prefix) {
            continue;
        }
        let candidate = entry.path();
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_file()
            && meta.len() == bytes.len() as u64
            && std::fs::read(&candidate).ok().as_deref() == Some(bytes)
        {
            return Some(candidate);
        }
    }
    None
}

/// Write bytes (a remote losing version) beside `path` as a conflict copy.
/// If an identical conflict copy already exists (for example a push raced and
/// the round is retried), reuse it instead of making duplicates.
pub fn write_conflict_copy(path: &Path, bytes: &[u8]) -> Result<std::path::PathBuf> {
    if let Some(existing) = existing_conflict_copy(path, bytes) {
        return Ok(existing);
    }
    let copy = conflict_path(path);
    write_atomic(&copy, bytes, None)?;
    Ok(copy)
}

/// Process-wide sync round lock (cross-process advisory `flock`). The server
/// provider and plugin sync providers use the same lock file so overlapping
/// scopes never apply a round at the same time.
pub struct SyncLock {
    file: std::fs::File,
}

impl SyncLock {
    pub fn acquire(lock_path: &Path) -> Result<SyncLock> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)
            .with_context(|| format!("opening sync lock {}", lock_path.display()))?;
        loop {
            match file.lock() {
                Ok(()) => break,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    return Err(err).with_context(|| format!("locking {}", lock_path.display()))
                }
            }
        }
        Ok(SyncLock { file })
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Write `bytes` to `path` without ever leaving a half-written file there
/// (a temporary file next to it, then a rename), creating folders as needed.
/// `mtime` (ms) is given to the new file, so "latest chat" means the same on
/// every device.
pub fn write_atomic(path: &Path, bytes: &[u8], mtime: Option<u64>) -> Result<()> {
    // The one atomic-write implementation lives in `store`; the sync scanner
    // keeps its own `tmp-sync` suffix so it can recognise in-flight files.
    crate::store::write_atomic_suffixed(path, bytes, mtime, "tmp-sync")
}

/// Lists the shared files under `root`. Hashes are kept between scans, and a
/// file is only read again when its size or modification time changed.
///
/// A file or folder that is there but cannot be read (a permission error, a
/// file another program holds, a storage that went away for a moment) is not
/// in the list, and it is not "deleted" either: [`Scanner::unreadable`] names
/// it after each scan, so the sync can leave it alone instead of passing a
/// delete on to the other side.
pub struct Scanner {
    root: PathBuf,
    scope: Scope,
    cache: HashMap<String, (u64, u64, String)>,
    /// What the last scan could not read (see [`Scanner::unreadable`]).
    skipped: Vec<String>,
}

impl Scanner {
    pub fn new(root: PathBuf, scope: Scope) -> Self {
        Scanner {
            root,
            scope,
            cache: HashMap::new(),
            skipped: Vec::new(),
        }
    }

    /// Seed the metadata cache from a persisted scan (for example the Git
    /// sync state), so unchanged files need only a `stat`, not a full read and
    /// hash, on the next process start.
    #[cfg(test)]
    pub fn seed_cache<I>(&mut self, entries: I)
    where
        I: IntoIterator<Item = (String, u64, u64, String)>,
    {
        for (path, size, mtime, hash) in entries {
            self.cache.insert(path, (size, mtime, hash));
        }
    }

    /// What the last [`Scanner::scan`] found but could not read: file paths,
    /// and folders written with a trailing `/` (everything below them).
    pub fn unreadable(&self) -> Vec<String> {
        self.skipped.clone()
    }

    pub fn scan(&mut self) -> Vec<Entry> {
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        let mut bad: Vec<String> = Vec::new();
        for f in FILES {
            if !self.scope.includes(f) {
                continue;
            }
            let p = self.root.join(f);
            match std::fs::metadata(&p) {
                Ok(m) if m.is_file() => found.push((f.to_string(), p)),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => bad.push(f.to_string()),
            }
        }
        // Every folder in DIRS is the `chat` category.
        if self.scope.chat {
            for d in DIRS {
                walk(&self.root.join(d), d, 1, &mut found, &mut bad);
            }
        }
        // Preset files (`presets/active` is filtered out by `valid_path`).
        if self.scope.preset {
            walk(
                &self.root.join("presets"),
                "presets",
                1,
                &mut found,
                &mut bad,
            );
        }

        let mut out = Vec::new();
        let mut seen: HashMap<String, (u64, u64, String)> = HashMap::new();
        for (rel, path) in found {
            if !valid_path(&rel) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                bad.push(rel);
                continue;
            };
            let (size, mtime) = (meta.len(), mtime_ms(&meta));
            let hash = match self.cache.get(&rel) {
                Some((s, m, h)) if *s == size && *m == mtime => h.clone(),
                _ => match std::fs::read(&path) {
                    Ok(bytes) => hash_bytes(&bytes),
                    Err(_) => {
                        bad.push(rel);
                        continue;
                    }
                },
            };
            seen.insert(rel.clone(), (size, mtime, hash.clone()));
            out.push(Entry {
                path: rel,
                size,
                mtime,
                hash,
            });
        }
        self.cache = seen;
        self.skipped = bad;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }
}

/// The latest scan digest published by a [`ScannerActor`].
#[derive(Clone, Copy, Debug)]
pub struct ScanDigest {
    pub digest: u64,
}

/// Owns the periodic scan for one `Scanner`: an
/// interval task on the Scan lane (plus on-demand request bumps),
/// publishing rev-stamped digests on a `watch`. Stale-rev results are
/// discarded at publish. This replaces the duplicated 200 ms poll loops
/// in `serve` and `connect`.
#[derive(Clone)]
pub struct ScannerActor {
    req_tx: tokio::sync::watch::Sender<u64>,
    dig_tx: tokio::sync::watch::Sender<ScanDigest>,
}

impl ScannerActor {
    pub fn spawn(
        scanner: std::sync::Arc<std::sync::Mutex<Scanner>>,
        services: std::sync::Arc<crate::services::Services>,
    ) -> ScannerActor {
        let (req_tx, mut req_rx) = tokio::sync::watch::channel(0u64);
        let (dig_tx, _dig_rx) = tokio::sync::watch::channel(ScanDigest { digest: 0 });
        let dig_count_tx = dig_tx.clone();
        let runner = services.clone();
        runner.spawn_service(async move {
            // Back off while scans keep finding the same digest: statting
            // every shared file 5×/s for a whole session is pure churn
            // when idle. A changed digest (or an explicit request) resets
            // the delay to the fast 200 ms cadence.
            let mut quiet: u32 = 0;
            let mut last_digest: Option<u64> = None;
            let mut first = true;
            loop {
                if !first {
                    let delay = std::time::Duration::from_millis(200u64 << quiet.min(3));
                    tokio::select! {
                        changed = req_rx.changed() => {
                            // The ScannerActor handle was dropped (its request
                            // sender is gone): stop scanning instead of
                            // looping on the immediate Err from changed().
                            if changed.is_err() {
                                break;
                            }
                            quiet = 0;
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                first = false;
                let rev = *req_rx.borrow();
                let _permit = services
                    .lanes
                    .acquire(crate::services::Lane::Scan, &services.stats)
                    .await;
                let sc = scanner.clone();
                let scanned = tokio::task::spawn_blocking(move || {
                    let files = sc.lock().unwrap_or_else(|e| e.into_inner()).scan();
                    digest(&files)
                })
                .await;
                if let Ok(d) = scanned {
                    if *req_rx.borrow() == rev {
                        let _ = dig_count_tx.send_replace(ScanDigest { digest: d });
                    }
                    if last_digest == Some(d) {
                        quiet = (quiet + 1).min(3);
                    } else {
                        quiet = 0;
                    }
                    last_digest = Some(d);
                }
            }
        });
        ScannerActor { req_tx, dig_tx }
    }

    /// Ask for a fresh scan now (in addition to the 200 ms interval).
    pub fn request_scan(&self) {
        self.req_tx.send_modify(|r| *r += 1);
    }

    pub fn digest_rx(&self) -> tokio::sync::watch::Receiver<ScanDigest> {
        self.dig_tx.subscribe()
    }
}

/// Is `path` one of the `skipped` entries of a scan (see
/// [`Scanner::unreadable`] and [`Manifest::unreadable`])? An entry that ends
/// in `/` stands for everything below that folder.
pub fn is_skipped(skipped: &[String], path: &str) -> bool {
    skipped.iter().any(|s| {
        if s.ends_with('/') {
            path.starts_with(s.as_str())
        } else {
            s.as_str() == path
        }
    })
}

/// One number for a whole file list (paths and contents): it changes when
/// any shared file was added, changed or removed.
pub fn digest(entries: &[Entry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in entries {
        e.path.hash(&mut h);
        e.hash.hash(&mut h);
    }
    h.finish()
}

/// Collect the regular files below `dir` (symbolic links are not followed).
/// A folder that exists but cannot be listed is put in `bad` (with a trailing
/// `/`), so it is not mistaken for an empty one; one that is not there holds
/// no files and is not an error.
fn walk(
    dir: &Path,
    rel: &str,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    bad: &mut Vec<String>,
) {
    if depth > 3 {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                bad.push(format!("{}/", rel));
            }
            return;
        }
    };
    for e in rd {
        let Ok(e) = e else {
            // An entry that cannot even be named: the whole folder is in doubt.
            bad.push(format!("{}/", rel));
            continue;
        };
        let Some(name) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let child = format!("{}/{}", rel, name);
        let Ok(ft) = e.file_type() else {
            bad.push(child);
            continue;
        };
        if ft.is_dir() {
            walk(&e.path(), &child, depth + 1, out, bad);
        } else if ft.is_file() && !is_temp_name(&name) {
            out.push((child, e.path()));
        }
    }
}

// ---------------------------------------------------------------- planning

/// What one `connect` round does about one file.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Same on both sides (or gone from both): just remember it.
    Settled(String),
    /// Only the server changed it: take the server's.
    Pull(String),
    /// Only this side changed it: send it.
    Push(String),
    /// Deleted on the server, untouched here: delete it here too.
    DeleteLocal(String),
    /// Deleted here, untouched on the server: delete it there too.
    DeleteRemote(String),
    /// Changed on both sides and the server's is newer (or equal): this side's
    /// copy is kept as `<file>.conflict-<time>`, the server's is taken.
    ConflictPull(String),
    /// Changed on both sides and this side's is newer: the server's copy is
    /// kept here as `<file>.conflict-<time>`, this side's is sent.
    ConflictPush(String),
}

impl Action {
    /// The file this action is about.
    pub fn path(&self) -> &str {
        match self {
            Action::Settled(p)
            | Action::Pull(p)
            | Action::Push(p)
            | Action::DeleteLocal(p)
            | Action::DeleteRemote(p)
            | Action::ConflictPull(p)
            | Action::ConflictPush(p) => p.as_str(),
        }
    }
}

/// Compare this side (`local`), the server (`remote`) and what both agreed on
/// last time (`base`, path to hash) and say what to do with every file.
///
/// A change is only ever overwritten when it was made on both sides, and then
/// the losing copy is kept. A file that one side changed and the other
/// deleted is never deleted: the change wins.
pub fn plan(
    base: &HashMap<String, String>,
    local: &HashMap<String, Entry>,
    remote: &HashMap<String, Entry>,
) -> Vec<Action> {
    let mut paths: Vec<&String> = local
        .keys()
        .chain(remote.keys())
        .chain(base.keys())
        .collect();
    paths.sort();
    paths.dedup();

    let mut out = Vec::new();
    for p in paths {
        let l: Option<&str> = local.get(p.as_str()).map(|e| e.hash.as_str());
        let r: Option<&str> = remote.get(p.as_str()).map(|e| e.hash.as_str());
        let b: Option<&str> = base.get(p.as_str()).map(|s| s.as_str());
        let p = p.clone();
        if l == r {
            out.push(Action::Settled(p));
            continue;
        }
        let local_changed = l != b;
        let remote_changed = r != b;
        out.push(match (local_changed, remote_changed) {
            (false, _) => {
                if r.is_some() {
                    Action::Pull(p)
                } else {
                    Action::DeleteLocal(p)
                }
            }
            (true, false) => {
                if l.is_some() {
                    Action::Push(p)
                } else {
                    Action::DeleteRemote(p)
                }
            }
            (true, true) => match (l, r) {
                (None, Some(_)) => Action::Pull(p),
                (Some(_), None) => Action::Push(p),
                (Some(_), Some(_)) => {
                    let lm = local.get(p.as_str()).map(|e| e.mtime).unwrap_or(0);
                    let rm = remote.get(p.as_str()).map(|e| e.mtime).unwrap_or(0);
                    if lm > rm {
                        Action::ConflictPush(p)
                    } else {
                        Action::ConflictPull(p)
                    }
                }
                (None, None) => Action::Settled(p),
            },
        });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn files_are_described_in_words() {
        assert_eq!(
            describe("chats/Tarpi/Tarpi03.jsonl"),
            "chat Tarpi03 with Tarpi"
        );
        assert_eq!(describe("characters/Tarpi.png"), "character Tarpi");
        assert_eq!(describe("persona/Me.json"), "persona Me");
        assert_eq!(
            describe("lorebooks/dragons-3fa9c1.json"),
            "lorebook dragons-3fa9c1"
        );
        assert_eq!(describe("system-prompt.jsonl"), "the system prompts");
        assert_eq!(describe("api.yaml"), "the API connections");
    }

    use super::*;

    fn e(path: &str, hash: &str, mtime: u64) -> Entry {
        Entry {
            path: path.to_string(),
            size: 1,
            mtime,
            hash: hash.to_string(),
        }
    }

    fn map(items: &[(&str, &str, u64)]) -> HashMap<String, Entry> {
        items
            .iter()
            .map(|(p, h, m)| (p.to_string(), e(p, h, *m)))
            .collect()
    }

    fn base(items: &[(&str, &str)]) -> HashMap<String, String> {
        items
            .iter()
            .map(|(p, h)| (p.to_string(), h.to_string()))
            .collect()
    }

    #[test]
    fn only_shared_paths_are_valid() {
        assert!(valid_path("chats/Tarpi/Tarpi01.jsonl"));
        assert!(valid_path("characters/Tarpi.png"));
        assert!(valid_path("lorebooks/dragons-3fa9c1.json"));
        // a conflict copy of a lorebook is never shared
        assert!(!valid_path("lorebooks/dragons-3fa9c1.json.conflict-5"));
        assert!(valid_path("persona/active"));
        assert!(valid_path("system-prompt.jsonl"));
        // formatting and config are shareable paths too, but only when the
        // serving machine lists them (see `Scope`): valid is not offered.
        assert!(valid_path("formatting.yaml"));
        assert!(valid_path("api.yaml"));
        assert!(valid_path("vector-memory.yaml"));
        assert_eq!(describe("vector-memory.yaml"), "the vector memory settings");
        assert!(valid_path("embeddings.yaml"));
        assert_eq!(describe("embeddings.yaml"), "the embedding settings");
        assert!(valid_path("config.yaml"));
        assert_eq!(describe("config.yaml"), "the configuration");
        assert!(!valid_path("serve-token"));
        assert!(valid_path("command_history"));
        assert_eq!(describe("command_history"), "the command history");
        assert!(!valid_path("chats"));
        assert!(!valid_path("../etc/passwd"));
        assert!(!valid_path("chats/../../x"));
        assert!(!valid_path("/etc/passwd"));
        assert!(!valid_path("chats//x.jsonl"));
        assert!(!valid_path("chats\\x.jsonl"));
        assert!(!valid_path("chats/a/b/c/d.jsonl"));
        assert!(!valid_path("chats/x.tmp"));
        assert!(!valid_path("chats/x.jsonl.tmp-sync"));
        assert!(!valid_path("chats/x.jsonl.conflict-1"));
        assert!(!valid_path("system-prompt.jsonl/x"));
    }

    #[test]
    fn a_scope_names_what_it_includes() {
        // `chat` is chats, characters, lorebooks and personas together.
        let chat = Scope::parse(&["chat".into()]).unwrap();
        assert!(chat.includes("chats/Tarpi/Tarpi01.jsonl"));
        assert!(chat.includes("characters/Tarpi.png"));
        assert!(chat.includes("lorebooks/dragons-1.json"));
        assert!(chat.includes("persona/active"));
        assert!(!chat.includes("api.yaml"));
        assert!(!chat.includes("system-prompt.jsonl"));
        assert!(!chat.includes("formatting.yaml"));
        assert!(!chat.includes("config.yaml"));
        assert!(!chat.includes("command_history"));

        let all = Scope::parse(&[
            "chat".into(),
            "api".into(),
            "formatting".into(),
            "system".into(),
            "config".into(),
            "preset".into(),
            "command_hist".into(),
        ])
        .unwrap();
        assert_eq!(all, Scope::ALL);
        assert_eq!(
            all.names(),
            [
                "chat",
                "api",
                "formatting",
                "system",
                "config",
                "preset",
                "command_hist"
            ]
        );
        assert!(all.includes("presets/voyage.json"));
        assert!(all.includes("api.yaml"));
        assert!(all.includes("formatting.yaml"));
        assert!(all.includes("config.yaml"));
        assert!(all.includes("vector-memory.yaml"));
        assert!(all.includes("embeddings.yaml"));
        assert!(all.includes("command_history"));
        // Unreadable folders are named by their prefix.
        assert!(all.includes("chats/Tarpi/"));

        // The default scope offers nothing.
        assert!(Scope::default().names().is_empty());
        assert!(!Scope::default().includes("api.yaml"));
        assert!(!Scope::default().includes("formatting.yaml"));
        assert!(!Scope::default().includes("config.yaml"));
        assert!(!Scope::default().includes("command_history"));
        let hist = Scope::parse(&["command_hist".into()]).unwrap();
        assert_eq!(hist.names(), ["command_hist"]);
        assert!(hist.includes("command_history"));
        assert!(!hist.includes("api.yaml"));

        // Case and repeats do not matter; an empty list offers nothing.
        assert_eq!(
            Scope::parse(&[" Chat ".into(), "CHAT".into()]).unwrap(),
            chat
        );
        assert_eq!(Scope::parse(&[]).unwrap(), Scope::default());
        assert!(Scope::parse(&["chats".into()])
            .unwrap_err()
            .contains("unknown sync item 'chats'"));
    }

    #[test]
    fn plan_decision_table() {
        // (base, local, remote, expected) — one row per sync decision:
        // settled, new on a side, one-sided change, delete, change-beats-
        // delete, double change (newer wins, flagged), gone from both.
        let rows: Vec<(
            HashMap<String, String>,
            HashMap<String, Entry>,
            HashMap<String, Entry>,
            Vec<Action>,
        )> = vec![
            (
                HashMap::new(),
                map(&[("chats/a/x.jsonl", "h1", 5)]),
                map(&[("chats/a/x.jsonl", "h1", 9)]),
                vec![Action::Settled("chats/a/x.jsonl".into())],
            ),
            (
                HashMap::new(),
                map(&[("chats/a/l.jsonl", "h1", 5)]),
                map(&[("chats/a/r.jsonl", "h2", 5)]),
                vec![
                    Action::Push("chats/a/l.jsonl".into()),
                    Action::Pull("chats/a/r.jsonl".into()),
                ],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h1", 1)]),
                map(&[("f", "h2", 2)]),
                vec![Action::Pull("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h2", 2)]),
                map(&[("f", "h1", 1)]),
                vec![Action::Push("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h1", 1)]),
                HashMap::new(),
                vec![Action::DeleteLocal("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                HashMap::new(),
                map(&[("f", "h1", 1)]),
                vec![Action::DeleteRemote("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                HashMap::new(),
                map(&[("f", "h2", 1)]),
                vec![Action::Pull("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h2", 1)]),
                HashMap::new(),
                vec![Action::Push("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h2", 10)]),
                map(&[("f", "h3", 20)]),
                vec![Action::ConflictPull("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                map(&[("f", "h2", 30)]),
                map(&[("f", "h3", 20)]),
                vec![Action::ConflictPush("f".into())],
            ),
            (
                base(&[("f", "h1")]),
                HashMap::new(),
                HashMap::new(),
                vec![Action::Settled("f".into())],
            ),
        ];
        for (i, (b, l, r, want)) in rows.iter().enumerate() {
            assert_eq!(plan(b, l, r), *want, "plan row {i}");
        }
        // Action::path names the file each action touches.
        assert_eq!(Action::Pull("a".into()).path(), "a");
        assert_eq!(Action::DeleteRemote("b/c".into()).path(), "b/c");
        assert_eq!(Action::ConflictPush("d".into()).path(), "d");
    }

    #[test]
    fn hashes_differ_with_content() {
        assert_eq!(hash_bytes(b"abc"), hash_bytes(b"abc"));
        assert_ne!(hash_bytes(b"abc"), hash_bytes(b"abd"));
        assert_eq!(hash_bytes(b"").len(), 16);
    }

    #[test]
    fn skipped_entries_cover_files_and_folders() {
        let s = vec!["chats/Tarpi/".to_string(), "api.yaml".to_string()];
        assert!(is_skipped(&s, "chats/Tarpi/Tarpi01.jsonl"));
        assert!(is_skipped(&s, "api.yaml"));
        assert!(!is_skipped(&s, "chats/Tarpi2/x.jsonl"));
        assert!(!is_skipped(&s, "chats/Other/x.jsonl"));
        assert!(!is_skipped(&s, "api.yaml.bak"));
        assert!(!is_skipped(&[], "api.yaml"));
    }

    #[test]
    fn a_manifest_without_the_unreadable_field_still_reads() {
        // What an older `tarpi serve` sends.
        let m: Manifest = serde_json::from_str(r#"{"files":[]}"#).unwrap();
        assert!(m.unreadable.is_empty());
        // And an empty list is not even written.
        let text = serde_json::to_string(&m).unwrap();
        assert!(!text.contains("unreadable"));
        let m = Manifest {
            files: Vec::new(),
            unreadable: vec!["chats/a/".into()],
        };
        let back: Manifest = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back.unreadable, vec!["chats/a/".to_string()]);
    }

    fn temp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tarpi-test-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn seeded_scanner_uses_cached_hash_until_size_or_mtime_changes() {
        let root = temp_root("seedscan");
        let rel = "chats/Tarpi/Tarpi01.jsonl";
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"hello\n").unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let size = meta.len();
        let mtime = mtime_ms(&meta);
        let mut sc = Scanner::new(root.clone(), Scope::parse(&["chat".into()]).unwrap());
        sc.seed_cache([(rel.to_string(), size, mtime, "seeded-hash".to_string())]);
        let found = sc.scan();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hash, "seeded-hash");
        // A changed size makes the seeded entry stale and rehashes the file.
        std::fs::write(&path, b"hello there\n").unwrap();
        let found = sc.scan();
        assert_eq!(found[0].hash, hash_bytes(b"hello there\n"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preset_files_sync_but_the_active_pointer_does_not() {
        let root = temp_root("presets");
        std::fs::create_dir_all(root.join("presets")).unwrap();
        std::fs::write(root.join("presets").join("voyage.json"), b"{}").unwrap();
        std::fs::write(root.join("presets").join("active"), b"voyage\n").unwrap();
        std::fs::write(root.join("presets").join("notes.txt"), b"x").unwrap();
        let mut sc = Scanner::new(root.clone(), Scope::ALL);
        let found: Vec<String> = sc.scan().into_iter().map(|e| e.path).collect();
        assert_eq!(found, vec!["presets/voyage.json".to_string()], "{found:?}");
        assert!(valid_path("presets/voyage.json"));
        assert!(!valid_path("presets/active"));
        assert!(!valid_path("presets/notes.txt"));
        assert_eq!(describe("presets/voyage.json"), "rp preset voyage");
        // A scope without presets stays silent about them.
        let mut sc = Scanner::new(
            root.clone(),
            Scope::parse(&["chat".into(), "api".into(), "system".into()]).unwrap(),
        );
        assert!(sc.scan().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_folder_is_empty_not_unreadable() {
        let root = temp_root("missing");
        let mut sc = Scanner::new(root.clone(), Scope::ALL);
        assert!(sc.scan().is_empty());
        assert!(sc.unreadable().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn embeddings_settings_sync_with_the_system_scope() {
        let root = temp_root("embeddings-sync");
        std::fs::write(root.join("embeddings.yaml"), b"enabled: true\n").unwrap();
        let mut sc = Scanner::new(root.clone(), Scope::parse(&["system".into()]).unwrap());
        let found: Vec<String> = sc.scan().into_iter().map(|e| e.path).collect();
        assert_eq!(found, ["embeddings.yaml"]);
        let mut sc = Scanner::new(root.clone(), Scope::parse(&["chat".into()]).unwrap());
        assert!(sc.scan().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn command_history_syncs_only_with_command_hist() {
        let root = temp_root("commandhist");
        std::fs::write(root.join("command_history"), b"/help\nhello\n").unwrap();
        let mut sc = Scanner::new(
            root.clone(),
            Scope::parse(&["chat".into(), "api".into(), "system".into()]).unwrap(),
        );
        assert!(sc.scan().is_empty());
        let mut sc = Scanner::new(
            root.clone(),
            Scope::parse(&["command_hist".into()]).unwrap(),
        );
        let found: Vec<String> = sc.scan().into_iter().map(|e| e.path).collect();
        assert_eq!(found, ["command_history"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_scanner_only_lists_its_scope() {
        let root = temp_root("scoped");
        std::fs::create_dir_all(root.join("chats").join("Tarpi")).unwrap();
        std::fs::write(
            root.join("chats").join("Tarpi").join("Tarpi01.jsonl"),
            b"{}",
        )
        .unwrap();
        std::fs::write(root.join("api.yaml"), b"api").unwrap();
        std::fs::write(root.join("formatting.yaml"), b"fmt").unwrap();
        let mut sc = Scanner::new(root.clone(), Scope::parse(&["api".into()]).unwrap());
        let found: Vec<String> = sc.scan().into_iter().map(|e| e.path).collect();
        assert_eq!(found, ["api.yaml"]);
        let mut sc = Scanner::new(
            root.clone(),
            Scope::parse(&["chat".into(), "api".into()]).unwrap(),
        );
        let found: Vec<String> = sc.scan().into_iter().map(|e| e.path).collect();
        assert_eq!(found, ["api.yaml", "chats/Tarpi/Tarpi01.jsonl"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_listed_is_reported_not_forgotten() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("unreadable");
        let chats = root.join("chats").join("Tarpi");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(chats.join("Tarpi01.jsonl"), b"{}").unwrap();
        let mut sc = Scanner::new(root.clone(), Scope::ALL);
        assert_eq!(sc.scan().len(), 1);
        assert!(sc.unreadable().is_empty());

        std::fs::set_permissions(&chats, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Running as root ignores the permissions: nothing to check then.
        if std::fs::read_dir(&chats).is_err() {
            assert!(sc.scan().is_empty());
            assert!(is_skipped(&sc.unreadable(), "chats/Tarpi/Tarpi01.jsonl"));
        }
        std::fs::set_permissions(&chats, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(sc.scan().len(), 1);
        assert!(sc.unreadable().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn scanner_actor_publishes_the_direct_scan_digest() {
        let root = temp_root("actor");
        let chats = root.join("chats").join("Tarpi");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(chats.join("Tarpi01.jsonl"), b"hello").unwrap();

        // The digest a direct scan computes is what the actor must publish.
        let direct = {
            let mut sc = Scanner::new(root.clone(), Scope::ALL);
            digest(&sc.scan())
        };

        let scanner = std::sync::Arc::new(std::sync::Mutex::new(Scanner::new(
            root.clone(),
            Scope::ALL,
        )));
        let services = std::sync::Arc::new(crate::services::Services::new().unwrap());
        let actor = ScannerActor::spawn(scanner, services);
        let mut rx = actor.digest_rx();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), rx.changed())
            .await
            .expect("actor publishes a first digest");
        assert!(first.is_ok());
        assert_eq!(rx.borrow().digest, direct);

        // A change plus an explicit request republishes a new digest.
        std::fs::write(chats.join("Tarpi01.jsonl"), b"hello, changed").unwrap();
        actor.request_scan();
        let changed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                rx.changed().await.ok()?;
                if rx.borrow().digest != direct {
                    return Some(());
                }
            }
        })
        .await
        .expect("actor republishes after request_scan");
        assert!(changed.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn scanner_actor_backs_off_when_idle() {
        let root = temp_root("actorbackoff");
        let chats = root.join("chats").join("Tarpi");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(chats.join("Tarpi01.jsonl"), b"hello").unwrap();
        let scanner = std::sync::Arc::new(std::sync::Mutex::new(Scanner::new(
            root.clone(),
            Scope::ALL,
        )));
        let services = std::sync::Arc::new(crate::services::Services::new().unwrap());
        let actor = ScannerActor::spawn(scanner, services);
        let mut rx = actor.digest_rx();
        // Idle actor: publishes happen at 0/200/600/1400ms… (backoff), so in
        // 2.2s there are only a handful — the old fixed 200ms cadence would
        // publish ~11 times. The bound is one-sided (load can only delay
        // publishes further), so this cannot flake on a slow machine.
        let start = std::time::Instant::now();
        let mut publishes = 0usize;
        while start.elapsed() < std::time::Duration::from_millis(2200) {
            let remain = std::time::Duration::from_millis(2200) - start.elapsed();
            if tokio::time::timeout(remain, rx.changed()).await.is_ok() {
                publishes += 1;
            }
        }
        assert!(
            publishes >= 2 && publishes <= 7,
            "idle publishes backed off, got {publishes}"
        );
        // An explicit request still wakes it immediately.
        actor.request_scan();
        let woke = tokio::time::timeout(std::time::Duration::from_millis(300), rx.changed()).await;
        assert!(
            woke.is_ok(),
            "request_scan publishes promptly after backoff"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn scanner_actor_exits_when_its_handle_is_dropped() {
        let root = temp_root("actordrop");
        let chats = root.join("chats").join("Tarpi");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(chats.join("Tarpi01.jsonl"), b"hello").unwrap();
        let scanner = std::sync::Arc::new(std::sync::Mutex::new(Scanner::new(
            root.clone(),
            Scope::ALL,
        )));
        let services = std::sync::Arc::new(crate::services::Services::new().unwrap());
        let actor = ScannerActor::spawn(scanner, services.clone());
        let mut rx = actor.digest_rx();
        tokio::time::timeout(std::time::Duration::from_secs(5), rx.changed())
            .await
            .expect("first digest")
            .expect("keepalive");
        drop(actor);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let _ = services.poll_service_jobs();
            if services.service_task_count() == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "scanner actor kept running after its handle was dropped"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_lock_serializes_rounds_and_conflict_names_are_unique() {
        let root = temp_root("lock");
        let lock_path = root.join("sync.lock");
        let first = SyncLock::acquire(&lock_path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let lp = lock_path.clone();
        let waiter = std::thread::spawn(move || {
            let second = SyncLock::acquire(&lp).unwrap();
            let _ = tx.send(());
            drop(second);
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(120))
                .is_err(),
            "second lock must block while first is held"
        );
        drop(first);
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("second lock acquires after first drops");
        waiter.join().unwrap();

        let file = root.join("api.yaml");
        std::fs::write(&file, b"a").unwrap();
        let c1 = conflict_path(&file);
        std::fs::write(&c1, b"b").unwrap();
        let c2 = conflict_path(&file);
        assert_ne!(c1, c2);
        assert!(c2
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(".conflict-"));

        // Writing the same remote losing bytes twice (a retried push conflict)
        // reuses the existing conflict copy; different bytes get a new one.
        let w1 = write_conflict_copy(&file, b"same").unwrap();
        let w2 = write_conflict_copy(&file, b"same").unwrap();
        assert_eq!(w1, w2);
        let w3 = write_conflict_copy(&file, b"different").unwrap();
        assert_ne!(w1, w3);
        let count = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("api.yaml.conflict-")
            })
            .count();
        assert_eq!(count, 3, "c1 plus two distinct content copies");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn api_keys_are_cleaned_and_local_keys_merged_back_by_connection() {
        let local = b"active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://old:1/v1\n    api_key: LOCAL-SECRET\n  - id: c2\n    name: other\n    kind: openai\n    url: http://other:1/v1\n    api_key: OTHER-SECRET\n";
        let cleaned = clean_api_keys_bytes(local);
        let text = String::from_utf8(cleaned.clone()).unwrap();
        assert!(!text.contains("LOCAL-SECRET"), "{text}");
        assert!(!text.contains("OTHER-SECRET"), "{text}");
        assert!(
            text.contains("openai") && text.contains("api_key"),
            "{text}"
        );

        let remote = b"active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://new:2/v1\n    api_key: REMOTE-SECRET\n";
        let merged = merge_api_keys(Some(local), remote);
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("http://new:2/v1"), "{text}");
        assert!(text.contains("LOCAL-SECRET"), "{text}");
        assert!(!text.contains("OTHER-SECRET"), "{text}");
        assert!(!text.contains("REMOTE-SECRET"), "{text}");

    }

    #[test]
    fn unparseable_api_yaml_is_redacted_instead_of_leaked() {
        let broken =
            b"connections:\n  - name: openai\n    api_key: STILL-SECRET\n    params: [broken\n";
        let cleaned = clean_api_keys_bytes(broken);
        let text = String::from_utf8(cleaned.clone()).unwrap();
        assert!(!text.contains("STILL-SECRET"), "{text}");
        assert!(text.contains("api_key: ''"), "{text}");

        let json_like = b"{\"name\": \"x\", \"api_key\": \"FLOW-SECRET\", \"url\": \"http://x\"";
        let text = String::from_utf8(clean_api_keys_bytes(json_like)).unwrap();
        assert!(!text.contains("FLOW-SECRET"), "{text}");

        let block = b"connections:\n  - name: x\n    api_key: |\n      LINE-SECRET\n      MORE-SECRET\n    url: http://x\n";
        let text = String::from_utf8(clean_api_keys_bytes(block)).unwrap();
        assert!(!text.contains("LINE-SECRET"), "{text}");
        assert!(!text.contains("MORE-SECRET"), "{text}");
        assert!(text.contains("url: http://x"), "{text}");

        // A malformed remote copy must not pass raw keys through the merge path.
        let merged = merge_api_keys(None, json_like);
        let text = String::from_utf8(merged).unwrap();
        assert!(!text.contains("FLOW-SECRET"), "{text}");
    }

    #[test]
    fn unchanged_clean_api_file_is_recognized_when_only_the_key_changed() {
        let root = temp_root("copyclean");
        let path = root.join("api.yaml");
        let one = b"connections:\n  - name: openai\n    kind: openai\n    url: http://x:1/v1\n    api_key: key-one\n";
        let two = b"connections:\n  - name: openai\n    kind: openai\n    url: http://x:1/v1\n    api_key: key-two\n";
        std::fs::write(&path, one).unwrap();
        let listed = hash_bytes(&clean_api_keys_bytes(one));
        assert!(copy_unchanged_for(&path, "api.yaml", Some(&listed), true));
        std::fs::write(&path, two).unwrap();
        assert!(copy_unchanged_for(&path, "api.yaml", Some(&listed), true));
        // Without cleaning, the key change counts as a change.
        assert!(!copy_unchanged_for(&path, "api.yaml", Some(&listed), false));
        // A URL change is a change even with cleaning.
        let changed = b"connections:\n  - name: openai\n    kind: openai\n    url: http://y:1/v1\n    api_key: key-two\n";
        std::fs::write(&path, changed).unwrap();
        assert!(!copy_unchanged_for(&path, "api.yaml", Some(&listed), true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn embeddings_sync_keeps_entry_and_runtime_but_not_local_fields() {
        fn get<'a>(v: &'a serde_yaml::Value, key: &str) -> Option<&'a serde_yaml::Value> {
            v.as_mapping()?
                .get(serde_yaml::Value::String(key.to_string()))
        }

        fn conn<'a>(v: &'a serde_yaml::Value, id: &str) -> &'a serde_yaml::Value {
            get(v, "connections")
                .and_then(|c| c.as_sequence())
                .unwrap()
                .iter()
                .find(|c| get(c, "id").and_then(|v| v.as_str()) == Some(id))
                .unwrap()
        }

        let local = b"connections:\n  - id: c1\n    name: API\n    kind: api\n    url: http://old:1/v1\n    api_key: API-SECRET\n    model: m1\n    model_path: /old/api\n    onnx_device: gpu\n    runtime: ort\n  - id: c2\n    name: LocalM2v\n    kind: local_m2v\n    model_path: /models/old.m2v\n    onnx_device: cpu\n    runtime: tract\n  - id: c3\n    name: LocalOnnx\n    kind: local_onnx\n    model_path: /models/old-onnx\n    onnx_device: gpu\n    runtime: ort\nlorebooks:\n  enabled: true\n  connection: c2\n";
        let cleaned = clean_sync_bytes("embeddings.yaml", local, true);
        let text = String::from_utf8(cleaned.clone()).unwrap();
        assert!(!text.contains("API-SECRET"), "{text}");
        assert!(!text.contains("model_path"), "{text}");
        assert!(!text.contains("onnx_device"), "{text}");
        assert!(!text.contains("/models/old"), "{text}");
        assert!(text.contains("runtime: ort"), "{text}");
        assert!(text.contains("connection: c2"), "{text}");
        let cleaned_val: serde_yaml::Value = serde_yaml::from_slice(&cleaned).unwrap();
        assert!(get(conn(&cleaned_val, "c1"), "model_path").is_none());
        assert!(get(conn(&cleaned_val, "c3"), "model_path").is_none());

        let raw = clean_sync_bytes("embeddings.yaml", local, false);
        let raw_text = String::from_utf8(raw).unwrap();
        assert!(raw_text.contains("API-SECRET"), "{raw_text}");
        assert!(!raw_text.contains("model_path"), "{raw_text}");
        assert!(!raw_text.contains("onnx_device"), "{raw_text}");

        let local_changed = String::from_utf8(local.to_vec())
            .unwrap()
            .replace("/models/old.m2v", "/other/place.m2v")
            .replace("onnx_device: gpu", "onnx_device: cpu");
        assert_eq!(
            clean_sync_bytes("embeddings.yaml", local, true),
            clean_sync_bytes("embeddings.yaml", local_changed.as_bytes(), true),
            "local path/device edits must not alter the synced blob"
        );

        let remote = b"connections:\n  - id: c1\n    name: API\n    kind: api\n    url: http://new:2/v1\n    api_key: REMOTE-SECRET\n    model: m2\n    runtime: tract\n  - id: c2\n    name: LocalM2v\n    kind: local_m2v\n    model_path: /remote/m2v\n    onnx_device: gpu\n    runtime: ort\n  - id: c4\n    name: NewOnnx\n    kind: local_onnx\n    model_path: /remote/onnx\n    onnx_device: gpu\n    runtime: tract\n";
        let merged = merge_sync_bytes("embeddings.yaml", Some(local), remote, true);
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("http://new:2/v1"), "{text}");
        assert!(text.contains("API-SECRET"), "{text}");
        assert!(!text.contains("REMOTE-SECRET"), "{text}");
        assert!(!text.contains("/remote/"), "{text}");
        assert!(!text.contains("/models/old-onnx"), "{text}");
        let merged_val: serde_yaml::Value = serde_yaml::from_str(&text).unwrap();
        let c1 = conn(&merged_val, "c1");
        assert_eq!(
            get(c1, "url").and_then(|v| v.as_str()),
            Some("http://new:2/v1")
        );
        assert_eq!(get(c1, "model").and_then(|v| v.as_str()), Some("m2"));
        assert_eq!(get(c1, "runtime").and_then(|v| v.as_str()), Some("tract"));
        assert_eq!(
            get(c1, "api_key").and_then(|v| v.as_str()),
            Some("API-SECRET")
        );
        let c2 = conn(&merged_val, "c2");
        assert_eq!(
            get(c2, "model_path").and_then(|v| v.as_str()),
            Some("/models/old.m2v")
        );
        assert_eq!(get(c2, "onnx_device").and_then(|v| v.as_str()), Some("cpu"));
        assert_eq!(get(c2, "runtime").and_then(|v| v.as_str()), Some("ort"));
        let c4 = conn(&merged_val, "c4");
        assert!(get(c4, "model_path").is_none());
        assert!(get(c4, "onnx_device").is_none());
        assert_eq!(get(c4, "runtime").and_then(|v| v.as_str()), Some("tract"));

        let merged_raw = merge_sync_bytes("embeddings.yaml", Some(local), remote, false);
        let raw_text = String::from_utf8(merged_raw).unwrap();
        assert!(raw_text.contains("REMOTE-SECRET"), "{raw_text}");
        assert!(!raw_text.contains("/remote/"), "{raw_text}");
        let raw_val: serde_yaml::Value = serde_yaml::from_str(&raw_text).unwrap();
        assert_eq!(
            get(conn(&raw_val, "c2"), "model_path").and_then(|v| v.as_str()),
            Some("/models/old.m2v")
        );
    }

    #[test]
    fn embeddings_local_fields_follow_connection_id_across_renames() {
        let local = b"connections:\n  - id: c1\n    name: Old Name\n    kind: local_onnx\n    model_path: /local/one\n    onnx_device: gpu\n  - id: c2\n    name: New Name\n    kind: local_onnx\n    model_path: /local/two\n    onnx_device: cpu\n";
        // Names are swapped on the remote side while ids stay stable.
        let remote = b"connections:\n  - id: c2\n    name: Old Name\n    kind: local_onnx\n    runtime: tract\n  - id: c1\n    name: New Name\n    kind: local_onnx\n    runtime: ort\n";
        let merged = merge_embeddings_bytes(Some(local), remote, true);
        let value: serde_yaml::Value = serde_yaml::from_slice(&merged).unwrap();
        let get = |id: &str, key: &str| -> Option<String> {
            value
                .get("connections")?
                .as_sequence()?
                .iter()
                .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))?
                .get(key)?
                .as_str()
                .map(str::to_string)
        };
        assert_eq!(get("c1", "model_path").as_deref(), Some("/local/one"));
        assert_eq!(get("c2", "model_path").as_deref(), Some("/local/two"));
        assert_eq!(get("c1", "onnx_device").as_deref(), Some("gpu"));
        assert_eq!(get("c2", "onnx_device").as_deref(), Some("cpu"));

        // Independently created connections with the same name but different
        // ids still share their local fields by name fallback.
        let local = b"connections:\n  - id: c1\n    name: API\n    kind: local_onnx\n    model_path: /local/shared\n    onnx_device: gpu\n";
        let remote =
            b"connections:\n  - id: c2\n    name: API\n    kind: local_onnx\n    runtime: ort\n";
        let merged = merge_embeddings_bytes(Some(local), remote, true);
        let value: serde_yaml::Value = serde_yaml::from_slice(&merged).unwrap();
        let conn = &value["connections"][0];
        assert_eq!(conn["id"].as_str(), Some("c2"));
        assert_eq!(conn["model_path"].as_str(), Some("/local/shared"));
        assert_eq!(conn["onnx_device"].as_str(), Some("gpu"));
    }

    #[test]
    fn embeddings_local_path_and_device_edits_do_not_look_like_sync_changes() {
        let root = temp_root("embed-copy");
        let path = root.join("embeddings.yaml");
        let one = b"connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /models/a\n    onnx_device: cpu\n    runtime: tract\n";
        let two = b"connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /models/b\n    onnx_device: gpu\n    runtime: tract\n";
        let changed = b"connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /models/b\n    onnx_device: gpu\n    runtime: ort\n";
        for clean_api in [true, false] {
            std::fs::write(&path, one).unwrap();
            let listed = hash_bytes(&clean_sync_bytes("embeddings.yaml", one, clean_api));
            assert!(copy_unchanged_for(
                &path,
                "embeddings.yaml",
                Some(&listed),
                clean_api
            ));
            std::fs::write(&path, two).unwrap();
            assert!(copy_unchanged_for(
                &path,
                "embeddings.yaml",
                Some(&listed),
                clean_api
            ));
            std::fs::write(&path, changed).unwrap();
            assert!(!copy_unchanged_for(
                &path,
                "embeddings.yaml",
                Some(&listed),
                clean_api
            ));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn api_keys_follow_connection_id_across_renames() {
        let local = b"active: New Name\nconnections:\n  - id: c1\n    name: New Name\n    kind: openai\n    url: http://x:1/v1\n    api_key: LOCAL-SECRET\n";
        // The remote side renamed the connection; the id stayed the same.
        let remote = b"active: Renamed\nconnections:\n  - id: c1\n    name: Renamed\n    kind: openai\n    url: http://x:2/v1\n    api_key: ''\n";
        let merged = merge_api_keys(Some(local), remote);
        let value: serde_yaml::Value = serde_yaml::from_slice(&merged).unwrap();
        let conn = &value["connections"][0];
        assert_eq!(conn["id"].as_str(), Some("c1"));
        assert_eq!(conn["name"].as_str(), Some("Renamed"));
        assert_eq!(conn["url"].as_str(), Some("http://x:2/v1"));
        assert_eq!(conn["api_key"].as_str(), Some("LOCAL-SECRET"));
        // Cleaned views preserve the id so it reaches every device.
        let cleaned = String::from_utf8(clean_sync_bytes("api.yaml", local, true)).unwrap();
        assert!(cleaned.contains("id: c1"), "{cleaned}");
        assert!(!cleaned.contains("LOCAL-SECRET"), "{cleaned}");

        // A pre-id local file still matches a rename on the remote, because
        // both derive the same legacy id from the old connection fields.
        let old_local = b"connections:\n  - name: Old Name\n    kind: openai\n    url: http://x:1/v1\n    api_key: LEGACY-SECRET\n";
        let legacy_id = legacy_connection_id("openai", "", "Old Name", "http://x:1/v1");
        let renamed_remote = format!(
            "connections:\n  - id: {legacy_id}\n    name: Renamed\n    kind: openai\n    url: http://x:2/v1\n    api_key: ''\n"
        );
        let merged = merge_api_keys(Some(old_local), renamed_remote.as_bytes());
        let value: serde_yaml::Value = serde_yaml::from_slice(&merged).unwrap();
        let conn = &value["connections"][0];
        assert_eq!(conn["name"].as_str(), Some("Renamed"));
        assert_eq!(conn["api_key"].as_str(), Some("LEGACY-SECRET"));
    }

    #[test]
    fn config_sync_keeps_each_devices_sync_block_local() {
        let local = b"chars_per_token: 3.2\nsync:\n  use: git\n  git:\n    remote: file:///local.git\n";
        let shared = clean_sync_bytes("config.yaml", local, true);
        let text = String::from_utf8(shared.clone()).unwrap();
        assert!(!text.contains("sync:"), "{text}");
        assert!(text.contains("chars_per_token"), "{text}");
        let remote = b"chars_per_token: 4.5\n";
        let merged = merge_sync_bytes("config.yaml", Some(local), remote, true);
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("chars_per_token: 4.5"), "{text}");
        assert!(text.contains("file:///local.git"), "{text}");
        assert!(is_sync_cleaned_file("config.yaml", false));
    }

}
