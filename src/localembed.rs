//! Local Model2Vec embeddings backed by user-supplied `.m2v` files.
//!
//! The user downloads a model or converts one with `tarpi m2v convert`; tarpi
//! never downloads models. Loaded embedders are cached per path + file
//! metadata, so repeated prompts only memory-map the model once.

use m2v::{Embedder, OpenOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// Dimensions the local backend can dispatch to.
pub const SUPPORTED_DIMS: [u32; 3] = [256, 384, 512];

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

struct CacheEntry {
    stamp: (Option<SystemTime>, u64),
    loaded: Loaded,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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
    PathBuf::from(trimmed)
}

fn read_header_dims(path: &Path) -> Result<u32, String> {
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
    Ok(u32::from_le_bytes([head[12], head[13], head[14], head[15]]))
}

/// Validate a user-supplied `.m2v` file and report its dimensions/size.
pub fn validate(raw_path: &str) -> Result<ModelInfo, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    let path = expand_path(trimmed);
    let meta = std::fs::metadata(&path).map_err(|e| format!("local embedding model: {e}"))?;
    if !meta.is_file() {
        return Err("local embedding model: not a file".to_string());
    }
    let dims = read_header_dims(&path)?;
    if !SUPPORTED_DIMS.contains(&dims) {
        return Err(format!(
            "unsupported local embedding dimensions: {dims} (supported: 256, 384, 512)"
        ));
    }
    // Open once to run m2v's full layout + checksum validation.
    let _ = open_embedder_unchecked(&path, dims)?;
    Ok(ModelInfo {
        dims: dims as usize,
        size: meta.len(),
    })
}

fn open_embedder_unchecked(path: &Path, dims: u32) -> Result<Loaded, String> {
    let opts = OpenOptions {
        verify_checksum: true,
        max_tokens: 256,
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

fn load_cached(raw_path: &str) -> Result<Loaded, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    let path = expand_path(trimmed);
    let meta = std::fs::metadata(&path).map_err(|e| format!("local embedding model: {e}"))?;
    if !meta.is_file() {
        return Err("local embedding model: not a file".to_string());
    }
    let stamp = (meta.modified().ok(), meta.len());
    let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if let Ok(mut map) = cache().lock() {
        if let Some(entry) = map.get(&key) {
            if entry.stamp == stamp {
                return Ok(entry.loaded.clone());
            }
        }
        let dims = read_header_dims(&path)?;
        let loaded = open_embedder_unchecked(&path, dims)?;
        map.insert(
            key,
            CacheEntry {
                stamp,
                loaded: loaded.clone(),
            },
        );
        Ok(loaded)
    } else {
        let dims = read_header_dims(&path)?;
        open_embedder_unchecked(&path, dims)
    }
}

/// Embed texts with a local `.m2v` model. Returned vectors are L2-normalized.
pub fn embed_texts(path: &str, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let loaded = load_cached(path)?;
    let mut out = Vec::with_capacity(texts.len());
    match loaded {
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
    Ok(out)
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
        let dir = std::env::temp_dir().join(format!("tarpi-localembed-{}", uuid::Uuid::new_v4()));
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
        let dir =
            std::env::temp_dir().join(format!("tarpi-localembed-bad-{}", uuid::Uuid::new_v4()));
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

    #[test]
    fn cache_reloads_when_path_file_changes() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-localembed-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.m2v");
        write_m2v(&path, 256);
        let a = embed_texts(path.to_str().unwrap(), &["hello"]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        write_m2v(&path, 256);
        let b = embed_texts(path.to_str().unwrap(), &["hello"]).unwrap();
        assert_eq!(a[0].len(), b[0].len());
        let _ = std::fs::remove_dir_all(dir);
    }
}
