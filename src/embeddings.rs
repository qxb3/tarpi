//! Embedding connections (Api HTTP endpoints, LocalM2v `.m2v` files, or LocalOnnx ONNX models)
//! for semantic lorebook matching and vector memory.
//!
//! Connections are independent of the chat connection: lorebook entries keep their
//! normal keyword/constant triggers, and when embeddings are enabled an entry
//! can also fire when its enriched content is close in meaning to the current
//! chat turn. Vector memory can share that endpoint, or use a separate
//! connection, for older-message recall; it falls back to its offline word
//! match when disabled, incomplete or failing.
//!
//! Settings live in `~/.config/tarpi/embeddings.yaml` and are edited from the
//! `/embedding` window (`/embed` shorthand). Entry, query and memory-message
//! vectors are cached in memory (LRU, shared `Arc` arrays) by endpoint, model,
//! role, prefix, input type and final enriched/chunk text. `/embedding`
//! calibration still sends its query directly to test the endpoint. An
//! unavailable or failing endpoint simply leaves keyword/word matching in
//! place and the main chat shows why.

use crate::character::Character;
use crate::chat;
use crate::config::{StorageRoot, VectorMemoryConfig};
use crate::lorebook::Lorebook;
use crate::services::Services;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest unchunked entry / query tail sent per input, in characters.
pub const MAX_EMBED_CHARS: usize = 2000;
/// Inputs per HTTP request (big books are split into batches).
const BATCH_SIZE: usize = 64;
/// How many recent messages can form a `Recent window` semantic query.
const MAX_QUERY_MESSAGES: usize = 32;
/// Long entries are split into roughly this many characters (the chunker aims
/// under `ENTRY_CHUNK_MAX`) with about 15% overlap.
const ENTRY_CHUNK_TARGET: usize = 800;
const ENTRY_CHUNK_MAX: usize = 1000;
const ENTRY_CHUNK_OVERLAP: usize = 120;
/// Qwen3-Embedding is instruction-aware: put a retrieval instruction on the
/// query only, documents stay bare (see the model card).
pub const QWEN3_QUERY_PREFIX: &str =
    "Instruct: Given a chat message, retrieve relevant lorebook entries.\nQuery: ";
/// How many top entry scores the calibration report keeps for the UI.
const CALIBRATION_TOP: usize = 8;
/// Maximum cached embedding vectors (entry chunks + query vectors).
const EMBEDDING_CACHE_LIMIT: usize = 4096;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// What the semantic query is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    /// The latest non-system message, with special handling for continue and
    /// empty-send prompts.
    #[default]
    Latest,
    /// The previous behavior: join the recent scan-depth window.
    Recent,
}

/// Whether model-specific query/document prefixes are used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PrefixMode {
    /// Detect known model families (E5, Nomic, Qwen3); none for the rest.
    #[default]
    Auto,
    /// No text prefixes.
    Off,
    /// Use the user's `query_prefix` / `entry_prefix` fields verbatim.
    Custom,
}

/// When to send the OpenAI/OpenRouter `input_type` request field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InputTypeMode {
    /// On OpenRouter endpoints, for model families that use query/document
    /// task types (Cohere, Perplexity v2, Gemini, Voyage).
    #[default]
    Auto,
    /// Always send the model's query/document input type, defaulting to
    /// `search_query` / `search_document` for unknown models.
    On,
    /// Never send it.
    Off,
}

/// What backend an embedding connection talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    /// An OpenAI-compatible `/v1/embeddings` HTTP endpoint.
    #[default]
    Api,
    /// A local Model2Vec `.m2v` file supplied by the user.
    #[serde(rename = "local_m2v", alias = "local")]
    LocalM2v,
    /// A local ONNX transformer model supplied by the user.
    #[serde(rename = "local_onnx")]
    LocalOnnx,
}

impl ConnectionKind {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionKind::Api => "Api",
            ConnectionKind::LocalM2v => "LocalM2v",
            ConnectionKind::LocalOnnx => "LocalOnnx",
        }
    }

    /// True for either local file-backed backend (no HTTP request).
    pub fn is_local(self) -> bool {
        matches!(self, ConnectionKind::LocalM2v | ConnectionKind::LocalOnnx)
    }
}

/// Compute device for a LocalOnnx connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OnnxDevice {
    /// CPU kernels.
    #[default]
    Cpu,
    /// WebGPU (Vulkan / Metal / Direct3D 12).
    Gpu,
}

impl OnnxDevice {
    pub fn label(self) -> &'static str {
        match self {
            OnnxDevice::Cpu => "CPU",
            OnnxDevice::Gpu => "GPU",
        }
    }
}

/// Inference engine for a LocalOnnx connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnnxRuntime {
    Tract,
    #[serde(rename = "ort")]
    Ort,
}

impl Default for OnnxRuntime {
    fn default() -> Self {
        if cfg!(feature = "tract") || !cfg!(feature = "onnx") {
            OnnxRuntime::Tract
        } else {
            OnnxRuntime::Ort
        }
    }
}

impl OnnxRuntime {
    pub fn label(self) -> &'static str {
        match self {
            OnnxRuntime::Tract => "Tract",
            OnnxRuntime::Ort => "ONNX Runtime",
        }
    }

    pub fn supported(self) -> bool {
        match self {
            OnnxRuntime::Tract => cfg!(feature = "tract"),
            OnnxRuntime::Ort => cfg!(feature = "onnx"),
        }
    }

    pub fn gpu_supported(self) -> bool {
        match self {
            OnnxRuntime::Tract => cfg!(feature = "tract"),
            OnnxRuntime::Ort => cfg!(feature = "onnx") && cfg!(ort_webgpu),
        }
    }
}

/// Selector value meaning "no connection" for a scope when connections exist.
pub const CONNECTION_OFF: &str = "off";

/// One saved embedding connection (edited from the `/embedding` sidebar).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConnection {
    /// Stable reference id used by the scope selectors.
    pub id: String,
    /// Display name shown in the sidebar and selectors.
    pub name: String,
    pub kind: ConnectionKind,
    /// Base URL or full `/embeddings` endpoint (Api).
    pub url: String,
    /// Optional bearer token (Api).
    pub api_key: String,
    /// Model name sent to the server (Api).
    pub model: String,
    /// Path to a user-supplied `.m2v` file (LocalM2v) or ONNX model
    /// file/directory (LocalOnnx). Local to each device; never synced.
    pub model_path: String,
    /// Compute device for LocalOnnx connections (CPU or GPU). Local to each
    /// device; never synced.
    #[serde(default)]
    pub onnx_device: OnnxDevice,
    /// Inference runtime for LocalOnnx connections (tract or ONNX Runtime).
    /// Synced with the connection entry.
    #[serde(default)]
    pub runtime: OnnxRuntime,
}

impl Default for EmbeddingConnection {
    fn default() -> Self {
        EmbeddingConnection {
            id: String::new(),
            name: String::new(),
            kind: ConnectionKind::Api,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            model_path: String::new(),
            onnx_device: OnnxDevice::Cpu,
            runtime: OnnxRuntime::Tract,
        }
    }
}

impl EmbeddingConnection {
    pub fn new_id() -> String {
        format!("c-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
    }

    pub fn configured(&self) -> bool {
        match self.kind {
            ConnectionKind::Api => !self.url.trim().is_empty() && !self.model.trim().is_empty(),
            ConnectionKind::LocalM2v | ConnectionKind::LocalOnnx => {
                !self.model_path.trim().is_empty()
            }
        }
    }
}

/// Per-scope settings for Lorebook semantic matching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LorebooksConfig {
    /// Use embeddings for semantic lorebook matching. Off by default.
    pub enabled: bool,
    /// Id of the connection this scope uses (empty = none).
    pub connection: String,
    /// Which chat text becomes the semantic query.
    pub query_mode: QueryMode,
    /// Whether model-specific query/document prefixes are used.
    pub prefix_mode: PrefixMode,
    /// Query-side prefix when `prefix_mode` is `custom`.
    pub query_prefix: String,
    /// Entry/document-side prefix when `prefix_mode` is `custom`.
    pub entry_prefix: String,
    /// Whether to send the `input_type` request field.
    pub input_type: InputTypeMode,
    /// Minimum cosine similarity, in percent (0-100). Default 35.
    /// 0 disables absolute-threshold semantic matching.
    pub min_score: usize,
    /// Relative margin in percentage points; 0 uses `min_score` as an absolute
    /// cutoff. Above 0, the best score anchors the cutoff (`best - margin`).
    pub margin: usize,
    /// Most semantic-only entries a book may add per prompt. Default 3.
    pub results: usize,
    /// Request timeout in milliseconds. Default 5000.
    pub timeout_ms: u64,
}

impl Default for LorebooksConfig {
    fn default() -> Self {
        LorebooksConfig {
            enabled: false,
            connection: String::new(),
            query_mode: QueryMode::Latest,
            prefix_mode: PrefixMode::Auto,
            query_prefix: String::new(),
            entry_prefix: String::new(),
            input_type: InputTypeMode::Auto,
            min_score: 35,
            margin: 0,
            results: 3,
            timeout_ms: 5000,
        }
    }
}

/// Per-scope settings for embedding-backed vector memory recall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryEmbeddingConfig {
    /// Use embeddings for vector memory. Default true; off keeps offline word
    /// matching. The smarter matcher is replaced, never combined.
    pub enabled: bool,
    /// Id of the connection this scope uses (empty = none).
    pub connection: String,
    /// Request timeout in milliseconds (Api only). Default 5000.
    pub timeout_ms: u64,
}

impl Default for MemoryEmbeddingConfig {
    fn default() -> Self {
        MemoryEmbeddingConfig {
            enabled: true,
            connection: String::new(),
            timeout_ms: 5000,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConfig {
    /// Saved Api/Local embedding connections, in sidebar order.
    pub connections: Vec<EmbeddingConnection>,
    pub lorebooks: LorebooksConfig,
    pub memory: MemoryEmbeddingConfig,
}

impl EmbeddingConfig {
    /// Resolve a connection id to a saved connection. The explicit `off`
    /// selector value means no connection; an empty or stale id falls back
    /// to the first connection (or none when the list is empty).
    pub fn connection_by_id(&self, id: &str) -> Option<&EmbeddingConnection> {
        if id.trim().eq_ignore_ascii_case(CONNECTION_OFF) {
            return None;
        }
        if let Some(c) = self.connections.iter().find(|c| c.id == id) {
            Some(c)
        } else {
            self.connections.first()
        }
    }

    pub fn lore_connection(&self) -> Option<&EmbeddingConnection> {
        self.connection_by_id(&self.lorebooks.connection)
    }

    pub fn memory_connection(&self) -> Option<&EmbeddingConnection> {
        self.connection_by_id(&self.memory.connection)
    }

    fn scope_connection(&self, target: EmbedTarget) -> Option<&EmbeddingConnection> {
        match target {
            EmbedTarget::Lorebooks => self.lore_connection(),
            EmbedTarget::Memory => self.memory_connection(),
        }
    }

    /// Selected connection values are present, whether or not matching is on.
    pub fn configured(&self) -> bool {
        self.lore_connection().is_some_and(|c| c.configured())
    }

    /// All required settings are present and lorebook matching is switched on.
    pub fn ready(&self) -> bool {
        self.lorebooks.enabled && self.configured()
    }

    /// The connection selected for vector memory is complete.
    pub fn memory_configured(&self) -> bool {
        self.memory_connection().is_some_and(|c| c.configured())
    }

    /// Memory embeddings are switched on and their connection is complete.
    pub fn memory_ready(&self) -> bool {
        self.memory.enabled && self.memory_configured()
    }

    /// Short header indicator for `/lore`: shown when lorebook semantic
    /// matching is switched on, and flags an incomplete setup.
    pub fn lorebook_indicator(&self) -> Option<&'static str> {
        if !self.lorebooks.enabled {
            None
        } else if self.configured() {
            Some("embeddings on")
        } else {
            Some("embeddings setup incomplete")
        }
    }

    fn to_yaml(&self) -> String {
        let body = serde_yaml::to_string(self).unwrap_or_default();
        format!(
            "# Embedding connections and setup. Managed by the /embedding window (/embed).\n\
             # Api connections talk to an OpenAI-compatible /v1/embeddings server;\n\
             # LocalM2v connections use a user-supplied Model2Vec .m2v file;\n\
             # LocalOnnx connections use a user-supplied ONNX model directory.\n{body}"
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct LegacyEmbeddingConfig {
    enabled: bool,
    memory_enabled: bool,
    memory_use_lorebook: bool,
    memory_url: String,
    memory_api_key: String,
    memory_model: String,
    memory_timeout_ms: u64,
    url: String,
    api_key: String,
    model: String,
    query_mode: QueryMode,
    prefix_mode: PrefixMode,
    query_prefix: String,
    entry_prefix: String,
    input_type: InputTypeMode,
    min_score: usize,
    margin: usize,
    results: usize,
    timeout_ms: u64,
}

impl Default for LegacyEmbeddingConfig {
    fn default() -> Self {
        LegacyEmbeddingConfig {
            enabled: false,
            memory_enabled: true,
            memory_use_lorebook: true,
            memory_url: String::new(),
            memory_api_key: String::new(),
            memory_model: String::new(),
            memory_timeout_ms: 5000,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            query_mode: QueryMode::Latest,
            prefix_mode: PrefixMode::Auto,
            query_prefix: String::new(),
            entry_prefix: String::new(),
            input_type: InputTypeMode::Auto,
            min_score: 35,
            margin: 0,
            results: 3,
            timeout_ms: 5000,
        }
    }
}

impl LegacyEmbeddingConfig {
    fn migrate(self) -> EmbeddingConfig {
        let mut connections = Vec::new();
        let has_lore = !self.url.trim().is_empty() || !self.model.trim().is_empty();
        if has_lore {
            connections.push(EmbeddingConnection {
                id: "c1".to_string(),
                name: "API".to_string(),
                kind: ConnectionKind::Api,
                url: self.url.clone(),
                api_key: self.api_key.clone(),
                model: self.model.clone(),
                model_path: String::new(),
                onnx_device: OnnxDevice::Cpu,
                runtime: OnnxRuntime::Tract,
            });
        }
        let lore_id = connections
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();
        let mut memory_id = lore_id.clone();
        if !self.memory_use_lorebook {
            let has_memory = !self.memory_url.trim().is_empty()
                || !self.memory_model.trim().is_empty()
                || !self.memory_api_key.trim().is_empty();
            if has_memory {
                let differs = self.memory_url != self.url
                    || self.memory_model != self.model
                    || self.memory_api_key != self.api_key
                    || connections.is_empty();
                if differs {
                    connections.push(EmbeddingConnection {
                        id: "c2".to_string(),
                        name: "API 2".to_string(),
                        kind: ConnectionKind::Api,
                        url: self.memory_url,
                        api_key: self.memory_api_key,
                        model: self.memory_model,
                        model_path: String::new(),
                        onnx_device: OnnxDevice::Cpu,
                        runtime: OnnxRuntime::Tract,
                    });
                    memory_id = "c2".to_string();
                }
            }
        }
        EmbeddingConfig {
            connections,
            lorebooks: LorebooksConfig {
                enabled: self.enabled,
                connection: lore_id,
                query_mode: self.query_mode,
                prefix_mode: self.prefix_mode,
                query_prefix: self.query_prefix,
                entry_prefix: self.entry_prefix,
                input_type: self.input_type,
                min_score: self.min_score,
                margin: self.margin,
                results: self.results,
                timeout_ms: self.timeout_ms,
            },
            memory: MemoryEmbeddingConfig {
                enabled: self.memory_enabled,
                connection: memory_id,
                timeout_ms: self.memory_timeout_ms,
            },
        }
    }
}

/// Resolve a configured base URL or full embedding endpoint.
pub fn endpoint_url(raw: &str) -> String {
    let u = raw.trim().trim_end_matches('/');
    if u.ends_with("/embeddings") {
        u.to_string()
    } else if u.ends_with("/v1") {
        format!("{u}/embeddings")
    } else {
        format!("{u}/v1/embeddings")
    }
}

fn parse_config(text: &str) -> EmbeddingConfig {
    if text
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        return EmbeddingConfig::default();
    }
    let value: serde_yaml::Value = match serde_yaml::from_str(text) {
        Ok(v) => v,
        Err(_) => return EmbeddingConfig::default(),
    };
    let has_connections = value
        .as_mapping()
        .is_some_and(|m| m.contains_key(serde_yaml::Value::String("connections".into())));
    if has_connections {
        serde_yaml::from_value::<EmbeddingConfig>(value).unwrap_or_default()
    } else {
        serde_yaml::from_value::<LegacyEmbeddingConfig>(value)
            .unwrap_or_default()
            .migrate()
    }
}

pub fn load_config_in(root: &StorageRoot) -> EmbeddingConfig {
    let Some(path) = root.embeddings_path() else {
        return EmbeddingConfig::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return EmbeddingConfig::default();
    };
    parse_config(&text)
}

pub fn load_config() -> EmbeddingConfig {
    load_config_in(&crate::config::storage_root())
}

pub fn save_config_in(root: &StorageRoot, cfg: &EmbeddingConfig) -> Result<()> {
    let path = root
        .embeddings_path()
        .context("no config directory on this system")?;
    let cfg = cfg.clone();
    crate::store::write_atomic(&path, cfg.to_yaml().as_bytes(), None)
}

/// Model-family query/document text prefixes. Prefixes belong to the model
/// input contract and are never inferred for unknown families.
pub fn auto_prefixes(model: &str) -> (&'static str, &'static str) {
    let m = model.trim().to_lowercase();
    let tokens: Vec<&str> = m
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.contains(&"e5") {
        ("query: ", "passage: ")
    } else if tokens.contains(&"nomic") {
        ("search_query: ", "search_document: ")
    } else if m.contains("qwen3") && (m.contains("embed") || tokens.contains(&"embedding")) {
        (QWEN3_QUERY_PREFIX, "")
    } else {
        ("", "")
    }
}

/// The actual prefixes used for a config's selected lorebook connection.
#[cfg(test)]
pub fn effective_prefixes(cfg: &EmbeddingConfig) -> (String, String) {
    let model = cfg
        .lore_connection()
        .map(|c| c.model.as_str())
        .unwrap_or("");
    effective_prefixes_for(cfg, model)
}

/// The actual prefixes for a given model name: detected, disabled, or custom.
#[cfg(test)]
pub fn effective_prefixes_for(cfg: &EmbeddingConfig, model: &str) -> (String, String) {
    match cfg.lorebooks.prefix_mode {
        PrefixMode::Auto => {
            let (q, e) = auto_prefixes(model);
            (q.to_string(), e.to_string())
        }
        PrefixMode::Off => (String::new(), String::new()),
        PrefixMode::Custom => (
            cfg.lorebooks.query_prefix.clone(),
            cfg.lorebooks.entry_prefix.clone(),
        ),
    }
}

fn is_openrouter_url(url: &str) -> bool {
    reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("openrouter.ai"))
        })
        .unwrap_or(false)
}

/// OpenRouter input_type values differ by provider. Perplexity v2 uses
/// `query`/`document`; Cohere/Gemini/Voyage use
/// `search_query`/`search_document`.
fn input_type_values(model: &str) -> Option<(&'static str, &'static str)> {
    let m = model.trim().to_lowercase();
    if m.contains("pplx-embed-v2") {
        Some(("query", "document"))
    } else if m.starts_with("cohere/") || m.contains("gemini-embedding") || m.contains("voyage-") {
        Some(("search_query", "search_document"))
    } else {
        None
    }
}

#[cfg(test)]
fn wants_input_type(cfg: &EmbeddingConfig) -> bool {
    let conn = cfg.lore_connection();
    role_input_type_for(
        cfg,
        conn,
        conn.map(|c| c.url.as_str()).unwrap_or(""),
        conn.map(|c| c.model.as_str()).unwrap_or(""),
        EmbedRole::Query,
    )
    .is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmbedRole {
    Query,
    Document,
}

impl EmbedRole {
    fn label(self) -> &'static str {
        match self {
            EmbedRole::Query => "query",
            EmbedRole::Document => "document",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmbedTarget {
    Lorebooks,
    Memory,
}

fn role_prefix_for(
    cfg: &EmbeddingConfig,
    kind: ConnectionKind,
    model: &str,
    role: EmbedRole,
) -> String {
    match cfg.lorebooks.prefix_mode {
        PrefixMode::Auto => {
            if kind.is_local() {
                return String::new();
            }
            let (q, e) = auto_prefixes(model);
            match role {
                EmbedRole::Query => q.to_string(),
                EmbedRole::Document => e.to_string(),
            }
        }
        PrefixMode::Off => String::new(),
        PrefixMode::Custom => match role {
            EmbedRole::Query => cfg.lorebooks.query_prefix.clone(),
            EmbedRole::Document => cfg.lorebooks.entry_prefix.clone(),
        },
    }
}

fn role_input_type_for(
    cfg: &EmbeddingConfig,
    conn: Option<&EmbeddingConnection>,
    url: &str,
    model: &str,
    role: EmbedRole,
) -> Option<&'static str> {
    if conn.is_some_and(|c| c.kind.is_local()) {
        return None;
    }
    if cfg.lorebooks.input_type == InputTypeMode::Off {
        return None;
    }
    let auto = cfg.lorebooks.input_type == InputTypeMode::Auto;
    if auto && !is_openrouter_url(url) {
        return None;
    }
    let values = input_type_values(model);
    if auto && values.is_none() {
        return None;
    }
    let (query, document) = values.unwrap_or(("search_query", "search_document"));
    Some(match role {
        EmbedRole::Query => query,
        EmbedRole::Document => document,
    })
}

#[cfg(test)]
fn role_input_type(cfg: &EmbeddingConfig, role: EmbedRole) -> Option<&'static str> {
    let conn = cfg.lore_connection();
    role_input_type_for(
        cfg,
        conn,
        conn.map(|c| c.url.as_str()).unwrap_or(""),
        conn.map(|c| c.model.as_str()).unwrap_or(""),
        role,
    )
}

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn hash_text(text: &str) -> u64 {
    fnv1a(FNV_OFFSET, text.as_bytes())
}

fn hash_parts(parts: &[&str], seed: u64) -> u64 {
    let mut h = seed;
    for part in parts {
        h = fnv1a(h, &(part.len() as u64).to_le_bytes());
        h = fnv1a(h, part.as_bytes());
    }
    h
}

/// Fixed-size cache key: role/config scope hashes plus the final text hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    scope: u64,
    scope_alt: u64,
    text: u64,
}

/// A resolved local embedding model handle, either Model2Vec `.m2v` or ONNX.
#[derive(Clone)]
enum LocalHandle {
    M2v(crate::localm2v::ModelHandle),
    #[cfg(any(feature = "tract", feature = "onnx"))]
    Onnx(crate::onnxembed::ModelHandle),
}

impl LocalHandle {
    fn version(&self) -> u64 {
        match self {
            LocalHandle::M2v(h) => h.version(),
            #[cfg(any(feature = "tract", feature = "onnx"))]
            LocalHandle::Onnx(h) => h.version(),
        }
    }

    fn canonical_path(&self) -> &std::path::Path {
        match self {
            LocalHandle::M2v(h) => h.canonical_path(),
            #[cfg(any(feature = "tract", feature = "onnx"))]
            LocalHandle::Onnx(h) => h.canonical_path(),
        }
    }
}

/// Precomputed endpoint/prefix/input-type/cache scope for one embedding role.
/// Building this once per batch avoids parsing the URL and allocating prefix
/// and endpoint strings for every entry chunk.
struct RoleSpec {
    kind: ConnectionKind,
    endpoint: String,
    model: String,
    api_key: String,
    timeout_ms: u64,
    prefix: String,
    input_type: Option<&'static str>,
    scope: CacheKey,
    local_handle: Option<LocalHandle>,
}

impl RoleSpec {
    #[cfg(test)]
    fn new(cfg: &EmbeddingConfig, target: EmbedTarget, role: EmbedRole) -> RoleSpec {
        Self::build(cfg, target, role, None)
    }

    fn build(
        cfg: &EmbeddingConfig,
        target: EmbedTarget,
        role: EmbedRole,
        local: Option<&LocalHandle>,
    ) -> RoleSpec {
        let conn = cfg.scope_connection(target);
        let kind = conn.map(|c| c.kind).unwrap_or(ConnectionKind::Api);
        let connection_id = conn.map(|c| c.id.clone()).unwrap_or_default();
        let url = conn
            .filter(|c| c.kind == ConnectionKind::Api)
            .map(|c| c.url.as_str())
            .unwrap_or("");
        let api_key = conn
            .filter(|c| c.kind == ConnectionKind::Api)
            .map(|c| c.api_key.as_str())
            .unwrap_or("");
        let model = conn.map(|c| c.model.as_str()).unwrap_or("");
        let model_path = conn
            .filter(|c| c.kind.is_local())
            .map(|c| c.model_path.clone())
            .unwrap_or_default();
        let device_label = conn
            .filter(|c| c.kind == ConnectionKind::LocalOnnx)
            .map(|c| c.onnx_device.label())
            .unwrap_or("");
        let runtime_label = conn
            .filter(|c| c.kind == ConnectionKind::LocalOnnx)
            .map(|c| c.runtime.label())
            .unwrap_or("");
        let timeout_ms = match target {
            EmbedTarget::Lorebooks => cfg.lorebooks.timeout_ms,
            EmbedTarget::Memory => cfg.memory.timeout_ms,
        };
        let endpoint = if kind == ConnectionKind::Api {
            endpoint_url(url)
        } else {
            String::new()
        };
        let model = model.trim().to_string();
        let prefix = role_prefix_for(cfg, kind, &model, role);
        let input_type = role_input_type_for(cfg, conn, url, &model, role);
        let kind_label = kind.label();
        let canonical_path = local
            .map(|h| h.canonical_path().to_string_lossy().into_owned())
            .unwrap_or_default();
        let endpoint_or_path = if kind.is_local() {
            if canonical_path.is_empty() {
                model_path.as_str()
            } else {
                canonical_path.as_str()
            }
        } else {
            endpoint.as_str()
        };
        let local_version = local.map(|h| h.version().to_string()).unwrap_or_default();
        let parts = [
            kind_label,
            connection_id.as_str(),
            endpoint_or_path,
            model.as_str(),
            role.label(),
            input_type.unwrap_or(""),
            prefix.as_str(),
            local_version.as_str(),
            device_label,
            runtime_label,
        ];
        let scope = CacheKey {
            scope: hash_parts(&parts, FNV_OFFSET),
            scope_alt: hash_parts(&parts, FNV_OFFSET ^ 0x9e37_79b9_7f4a_7c15),
            text: 0,
        };
        RoleSpec {
            kind,
            endpoint,
            model,
            api_key: api_key.trim().to_string(),
            timeout_ms,
            prefix,
            input_type,
            scope,
            local_handle: local.cloned(),
        }
    }

    fn cache_key(&self, text: &str) -> CacheKey {
        CacheKey {
            text: hash_text(text),
            ..self.scope
        }
    }
}

#[cfg(any(feature = "tract", feature = "onnx"))]
async fn resolve_local_handle(c: &EmbeddingConnection) -> Result<LocalHandle, String> {
    match c.kind {
        ConnectionKind::LocalM2v => Ok(LocalHandle::M2v(
            crate::localm2v::resolve(&c.model_path).await?,
        )),
        ConnectionKind::LocalOnnx => Ok(LocalHandle::Onnx(
            crate::onnxembed::resolve(&c.model_path, c.onnx_device, c.runtime).await?,
        )),
        ConnectionKind::Api => Err("not a local embedding connection".to_string()),
    }
}

#[cfg(not(any(feature = "tract", feature = "onnx")))]
async fn resolve_local_handle(c: &EmbeddingConnection) -> Result<LocalHandle, String> {
    match c.kind {
        ConnectionKind::LocalM2v => Ok(LocalHandle::M2v(
            crate::localm2v::resolve(&c.model_path).await?,
        )),
        ConnectionKind::LocalOnnx => Err(
            "LocalOnnx is not available in this build (rebuild with --features tract or --features onnx)"
                .to_string(),
        ),
        ConnectionKind::Api => Err("not a local embedding connection".to_string()),
    }
}

/// Metadata-only validation for LocalOnnx, used by the `/embedding` UI.
pub fn validate_onnx_model(
    path: &str,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<(usize, u64), String> {
    #[cfg(any(feature = "tract", feature = "onnx"))]
    {
        crate::onnxembed::validate(path, device, runtime).map(|i| (i.dims, i.size))
    }
    #[cfg(not(any(feature = "tract", feature = "onnx")))]
    {
        let _ = (path, device, runtime);
        Err(
            "LocalOnnx is not available in this build (rebuild with --features tract or --features onnx)"
                .to_string(),
        )
    }
}

async fn role_spec(
    cfg: &EmbeddingConfig,
    target: EmbedTarget,
    role: EmbedRole,
) -> Result<RoleSpec, String> {
    let local = match cfg.scope_connection(target) {
        Some(c) if c.kind.is_local() => Some(resolve_local_handle(c).await?),
        _ => None,
    };
    Ok(RoleSpec::build(cfg, target, role, local.as_ref()))
}

struct CacheEntry {
    vector: Arc<[f32]>,
    seq: u64,
}

#[derive(Default)]
struct CacheState {
    map: HashMap<CacheKey, CacheEntry>,
    order: BTreeMap<u64, CacheKey>,
    next_seq: u64,
}

/// In-memory vector cache shared by prompt jobs in one process. Keys combine a
/// hashed role/config scope with the final enriched entry/chunk (or query)
/// text, so changing endpoint, model, role, prefix, input type or text
/// naturally gets a fresh vector. Vectors are shared as `Arc<[f32]>` so cache
/// hits do not clone embedding arrays, and eviction is LRU instead of wiping
/// the whole cache.
pub struct EmbeddingCache {
    state: Mutex<CacheState>,
    limit: usize,
}

impl Default for EmbeddingCache {
    fn default() -> Self {
        EmbeddingCache {
            state: Mutex::new(CacheState::default()),
            limit: EMBEDDING_CACHE_LIMIT,
        }
    }
}

impl EmbeddingCache {
    #[cfg(test)]
    fn with_limit(limit: usize) -> EmbeddingCache {
        EmbeddingCache {
            state: Mutex::new(CacheState::default()),
            limit: limit.max(1),
        }
    }

    fn get(&self, key: &CacheKey) -> Option<Arc<[f32]>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next_seq = st.next_seq.wrapping_add(1);
        let (old_seq, vector) = {
            let entry = st.map.get_mut(key)?;
            let old = entry.seq;
            entry.seq = next_seq;
            (old, entry.vector.clone())
        };
        st.next_seq = next_seq;
        st.order.remove(&old_seq);
        st.order.insert(next_seq, *key);
        Some(vector)
    }

    fn put(&self, key: CacheKey, vector: Arc<[f32]>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next_seq = st.next_seq.wrapping_add(1);
        st.next_seq = next_seq;
        if st.map.contains_key(&key) {
            let old_seq = {
                let entry = st.map.get_mut(&key).expect("checked above");
                let old = entry.seq;
                entry.seq = next_seq;
                entry.vector = vector;
                old
            };
            st.order.remove(&old_seq);
            st.order.insert(next_seq, key);
            return;
        }
        let limit = self.limit.max(1);
        while st.map.len() >= limit {
            let Some((_, old_key)) = st.order.pop_first() else {
                break;
            };
            st.map.remove(&old_key);
        }
        st.order.insert(next_seq, key);
        st.map.insert(
            key,
            CacheEntry {
                vector,
                seq: next_seq,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .len()
    }
}

/// Embedding-recall result for vector memory, passed to the synchronous
/// prompt builder. `injection` is `None` when embedding recall ran and found
/// no match (so the builder must not fall back to word matching for that
/// prompt).
#[derive(Clone, Debug, Default)]
pub struct SemanticMemory {
    pub injection: Option<(usize, u8, String)>,
}

/// Precomputed semantic scores available to the synchronous prompt builder.
#[derive(Clone, Debug, Default)]
pub struct SemanticLore {
    /// Best cosine score per raw entry content, keyed by [`content_key`].
    pub scores: HashMap<u64, f32>,
    /// Minimum absolute cosine score (fraction 0..=1) when `margin == 0`.
    pub min_score: f32,
    /// Relative margin (fraction 0..=1); above 0 switches to best-score
    /// anchored matching.
    pub margin: f32,
    /// Maximum semantic-only entries added per book.
    pub max_results: usize,
}

/// Stable cache key for one raw lorebook entry's content.
pub fn content_key(text: &str) -> u64 {
    hash_text(text)
}

/// Cosine similarity for two normalized vectors; `None` for missing or
/// mismatched vectors.
pub fn similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let mut out = 0.0f32;
    for (x, y) in a.iter().zip(b) {
        out += *x * *y;
    }
    out.is_finite().then_some(out)
}

/// The score cutoff for one book. With `margin > 0`, matching is anchored on
/// the best score (`best - margin`); otherwise `min_score` is the absolute
/// cutoff. `None` means no semantic entry can qualify.
pub fn threshold_cutoff(top: f32, min_score: f32, margin: f32) -> Option<f32> {
    if !top.is_finite() || top <= 0.0 {
        return None;
    }
    if margin > 0.0 {
        Some((top - margin).max(0.0))
    } else if min_score > 0.0 && top >= min_score {
        Some(min_score)
    } else {
        None
    }
}

fn truncate_embed_tail(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().rev().take(MAX_EMBED_CHARS).collect();
    chars.reverse();
    chars.into_iter().collect()
}

fn tail_chars(text: &str, n: usize) -> String {
    let mut chars: Vec<char> = text.chars().rev().take(n).collect();
    chars.reverse();
    chars.into_iter().collect()
}

fn resolve_entry_macros<'a>(
    text: &'a str,
    user: &str,
    char_name: &str,
    persona: &str,
) -> Cow<'a, str> {
    if !text.contains("{{") && !text.contains('<') {
        return Cow::Borrowed(text);
    }
    let named = crate::prompt::subst_display(text, user, char_name);
    let with_persona = replace_simple_macro(&named, "persona", persona);
    Cow::Owned(crate::prompt::strip_unknown_macros(&with_persona))
}

fn replace_simple_macro(text: &str, name: &str, value: &str) -> String {
    if !text.contains("{{") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let inner = &after[..end];
                if inner.trim().eq_ignore_ascii_case(name) {
                    out.push_str(value);
                } else {
                    out.push_str("{{");
                    out.push_str(inner);
                    out.push_str("}}");
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn entry_header(title: &str, keys: &[String]) -> String {
    let title = title.trim();
    let mut seen: Vec<String> = Vec::new();
    let mut clean = Vec::new();
    for key in keys {
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let lower = key.to_lowercase();
        if !seen.contains(&lower) {
            seen.push(lower);
            clean.push(key.to_string());
        }
        if clean.len() >= 6 {
            break;
        }
    }
    let raw = match (title.is_empty(), clean.is_empty()) {
        (false, false) => format!("{title} — {}: ", clean.join(", ")),
        (false, true) => format!("{title}: "),
        (true, false) => format!("{}: ", clean.join(", ")),
        (true, true) => String::new(),
    };
    raw.chars().take(240).collect()
}

fn entry_label(entry: &crate::lorebook::Entry) -> String {
    let title = entry.title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    if let Some(key) = entry.keys.iter().find(|k| !k.trim().is_empty()) {
        return key.trim().to_string();
    }
    let line = entry
        .content
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    line.chars().take(48).collect()
}

fn entry_embed_chunks(
    entry: &crate::lorebook::Entry,
    user: &str,
    char_name: &str,
    persona: &str,
) -> Vec<String> {
    let content = resolve_entry_macros(&entry.content, user, char_name, persona);
    let header = entry_header(&entry.title, &entry.keys);
    let whole_limit = MAX_EMBED_CHARS.saturating_sub(header.chars().count());
    if content.chars().count() <= whole_limit {
        let mut out = String::with_capacity(header.len() + content.len());
        out.push_str(&header);
        out.push_str(content.as_ref());
        vec![out]
    } else {
        chunk_text_with_limit(content.as_ref(), whole_limit)
            .into_iter()
            .map(|chunk| {
                let mut out = String::with_capacity(header.len() + chunk.len());
                out.push_str(&header);
                out.push_str(&chunk);
                out
            })
            .collect()
    }
}

fn split_lines_keep(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        cur.push(c);
        if c == '\n' {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn hard_split_chars(s: &str, target: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let target = target.max(1);
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut end = (start + target).min(chars.len());
        if end < chars.len() {
            let floor = start + target.saturating_sub(80);
            if let Some(pos) = (floor..end).rev().find(|&i| chars[i].is_whitespace()) {
                let cut = pos + 1;
                if cut > start {
                    end = cut;
                }
            }
        }
        let chunk: String = chars[start..end].iter().collect();
        if !chunk.trim().is_empty() {
            out.push(chunk);
        }
        if end <= start {
            break;
        }
        start = end;
    }
    if out.is_empty() {
        out.push(s.to_string());
    }
    out
}

fn split_sentences(line: &str, target: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..chars.len() {
        if matches!(chars[i], '.' | '!' | '?') {
            let mut j = i + 1;
            if j < chars.len() && matches!(chars[j], '"' | '\'' | '\u{201d}' | '\u{2019}' | ')') {
                j += 1;
            }
            let boundary = j >= chars.len() || chars[j].is_whitespace();
            if boundary && j > start {
                let seg: String = chars[start..j].iter().collect();
                if seg.chars().count() > target {
                    out.extend(hard_split_chars(&seg, target));
                } else {
                    out.push(seg);
                }
                start = j;
            }
        }
    }
    if start < chars.len() {
        let seg: String = chars[start..].iter().collect();
        if seg.chars().count() > target {
            out.extend(hard_split_chars(&seg, target));
        } else {
            out.push(seg);
        }
    }
    if out.is_empty() {
        out.push(line.to_string());
    }
    out
}

/// Chunk a long entry by lines/paragraphs/sentences around `ENTRY_CHUNK_TARGET`
/// with about 15% overlap; short entries stay whole.
#[cfg(test)]
fn chunk_text(text: &str) -> Vec<String> {
    chunk_text_with_limit(text, MAX_EMBED_CHARS)
}

fn chunk_text_with_limit(text: &str, max_whole: usize) -> Vec<String> {
    if text.chars().count() <= max_whole {
        return vec![text.to_string()];
    }
    let mut units = Vec::new();
    for line in split_lines_keep(text) {
        if line.chars().count() > ENTRY_CHUNK_TARGET {
            units.extend(split_sentences(&line, ENTRY_CHUNK_TARGET));
        } else if !line.is_empty() {
            units.push(line);
        }
    }
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for unit in units {
        let ulen = unit.chars().count();
        if ulen == 0 {
            continue;
        }
        if cur_len > 0 && cur_len + ulen > ENTRY_CHUNK_MAX {
            let emitted = cur.clone();
            chunks.push(emitted.clone());
            let overlap = tail_chars(&emitted, ENTRY_CHUNK_OVERLAP);
            cur_len = overlap.chars().count();
            cur = overlap;
        }
        cur.push_str(&unit);
        cur_len += ulen;
    }
    if !cur.trim().is_empty() {
        chunks.push(cur);
    }
    if chunks.is_empty() {
        chunks.push(text.to_string());
    }
    chunks
}

/// A snapshot of the chat context used for semantic matching or calibration.
#[derive(Clone, Debug, Default)]
pub struct EmbeddingProbe {
    pub avatar: String,
    pub ch: Character,
    pub user_name: String,
    pub persona: String,
    pub history: Vec<chat::Message>,
    pub continue_text: Option<String>,
    pub empty_send: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingScore {
    pub title: String,
    /// Cosine similarity (fraction; display as percent).
    pub score: f32,
}

/// The outcome of the `/embedding` screen's test/calibration request.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingTestResult {
    pub dimensions: usize,
    pub elapsed_ms: u128,
    pub query: String,
    pub threshold: usize,
    pub margin: usize,
    /// Effective score cutoff from the top score (fraction), when any entry
    /// could qualify under the current threshold/margin.
    pub cutoff: Option<f32>,
    pub entries: usize,
    /// Top entries by score, highest first.
    pub scores: Vec<EmbeddingScore>,
}

/// Test the configured endpoint and show how the active lorebook entries
/// score against the current chat's semantic query. Works even when matching
/// is switched off.
pub async fn calibrate(
    services: &Services,
    cfg: &EmbeddingConfig,
    probe: Option<&EmbeddingProbe>,
) -> Result<EmbeddingTestResult, String> {
    let Some(conn) = cfg.lore_connection() else {
        if cfg
            .lorebooks
            .connection
            .trim()
            .eq_ignore_ascii_case(CONNECTION_OFF)
        {
            return Err(
                "embedding connection is off: select a connection in /embedding first".to_string(),
            );
        }
        return Err("add an embedding connection in /embedding first".to_string());
    };
    match conn.kind {
        ConnectionKind::Api => {
            if conn.url.trim().is_empty() {
                return Err("set URL first".to_string());
            }
            if conn.model.trim().is_empty() {
                return Err("set model first".to_string());
            }
        }
        ConnectionKind::LocalM2v | ConnectionKind::LocalOnnx => {
            if conn.model_path.trim().is_empty() {
                return Err("set model file first".to_string());
            }
        }
    }
    let started = Instant::now();
    let collected = if let Some(probe) = probe {
        let probe = probe.clone();
        let query_mode = cfg.lorebooks.query_mode;
        match tokio::task::spawn_blocking(move || collect_request(probe, query_mode, true)).await {
            Ok(c) => c,
            Err(e) => {
                return Err(format!(
                    "embedding task {}",
                    crate::services::describe_join_failure(e)
                ))
            }
        }
    } else {
        Collected::default()
    };
    let query = collected
        .query
        .filter(|q| !q.trim().is_empty())
        .unwrap_or_else(|| "tarpi embedding connection test".to_string());
    let query_input = truncate_embed_tail(&query);
    let entries = collected.entries;
    let entries_count = entries.len();
    let mut flat = Vec::new();
    let mut spans = Vec::with_capacity(entries.len());
    let mut labels = Vec::with_capacity(entries.len());
    for entry in entries {
        let start = flat.len();
        flat.extend(entry.chunks);
        spans.push((start, flat.len()));
        labels.push(entry.label);
    }
    // Calibration always sends the query directly (never from cache) so a
    // repeated `t` still verifies the endpoint, auth and model.
    let (query_vectors, vectors) = tokio::try_join!(
        embed_texts_role(
            &services.http,
            cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            std::slice::from_ref(&query_input),
        ),
        embed_cached(
            &services.http,
            &services.embeddings,
            cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Document,
            &flat,
        )
    )?;
    let query_vector = query_vectors
        .into_iter()
        .next()
        .ok_or_else(|| "embedding response had no vector".to_string())?;
    let dimensions = query_vector.len();
    if let Some(vector) = vectors.iter().find(|v| v.len() != query_vector.len()) {
        return Err(format!(
            "embedding dimensions do not match: query has {}, entry has {}",
            query_vector.len(),
            vector.len()
        ));
    }
    let mut scores: Vec<EmbeddingScore> = labels
        .into_iter()
        .zip(spans)
        .filter_map(|(label, (start, end))| {
            let best = vectors[start..end]
                .iter()
                .filter_map(|v| similarity(&query_vector, v.as_ref()))
                .fold(f32::NEG_INFINITY, f32::max);
            best.is_finite().then_some(EmbeddingScore {
                title: label,
                score: best,
            })
        })
        .collect();
    scores.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.title.cmp(&b.title))
    });
    let min_score = (cfg.lorebooks.min_score.min(100) as f32) / 100.0;
    let margin = (cfg.lorebooks.margin.min(100) as f32) / 100.0;
    let top = scores.first().map(|s| s.score).unwrap_or(0.0);
    let cutoff = threshold_cutoff(top, min_score, margin);
    scores.truncate(CALIBRATION_TOP);
    Ok(EmbeddingTestResult {
        dimensions,
        elapsed_ms: started.elapsed().as_millis(),
        query,
        threshold: cfg.lorebooks.min_score,
        margin: cfg.lorebooks.margin,
        cutoff,
        entries: entries_count,
        scores,
    })
}

/// Build semantic context for one prompt. `Ok(None)` means there is nothing
/// to embed (disabled or incomplete settings, no active entries, or an empty
/// query); `Err` means the endpoint or its response failed, which the chat
/// surfaces as a status message while keyword matching continues.
pub async fn prepare(
    services: &Services,
    cfg: &EmbeddingConfig,
    probe: EmbeddingProbe,
) -> Result<Option<SemanticLore>, String> {
    if !cfg.ready() {
        return Ok(None);
    }
    let query_mode = cfg.lorebooks.query_mode;
    let collected = match tokio::task::spawn_blocking(move || {
        collect_request(probe, query_mode, false)
    })
    .await
    {
        Ok(c) => c,
        Err(e) => {
            return Err(format!(
                "embedding task {}",
                crate::services::describe_join_failure(e)
            ))
        }
    };
    let Collected { query, entries } = collected;
    let Some(query) = query.filter(|q| !q.trim().is_empty()) else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    let mut flat = Vec::new();
    let mut spans = Vec::with_capacity(entries.len());
    for entry in entries {
        let start = flat.len();
        flat.extend(entry.chunks);
        spans.push((entry.key, start, flat.len()));
    }
    let query_input = truncate_embed_tail(&query);
    let query_texts = [query_input];
    // Embedding the query is cached for prompt work, so `/prompt` previews,
    // regenerations and swipes on the same message avoid a second HTTP call.
    // On a first run, document and query requests overlap.
    let (vectors, query_vectors) = tokio::try_join!(
        embed_cached(
            &services.http,
            &services.embeddings,
            cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Document,
            &flat,
        ),
        embed_cached(
            &services.http,
            &services.embeddings,
            cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &query_texts,
        )
    )?;
    let query_vector = query_vectors
        .into_iter()
        .next()
        .ok_or_else(|| "embedding response had no vector".to_string())?;
    if let Some(vector) = vectors.iter().find(|v| v.len() != query_vector.len()) {
        return Err(format!(
            "embedding dimensions do not match: query has {}, entry has {}",
            query_vector.len(),
            vector.len()
        ));
    }
    let mut scores = HashMap::new();
    for (key, start, end) in spans {
        let best = vectors[start..end]
            .iter()
            .filter_map(|v| similarity(query_vector.as_ref(), v.as_ref()))
            .fold(f32::NEG_INFINITY, f32::max);
        if best.is_finite() {
            scores.insert(key, best);
        }
    }
    Ok(Some(SemanticLore {
        scores,
        min_score: (cfg.lorebooks.min_score.min(100) as f32) / 100.0,
        margin: (cfg.lorebooks.margin.min(100) as f32) / 100.0,
        max_results: cfg.lorebooks.results,
    }))
}

/// Prepare embedding-backed vector-memory recall for one prompt. `Ok(None)`
/// means vector memory should use its offline word recall (embeddings off,
/// memory embeddings switched off, or nothing to search); `Ok(Some(_))` is
/// the recall result, whose `injection` may still be `None` when no old
/// message cleared the threshold.
pub async fn prepare_memory(
    services: &Services,
    cfg: &EmbeddingConfig,
    vm: &VectorMemoryConfig,
    history: &[chat::Message],
    continue_text: Option<&str>,
) -> Result<Option<SemanticMemory>, String> {
    if !cfg.memory_ready() || !vm.enabled || vm.results == 0 {
        return Ok(None);
    }
    let source = crate::memory::source(history, continue_text);
    let searched = source.texts.len().saturating_sub(vm.recent.max(2));
    if searched == 0 || source.query.trim().is_empty() {
        return Ok(Some(SemanticMemory { injection: None }));
    }
    let mut docs: Vec<(usize, Vec<String>)> = Vec::new();
    for (index, text) in source.texts[..searched].iter().enumerate() {
        if text.trim().is_empty() {
            continue;
        }
        let chunks = chunk_text_with_limit(text, MAX_EMBED_CHARS);
        if !chunks.is_empty() {
            docs.push((index, chunks));
        }
    }
    if docs.is_empty() {
        return Ok(Some(SemanticMemory { injection: None }));
    }
    let mut flat = Vec::new();
    let mut spans = Vec::with_capacity(docs.len());
    for (index, chunks) in docs {
        let start = flat.len();
        flat.extend(chunks);
        spans.push((index, start, flat.len()));
    }
    let query_input = truncate_embed_tail(&source.query);
    let query_texts = [query_input];
    let (vectors, query_vectors) = tokio::try_join!(
        embed_cached(
            &services.http,
            &services.embeddings,
            cfg,
            EmbedTarget::Memory,
            EmbedRole::Document,
            &flat,
        ),
        embed_cached(
            &services.http,
            &services.embeddings,
            cfg,
            EmbedTarget::Memory,
            EmbedRole::Query,
            &query_texts,
        )
    )?;
    let query_vector = query_vectors
        .into_iter()
        .next()
        .ok_or_else(|| "embedding response had no vector".to_string())?;
    if let Some(vector) = vectors.iter().find(|v| v.len() != query_vector.len()) {
        return Err(format!(
            "embedding dimensions do not match: query has {}, memory has {}",
            query_vector.len(),
            vector.len()
        ));
    }
    let scored: Vec<(usize, f32)> = spans
        .into_iter()
        .filter_map(|(index, start, end)| {
            let best = vectors[start..end]
                .iter()
                .filter_map(|v| similarity(query_vector.as_ref(), v.as_ref()))
                .fold(f32::NEG_INFINITY, f32::max);
            best.is_finite().then_some((index, best))
        })
        .collect();
    let hits = crate::memory::pick_hits(scored, vm.results, vm.min_score.min(100) as f32 / 100.0);
    let lines: Vec<String> = hits.into_iter().map(|i| source.said[i].clone()).collect();
    let injection = crate::memory::render(&vm.template, &lines).map(|text| {
        (
            vm.depth,
            crate::note::parse_role(&vm.role).unwrap_or(0),
            text,
        )
    });
    Ok(Some(SemanticMemory { injection }))
}

#[derive(Default)]
struct Collected {
    query: Option<String>,
    entries: Vec<CollectedEntry>,
}

struct CollectedEntry {
    key: u64,
    label: String,
    chunks: Vec<String>,
}

/// Snapshot only the history messages the semantic query can use. For
/// `Latest` this is at most the latest non-system message and the last
/// assistant message (for empty-send/blank-continue fallbacks); for `Recent`
/// it is the last [`MAX_QUERY_MESSAGES`] non-system messages. This avoids
/// cloning a long chat history into every prompt's embedding probe.
pub fn probe_history(
    history: &[chat::Message],
    mode: QueryMode,
    continue_text: Option<&str>,
    empty_send: bool,
) -> Vec<chat::Message> {
    match mode {
        QueryMode::Latest => {
            if continue_text.is_some_and(|t| !t.trim().is_empty()) {
                return Vec::new();
            }
            let blank_continue = continue_text.is_some();
            let mut last = None;
            let mut last_assistant = None;
            for (i, m) in history.iter().enumerate().rev() {
                if chat::is_system(m) {
                    continue;
                }
                if last.is_none() {
                    last = Some(i);
                }
                if last_assistant.is_none() && !chat::is_user(m) {
                    last_assistant = Some(i);
                }
                if last.is_some() && last_assistant.is_some() {
                    break;
                }
            }
            if blank_continue {
                return last_assistant
                    .map(|i| vec![history[i].clone()])
                    .unwrap_or_default();
            }
            if empty_send {
                let mut idxs: Vec<usize> = [last, last_assistant].into_iter().flatten().collect();
                idxs.sort_unstable();
                idxs.dedup();
                return idxs.into_iter().map(|i| history[i].clone()).collect();
            }
            last.map(|i| vec![history[i].clone()]).unwrap_or_default()
        }
        QueryMode::Recent => {
            let mut tail: Vec<chat::Message> = history
                .iter()
                .rev()
                .filter(|m| !chat::is_system(m))
                .take(MAX_QUERY_MESSAGES)
                .cloned()
                .collect();
            tail.reverse();
            tail
        }
    }
}

/// Build the semantic query text for one request. `Latest` handles normal
/// replies, `/continue`, and empty sends separately; `Recent` keeps the older
/// scan-window behavior.
fn build_query(
    history: &[chat::Message],
    continue_text: Option<&str>,
    empty_send: bool,
    mode: QueryMode,
    max_scan_depth: Option<usize>,
) -> Option<String> {
    let non_system = || history.iter().filter(|m| !chat::is_system(m));
    match mode {
        QueryMode::Recent => {
            let depth = max_scan_depth?;
            if depth == 0 {
                return None;
            }
            let mut messages: Vec<&str> = non_system().map(chat::mes).collect();
            if let Some(text) = continue_text.filter(|t| !t.trim().is_empty()) {
                messages.push(text);
            }
            if messages.is_empty() {
                return None;
            }
            let take = depth.min(MAX_QUERY_MESSAGES);
            let from = messages.len().saturating_sub(take);
            let query = messages[from..].join("\n");
            (!query.trim().is_empty()).then_some(query)
        }
        QueryMode::Latest => {
            let last_assistant = || {
                non_system()
                    .rev()
                    .find(|m| !chat::is_user(m))
                    .map(chat::mes)
            };
            let latest = || non_system().next_back().map(chat::mes);
            let query = if let Some(cont) = continue_text {
                // `continue_text` is the assistant message being continued,
                // already removed from `history` by the prompt snapshot. Do
                // not pull in an earlier assistant reply from `history`.
                let cont = cont.trim();
                if !cont.is_empty() {
                    cont.to_string()
                } else {
                    last_assistant().unwrap_or_default().trim().to_string()
                }
            } else if empty_send {
                let assistant = last_assistant().unwrap_or_default();
                if assistant.trim().is_empty() {
                    latest().unwrap_or_default().to_string()
                } else {
                    assistant.to_string()
                }
            } else {
                latest().unwrap_or("").to_string()
            };
            (!query.trim().is_empty()).then_some(query)
        }
    }
}

/// Gather the active books' non-constant entries and the semantic query text.
/// Runs on a blocking thread because the active lorebook files are on disk.
fn collect_request(probe: EmbeddingProbe, query_mode: QueryMode, labels: bool) -> Collected {
    let standalone = crate::lorestore::active_books(&probe.avatar);
    let card_copied = crate::lorestore::replaces_card_book(&probe.avatar);
    let mut books: Vec<&Lorebook> = Vec::new();
    if let Some(book) = &probe.ch.lorebook {
        if !card_copied {
            books.push(book);
        }
    }
    books.extend(standalone.iter());
    let max_depth = books.iter().map(|b| b.scan_depth).filter(|d| *d > 0).max();
    let query = build_query(
        &probe.history,
        probe.continue_text.as_deref(),
        probe.empty_send,
        query_mode,
        max_depth,
    );
    let mut seen: HashSet<&str> = HashSet::new();
    let mut entries = Vec::new();
    for book in books.iter().copied() {
        for entry in &book.entries {
            if entry.constant || !entry.vectorized || entry.content.trim().is_empty() {
                continue;
            }
            if seen.insert(entry.content.as_str()) {
                let chunks =
                    entry_embed_chunks(entry, &probe.user_name, &probe.ch.name, &probe.persona);
                if !chunks.is_empty() {
                    entries.push(CollectedEntry {
                        key: content_key(&entry.content),
                        label: if labels {
                            entry_label(entry)
                        } else {
                            String::new()
                        },
                        chunks,
                    });
                }
            }
        }
    }
    Collected { query, entries }
}

async fn embed_cached(
    http: &reqwest::Client,
    cache: &EmbeddingCache,
    cfg: &EmbeddingConfig,
    target: EmbedTarget,
    role: EmbedRole,
    texts: &[String],
) -> Result<Vec<Arc<[f32]>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let spec = role_spec(cfg, target, role).await?;
    let mut out: Vec<Option<Arc<[f32]>>> = vec![None; texts.len()];
    let mut miss_texts: Vec<&str> = Vec::new();
    let mut key_to_miss: HashMap<CacheKey, usize> = HashMap::new();
    let mut pending: Vec<(usize, usize)> = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        let key = spec.cache_key(text);
        if let Some(v) = cache.get(&key) {
            out[i] = Some(v);
            continue;
        }
        match key_to_miss.entry(key) {
            MapEntry::Occupied(e) => pending.push((i, *e.get())),
            MapEntry::Vacant(e) => {
                let m = miss_texts.len();
                e.insert(m);
                miss_texts.push(text.as_str());
                pending.push((i, m));
            }
        }
    }
    if !miss_texts.is_empty() {
        let vectors: Vec<Arc<[f32]>> = if spec.kind.is_local() {
            let handle = spec
                .local_handle
                .clone()
                .ok_or_else(|| "local model not resolved".to_string())?;
            let prepared: Vec<String> = miss_texts
                .iter()
                .map(|text| {
                    if spec.prefix.is_empty() {
                        (*text).to_string()
                    } else {
                        format!("{}{}", spec.prefix, text)
                    }
                })
                .collect();
            local_embed_arcs(handle, prepared).await?
        } else {
            let got = embed_texts_spec(http, &spec, &miss_texts).await?;
            got.into_iter()
                .map(|v| Arc::<[f32]>::from(v.into_boxed_slice()))
                .collect()
        };
        if vectors.len() != miss_texts.len() {
            return Err("embedding response missing".to_string());
        }
        for (key, m) in key_to_miss {
            let vector = vectors
                .get(m)
                .cloned()
                .ok_or_else(|| "embedding response missing".to_string())?;
            cache.put(key, vector);
        }
        for (i, m) in pending {
            out[i] = vectors.get(m).cloned();
        }
    }
    out.into_iter()
        .enumerate()
        .map(|(i, v)| v.ok_or_else(|| format!("missing embedding {i}")))
        .collect::<Result<Vec<_>, _>>()
}

async fn local_embed_arcs(
    handle: LocalHandle,
    texts: Vec<String>,
) -> Result<Vec<Arc<[f32]>>, String> {
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        match handle {
            LocalHandle::M2v(h) => Ok(h.embed_arcs(&refs)),
            #[cfg(any(feature = "tract", feature = "onnx"))]
            LocalHandle::Onnx(h) => h.embed_arcs(&refs),
        }
    })
    .await
    .map_err(|e| format!("local embedding task: {e}"))?
}

async fn local_embed_vecs(
    handle: LocalHandle,
    texts: Vec<String>,
) -> Result<Vec<Vec<f32>>, String> {
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        match handle {
            LocalHandle::M2v(h) => Ok(h.embed_vecs(&refs)),
            #[cfg(any(feature = "tract", feature = "onnx"))]
            LocalHandle::Onnx(h) => h.embed_vecs(&refs),
        }
    })
    .await
    .map_err(|e| format!("local embedding task: {e}"))?
}

/// Send texts to the configured endpoint using a precomputed role spec: apply
/// the role prefix and optional `input_type`, then parse the returned vectors.
async fn embed_texts_spec(
    http: &reqwest::Client,
    spec: &RoleSpec,
    texts: &[&str],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let prepared: Vec<Cow<'_, str>> = texts
        .iter()
        .map(|text| {
            if spec.prefix.is_empty() {
                Cow::Borrowed(*text)
            } else {
                Cow::Owned(format!("{}{}", spec.prefix, text))
            }
        })
        .collect();
    if spec.kind.is_local() {
        let handle = spec
            .local_handle
            .clone()
            .ok_or_else(|| "local model not resolved".to_string())?;
        let texts: Vec<String> = prepared.iter().map(|s| s.as_ref().to_string()).collect();
        return local_embed_vecs(handle, texts).await;
    }
    let timeout = Duration::from_millis(spec.timeout_ms.clamp(100, 120_000));
    let mut out = Vec::with_capacity(prepared.len());
    for chunk in prepared.chunks(BATCH_SIZE) {
        let mut body = json!({
            "model": spec.model.as_str(),
            "input": chunk,
        });
        if let Some(kind) = spec.input_type {
            body["input_type"] = json!(kind);
        }
        let mut req = http.post(&spec.endpoint).timeout(timeout).json(&body);
        if !spec.api_key.is_empty() {
            req = req.bearer_auth(&spec.api_key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("embedding request: {e}"))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("embedding response: {e}"))?;
        if !status.is_success() {
            let body = String::from_utf8_lossy(&bytes);
            let detail = error_detail(&body);
            return Err(format!(
                "embedding endpoint returned {}: {}",
                status.as_u16(),
                detail
            ));
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("embedding JSON: {e}"))?;
        out.extend(parse_embeddings_response(&value, chunk.len())?);
    }
    Ok(out)
}

/// Send texts to the configured endpoint without reading or writing the cache.
async fn embed_texts_role(
    http: &reqwest::Client,
    cfg: &EmbeddingConfig,
    target: EmbedTarget,
    role: EmbedRole,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let spec = role_spec(cfg, target, role).await?;
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    embed_texts_spec(http, &spec, &refs).await
}

/// Send query texts to the configured endpoint (test-friendly wrapper; prompt
/// code uses the role-aware path).
#[cfg(test)]
pub async fn embed_texts(
    http: &reqwest::Client,
    cfg: &EmbeddingConfig,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    embed_texts_role(http, cfg, EmbedTarget::Lorebooks, EmbedRole::Query, texts).await
}

fn error_detail(body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .or_else(|| e.as_str())
                })
                .map(str::to_string)
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
                .or_else(|| v.get("detail").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| body.trim().to_string());
    msg.chars().take(240).collect()
}

/// Parse an OpenAI-shaped embeddings response (`data[].embedding`), normalize
/// each vector, and keep the input order (`index` when present).
pub fn parse_embeddings_response(body: &Value, expected: usize) -> Result<Vec<Vec<f32>>, String> {
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "embedding response has no data array".to_string())?;
    if data.len() != expected {
        return Err(format!(
            "embedding response has {} vectors for {} inputs",
            data.len(),
            expected
        ));
    }
    let mut items: Vec<(usize, Vec<f32>)> = Vec::with_capacity(expected);
    for (pos, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|i| i as usize)
            .unwrap_or(pos);
        let raw = item
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| "embedding entry has no vector".to_string())?;
        let mut vec = Vec::with_capacity(raw.len());
        for number in raw {
            let value = number
                .as_f64()
                .ok_or_else(|| "embedding vector contains a non-number".to_string())?;
            if !value.is_finite() {
                return Err("embedding vector contains a non-finite number".to_string());
            }
            vec.push(value as f32);
        }
        if vec.is_empty() {
            return Err("embedding vector is empty".to_string());
        }
        normalize(&mut vec);
        items.push((idx, vec));
    }
    items.sort_by_key(|(i, _)| *i);
    if items
        .iter()
        .enumerate()
        .any(|(want, (got, _))| want != *got)
    {
        return Err("embedding response has duplicate or missing indexes".to_string());
    }
    let dim = items.first().map(|(_, v)| v.len()).unwrap_or(0);
    if items.iter().any(|(_, v)| v.len() != dim) {
        return Err("embedding response vectors have different sizes".to_string());
    }
    Ok(items.into_iter().map(|(_, v)| v).collect())
}

fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v {
            *x /= norm;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api_conn(id: &str, name: &str, url: &str, model: &str, key: &str) -> EmbeddingConnection {
        EmbeddingConnection {
            id: id.to_string(),
            name: name.to_string(),
            kind: ConnectionKind::Api,
            url: url.to_string(),
            api_key: key.to_string(),
            model: model.to_string(),
            model_path: String::new(),
            onnx_device: OnnxDevice::Cpu,
            runtime: OnnxRuntime::Tract,
        }
    }

    fn local_conn(id: &str, name: &str, path: &str) -> EmbeddingConnection {
        EmbeddingConnection {
            id: id.to_string(),
            name: name.to_string(),
            kind: ConnectionKind::LocalM2v,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            model_path: path.to_string(),
            onnx_device: OnnxDevice::Cpu,
            runtime: OnnxRuntime::Tract,
        }
    }

    fn onnx_conn(id: &str, name: &str, path: &str) -> EmbeddingConnection {
        EmbeddingConnection {
            id: id.to_string(),
            name: name.to_string(),
            kind: ConnectionKind::LocalOnnx,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            model_path: path.to_string(),
            onnx_device: OnnxDevice::Cpu,
            runtime: OnnxRuntime::Tract,
        }
    }

    #[cfg(any(feature = "tract", feature = "onnx"))]
    fn write_onnx_fixture() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tarpi-embed-onnx-{}", uuid::Uuid::new_v4()));
        let files: [(&str, &[u8]); 4] = [
            (
                "onnx/model.onnx",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/onnx/model.onnx"
                )),
            ),
            (
                "tokenizer.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/tokenizer.json"
                )),
            ),
            (
                "config.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/config.json"
                )),
            ),
            (
                "1_Pooling/config.json",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/onnx-tiny/1_Pooling/config.json"
                )),
            ),
        ];
        for (rel, bytes) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        dir
    }

    fn api_config(url: &str, model: &str) -> EmbeddingConfig {
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![api_conn("c1", "API", url, model, "")];
        cfg.lorebooks.connection = "c1".to_string();
        cfg.memory.connection = "c1".to_string();
        cfg
    }

    fn root() -> (StorageRoot, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tarpi-embed-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (StorageRoot::for_root(dir.clone()), dir)
    }

    #[test]
    fn config_round_trips_and_defaults_off() {
        let (root, dir) = root();
        let d = load_config_in(&root);
        assert!(!d.lorebooks.enabled);
        assert!(d.connections.is_empty());
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![
            api_conn(
                "c1",
                "Main",
                "http://127.0.0.1:8081/v1",
                "nomic-embed-text",
                "secret",
            ),
            local_conn("c2", "Local", "/models/blink.m2v"),
        ];
        cfg.lorebooks.enabled = true;
        cfg.lorebooks.connection = "c1".into();
        cfg.lorebooks.query_mode = QueryMode::Recent;
        cfg.lorebooks.prefix_mode = PrefixMode::Custom;
        cfg.lorebooks.query_prefix = "query: ".into();
        cfg.lorebooks.entry_prefix = "passage: ".into();
        cfg.lorebooks.input_type = InputTypeMode::Off;
        cfg.lorebooks.min_score = 42;
        cfg.lorebooks.margin = 7;
        cfg.lorebooks.results = 5;
        cfg.lorebooks.timeout_ms = 2500;
        cfg.memory.enabled = false;
        cfg.memory.connection = "c2".into();
        cfg.memory.timeout_ms = 900;
        save_config_in(&root, &cfg).unwrap();
        assert_eq!(load_config_in(&root), cfg);
        let yaml = std::fs::read_to_string(dir.join("embeddings.yaml")).unwrap();
        assert!(yaml.contains("connections:"));
        assert!(yaml.contains("model_path: /models/blink.m2v"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_config_defaults_new_fields() {
        let cfg = parse_config(
            "enabled: true\nurl: http://127.0.0.1:8081/v1\nmodel: nomic-embed-text\nmin_score: 20\nresults: 2\ntimeout_ms: 1000\n",
        );
        assert_eq!(cfg.lorebooks.query_mode, QueryMode::Latest);
        assert_eq!(cfg.lorebooks.prefix_mode, PrefixMode::Auto);
        assert_eq!(cfg.lorebooks.query_prefix, "");
        assert_eq!(cfg.lorebooks.entry_prefix, "");
        assert_eq!(cfg.lorebooks.input_type, InputTypeMode::Auto);
        assert_eq!(cfg.lorebooks.margin, 0);
        assert_eq!(cfg.lorebooks.min_score, 20);
        assert_eq!(cfg.lorebooks.results, 2);
        assert!(cfg.memory.enabled);
        assert_eq!(cfg.connections.len(), 1);
        assert_eq!(cfg.connections[0].url, "http://127.0.0.1:8081/v1");
        assert_eq!(cfg.connections[0].model, "nomic-embed-text");
        assert_eq!(cfg.lorebooks.connection, "c1");
        assert_eq!(cfg.memory.connection, "c1");
        assert_eq!(cfg.memory.timeout_ms, 5000);
    }

    #[test]
    fn model_families_get_their_expected_prefixes() {
        assert_eq!(
            auto_prefixes("intfloat/e5-large-v2"),
            ("query: ", "passage: ")
        );
        assert_eq!(
            auto_prefixes("multilingual-e5-large"),
            ("query: ", "passage: ")
        );
        assert_eq!(
            auto_prefixes("nomic-embed-text-v1.5"),
            ("search_query: ", "search_document: ")
        );
        assert_eq!(
            auto_prefixes("qwen/qwen3-embedding-8b"),
            (QWEN3_QUERY_PREFIX, "")
        );
        assert_eq!(auto_prefixes("baai/bge-m3"), ("", ""));
        assert_eq!(auto_prefixes("openai/text-embedding-3-small"), ("", ""));
        assert_eq!(auto_prefixes("custom/embed-model"), ("", ""));
        assert_eq!(auto_prefixes("economic/embed-model"), ("", ""));

        let mut cfg = api_config("http://127.0.0.1:8081/v1", "intfloat/e5-large-v2");
        assert_eq!(
            effective_prefixes(&cfg),
            ("query: ".to_string(), "passage: ".to_string())
        );
        cfg.lorebooks.prefix_mode = PrefixMode::Off;
        assert_eq!(effective_prefixes(&cfg), (String::new(), String::new()));
        cfg.lorebooks.prefix_mode = PrefixMode::Custom;
        cfg.lorebooks.query_prefix = "Q: ".into();
        cfg.lorebooks.entry_prefix = "D: ".into();
        assert_eq!(
            effective_prefixes(&cfg),
            ("Q: ".to_string(), "D: ".to_string())
        );
        // A Local connection never gets automatic family prefixes.
        let mut local = EmbeddingConfig::default();
        local.connections = vec![local_conn("c1", "Local", "/tmp/e5-model.m2v")];
        local.lorebooks.connection = "c1".into();
        assert_eq!(effective_prefixes(&local), (String::new(), String::new()));
        let spec = RoleSpec::new(&local, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_eq!(spec.prefix, "");
    }

    #[test]
    fn input_type_is_auto_only_for_supported_openrouter_models() {
        let mut cfg = api_config("https://openrouter.ai/api/v1", "cohere/embed-v4");
        assert!(wants_input_type(&cfg));
        assert_eq!(
            role_input_type(&cfg, EmbedRole::Query),
            Some("search_query")
        );
        assert_eq!(
            role_input_type(&cfg, EmbedRole::Document),
            Some("search_document")
        );
        for model in ["google/gemini-embedding-001", "mongodb/voyage-4-lite"] {
            cfg.connections[0].model = model.into();
            assert!(wants_input_type(&cfg), "{model}");
            assert_eq!(
                role_input_type(&cfg, EmbedRole::Query),
                Some("search_query")
            );
            assert_eq!(
                role_input_type(&cfg, EmbedRole::Document),
                Some("search_document")
            );
        }
        for model in [
            "perplexity/pplx-embed-v2-context-0.6b",
            "pplx-embed-v2-context-0.6b",
        ] {
            cfg.connections[0].model = model.into();
            assert!(wants_input_type(&cfg), "{model}");
            assert_eq!(role_input_type(&cfg, EmbedRole::Query), Some("query"));
            assert_eq!(role_input_type(&cfg, EmbedRole::Document), Some("document"));
        }
        cfg.connections[0].model = "perplexity/pplx-embed-v1-0.6b".into();
        assert!(!wants_input_type(&cfg));
        cfg.connections[0].model = "openai/text-embedding-3-small".into();
        assert!(!wants_input_type(&cfg));
        cfg.connections[0].model = "cohere/embed-v4".into();
        assert!(wants_input_type(&cfg));
        cfg.connections[0].url = "http://127.0.0.1:8081/v1".into();
        assert!(!wants_input_type(&cfg));
        cfg.connections[0].url = "https://notopenrouter.ai/api/v1".into();
        assert!(!wants_input_type(&cfg));
        cfg.connections[0].url = "https://openrouter.ai.evil.test/api/v1".into();
        assert!(!wants_input_type(&cfg));
        cfg.connections[0].url = "https://openrouter.ai/api/v1".into();
        cfg.lorebooks.input_type = InputTypeMode::On;
        assert!(wants_input_type(&cfg));
        cfg.lorebooks.input_type = InputTypeMode::Off;
        assert!(!wants_input_type(&cfg));
        // Local connections never send input_type.
        let mut local = EmbeddingConfig::default();
        local.connections = vec![local_conn("c1", "Local", "/tmp/m.m2v")];
        local.lorebooks.connection = "c1".into();
        local.lorebooks.input_type = InputTypeMode::On;
        assert!(!wants_input_type(&local));
    }

    #[test]
    fn query_builder_handles_latest_continue_empty_and_recent() {
        let h = vec![
            chat::assistant_message("Tarpi", "Morning", "m", "t", "t"),
            chat::user_message("Bob", "mm"),
            chat::assistant_message("Tarpi", "Lunch?", "m", "t", "t"),
            chat::user_message("Bob", "sister"),
        ];
        assert_eq!(
            build_query(&h, None, false, QueryMode::Latest, Some(15)).as_deref(),
            Some("sister")
        );
        assert_eq!(
            build_query(&h, None, false, QueryMode::Recent, Some(2)).as_deref(),
            Some("Lunch?\nsister")
        );
        assert_eq!(
            build_query(&h, Some("more"), false, QueryMode::Recent, Some(2)).as_deref(),
            Some("sister\nmore")
        );
        // Continue: the assistant message being continued is already removed
        // from history; an earlier assistant reply must not bleed into the
        // semantic query.
        let cont_history = vec![
            chat::assistant_message("Tarpi", "Previous reply", "m", "t", "t"),
            chat::user_message("Bob", "Hi"),
        ];
        assert_eq!(
            build_query(
                &cont_history,
                Some("Current reply"),
                false,
                QueryMode::Latest,
                Some(4)
            )
            .as_deref(),
            Some("Current reply")
        );
        // A blank continued message falls back to the last assistant reply.
        assert_eq!(
            build_query(
                &cont_history,
                Some("   "),
                false,
                QueryMode::Latest,
                Some(4)
            )
            .as_deref(),
            Some("Previous reply")
        );
        // Recent performs no query at all when there is only a blank continue.
        assert_eq!(
            build_query(&[], Some("   "), false, QueryMode::Recent, Some(4)).as_deref(),
            None
        );
        // Empty send: last assistant/character message.
        let empty_history = vec![
            chat::user_message("Bob", "sister"),
            chat::assistant_message("Tarpi", "Who?", "m", "t", "t"),
        ];
        assert_eq!(
            build_query(&empty_history, None, true, QueryMode::Latest, Some(4)).as_deref(),
            Some("Who?")
        );
        // Empty send with a trailing assistant message uses that message even
        // when an older assistant turn exists.
        let older_turns = vec![
            chat::user_message("Bob", "first"),
            chat::assistant_message("Tarpi", "Old reply", "m", "t", "t"),
            chat::user_message("Bob", "second"),
            chat::assistant_message("Tarpi", "New reply", "m", "t", "t"),
        ];
        assert_eq!(
            build_query(&older_turns, None, true, QueryMode::Latest, Some(4)).as_deref(),
            Some("New reply")
        );
        // Empty send before any assistant message falls back to the latest
        // non-system message.
        let only_user = vec![chat::user_message("Bob", "sister")];
        assert_eq!(
            build_query(&only_user, None, true, QueryMode::Latest, Some(4)).as_deref(),
            Some("sister")
        );
        // Recent window needs a positive scan depth.
        assert_eq!(build_query(&h, None, false, QueryMode::Recent, None), None);
        assert_eq!(build_query(&[], None, false, QueryMode::Latest, None), None);
    }

    #[test]
    fn probe_history_trims_to_query_relevant_messages() {
        let long = vec![
            chat::user_message("Bob", "old"),
            chat::assistant_message("Tarpi", "Old reply", "m", "t", "t"),
            chat::user_message("Bob", "latest"),
        ];
        // Normal latest: only the latest non-system message.
        let trimmed = probe_history(&long, QueryMode::Latest, None, false);
        assert_eq!(trimmed.len(), 1);
        assert_eq!(
            build_query(&trimmed, None, false, QueryMode::Latest, Some(4)).as_deref(),
            Some("latest")
        );
        // Non-blank continue needs no history at all.
        assert!(probe_history(&long, QueryMode::Latest, Some("cont"), false).is_empty());
        assert_eq!(
            build_query(&long, Some("cont"), false, QueryMode::Latest, Some(4)).as_deref(),
            Some("cont")
        );
        // Blank continue keeps the last assistant reply.
        let blank = probe_history(&long, QueryMode::Latest, Some(" "), false);
        assert_eq!(
            build_query(&blank, Some(" "), false, QueryMode::Latest, Some(4)).as_deref(),
            Some("Old reply")
        );
        // Empty send falls back to latest if the last assistant message is blank.
        let blank_reply = vec![
            chat::user_message("Bob", "first"),
            chat::assistant_message("Tarpi", "   ", "m", "t", "t"),
            chat::user_message("Bob", "second"),
        ];
        let empty = probe_history(&blank_reply, QueryMode::Latest, None, true);
        assert_eq!(
            build_query(&empty, None, true, QueryMode::Latest, Some(4)).as_deref(),
            Some("second")
        );
        // Recent keeps the last 32 non-system messages and produces the same
        // query as the full history.
        let mut many: Vec<chat::Message> = (0..40)
            .map(|i| chat::user_message("Bob", &format!("m{i}")))
            .collect();
        many.push(chat::assistant_message(
            "Tarpi",
            "last reply",
            "m",
            "t",
            "t",
        ));
        let recent = probe_history(&many, QueryMode::Recent, None, false);
        assert_eq!(recent.len(), 32);
        assert_eq!(
            build_query(&recent, None, false, QueryMode::Recent, Some(40)),
            build_query(&many, None, false, QueryMode::Recent, Some(40))
        );
    }

    #[test]
    fn entry_enrichment_resolves_names_title_keys_and_strips_unknown_macros() {
        let book = Lorebook::from_card_data(&json!({
            "character_book": { "entries": [{
                "comment": "Luna",
                "keys": ["sister", "little sister", "sister"],
                "content": "{{char}} protects {{user}}, who is {{persona}}. {{unknown}}"
            }] }
        }))
        .unwrap();
        let entry = &book.entries[0];
        let chunks = entry_embed_chunks(entry, "Boo", "Mirei", "the visitor");
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0],
            "Luna — sister, little sister: Mirei protects Boo, who is the visitor. "
        );
        assert!(!chunks[0].contains("{{"));
        assert_eq!(entry_label(entry), "Luna");
    }

    #[test]
    fn long_entries_chunk_with_overlap_and_keep_the_header() {
        let long: String = (0..8)
            .map(|i| format!("Paragraph {i}: {}\n", "alpha beta gamma delta ".repeat(30)))
            .collect();
        let chunks = chunk_text(&long);
        assert!(chunks.len() >= 2, "{} chunks", chunks.len());
        for chunk in &chunks {
            assert!(
                chunk.chars().count() <= ENTRY_CHUNK_MAX,
                "chunk too big: {}",
                chunk.chars().count()
            );
        }
        let overlap = tail_chars(&chunks[0], ENTRY_CHUNK_OVERLAP);
        assert!(chunks[1].starts_with(&overlap));
        assert!(chunks.iter().any(|c| c.contains("Paragraph 0")));
        assert!(chunks.iter().any(|c| c.contains("Paragraph 7")));

        let book = Lorebook::from_card_data(&json!({
            "character_book": { "entries": [{
                "comment": "Long entry", "keys": ["alpha"], "content": long
            }] }
        }))
        .unwrap();
        let embedded = entry_embed_chunks(&book.entries[0], "Boo", "Mirei", "");
        assert!(embedded.len() >= 2);
        assert!(embedded
            .iter()
            .all(|c| c.starts_with("Long entry — alpha: ")));
    }

    #[test]
    fn header_counts_toward_the_whole_entry_limit() {
        let long_title = "T".repeat(220);
        let keys = vec!["key".to_string()];
        let content = "word ".repeat(370); // 1850 chars, under 2000 alone but over with header
        let book = Lorebook::from_card_data(&json!({
            "character_book": { "entries": [{
                "comment": long_title, "keys": keys, "content": content
            }] }
        }))
        .unwrap();
        let chunks = entry_embed_chunks(&book.entries[0], "User", "Char", "");
        assert!(
            chunks.len() >= 2,
            "header pushes content over the input cap"
        );
        for chunk in &chunks {
            assert!(
                chunk.chars().count() <= MAX_EMBED_CHARS,
                "chunk exceeds input cap: {}",
                chunk.chars().count()
            );
        }
    }

    #[test]
    fn short_entries_stay_one_chunk() {
        let chunks = chunk_text("A short entry.");
        assert_eq!(chunks, vec!["A short entry.".to_string()]);
    }

    #[test]
    fn threshold_cutoff_supports_absolute_and_relative_matching() {
        assert_eq!(threshold_cutoff(0.0, 0.35, 0.0), None);
        assert_eq!(threshold_cutoff(0.30, 0.35, 0.0), None);
        assert_eq!(threshold_cutoff(0.60, 0.35, 0.0), Some(0.35));
        // Relative margin anchors on the best score and ignores min_score.
        assert_eq!(threshold_cutoff(0.30, 0.90, 0.05), Some(0.25));
        assert_eq!(threshold_cutoff(0.60, 0.90, 0.05), Some(0.55));
        assert_eq!(threshold_cutoff(0.0, 0.0, 0.05), None);
    }

    #[test]
    fn cache_key_covers_scope_and_final_text() {
        let cfg = api_config("http://127.0.0.1:8081/v1", "m");
        let key = |cfg: &EmbeddingConfig, role, text| {
            RoleSpec::new(cfg, EmbedTarget::Lorebooks, role).cache_key(text)
        };
        let base = key(&cfg, EmbedRole::Document, "enriched chunk");
        assert_eq!(base, key(&cfg, EmbedRole::Document, "enriched chunk"));
        assert_ne!(base, key(&cfg, EmbedRole::Query, "enriched chunk"));
        assert_ne!(base, key(&cfg, EmbedRole::Document, "other chunk"));

        let mut prefixed = cfg.clone();
        prefixed.lorebooks.prefix_mode = PrefixMode::Custom;
        prefixed.lorebooks.entry_prefix = "E: ".into();
        assert_ne!(base, key(&prefixed, EmbedRole::Document, "enriched chunk"));
        let mut typed = cfg.clone();
        typed.lorebooks.input_type = InputTypeMode::On;
        assert_ne!(base, key(&typed, EmbedRole::Document, "enriched chunk"));
        let mut endpoint = cfg.clone();
        endpoint.connections[0].url = "http://127.0.0.1:9090/v1".into();
        assert_ne!(base, key(&endpoint, EmbedRole::Document, "enriched chunk"));
        let mut model = cfg.clone();
        model.connections[0].model = "other".into();
        assert_ne!(base, key(&model, EmbedRole::Document, "enriched chunk"));

        // Switching the selected connection invalidates the scope; Local and
        // Api never share a cache key even with the same text and model name.
        let mut switched = cfg.clone();
        switched
            .connections
            .push(api_conn("c2", "Other", "http://127.0.0.1:9090/v1", "m", ""));
        switched.lorebooks.connection = "c2".into();
        assert_ne!(base, key(&switched, EmbedRole::Document, "enriched chunk"));

        let mut local = EmbeddingConfig::default();
        local.connections = vec![local_conn("c1", "Local", "/tmp/same.m2v")];
        local.lorebooks.connection = "c1".into();
        let local_key = key(&local, EmbedRole::Document, "enriched chunk");
        assert_ne!(base, local_key);
        let mut local_moved = local.clone();
        local_moved.connections[0].model_path = "/tmp/moved.m2v".into();
        assert_ne!(
            local_key,
            key(&local_moved, EmbedRole::Document, "enriched chunk")
        );
    }

    #[test]
    fn lorebook_indicator_reflects_enabled_and_configured() {
        let mut cfg = EmbeddingConfig::default();
        assert_eq!(cfg.lorebook_indicator(), None);
        cfg.lorebooks.enabled = true;
        assert_eq!(
            cfg.lorebook_indicator(),
            Some("embeddings setup incomplete")
        );
        cfg.connections = vec![api_conn(
            "c1",
            "API",
            "http://127.0.0.1:8081/v1",
            "embed",
            "",
        )];
        cfg.lorebooks.connection = "c1".into();
        assert_eq!(cfg.lorebook_indicator(), Some("embeddings on"));
        cfg.lorebooks.enabled = false;
        assert_eq!(cfg.lorebook_indicator(), None);
        // A Local connection with only a path counts as configured for readiness;
        // path validity is checked when used/tested.
        cfg.lorebooks.enabled = true;
        cfg.connections = vec![local_conn("c1", "Local", "/tmp/m.m2v")];
        assert_eq!(cfg.lorebook_indicator(), Some("embeddings on"));
        cfg.connections[0].model_path.clear();
        assert_eq!(
            cfg.lorebook_indicator(),
            Some("embeddings setup incomplete")
        );
    }

    #[test]
    fn independent_scope_connections_and_timeouts() {
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![
            api_conn(
                "c1",
                "Lore",
                "http://lorebook.test/v1",
                "lb-model",
                "lb-key",
            ),
            api_conn("c2", "Mem", "http://memory.test/v1", "mem-model", "mem-key"),
        ];
        cfg.lorebooks.connection = "c1".into();
        cfg.lorebooks.timeout_ms = 5000;
        cfg.memory.connection = "c2".into();
        cfg.memory.timeout_ms = 2500;
        let lore = RoleSpec::new(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_eq!(lore.endpoint, "http://lorebook.test/v1/embeddings");
        assert_eq!(lore.model, "lb-model");
        assert_eq!(lore.api_key, "lb-key");
        assert_eq!(lore.timeout_ms, 5000);
        let mem = RoleSpec::new(&cfg, EmbedTarget::Memory, EmbedRole::Query);
        assert_eq!(mem.endpoint, "http://memory.test/v1/embeddings");
        assert_eq!(mem.model, "mem-model");
        assert_eq!(mem.api_key, "mem-key");
        assert_eq!(mem.timeout_ms, 2500);
        assert_ne!(lore.scope, mem.scope);

        // Both scopes can select the same connection; each keeps its own timeout.
        cfg.memory.connection = "c1".into();
        let mem = RoleSpec::new(&cfg, EmbedTarget::Memory, EmbedRole::Query);
        assert_eq!(mem.endpoint, "http://lorebook.test/v1/embeddings");
        assert_eq!(mem.model, "lb-model");
        assert_eq!(mem.api_key, "lb-key");
        assert_eq!(mem.timeout_ms, 2500);
    }

    #[test]
    fn memory_readiness_follows_its_selected_connection() {
        let mut cfg = api_config("http://lorebook.test/v1", "lb-model");
        assert!(cfg.memory_configured());
        assert!(cfg.memory_ready());
        cfg.memory.connection = "missing".into();
        // Stale id falls back to the first connection.
        assert_eq!(cfg.memory_connection().unwrap().id, "c1");
        assert!(cfg.memory_configured());
        cfg.memory.enabled = false;
        assert!(!cfg.memory_ready());
        cfg.memory.enabled = true;
        cfg.connections.clear();
        cfg.lorebooks.connection.clear();
        cfg.memory.connection.clear();
        assert!(!cfg.memory_configured());
        assert!(!cfg.memory_ready());
        assert!(cfg.memory_connection().is_none());
        assert!(!cfg.configured());
        assert!(!cfg.ready());
    }

    fn cached_vector(value: f32) -> Arc<[f32]> {
        Arc::<[f32]>::from(vec![value].into_boxed_slice())
    }

    #[test]
    fn cache_shares_vectors_and_evicts_least_recently_used() {
        let cache = EmbeddingCache::with_limit(2);
        let key = |text| CacheKey {
            scope: 1,
            scope_alt: 2,
            text,
        };
        cache.put(key(1), cached_vector(1.0));
        cache.put(key(2), cached_vector(2.0));
        let first = cache.get(&key(1)).unwrap();
        let second = cache.get(&key(1)).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "cache hits share one vector");
        cache.put(key(3), cached_vector(3.0));
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&key(2)).is_none(), "LRU entry was evicted");
        assert!(cache.get(&key(1)).is_some());
        assert!(cache.get(&key(3)).is_some());
    }

    #[test]
    fn endpoint_accepts_a_base_or_full_url() {
        assert_eq!(
            endpoint_url("http://127.0.0.1:8081"),
            "http://127.0.0.1:8081/v1/embeddings"
        );
        assert_eq!(
            endpoint_url("http://127.0.0.1:8081/v1/"),
            "http://127.0.0.1:8081/v1/embeddings"
        );
        assert_eq!(
            endpoint_url("https://api.example.com/custom/embeddings"),
            "https://api.example.com/custom/embeddings"
        );
    }

    #[test]
    fn response_is_indexed_and_normalized() {
        let body = json!({
            "data": [
                {"index": 1, "embedding": [0.0, 3.0, 4.0]},
                {"index": 0, "embedding": [1.0, 0.0, 0.0]}
            ]
        });
        let out = parse_embeddings_response(&body, 2).unwrap();
        assert_eq!(out[0], vec![1.0, 0.0, 0.0]);
        assert!((out[1][1] - 0.6).abs() < 1e-5);
        assert!((out[1][2] - 0.8).abs() < 1e-5);
        assert!(parse_embeddings_response(&json!({"data": []}), 1).is_err());
    }

    #[test]
    fn similarity_uses_matching_dimensions() {
        let a = vec![1.0, 0.0];
        let b = vec![1.0, 0.0];
        assert_eq!(similarity(&a, &b), Some(1.0));
        assert_eq!(similarity(&a, &[1.0]), None);
        assert_eq!(similarity(&[], &[]), None);
    }

    #[tokio::test]
    async fn calibrate_reports_missing_settings_without_a_request() {
        let services = Services::new().unwrap();
        let cfg = EmbeddingConfig::default();
        assert!(calibrate(&services, &cfg, None)
            .await
            .unwrap_err()
            .contains("connection"));
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![api_conn("c1", "API", "", "model", "")];
        cfg.lorebooks.connection = "c1".into();
        assert!(calibrate(&services, &cfg, None)
            .await
            .unwrap_err()
            .contains("URL"));
        cfg.connections[0].url = "http://127.0.0.1:1/v1".into();
        cfg.connections[0].model.clear();
        assert!(calibrate(&services, &cfg, None)
            .await
            .unwrap_err()
            .contains("model"));
        let mut local = EmbeddingConfig::default();
        local.connections = vec![local_conn("c1", "Local", "")];
        local.lorebooks.connection = "c1".into();
        assert!(calibrate(&services, &local, None)
            .await
            .unwrap_err()
            .contains("model file"));
        // An explicit `off` selection gets a specific message instead of
        // telling the user to add a connection.
        let mut off = EmbeddingConfig::default();
        off.connections = vec![local_conn("c1", "Local", "/tmp/m.m2v")];
        off.lorebooks.connection = CONNECTION_OFF.to_string();
        let err = calibrate(&services, &off, None).await.unwrap_err();
        assert!(err.contains("off"), "{err}");
        assert!(err.contains("select a connection"), "{err}");
    }

    #[tokio::test]
    async fn calibrate_without_probe_tests_endpoint_and_reports_no_entries() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            let (pos, len) = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "client closed before request");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break (pos, len);
                    }
                }
            };
            let body = String::from_utf8_lossy(&buf[pos + 4..pos + 4 + len]).to_string();
            let payload = r#"{"data":[{"index":0,"embedding":[0.0,2.0]}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            body
        });
        let mut cfg = api_config(&format!("http://{addr}/v1"), "embed-model");
        cfg.lorebooks.min_score = 20;
        cfg.lorebooks.margin = 0;
        let services = Services::new().unwrap();
        let report = calibrate(&services, &cfg, None).await.unwrap();
        assert_eq!(report.dimensions, 2);
        assert_eq!(report.query, "tarpi embedding connection test");
        assert_eq!(report.threshold, 20);
        assert_eq!(report.margin, 0);
        assert_eq!(report.cutoff, None);
        assert_eq!(report.entries, 0);
        assert!(report.scores.is_empty());
        let body = server.await.unwrap();
        assert!(
            body.contains("\"input\":[\"tarpi embedding connection test\"]"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn calibrate_shows_http_error_detail() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "client closed before request");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            let payload = r#"{"error":{"message":"User not found.","code":401}}"#;
            let reply = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
        });
        let cfg = api_config(&format!("http://{addr}/v1"), "embed-model");
        let services = Services::new().unwrap();
        let err = calibrate(&services, &cfg, None).await.unwrap_err();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("User not found."), "{err}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_request_sends_model_auth_and_parses_vectors() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let (head_end, content_len) = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "client closed before request body");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break (pos, len);
                    }
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let body =
                String::from_utf8_lossy(&buf[head_end + 4..head_end + 4 + content_len]).to_string();
            let payload = r#"{"data":[{"index":0,"embedding":[0.0,2.0]}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            (head, body)
        });
        let mut cfg = api_config(&format!("http://{addr}/v1"), "embed-model");
        cfg.connections[0].api_key = "test-key".into();
        cfg.lorebooks.enabled = true;
        let out = embed_texts(&reqwest::Client::new(), &cfg, &["hello".to_string()])
            .await
            .unwrap();
        assert_eq!(out, vec![vec![0.0, 1.0]]);
        let (head, body) = server.await.unwrap();
        assert!(head.starts_with("POST /v1/embeddings "), "{head}");
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer test-key"),
            "{head}"
        );
        assert!(body.contains("\"model\":\"embed-model\""), "{body}");
        assert!(body.contains("\"input\":[\"hello\"]"), "{body}");
        assert!(!body.contains("input_type"), "{body}");
    }

    #[tokio::test]
    async fn requests_apply_prefixes_and_role_input_type() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let (head_end, content_len) = loop {
                    let n = sock.read(&mut tmp).await.unwrap();
                    assert!(n > 0, "client closed before request body");
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + len {
                            break (pos, len);
                        }
                    }
                };
                bodies.push(
                    String::from_utf8_lossy(&buf[head_end + 4..head_end + 4 + content_len])
                        .to_string(),
                );
                let payload = r#"{"data":[{"index":0,"embedding":[0.0,2.0]}]}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
            bodies
        });
        let mut cfg = api_config(&format!("http://{addr}/v1"), "embed-model");
        cfg.lorebooks.prefix_mode = PrefixMode::Custom;
        cfg.lorebooks.query_prefix = "Q: ".into();
        cfg.lorebooks.entry_prefix = "D: ".into();
        cfg.lorebooks.input_type = InputTypeMode::On;
        let http = reqwest::Client::new();
        embed_texts_role(
            &http,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["hello".to_string()],
        )
        .await
        .unwrap();
        embed_texts_role(
            &http,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Document,
            &["doc".to_string()],
        )
        .await
        .unwrap();
        let bodies = server.await.unwrap();
        assert!(
            bodies[0].contains("\"input\":[\"Q: hello\"]"),
            "{}",
            bodies[0]
        );
        assert!(
            bodies[0].contains("\"input_type\":\"search_query\""),
            "{}",
            bodies[0]
        );
        assert!(
            bodies[1].contains("\"input\":[\"D: doc\"]"),
            "{}",
            bodies[1]
        );
        assert!(
            bodies[1].contains("\"input_type\":\"search_document\""),
            "{}",
            bodies[1]
        );
    }

    #[tokio::test]
    async fn prepare_memory_uses_semantic_embeddings_and_honors_the_toggles() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let (pos, len) = loop {
                    let n = sock.read(&mut tmp).await.unwrap();
                    assert!(n > 0, "client closed before request body");
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + len {
                            break (pos, len);
                        }
                    }
                };
                let body: Value = serde_json::from_slice(&buf[pos + 4..pos + 4 + len]).unwrap();
                assert_eq!(body["model"], "memory-model", "separate memory model used");
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(i, input)| {
                        let text = input.as_str().unwrap_or("");
                        let vector = if text.contains("automobile") || text.contains("car") {
                            vec![1.0, 0.0]
                        } else {
                            vec![0.0, 1.0]
                        };
                        json!({"index": i, "embedding": vector})
                    })
                    .collect();
                let payload = json!({"data": data}).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let services = Services::new().unwrap();
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![
            api_conn("c1", "Lore", "http://127.0.0.1:1/v1", "lore-model", ""),
            api_conn(
                "c2",
                "Memory",
                &format!("http://{addr}/v1"),
                "memory-model",
                "memory-token",
            ),
        ];
        cfg.lorebooks.enabled = true;
        cfg.lorebooks.connection = "c1".into();
        cfg.memory.connection = "c2".into();
        cfg.memory.timeout_ms = 2000;
        let vm = VectorMemoryConfig {
            enabled: true,
            results: 1,
            recent: 2,
            min_score: 50,
            depth: 3,
            role: "user".into(),
            template: "MEMORY: {{result}}".into(),
        };
        let history = vec![
            chat::user_message("Bob", "I own an automobile."),
            chat::user_message("Bob", "recent one"),
            chat::user_message("Bob", "recent two"),
            chat::user_message("Bob", "car?"),
        ];
        let mut memory_off = cfg.clone();
        memory_off.memory.enabled = false;
        assert!(
            prepare_memory(&services, &memory_off, &vm, &history, None)
                .await
                .unwrap()
                .is_none(),
            "memory_enabled off leaves word matching in charge"
        );
        let mut vm_off = vm.clone();
        vm_off.enabled = false;
        assert!(prepare_memory(&services, &cfg, &vm_off, &history, None)
            .await
            .unwrap()
            .is_none());
        let got = prepare_memory(&services, &cfg, &vm, &history, None)
            .await
            .unwrap()
            .expect("semantic memory result");
        assert_eq!(
            got.injection,
            Some((
                3,
                crate::note::parse_role("user").unwrap(),
                "MEMORY: Bob: I own an automobile.".to_string()
            ))
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn embed_cache_dedupes_misses_and_serves_repeated_queries_without_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let (pos, len) = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "client closed before request body");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break (pos, len);
                    }
                }
            };
            let body = String::from_utf8_lossy(&buf[pos + 4..pos + 4 + len]).to_string();
            let payload =
                r#"{"data":[{"index":0,"embedding":[1,0]},{"index":1,"embedding":[0,1]}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            body
        });
        let cfg = api_config(&format!("http://{addr}/v1"), "embed-model");
        let http = reqwest::Client::new();
        let cache = EmbeddingCache::default();
        let first = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["a".to_string(), "a".to_string(), "b".to_string()],
        )
        .await
        .unwrap();
        assert_eq!(first.len(), 3);
        assert!(Arc::ptr_eq(&first[0], &first[1]), "duplicate input shared");
        assert!(!Arc::ptr_eq(&first[0], &first[2]));
        let second = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["b".to_string(), "a".to_string()],
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&first[2], &second[0]));
        assert!(Arc::ptr_eq(&first[0], &second[1]));
        let body = server.await.unwrap();
        assert!(
            body.contains("\"input\":[\"a\",\"b\"]"),
            "duplicate miss texts are sent once: {body}"
        );
    }
    #[test]
    fn legacy_config_migrates_separate_memory_connection() {
        let cfg = parse_config(
            "enabled: true\nurl: http://lore.test/v1\napi_key: lb\nmodel: lb-model\nmemory_enabled: true\nmemory_use_lorebook: false\nmemory_url: http://mem.test/v1\nmemory_api_key: mem\nmemory_model: mem-model\nmemory_timeout_ms: 1234\ntimeout_ms: 4321\n",
        );
        assert_eq!(cfg.connections.len(), 2);
        assert_eq!(cfg.connections[0].id, "c1");
        assert_eq!(cfg.connections[0].url, "http://lore.test/v1");
        assert_eq!(cfg.connections[1].id, "c2");
        assert_eq!(cfg.connections[1].url, "http://mem.test/v1");
        assert_eq!(cfg.connections[1].model, "mem-model");
        assert_eq!(cfg.lorebooks.connection, "c1");
        assert_eq!(cfg.memory.connection, "c2");
        assert_eq!(cfg.lorebooks.timeout_ms, 4321);
        assert_eq!(cfg.memory.timeout_ms, 1234);
        let lore = RoleSpec::new(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_eq!(lore.endpoint, "http://lore.test/v1/embeddings");
        let mem = RoleSpec::new(&cfg, EmbedTarget::Memory, EmbedRole::Query);
        assert_eq!(mem.endpoint, "http://mem.test/v1/embeddings");
        assert_eq!(mem.api_key, "mem");
    }

    #[tokio::test]
    async fn local_connection_calibrates_and_embeds_without_network() {
        use crate::localm2v::write_test_model;
        let dir = std::env::temp_dir().join(format!("tarpi-embed-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.m2v");
        write_test_model(&path, 256);
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![local_conn("c1", "Local", path.to_str().unwrap())];
        cfg.lorebooks.connection = "c1".into();
        cfg.memory.connection = "c1".into();
        let services = Services::new().unwrap();
        let report = calibrate(&services, &cfg, None).await.unwrap();
        assert_eq!(report.dimensions, 256);
        assert_eq!(report.entries, 0);
        let http = reqwest::Client::new();
        let cache = EmbeddingCache::default();
        let first = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["hello world".to_string(), "hello world".to_string()],
        )
        .await
        .unwrap();
        assert_eq!(first[0].len(), 256);
        assert!(Arc::ptr_eq(&first[0], &first[1]));
        // Switching the selected connection changes the cache scope.
        let mut other = cfg.clone();
        other
            .connections
            .push(local_conn("c2", "Other", path.to_str().unwrap()));
        other.lorebooks.connection = "c2".into();
        let spec_a = RoleSpec::new(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query);
        let spec_b = RoleSpec::new(&other, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_ne!(spec_a.scope, spec_b.scope);
        // Two path spellings of the same model file share one cache scope.
        let alias = dir.join(".").join("tiny.m2v");
        let h1 = crate::localm2v::resolve(path.to_str().unwrap())
            .await
            .unwrap();
        let h2 = crate::localm2v::resolve(alias.to_str().unwrap())
            .await
            .unwrap();
        let mut alias_cfg = cfg.clone();
        alias_cfg.connections[0].model_path = alias.to_string_lossy().into_owned();
        let h1 = LocalHandle::M2v(h1);
        let h2 = LocalHandle::M2v(h2);
        let base = RoleSpec::build(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query, Some(&h1));
        let aliased = RoleSpec::build(
            &alias_cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            Some(&h2),
        );
        assert_eq!(base.scope, aliased.scope);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn local_connection_missing_or_invalid_path_errors_and_falls_back() {
        let services = Services::new().unwrap();
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![local_conn("c1", "Local", "/definitely/missing.m2v")];
        cfg.lorebooks.connection = "c1".into();
        cfg.memory.connection = "c1".into();
        cfg.lorebooks.enabled = true;
        assert!(cfg.ready());
        let http = reqwest::Client::new();
        let cache = EmbeddingCache::default();
        let err = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["hello".to_string()],
        )
        .await
        .unwrap_err();
        assert!(err.contains("local embedding model"), "{err}");

        // Local model path empty: setup incomplete, prepare/ memory return None
        // rather than calling any network or local model.
        let mut incomplete = cfg.clone();
        incomplete.connections[0].model_path.clear();
        assert!(!incomplete.ready());
        assert!(!incomplete.memory_ready());
        assert!(prepare(&services, &incomplete, EmbeddingProbe::default())
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn mixed_scope_connections_use_their_own_backend_and_prefix() {
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![
            api_conn(
                "c1",
                "API",
                "https://openrouter.ai/api/v1",
                "cohere/embed-v4",
                "k",
            ),
            local_conn("c2", "Local", "/tmp/m.m2v"),
        ];
        cfg.lorebooks.connection = "c1".into();
        cfg.lorebooks.prefix_mode = PrefixMode::Auto;
        cfg.lorebooks.input_type = InputTypeMode::Auto;
        cfg.memory.connection = "c2".into();
        let lore = RoleSpec::new(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_eq!(lore.kind, ConnectionKind::Api);
        assert_eq!(lore.input_type, Some("search_query"));
        assert_eq!(lore.endpoint, "https://openrouter.ai/api/v1/embeddings");
        let mem = RoleSpec::new(&cfg, EmbedTarget::Memory, EmbedRole::Query);
        assert_eq!(mem.kind, ConnectionKind::LocalM2v);
        assert_eq!(mem.input_type, None);
        assert_eq!(mem.endpoint, "");
        assert_eq!(mem.prefix, "");
        assert_ne!(lore.scope, mem.scope);
    }

    #[test]
    fn connection_kind_serialization_keeps_old_local_alias_and_names_new_kinds() {
        let old: EmbeddingConnection =
            serde_yaml::from_str("id: c1\nname: Old\nkind: local\nmodel_path: /tmp/m.m2v\n")
                .unwrap();
        assert_eq!(old.kind, ConnectionKind::LocalM2v);
        assert_eq!(old.onnx_device, OnnxDevice::Cpu);

        let mut cfg = EmbeddingConfig::default();
        let mut onnx = onnx_conn("c2", "ONNX", "/tmp/onnx-model");
        onnx.onnx_device = OnnxDevice::Gpu;
        onnx.runtime = OnnxRuntime::Ort;
        cfg.connections = vec![local_conn("c1", "M2V", "/tmp/m.m2v"), onnx];
        cfg.lorebooks.connection = "c1".into();
        cfg.memory.connection = "c2".into();
        let yaml = serde_yaml::to_string(&cfg).unwrap();
        assert!(yaml.contains("kind: local_m2v"), "{yaml}");
        assert!(yaml.contains("kind: local_onnx"), "{yaml}");
        assert!(yaml.contains("onnx_device: gpu"), "{yaml}");
        assert!(yaml.contains("runtime: ort"), "{yaml}");
        let round: EmbeddingConfig = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(round, cfg);
        assert_eq!(ConnectionKind::LocalM2v.label(), "LocalM2v");
        assert_eq!(ConnectionKind::LocalOnnx.label(), "LocalOnnx");
        assert!(ConnectionKind::LocalM2v.is_local());
        assert!(ConnectionKind::LocalOnnx.is_local());
        assert!(!ConnectionKind::Api.is_local());
    }

    #[cfg(any(feature = "tract", feature = "onnx"))]
    #[tokio::test]
    async fn local_onnx_connection_embeds_without_http_and_uses_auto_no_prefix() {
        let dir = write_onnx_fixture();
        let model_path = dir.to_string_lossy().into_owned();
        let mut cfg = EmbeddingConfig::default();
        let mut conn = onnx_conn("c1", "ONNX", &model_path);
        conn.runtime = test_onnx_runtime();
        cfg.connections = vec![conn];
        cfg.lorebooks.connection = "c1".into();
        cfg.memory.connection = "c1".into();
        cfg.lorebooks.enabled = true;
        cfg.lorebooks.prefix_mode = PrefixMode::Auto;
        cfg.lorebooks.input_type = InputTypeMode::Auto;
        assert!(cfg.ready());
        assert!(cfg.memory_ready());

        let spec = RoleSpec::new(&cfg, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_eq!(spec.kind, ConnectionKind::LocalOnnx);
        assert_eq!(spec.prefix, "");
        assert_eq!(spec.input_type, None);
        assert_eq!(spec.endpoint, "");

        let http = reqwest::Client::new();
        let cache = EmbeddingCache::default();
        let vecs = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["dragon".to_string(), "dragon silver accordion".to_string()],
        )
        .await
        .unwrap();
        assert_eq!(vecs.len(), 2);
        assert_eq!(vecs[0].len(), 8);
        let dot: f32 = vecs[0].iter().zip(vecs[1].iter()).map(|(a, b)| a * b).sum();
        assert!(dot > 0.5, "semantic cosine {dot}");
        let norm: f32 = vecs[0].iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "norm {norm}");

        // A second call is served by the in-memory cache.
        let again = embed_cached(
            &http,
            &cache,
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["dragon".to_string()],
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&vecs[0], &again[0]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(feature = "tract", feature = "onnx"))]
    #[tokio::test]
    async fn local_onnx_missing_path_errors_with_onnx_message() {
        let mut cfg = EmbeddingConfig::default();
        let mut conn = onnx_conn("c1", "ONNX", "/definitely/missing/onnx-model");
        conn.runtime = test_onnx_runtime();
        cfg.connections = vec![conn];
        cfg.lorebooks.connection = "c1".into();
        cfg.lorebooks.enabled = true;
        assert!(cfg.ready());
        let err = embed_cached(
            &reqwest::Client::new(),
            &EmbeddingCache::default(),
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["hello".to_string()],
        )
        .await
        .unwrap_err();
        assert!(err.contains("onnx embedding model"), "{err}");
        cfg.connections[0].model_path.clear();
        assert!(!cfg.ready());
        assert!(!cfg.memory_ready());
    }

    #[test]
    fn onnx_device_and_runtime_change_role_cache_scope() {
        let mut cpu = EmbeddingConfig::default();
        cpu.connections = vec![onnx_conn("c1", "ONNX", "/tmp/onnx-model")];
        cpu.lorebooks.connection = "c1".into();
        let mut gpu = cpu.clone();
        gpu.connections[0].onnx_device = OnnxDevice::Gpu;
        let mut ort = cpu.clone();
        ort.connections[0].runtime = OnnxRuntime::Ort;
        let cpu_spec = RoleSpec::new(&cpu, EmbedTarget::Lorebooks, EmbedRole::Query);
        let gpu_spec = RoleSpec::new(&gpu, EmbedTarget::Lorebooks, EmbedRole::Query);
        let ort_spec = RoleSpec::new(&ort, EmbedTarget::Lorebooks, EmbedRole::Query);
        assert_ne!(cpu_spec.scope, gpu_spec.scope);
        assert_ne!(cpu_spec.scope, ort_spec.scope);
        assert_eq!(cpu_spec.prefix, "");
        assert_eq!(gpu_spec.prefix, "");
        assert_eq!(ort_spec.prefix, "");
    }

    #[cfg(any(feature = "tract", feature = "onnx"))]
    fn test_onnx_runtime() -> OnnxRuntime {
        if cfg!(feature = "tract") {
            OnnxRuntime::Tract
        } else {
            OnnxRuntime::Ort
        }
    }

    #[cfg(not(any(feature = "tract", feature = "onnx")))]
    #[tokio::test]
    async fn local_onnx_is_unavailable_without_runtime_features() {
        let mut cfg = EmbeddingConfig::default();
        cfg.connections = vec![onnx_conn("c1", "ONNX", "/tmp/onnx-model")];
        cfg.lorebooks.connection = "c1".into();
        cfg.lorebooks.enabled = true;
        let err = embed_cached(
            &reqwest::Client::new(),
            &EmbeddingCache::default(),
            &cfg,
            EmbedTarget::Lorebooks,
            EmbedRole::Query,
            &["hello".to_string()],
        )
        .await
        .unwrap_err();
        assert!(err.contains("not available in this build"), "{err}");
    }
}
