//! HTTP embeddings for semantic lorebook matching.
//!
//! This module only talks to an OpenAI-compatible `/v1/embeddings` endpoint.
//! It is deliberately independent of the chat connection and of vector memory:
//! lorebook entries keep their normal keyword/constant triggers, and when
//! embeddings are enabled an entry can also fire when its content is close in
//! meaning to the recent chat messages.
//!
//! Settings live in `~/.config/tarpi/embeddings.yaml` and are edited from the
//! `/embedding` window (`/embed` shorthand). Vectors are cached in memory by
//! `(endpoint, model, text)`; an unavailable or failing endpoint simply leaves
//! keyword matching in place.

use crate::character::Character;
use crate::chat;
use crate::config::StorageRoot;
use crate::lorebook::Lorebook;
use crate::services::Services;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

/// Longest text sent per input, in characters. Embedding models usually have
/// a short context; longer lorebook entries are represented by their beginning.
pub const MAX_EMBED_CHARS: usize = 2000;
/// Inputs per HTTP request (big books are split into batches).
const BATCH_SIZE: usize = 64;
/// How many recent messages can form the semantic query.
const MAX_QUERY_MESSAGES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConfig {
    /// Use the endpoint for semantic lorebook matching. Off by default.
    pub enabled: bool,
    /// Base URL (`http://host:port/v1` or `http://host:port`) or a full
    /// `/v1/embeddings` endpoint.
    pub url: String,
    /// Optional bearer token for hosted endpoints.
    pub api_key: String,
    /// Embedding model name sent in the request.
    pub model: String,
    /// Minimum cosine similarity, in percent (0-100). Default 35.
    pub min_score: usize,
    /// Most semantic-only entries a book may add per prompt. Default 3.
    pub results: usize,
    /// Request timeout in milliseconds. Default 5000.
    pub timeout_ms: u64,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        EmbeddingConfig {
            enabled: false,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            min_score: 35,
            results: 3,
            timeout_ms: 5000,
        }
    }
}

impl EmbeddingConfig {
    /// Resolved HTTP endpoint from the configured base or full URL.
    pub fn endpoint(&self) -> String {
        endpoint_url(&self.url)
    }

    /// All required settings are present.
    pub fn ready(&self) -> bool {
        self.enabled && !self.url.trim().is_empty() && !self.model.trim().is_empty()
    }

    fn to_yaml(&self) -> String {
        let body = serde_yaml::to_string(self).unwrap_or_default();
        format!(
            "# Embedding setup. Managed by the /embedding window (/embed).\n\
             # Any OpenAI-compatible /v1/embeddings server works.\n{body}"
        )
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
    serde_yaml::from_str(text).unwrap_or_default()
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
    crate::store::write_atomic(&path, cfg.to_yaml().as_bytes(), None)
}

pub fn save_config(cfg: &EmbeddingConfig) -> Result<()> {
    save_config_in(&crate::config::storage_root(), cfg)
}

/// In-memory vector cache shared by prompt jobs in one process. The key
/// includes the endpoint, model, and text hash, so changing any of them
/// naturally gets a fresh vector.
#[derive(Default)]
pub struct EmbeddingCache {
    map: Mutex<HashMap<String, Vec<f32>>>,
}

impl EmbeddingCache {
    fn get(&self, key: &str) -> Option<Vec<f32>> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    fn put(&self, key: String, vector: Vec<f32>) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= 4096 && !map.contains_key(&key) {
            map.clear();
        }
        map.insert(key, vector);
    }
}

/// Precomputed semantic scores available to the synchronous prompt builder.
#[derive(Clone, Debug, Default)]
pub struct SemanticLore {
    /// Normalized embedding of the recent chat query.
    pub query: Vec<f32>,
    /// Normalized entry vectors, keyed by [`content_key`] of the raw entry text.
    pub vectors: HashMap<String, Vec<f32>>,
    /// Minimum dot product (cosine similarity, vectors are unit length).
    pub min_score: f32,
    /// Maximum semantic-only entries added per book.
    pub max_results: usize,
}

/// Stable cache key for one lorebook entry's content.
pub fn content_key(text: &str) -> String {
    crate::mirror::hash_bytes(text.as_bytes())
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

fn truncate_embed(text: &str) -> String {
    text.chars().take(MAX_EMBED_CHARS).collect()
}

/// Keep the newest text for the chat query: a long history can exceed the
/// embedding input cap, and the latest messages matter most.
fn truncate_embed_tail(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().rev().take(MAX_EMBED_CHARS).collect();
    chars.reverse();
    chars.into_iter().collect()
}

/// The outcome of the `/embedding` screen's test request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddingTestResult {
    pub dimensions: usize,
    pub elapsed_ms: u128,
}

/// Test the configured endpoint with one tiny input (used by `t` in the
/// `/embedding` window). This does not require `enabled`: checking the URL,
/// key and model before switching it on is useful.
pub async fn test_endpoint(
    http: &reqwest::Client,
    cfg: &EmbeddingConfig,
) -> Result<EmbeddingTestResult, String> {
    if cfg.url.trim().is_empty() {
        return Err("set URL first".to_string());
    }
    if cfg.model.trim().is_empty() {
        return Err("set model first".to_string());
    }
    let started = std::time::Instant::now();
    let mut vectors =
        embed_texts(http, cfg, &["tarpi embedding connection test".to_string()]).await?;
    let dimensions = vectors
        .pop()
        .map(|v| v.len())
        .filter(|n| *n > 0)
        .ok_or_else(|| "embedding response had no vector".to_string())?;
    Ok(EmbeddingTestResult {
        dimensions,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

/// Build semantic context for one prompt. `Ok(None)` means there is nothing
/// to embed (disabled or incomplete settings, no active entries, or an empty
/// query); `Err` means the endpoint or its response failed, which the chat
/// surfaces as a status message while keyword matching continues.
pub async fn prepare(
    services: &Services,
    cfg: &EmbeddingConfig,
    avatar: &str,
    ch: &Character,
    history: &[chat::Message],
    continue_text: Option<&str>,
) -> Result<Option<SemanticLore>, String> {
    if !cfg.ready() {
        return Ok(None);
    }
    let avatar = avatar.to_string();
    let ch = ch.clone();
    let history = history.to_vec();
    let continue_text = continue_text.map(str::to_string);
    let collected = match tokio::task::spawn_blocking(move || {
        collect_request(&avatar, &ch, &history, continue_text.as_deref())
    })
    .await
    {
        Ok(Some(collected)) => collected,
        Ok(None) => return Ok(None),
        Err(e) => {
            return Err(format!(
                "embedding task {}",
                crate::services::describe_join_failure(e)
            ))
        }
    };

    let entry_inputs: Vec<String> = collected
        .entries
        .iter()
        .map(|e| truncate_embed(e))
        .collect();
    let entry_vectors =
        embed_cached(&services.http, &services.embeddings, cfg, &entry_inputs).await?;
    let query_input = truncate_embed_tail(&collected.query);
    let query = embed_texts(&services.http, cfg, std::slice::from_ref(&query_input))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| "embedding response had no vector".to_string())?;

    let mut vectors = HashMap::new();
    for (content, vector) in collected.entries.into_iter().zip(entry_vectors) {
        vectors.insert(content_key(&content), vector);
    }
    Ok(Some(SemanticLore {
        query,
        vectors,
        min_score: (cfg.min_score.min(100) as f32) / 100.0,
        max_results: cfg.results,
    }))
}

struct Collected {
    query: String,
    entries: Vec<String>,
}

/// Gather the active books' non-constant entries and the recent query text.
/// Runs on a blocking thread because the active lorebook files are on disk.
fn collect_request(
    avatar: &str,
    ch: &Character,
    history: &[chat::Message],
    continue_text: Option<&str>,
) -> Option<Collected> {
    let standalone = crate::lorestore::active_books(avatar);
    let card_copied = crate::lorestore::replaces_card_book(avatar);
    let mut books: Vec<&Lorebook> = Vec::new();
    if let Some(book) = &ch.lorebook {
        if !card_copied {
            books.push(book);
        }
    }
    books.extend(standalone.iter());
    if books.is_empty() {
        return None;
    }
    let max_depth = books
        .iter()
        .map(|b| b.scan_depth)
        .filter(|d| *d > 0)
        .max()?;
    let mut messages: Vec<&str> = history
        .iter()
        .filter(|m| !chat::is_system(m))
        .map(chat::mes)
        .collect();
    if let Some(t) = continue_text {
        messages.push(t);
    }
    let take = max_depth.min(MAX_QUERY_MESSAGES);
    let from = messages.len().saturating_sub(take);
    let query = messages[from..].join("\n");
    if query.trim().is_empty() {
        return None;
    }

    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for book in books {
        for entry in &book.entries {
            if entry.constant || entry.content.trim().is_empty() {
                continue;
            }
            if seen.insert(entry.content.clone()) {
                entries.push(entry.content.clone());
            }
        }
    }
    if entries.is_empty() {
        return None;
    }
    Some(Collected { query, entries })
}

fn cache_key(cfg: &EmbeddingConfig, text: &str) -> String {
    format!(
        "{}\0{}\0{}",
        cfg.endpoint(),
        cfg.model.trim(),
        crate::mirror::hash_bytes(text.as_bytes())
    )
}

async fn embed_cached(
    http: &reqwest::Client,
    cache: &EmbeddingCache,
    cfg: &EmbeddingConfig,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
    let mut misses: Vec<(usize, usize, String)> = Vec::new();
    let mut miss_texts: Vec<String> = Vec::new();
    let mut miss_pos: HashMap<String, usize> = HashMap::new();
    for (i, text) in texts.iter().enumerate() {
        let key = cache_key(cfg, text);
        if let Some(v) = cache.get(&key) {
            out[i] = Some(v);
        } else if let Some(&m) = miss_pos.get(&key) {
            misses.push((i, m, key));
        } else {
            let m = miss_texts.len();
            miss_pos.insert(key.clone(), m);
            miss_texts.push(text.clone());
            misses.push((i, m, key));
        }
    }
    if !miss_texts.is_empty() {
        let got = embed_texts(http, cfg, &miss_texts).await?;
        for (i, m, key) in misses {
            let vector = got
                .get(m)
                .cloned()
                .ok_or_else(|| "embedding response missing".to_string())?;
            cache.put(key, vector.clone());
            out[i] = Some(vector);
        }
    }
    out.into_iter()
        .enumerate()
        .map(|(i, v)| v.ok_or_else(|| format!("missing embedding {i}")))
        .collect::<Result<Vec<_>, _>>()
}

/// Send texts to the configured endpoint and parse the returned vectors.
pub async fn embed_texts(
    http: &reqwest::Client,
    cfg: &EmbeddingConfig,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let endpoint = cfg.endpoint();
    let timeout = Duration::from_millis(cfg.timeout_ms.clamp(100, 120_000));
    let mut out = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(BATCH_SIZE) {
        let body = json!({
            "model": cfg.model.trim(),
            "input": chunk,
        });
        let mut req = http.post(&endpoint).timeout(timeout).json(&body);
        let key = cfg.api_key.trim();
        if !key.is_empty() {
            req = req.bearer_auth(key);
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

    fn root() -> (StorageRoot, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tarpi-embed-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (StorageRoot::for_root(dir.clone()), dir)
    }

    #[test]
    fn config_round_trips_and_defaults_off() {
        let (root, dir) = root();
        assert!(!load_config_in(&root).enabled);
        let cfg = EmbeddingConfig {
            enabled: true,
            url: "http://127.0.0.1:8081/v1".into(),
            api_key: "secret".into(),
            model: "nomic-embed-text".into(),
            min_score: 42,
            results: 5,
            timeout_ms: 2500,
        };
        save_config_in(&root, &cfg).unwrap();
        assert_eq!(load_config_in(&root), cfg);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn query_cap_keeps_the_newest_text() {
        let text = format!("{}latest", "a".repeat(MAX_EMBED_CHARS));
        let tail = truncate_embed_tail(&text);
        assert_eq!(tail.chars().count(), MAX_EMBED_CHARS);
        assert!(tail.ends_with("latest"));
        assert_eq!(truncate_embed(&text).chars().count(), MAX_EMBED_CHARS);
        assert!(!truncate_embed(&text).ends_with("latest"));
        assert_eq!(truncate_embed_tail("short"), "short");
    }

    #[tokio::test]
    async fn test_endpoint_reports_missing_settings_without_a_request() {
        let http = reqwest::Client::new();
        let mut cfg = EmbeddingConfig::default();
        assert!(test_endpoint(&http, &cfg)
            .await
            .unwrap_err()
            .contains("URL"));
        cfg.url = "http://127.0.0.1:1/v1".into();
        assert!(test_endpoint(&http, &cfg)
            .await
            .unwrap_err()
            .contains("model"));
    }

    #[tokio::test]
    async fn test_endpoint_shows_http_error_detail() {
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
        let cfg = EmbeddingConfig {
            url: format!("http://{addr}/v1"),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let err = test_endpoint(&reqwest::Client::new(), &cfg)
            .await
            .unwrap_err();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("User not found."), "{err}");
        server.await.unwrap();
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
        let cfg = EmbeddingConfig {
            enabled: true,
            url: format!("http://{addr}/v1"),
            api_key: "test-key".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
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
    }
}
