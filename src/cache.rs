//! Shared cache/fingerprint helpers for the store modules.
//!
//! Each store used to keep its own `OnceLock<Mutex<...>>` and duplicate the
//! stat-based fingerprint walk. [`CacheSlot`], [`CacheMap`], [`file_fingerprint`]
//! and [`dir_fingerprint`] replace those copies; callers include the
//! [`StorageRoot::key`](crate::config::StorageRoot::key) in the cache key so
//! roots never share entries.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// `(size, mtime-nanos)` metadata fingerprint of one file (`None`: missing).
pub fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// Sorted metadata fingerprints of every file with `ext` in `dir`.
pub fn dir_fingerprint(dir: &Path, ext: &str) -> Option<Vec<(String, u64, u128)>> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut out: Vec<(String, u64, u128)> = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some(ext) {
            continue;
        }
        let Some((len, mtime)) = file_fingerprint(&path) else {
            continue;
        };
        out.push((
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            len,
            mtime,
        ));
    }
    out.sort();
    Some(out)
}

/// One cached value guarded by a key and a metadata fingerprint.
pub struct CacheSlot<K, V> {
    cell: OnceLock<Mutex<Option<(K, V)>>>,
}

impl<K, V> Default for CacheSlot<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> CacheSlot<K, V> {
    pub const fn new() -> CacheSlot<K, V> {
        CacheSlot {
            cell: OnceLock::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(K, V)>> {
        self.cell
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

impl<K: PartialEq, V: Clone> CacheSlot<K, V> {
    pub fn get(&self, key: &K) -> Option<V> {
        let guard = self.lock();
        match guard.as_ref() {
            Some((k, v)) if k == key => Some(v.clone()),
            _ => None,
        }
    }

    pub fn set(&self, key: K, value: V) {
        *self.lock() = Some((key, value));
    }
}

/// A keyed cache map (for per-file caches such as lorebooks).
pub struct CacheMap<K, V> {
    cell: OnceLock<Mutex<HashMap<K, V>>>,
}

impl<K, V> Default for CacheMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> CacheMap<K, V> {
    pub const fn new() -> CacheMap<K, V> {
        CacheMap {
            cell: OnceLock::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
        self.cell
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

impl<K: std::hash::Hash + Eq, V: Clone> CacheMap<K, V> {
    pub fn get(&self, key: &K) -> Option<V> {
        self.lock().get(key).cloned()
    }

    pub fn insert(&self, key: K, value: V) {
        self.lock().insert(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_slot_replaces_by_key_and_clones_values() {
        let slot: CacheSlot<String, Vec<u8>> = CacheSlot::new();
        assert!(slot.get(&"a".to_string()).is_none());
        slot.set("a".into(), vec![1, 2]);
        assert_eq!(slot.get(&"a".into()), Some(vec![1, 2]));
        assert!(slot.get(&"b".into()).is_none());
        slot.set("b".into(), vec![3]);
        assert!(slot.get(&"a".into()).is_none());
        assert_eq!(slot.get(&"b".into()), Some(vec![3]));
    }

    #[test]
    fn cache_map_and_fingerprints_record_changes() {
        let dir = std::env::temp_dir().join(format!("tarpi-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.txt");
        std::fs::write(&path, b"one").unwrap();
        let f1 = file_fingerprint(&path).unwrap();
        assert!(file_fingerprint(&dir.join("missing")).is_none());
        let d1 = dir_fingerprint(&dir, "txt").unwrap();
        assert_eq!(d1.len(), 1);
        std::fs::write(&path, b"two-longer").unwrap();
        let f2 = file_fingerprint(&path).unwrap();
        assert!(f1 != f2 || d1 != dir_fingerprint(&dir, "txt").unwrap());
        let map: CacheMap<String, u32> = CacheMap::new();
        map.insert("k".into(), 7);
        assert_eq!(map.get(&"k".into()), Some(7));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
