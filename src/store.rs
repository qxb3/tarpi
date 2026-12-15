//! Shared storage primitives.
//!
//! tarpi keeps several small stores (personas, system prompts, presets,
//! lorebooks, characters), each with its own file format and id rule. The
//! pieces they all need live here so an atomicity or path-traversal fix lands
//! in one place instead of four:
//!
//! * [`write_atomic`] — a temporary file next to the target, then a rename,
//!   creating folders as needed and optionally stamping an mtime. Every store
//!   writes through it.
//! * [`valid_id_strict`] / [`valid_id_path`] — the two id rules: plain ids
//!   (`[A-Za-z0-9_-]`, ≤ 80) vs. sync-friendly file names (no path separators,
//!   no control characters, no leading dot).
//! * [`slug`] — a file-name-friendly id from a display name.
//! * [`unique_seq`] / [`unique_random`] — the two ways to pick an id no store
//!   already holds (`base`, `base-2`, … vs. `base-1a2b3c`).
//! * [`Store`] — a directory of `<id>.<ext>` files, listed, loaded and saved
//!   through one generic path.
//!
//! The per-store modules keep their on-disk formats and their caches; they
//! only stop re-deriving these rules.

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// The longest id any store accepts (characters).
pub const MAX_ID: usize = 150;

/// The longest id [`valid_id_strict`] accepts.
pub const MAX_STRICT_ID: usize = 80;

// ------------------------------------------------------------- atomic write

/// Write `bytes` to `path` without ever leaving a half-written file there:
/// a temporary file next to it, then a rename, creating folders as needed.
/// `mtime` (ms since the epoch), when given, is set on the new file so
/// "latest" means the same on every device.
pub fn write_atomic(path: &Path, bytes: &[u8], mtime: Option<u64>) -> Result<()> {
    write_atomic_suffixed(path, bytes, mtime, "tmp")
}

/// [`write_atomic`] with a caller-chosen temporary-file suffix. The sync
/// scanner uses `tmp-sync` so it can recognise (and skip) its own in-flight
/// files; every other store uses the default `tmp`.
pub fn write_atomic_suffixed(
    path: &Path,
    bytes: &[u8],
    mtime: Option<u64>,
    suffix: &str,
) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let tmp = path.with_file_name(format!("{name}.{suffix}"));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    if let Some(ms) = mtime {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(ms));
        }
    }
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

// ------------------------------------------------------------------ id rules

/// Plain ids: non-empty, at most [`MAX_STRICT_ID`] characters, and only
/// `[A-Za-z0-9_-]`. Used where the id is a short, user-visible handle
/// (persona and system-prompt file names).
pub fn valid_id_strict(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_STRICT_ID
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Sync-friendly ids: non-empty, at most [`MAX_ID`] characters, no leading
/// dot, and no `/`, `\`, `:` or control character — so a name a file (or a
/// synced peer) can have is fine, spaces and dots included, but it cannot
/// reach outside its folder or hide.
pub fn valid_id_path(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && !id.starts_with('.')
        && !id.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}

/// A file-name-friendly id made from a display name: lowercased ASCII
/// alphanumerics, runs of anything else collapsed to one `-`, trimmed, and
/// capped at `max_len` characters. `fallback` is returned when nothing is
/// left (a name that is all punctuation or non-ASCII).
pub fn slug(name: &str, fallback: &str, max_len: usize) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(max_len).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

// -------------------------------------------------------------- unique ids

/// `base`, or `base-2`, `base-3`, … — the first candidate `taken` says is
/// free. `reserved` names are never handed out (a built-in id a file must not
/// shadow). Returns `base` when even `base` is free and not reserved.
pub fn unique_seq<F>(base: &str, reserved: &[&str], taken: F) -> String
where
    F: Fn(&str) -> bool,
{
    let is_taken = |id: &str| reserved.contains(&id) || taken(id);
    if !is_taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !is_taken(id))
        .expect("an unbounded counter always finds a free id")
}

/// `base` plus six random hex characters (`dragons-3fa9c1`) — an id two
/// devices that each make an item with the same name (see `tarpi connect`)
/// will not collide on. Retries until `taken` says the id is free.
pub fn unique_random<F>(base: &str, taken: F) -> String
where
    F: Fn(&str) -> bool,
{
    loop {
        let rnd = uuid::Uuid::new_v4().simple().to_string();
        let id = format!("{base}-{}", &rnd[..6]);
        if !taken(&id) {
            return id;
        }
    }
}

// ------------------------------------------------------------- generic store

/// How a [`Store`] serializes an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Yaml,
    Json,
}

impl Format {
    fn encode<T: Serialize>(self, item: &T) -> Result<Vec<u8>> {
        match self {
            Format::Yaml => Ok(serde_yaml::to_string(item).context("encoding")?.into_bytes()),
            Format::Json => {
                let mut text = serde_json::to_string_pretty(item).context("encoding")?;
                text.push('\n');
                Ok(text.into_bytes())
            }
        }
    }

    fn decode<T: DeserializeOwned>(self, bytes: &[u8]) -> Option<T> {
        match self {
            Format::Yaml => serde_yaml::from_slice(bytes).ok(),
            Format::Json => serde_json::from_slice(bytes).ok(),
        }
    }
}

/// Which id rule a [`Store`] enforces on file names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IdRule {
    /// [`valid_id_strict`].
    Strict,
    /// [`valid_id_path`].
    Path,
}

/// A directory of `<id>.<ext>` files. One type serves the file-per-item
/// stores (personas, presets, lorebooks); the single-file and line-oriented
/// stores (system prompts) use its primitives but keep their own layout.
#[derive(Clone, Debug)]
pub struct Store {
    pub dir: PathBuf,
    pub ext: &'static str,
    pub format: Format,
    pub id_rule: IdRule,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>, ext: &'static str, format: Format, id_rule: IdRule) -> Store {
        Store {
            dir: dir.into(),
            ext,
            format,
            id_rule,
        }
    }

    /// Whether `id` is a legal file name under this store's rule.
    pub fn valid_id(&self, id: &str) -> bool {
        match self.id_rule {
            IdRule::Strict => valid_id_strict(id),
            IdRule::Path => valid_id_path(id),
        }
    }

    /// The file of `id`, or an error when the id is not legal.
    pub fn path_of(&self, id: &str) -> Result<PathBuf> {
        if !self.valid_id(id) {
            anyhow::bail!("bad file name '{id}'");
        }
        Ok(self.dir.join(format!("{id}.{}", self.ext)))
    }

    /// Every file with this store's extension, as `(id, item)`. A file whose
    /// id is illegal or whose body does not parse is skipped, so one bad file
    /// never hides its neighbours.
    pub fn load_all<T: DeserializeOwned>(&self) -> Vec<(String, T)> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in rd.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some(self.ext) {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|x| x.to_str()).map(str::to_string) else {
                continue;
            };
            if !self.valid_id(&id) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if let Some(item) = self.format.decode::<T>(&bytes) {
                out.push((id, item));
            }
        }
        out
    }

    /// Write `item` as `id` (creating the folder if needed).
    pub fn save<T: Serialize>(&self, id: &str, item: &T) -> Result<()> {
        let path = self.path_of(id)?;
        let bytes = self.format.encode(item)?;
        write_atomic(&path, &bytes, None)
    }

    /// Delete `id`'s file (nothing happens when it is already gone).
    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.path_of(id)?;
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("deleting {}", path.display()))?;
        }
        Ok(())
    }

    /// `base` or `base-N`, whichever file does not exist yet.
    pub fn unique_seq(&self, base: &str, reserved: &[&str]) -> String {
        unique_seq(base, reserved, |id| self.path_of(id).map(|p| p.exists()).unwrap_or(true))
    }

    /// `base` plus random hex, whichever file does not exist yet.
    pub fn unique_random(&self, base: &str) -> String {
        unique_random(base, |id| self.path_of(id).map(|p| p.exists()).unwrap_or(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Item {
        name: String,
        n: i64,
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tarpi-store-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn slug_rules() {
        assert_eq!(slug("Alice Smith", "persona", 40), "alice-smith");
        assert_eq!(slug("  ...  ", "persona", 40), "persona");
        assert_eq!(slug("a".repeat(60).as_str(), "x", 40).len(), 40);
        assert_eq!(slug("Hello,  World!", "x", 40), "hello-world");
        assert_eq!(slug("東京", "lorebook", 40), "lorebook");
    }

    #[test]
    fn id_rules() {
        assert!(valid_id_strict("alice"));
        assert!(valid_id_strict("alice-2_x"));
        assert!(!valid_id_strict(""));
        assert!(!valid_id_strict("a b"));
        assert!(!valid_id_strict("a/b"));
        assert!(!valid_id_strict(&"a".repeat(81)));
        assert!(valid_id_path("My Book.v1"));
        assert!(!valid_id_path(".hidden"));
        assert!(!valid_id_path("a/b"));
        assert!(!valid_id_path("a\\b"));
        assert!(!valid_id_path("a:b"));
        assert!(!valid_id_path(&"a".repeat(MAX_ID + 1)));
    }

    #[test]
    fn unique_seq_skips_taken_and_reserved() {
        let taken = |id: &str| matches!(id, "a" | "a-2");
        assert_eq!(unique_seq("a", &[], taken), "a-3");
        assert_eq!(unique_seq("b", &[], taken), "b");
        assert_eq!(unique_seq("none", &["none"], |_| false), "none-2");
    }

    #[test]
    fn unique_random_avoids_taken() {
        let taken = std::cell::RefCell::new(std::collections::HashSet::new());
        let id = unique_random("book", |i| {
            let mut t = taken.borrow_mut();
            if t.contains(i) {
                return true;
            }
            t.insert(i.to_string());
            false
        });
        assert!(id.starts_with("book-"));
        assert_eq!(id.len(), "book-".len() + 6);
    }

    #[test]
    fn store_round_trips_yaml() {
        let dir = tmpdir("yaml");
        let s = Store::new(&dir, "yaml", Format::Yaml, IdRule::Strict);
        let item = Item { name: "A".into(), n: 3 };
        s.save("a", &item).unwrap();
        let all = s.load_all::<Item>();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "a");
        assert_eq!(all[0].1, item);
        s.delete("a").unwrap();
        assert!(s.load_all::<Item>().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn store_round_trips_json_and_skips_bad_files() {
        let dir = tmpdir("json");
        let s = Store::new(&dir, "json", Format::Json, IdRule::Strict);
        let item = Item { name: "B".into(), n: 7 };
        s.save("b", &item).unwrap();
        // A junk file with the right extension is skipped, not fatal.
        std::fs::write(dir.join("broken.json"), b"{ not json").unwrap();
        // A file with an illegal id is skipped too.
        std::fs::write(dir.join("bad name.json"), b"{}").unwrap();
        let all = s.load_all::<Item>();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "b");
        assert_eq!(all[0].1, item);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn store_unique_seq_and_random() {
        let dir = tmpdir("uniq");
        let s = Store::new(&dir, "json", Format::Json, IdRule::Strict);
        let item = Item { name: "x".into(), n: 1 };
        s.save("a", &item).unwrap();
        assert_eq!(s.unique_seq("a", &[]), "a-2");
        assert_eq!(s.unique_seq("b", &[]), "b");
        let r = s.unique_random("a");
        assert!(r.starts_with("a-"));
        assert_ne!(r, "a-2");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn path_of_rejects_traversal() {
        let s = Store::new("/tmp", "json", Format::Json, IdRule::Strict);
        assert!(s.path_of("../etc/passwd").is_err());
        let p = Store::new("/tmp", "json", Format::Json, IdRule::Path);
        assert!(p.path_of("../x").is_err());
        assert!(p.path_of("ok.name").is_ok());
    }

    #[test]
    fn write_atomic_replaces_existing() {
        let dir = tmpdir("atomic");
        let path = dir.join("f.txt");
        std::fs::write(&path, b"old").unwrap();
        write_atomic(&path, b"new", None).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // No temp file is left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
