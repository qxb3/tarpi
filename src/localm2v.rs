//! Local Model2Vec embeddings backed by user-supplied `.m2v` files.
//!
//! The user supplies a pre-packed `.m2v` model file; tarpi
//! never downloads models. Loaded embedders are cached per path + file
//! metadata, so repeated prompts only memory-map the model once.

use m2v::{Embedder, OpenOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Dimensions the local backend can dispatch to.
pub const SUPPORTED_DIMS: [u32; 3] = [256, 384, 512];
/// Maximum tokens pooled per input by the local Model2Vec runtime.
pub const MAX_TOKENS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub dims: usize,
    pub size: u64,
}

#[derive(Clone)]
enum Loaded {
    D256(Arc<Embedder<256>>),
    D384(Arc<Embedder<384>>),
    D512(Arc<Embedder<512>>),
}

/// A resolved, memory-mapped local model. Cloning is cheap (Arc clones).
#[derive(Clone)]
pub struct ModelHandle {
    loaded: Loaded,
    checked_at: Instant,
    version: u64,
    stamp: Stamp,
    header_crc: u32,
    canonical: PathBuf,
}

impl ModelHandle {
    /// Content/identity version for cache scoping. Changes when the file is
    /// replaced (canonical path, stamp, size).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Canonical path of the resolved model file.
    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    pub fn embed_vecs(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        let mut out = Vec::with_capacity(texts.len());
        match &self.loaded {
            Loaded::D256(e) => {
                for text in texts {
                    let mut v = [0f32; 256];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
            Loaded::D384(e) => {
                for text in texts {
                    let mut v = [0f32; 384];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
            Loaded::D512(e) => {
                for text in texts {
                    let mut v = [0f32; 512];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
        }
        out
    }

    /// Embed directly into shared slices, avoiding an intermediate
    /// `Vec<Vec<f32>>` copy in the prompt caching path.
    pub fn embed_arcs(&self, texts: &[&str]) -> Vec<Arc<[f32]>> {
        let mut out = Vec::with_capacity(texts.len());
        match &self.loaded {
            Loaded::D256(e) => {
                for text in texts {
                    let mut v = [0f32; 256];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
            Loaded::D384(e) => {
                for text in texts {
                    let mut v = [0f32; 384];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
            Loaded::D512(e) => {
                for text in texts {
                    let mut v = [0f32; 512];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
        }
        out
    }
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const MAX_MODELS: usize = 8;

fn cache() -> &'static Mutex<HashMap<PathBuf, ModelHandle>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ModelHandle>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn stamp_of(meta: &std::fs::Metadata) -> Stamp {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

#[derive(Clone)]
struct ValidationEntry {
    stamp: Stamp,
    result: Result<ModelInfo, String>,
}

fn validation_cache() -> &'static Mutex<HashMap<PathBuf, ValidationEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ValidationEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, ModelHandle>> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn validation_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, ValidationEntry>> {
    validation_cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn model_version(canonical: &Path, stamp: &Stamp, header_crc: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(canonical.as_os_str().as_encoded_bytes());
    eat(&header_crc.to_le_bytes());
    eat(&stamp.len.to_le_bytes());
    if let Some(m) = stamp.modified {
        if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
            eat(&d.as_nanos().to_le_bytes());
        }
    }
    #[cfg(unix)]
    {
        eat(&stamp.dev.to_le_bytes());
        eat(&stamp.ino.to_le_bytes());
    }
    h
}

fn insert_handle(key: PathBuf, handle: ModelHandle) {
    let mut map = cache_lock();
    if !map.contains_key(&key) && map.len() >= MAX_MODELS {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, h)| h.checked_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, handle);
}

fn set_validation_error(canonical: &Path, stamp: Stamp, err: String) {
    let mut map = validation_lock();
    if map.len() >= 64 {
        map.clear();
    }
    map.insert(
        canonical.to_path_buf(),
        ValidationEntry {
            stamp,
            result: Err(err),
        },
    );
}
/// Expand a leading `~/` (or bare `~`) to the user's home directory.
pub fn expand_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    if cfg!(windows) {
        if let Some(rest) = trimmed.strip_prefix("~\\") {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        }
    }
    PathBuf::from(trimmed)
}

/// Read the 64-byte `.m2v` header, returning `(dims, stored_crc32)`.
fn read_header(path: &Path) -> Result<(u32, u32), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("local embedding model: {e}"))?;
    let mut head = [0u8; 64];
    file.read_exact(&mut head)
        .map_err(|e| format!("invalid .m2v model: {e}"))?;
    if head[0..8] != m2v::format::MAGIC {
        return Err("invalid .m2v model: bad magic".to_string());
    }
    let version = u16::from_le_bytes([head[8], head[9]]);
    if version != m2v::format::VERSION_V1 {
        return Err(format!("unsupported .m2v format version: {version}"));
    }
    Ok((
        u32::from_le_bytes([head[12], head[13], head[14], head[15]]),
        u32::from_le_bytes([head[28], head[29], head[30], head[31]]),
    ))
}

/// Cheap, cached header/metadata check for a user-supplied `.m2v` file.
///
/// Full layout and CRC checksum validation is deliberately left to the
/// one-time model load ([`resolve`] / [`embed_texts`] / calibration), so the
/// UI can refresh status without re-reading a whole model on every edit.
pub fn validate(raw_path: &str) -> Result<ModelInfo, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    let path = expand_path(trimmed);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) => {
            cache_lock().remove(&path);
            return Err(format!("local embedding model: {e}"));
        }
    };
    if !meta.is_file() {
        cache_lock().remove(&path);
        return Err("local embedding model: not a file".to_string());
    }
    let stamp = stamp_of(&meta);
    let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    {
        let map = validation_lock();
        if let Some(entry) = map.get(&key) {
            if entry.stamp == stamp {
                return entry.result.clone();
            }
        }
    }
    // A changed file must not keep serving the old mmap within its refresh TTL,
    // even if the handle was cached under a different spelling/alias of the path.
    {
        let mut map = cache_lock();
        map.retain(|_, h| h.canonical != key || h.stamp == stamp);
    }
    let result = read_header(&path).and_then(|(dims, _)| {
        if !SUPPORTED_DIMS.contains(&dims) {
            return Err(format!(
                "unsupported local embedding dimensions: {dims} (supported: 256, 384, 512)"
            ));
        }
        Ok(ModelInfo {
            dims: dims as usize,
            size: meta.len(),
        })
    });
    if result.is_err() {
        let mut map = cache_lock();
        map.retain(|_, h| h.canonical != key);
    }
    {
        let mut map = validation_lock();
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(
            key,
            ValidationEntry {
                stamp,
                result: result.clone(),
            },
        );
    }
    result
}

fn open_embedder_unchecked(path: &Path, dims: u32) -> Result<Loaded, String> {
    let opts = OpenOptions {
        verify_checksum: true,
        max_tokens: MAX_TOKENS,
    };
    let loaded = match dims {
        256 => Loaded::D256(Arc::new(
            Embedder::<256>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        384 => Loaded::D384(Arc::new(
            Embedder::<384>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        512 => Loaded::D512(Arc::new(
            Embedder::<512>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        other => return Err(format!("unsupported local embedding dimensions: {other}")),
    };
    Ok(loaded)
}

fn normalized_path(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    Ok(expand_path(trimmed))
}

fn fresh_cached(path: &Path) -> Option<ModelHandle> {
    let map = cache_lock();
    map.get(path)
        .filter(|h| h.checked_at.elapsed() < REFRESH_INTERVAL)
        .cloned()
}

fn load_blocking(path: PathBuf) -> Result<ModelHandle, String> {
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) => {
            cache_lock().remove(&path);
            return Err(format!("local embedding model: {e}"));
        }
    };
    if !meta.is_file() {
        cache_lock().remove(&path);
        return Err("local embedding model: not a file".to_string());
    }
    let stamp = stamp_of(&meta);
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let (dims, header_crc) = match read_header(&path) {
        Ok(header) => header,
        Err(e) => {
            cache_lock().retain(|_, h| h.canonical != canonical);
            set_validation_error(&canonical, stamp, e.clone());
            return Err(e);
        }
    };
    let previous = {
        let map = cache_lock();
        map.get(&path).or_else(|| map.get(&canonical)).cloned()
    };
    if let Some(prev) = previous {
        if prev.stamp == stamp && prev.canonical == canonical && prev.header_crc == header_crc {
            let handle = ModelHandle {
                checked_at: Instant::now(),
                ..prev
            };
            insert_handle(path, handle.clone());
            return Ok(handle);
        }
        // Drop stale handles cached under other path spellings for this file.
        cache_lock().retain(|_, h| h.canonical != canonical);
    }
    let result = open_embedder_unchecked(&path, dims).map(|loaded| {
        let version = model_version(&canonical, &stamp, header_crc);
        ModelHandle {
            loaded,
            checked_at: Instant::now(),
            version,
            stamp,
            header_crc,
            canonical: canonical.clone(),
        }
    });
    match result {
        Ok(handle) => {
            insert_handle(path, handle.clone());
            Ok(handle)
        }
        Err(e) => {
            // Forget any previously cached model for this path and surface the
            // full-load error in the UI's cached validation status too.
            cache_lock().retain(|_, h| h.canonical != canonical);
            set_validation_error(&canonical, stamp, e.clone());
            Err(e)
        }
    }
}

/// Resolve a local model handle for async callers.
///
/// Cache hits are a cheap map lookup with no filesystem access. On a cold
/// cache (or once per [`REFRESH_INTERVAL`]) the metadata/layout/checksum work
/// runs on a blocking worker; the returned handle embeds purely in memory.
pub async fn resolve(raw_path: &str) -> Result<ModelHandle, String> {
    let path = normalized_path(raw_path)?;
    if let Some(handle) = fresh_cached(&path) {
        return Ok(handle);
    }
    tokio::task::spawn_blocking(move || load_blocking(path))
        .await
        .map_err(|e| format!("local embedding task: {e}"))?
}

/// Embed texts with a local `.m2v` model. Returned vectors are L2-normalized.
#[cfg(test)]
pub fn embed_texts(path: &str, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let path = normalized_path(path)?;
    let handle = load_blocking(path)?;
    Ok(handle.embed_vecs(texts))
}

#[cfg(test)]
pub(crate) fn write_test_model(path: &Path, dims: usize) {
    use m2v::format::{fnv1a_64, VocabSlot, FLAG_LOWERCASE, FLAG_WORDPIECE, MAGIC, VERSION_V1};
    let tokens = ["hello", "world", "foo", "bar"];
    let vocab_size = tokens.len();
    let table_cap = (vocab_size * 2).next_power_of_two();
    let mut strings = Vec::new();
    let mut slots = vec![
        VocabSlot {
            hash: 0,
            str_offset: 0,
            str_len: 0,
            token_id: 0
        };
        table_cap
    ];
    let mask = table_cap - 1;
    for (tid, tok) in tokens.iter().enumerate() {
        let off = strings.len() as u32;
        strings.extend_from_slice(tok.as_bytes());
        let hash = fnv1a_64(tok.as_bytes());
        let mut i = (hash as usize) & mask;
        while slots[i].hash != 0 {
            i = (i + 1) & mask;
        }
        slots[i] = VocabSlot {
            hash,
            str_offset: off,
            str_len: tok.len() as u16,
            token_id: tid as u16,
        };
    }
    let vocab_offset = 64u64;
    let strings_offset = vocab_offset + (table_cap * 16) as u64;
    let scales_offset = (strings_offset + strings.len() as u64 + 3) & !3;
    let weights_offset = (scales_offset + (vocab_size * 4) as u64 + 31) & !31;
    let total = weights_offset as usize + vocab_size * dims;
    let mut buf = vec![0u8; total];
    for (i, slot) in slots.iter().enumerate() {
        let off = 64 + i * 16;
        buf[off..off + 8].copy_from_slice(&slot.hash.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&slot.str_offset.to_le_bytes());
        buf[off + 12..off + 14].copy_from_slice(&slot.str_len.to_le_bytes());
        buf[off + 14..off + 16].copy_from_slice(&slot.token_id.to_le_bytes());
    }
    buf[strings_offset as usize..strings_offset as usize + strings.len()].copy_from_slice(&strings);
    for i in 0..vocab_size {
        let off = scales_offset as usize + i * 4;
        buf[off..off + 4].copy_from_slice(&1.0f32.to_le_bytes());
    }
    for i in 0..vocab_size {
        let off = weights_offset as usize + i * dims;
        buf[off] = ((i as i8 + 1) * 10) as u8;
    }
    let flags = FLAG_LOWERCASE | FLAG_WORDPIECE;
    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(&MAGIC);
    header.extend_from_slice(&VERSION_V1.to_le_bytes());
    header.extend_from_slice(&flags.to_le_bytes());
    header.extend_from_slice(&(dims as u32).to_le_bytes());
    header.extend_from_slice(&(vocab_size as u32).to_le_bytes());
    header.extend_from_slice(&(table_cap as u32).to_le_bytes());
    header.extend_from_slice(&u32::MAX.to_le_bytes());
    let crc = crc32fast::hash(&buf[64..]);
    header.extend_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(&vocab_offset.to_le_bytes());
    header.extend_from_slice(&strings_offset.to_le_bytes());
    header.extend_from_slice(&scales_offset.to_le_bytes());
    header.extend_from_slice(&weights_offset.to_le_bytes());
    buf[..64].copy_from_slice(&header);
    std::fs::write(path, buf).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_m2v(path: &Path, dims: usize) {
        // Build a tiny valid .m2v v1 file using the public format fields.
        use m2v::format::{fnv1a_64, VocabSlot, FLAG_LOWERCASE, FLAG_WORDPIECE, MAGIC, VERSION_V1};
        let tokens = ["hello", "world", "foo", "bar"];
        let vocab_size = tokens.len();
        let table_cap = (vocab_size * 2).next_power_of_two();
        let mut strings = Vec::new();
        let mut slots = vec![
            VocabSlot {
                hash: 0,
                str_offset: 0,
                str_len: 0,
                token_id: 0
            };
            table_cap
        ];
        let mask = table_cap - 1;
        for (tid, tok) in tokens.iter().enumerate() {
            let off = strings.len() as u32;
            strings.extend_from_slice(tok.as_bytes());
            let h = fnv1a_64(tok.as_bytes());
            let mut i = (h as usize) & mask;
            while slots[i].hash != 0 {
                i = (i + 1) & mask;
            }
            slots[i] = VocabSlot {
                hash: h,
                str_offset: off,
                str_len: tok.len() as u16,
                token_id: tid as u16,
            };
        }
        let vocab_offset = 64u64;
        let strings_offset = vocab_offset + (table_cap * 16) as u64;
        let scales_offset = (strings_offset + strings.len() as u64 + 3) & !3;
        let weights_offset = (scales_offset + (vocab_size * 4) as u64 + 31) & !31;
        let total = weights_offset as usize + vocab_size * dims;
        let mut buf = vec![0u8; total];
        for (i, slot) in slots.iter().enumerate() {
            let off = 64 + i * 16;
            buf[off..off + 8].copy_from_slice(&slot.hash.to_le_bytes());
            buf[off + 8..off + 12].copy_from_slice(&slot.str_offset.to_le_bytes());
            buf[off + 12..off + 14].copy_from_slice(&slot.str_len.to_le_bytes());
            buf[off + 14..off + 16].copy_from_slice(&slot.token_id.to_le_bytes());
        }
        buf[strings_offset as usize..strings_offset as usize + strings.len()]
            .copy_from_slice(&strings);
        for i in 0..vocab_size {
            let off = scales_offset as usize + i * 4;
            buf[off..off + 4].copy_from_slice(&1.0f32.to_le_bytes());
        }
        for i in 0..vocab_size {
            let off = weights_offset as usize + i * dims;
            buf[off] = ((i as i8 + 1) * 10) as u8;
        }
        for b in &mut buf[weights_offset as usize..] {
            if *b == 0 {
                *b = 0;
            }
        }
        let flags = FLAG_LOWERCASE | FLAG_WORDPIECE;
        let mut header = Vec::with_capacity(64);
        header.extend_from_slice(&MAGIC);
        header.extend_from_slice(&VERSION_V1.to_le_bytes());
        header.extend_from_slice(&flags.to_le_bytes());
        header.extend_from_slice(&(dims as u32).to_le_bytes());
        header.extend_from_slice(&(vocab_size as u32).to_le_bytes());
        header.extend_from_slice(&(table_cap as u32).to_le_bytes());
        header.extend_from_slice(&u32::MAX.to_le_bytes());
        let crc = crc32fast::hash(&buf[64..]);
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&vocab_offset.to_le_bytes());
        header.extend_from_slice(&strings_offset.to_le_bytes());
        header.extend_from_slice(&scales_offset.to_le_bytes());
        header.extend_from_slice(&weights_offset.to_le_bytes());
        assert_eq!(header.len(), 64);
        buf[..64].copy_from_slice(&header);
        std::fs::write(path, buf).unwrap();
    }

    #[test]
    fn expand_path_handles_home_and_plain_paths() {
        assert_eq!(expand_path("/tmp/a"), PathBuf::from("/tmp/a"));
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_path("~/models/a.m2v"), home.join("models/a.m2v"));
        assert_eq!(expand_path("~"), home);
    }

    #[test]
    fn validates_and_embeds_all_supported_dims() {
        let dir = std::env::temp_dir().join(format!("tarpi-localm2v-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for dims in [256usize, 384, 512] {
            let path = dir.join(format!("m{dims}.m2v"));
            write_m2v(&path, dims);
            let info = validate(path.to_str().unwrap()).unwrap();
            assert_eq!(info.dims, dims);
            assert!(info.size > 0);
            let out = embed_texts(path.to_str().unwrap(), &["hello world", "foo"]).unwrap();
            assert_eq!(out.len(), 2);
            assert_eq!(out[0].len(), dims);
            let norm = out[0].iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-4, "norm {norm}");
            assert_eq!(
                out[0],
                embed_texts(path.to_str().unwrap(), &["hello world"]).unwrap()[0]
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reports_missing_corrupt_and_unsupported_files() {
        assert!(validate("").unwrap_err().contains("model file"));
        assert!(validate("/definitely/not/here.m2v")
            .unwrap_err()
            .contains("local embedding"));
        let dir = std::env::temp_dir().join(format!("tarpi-localm2v-bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.m2v");
        std::fs::write(&bad, b"not a model").unwrap();
        assert!(validate(bad.to_str().unwrap())
            .unwrap_err()
            .contains("invalid"));
        let path = dir.join("m64.m2v");
        write_m2v(&path, 64);
        assert!(validate(path.to_str().unwrap())
            .unwrap_err()
            .contains("unsupported local embedding dimensions: 64"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn resolve_handle_embeds_inline_and_reloads_on_change() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-localm2v-resolve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.m2v");
        write_m2v(&path, 256);
        let raw = path.to_str().unwrap();
        assert_eq!(validate(raw).unwrap().dims, 256);
        let h1 = resolve(raw).await.unwrap();
        let v1 = h1.version();
        assert_eq!(h1.canonical_path(), std::fs::canonicalize(&path).unwrap());
        let h2 = resolve(raw).await.unwrap();
        assert_eq!(h2.version(), v1, "fresh cache hit keeps the same handle");
        let arcs = h2.embed_arcs(&["hello world", "foo"]);
        assert_eq!(arcs.len(), 2);
        assert_eq!(arcs[0].len(), 256);
        assert_eq!(h2.embed_vecs(&["hello world"])[0].len(), 256);

        // Replacing the file invalidates validation and the cached handle, and
        // changes the embedding-cache-scope version. Windows cannot overwrite
        // a currently memory-mapped file, so release the old maps first there.
        #[cfg(windows)]
        {
            drop(h2);
            drop(h1);
            cache_lock().clear();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        write_m2v(&path, 384);
        assert_eq!(validate(raw).unwrap().dims, 384);
        let h3 = resolve(raw).await.unwrap();
        assert_ne!(h3.version(), v1);
        assert_eq!(h3.embed_vecs(&["hello world"])[0].len(), 384);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn corrupt_payload_fails_once_on_load_and_reports_in_validate() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-localm2v-corrupt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.m2v");
        write_m2v(&path, 256);
        let raw = path.to_str().unwrap();
        assert!(validate(raw).is_ok());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();
        // Header/stat validation stays cheap; the full CRC check happens on load.
        assert!(validate(raw).is_ok());
        let load_err = match resolve(raw).await {
            Ok(_) => panic!("corrupt model should fail to load"),
            Err(e) => e,
        };
        assert!(load_err.contains("local embedding model"), "{load_err}");
        assert_eq!(validate(raw).unwrap_err(), load_err);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn validate_through_canonical_path_invalidates_cached_alias_handle() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-localm2v-alias-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.m2v");
        write_m2v(&path, 256);
        let alias = dir.join(".").join("m.m2v");
        let h1 = resolve(alias.to_str().unwrap()).await.unwrap();
        assert_eq!(h1.embed_vecs(&["hello"])[0].len(), 256);
        #[cfg(windows)]
        {
            drop(h1);
            cache_lock().clear();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        write_m2v(&path, 384);
        assert_eq!(validate(path.to_str().unwrap()).unwrap().dims, 384);
        let h2 = resolve(alias.to_str().unwrap()).await.unwrap();
        assert_eq!(h2.embed_vecs(&["hello"])[0].len(), 384);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cache_reloads_when_path_file_changes() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-localm2v-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.m2v");
        write_m2v(&path, 256);
        let a = embed_texts(path.to_str().unwrap(), &["hello"]).unwrap();
        // Windows cannot overwrite a currently memory-mapped file.
        #[cfg(windows)]
        cache_lock().clear();
        std::thread::sleep(std::time::Duration::from_millis(10));
        write_m2v(&path, 256);
        let b = embed_texts(path.to_str().unwrap(), &["hello"]).unwrap();
        assert_eq!(a[0].len(), b[0].len());
        let _ = std::fs::remove_dir_all(dir);
    }
}
