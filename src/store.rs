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
//!
//! **Async store I/O contract.** Every off-thread write picks one of three
//! lanes, by ownership:
//!
//! * [`crate::services::WriterHandle`] — one serialized actor per file path.
//!   Whole-file saves publish a snapshot and wait for its acknowledgement
//!   (`write_bytes_and_flush` / `write_snapshot_and_flush`); the actor keeps
//!   the last snapshot on failure and refuses to overwrite a hand edit
//!   (`FlushError::Failed(StorageError::Conflict(_))`). Use this for saves of
//!   files the screen owns (api.yaml, formatting.yaml, presets, cards, chats,
//!   config, history).
//! * [`crate::services::StoreWorker`] — one FIFO blocking thread per store
//!   name for serialized directory or read-modify-write transitions
//!   (`Store::mutate_async`, `LineStore::mutate_async`,
//!   `SingleFileStore::mutate_async`). Errors cross the worker boundary as
//!   [`StorageError`], never as flattened strings.
//! * `spawn_blocking` on a [`crate::services::Lane`] — read-only listing,
//!   parsing, probing or import preparation that does not own a file write.
//!
//! All three return at the app boundary through `anyhow`, while the typed
//! storage error remains inspectable inside. Every atomic replacement takes
//! the process-wide write lock, so a `WriterHandle` and a `StoreWorker` that
//! meet on the same path cannot collide on the temporary file.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// The longest id any store accepts (characters).
pub const MAX_ID: usize = 150;

/// The longest id [`valid_id_strict`] accepts.
pub const MAX_STRICT_ID: usize = 80;

// ------------------------------------------------------------- atomic write

/// Serializes atomic replacements process-wide so two writers targeting the
/// same path never collide on the temporary file name.
static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    // Unique per write: the process-wide lock only serializes threads in this
    // process, so two tarpi processes writing the same file must not share a
    // staging path and clobber each other before the rename. Keep the temp
    // name ending in the caller's suffix (`.tmp` / `.tmp-sync`) so sync
    // scanners keep recognising and skipping in-flight files.
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let tmp = path.with_file_name(format!("{name}.{unique}.{suffix}"));
    let existing_perms = std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.permissions());
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("writing {}", tmp.display()));
    }
    if let Some(ms) = mtime {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(ms));
        }
    }
    // Replacing a file must not weaken its permissions (e.g. a 0600 api.yaml
    // with keys becoming 0644 under the default umask).
    if let Some(perms) = existing_perms {
        if let Err(e) = std::fs::set_permissions(&tmp, perms) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("setting permissions on {}", tmp.display()));
        }
    }
    // On Windows a rename over an existing file can briefly fail with
    // access-denied / sharing-violation while another thread or a scanner
    // still has the destination open; retry for a short while.
    let mut attempts = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => break,
            Err(e)
                if cfg!(windows) && attempts < 40 && matches!(e.raw_os_error(), Some(5 | 32)) =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| format!("writing {}", path.display()));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------- typed error boundary

/// The typed error boundary shared by storage operations and worker hops.
/// App-level callers may still wrap it in `anyhow`, but the error kind is not
/// flattened to a `String` at the worker boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    InvalidId(String),
    TooLarge {
        id: String,
        max: u64,
    },
    Io {
        path: Option<String>,
        message: String,
    },
    Decode(String),
    Encode(String),
    WorkerUnavailable(String),
    WorkerPanicked(String),
    Conflict(String),
}

impl StorageError {
    pub fn from_anyhow(e: anyhow::Error) -> StorageError {
        match e.downcast::<StorageError>() {
            Ok(inner) => inner,
            Err(e) => StorageError::Io {
                path: None,
                message: format!("{e:#}"),
            },
        }
    }

    pub fn io(path: &Path, e: &std::io::Error) -> StorageError {
        StorageError::Io {
            path: Some(path.display().to_string()),
            message: format!("{e:#}"),
        }
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::InvalidId(id) => write!(f, "bad file name '{id}'"),
            StorageError::TooLarge { id, max } => {
                write!(f, "{id}: file is larger than {max} bytes")
            }
            StorageError::Io {
                path: Some(p),
                message,
            } => write!(f, "{p}: {message}"),
            StorageError::Io {
                path: None,
                message,
            } => write!(f, "{message}"),
            StorageError::Decode(m) => write!(f, "{m}"),
            StorageError::Encode(m) => write!(f, "{m}"),
            StorageError::WorkerUnavailable(name) => {
                write!(f, "{name} store is unavailable")
            }
            StorageError::WorkerPanicked(name) => write!(f, "{name} store job panicked"),
            StorageError::Conflict(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<String> for StorageError {
    fn from(message: String) -> StorageError {
        StorageError::Io {
            path: None,
            message,
        }
    }
}

// ---------------------------------------------------------- single-file store

/// A single file written whole through [`write_atomic`]. Missing or
/// whitespace-only files read as `None`; every write leaves either the old or
/// the new complete file, never a half-written one.
pub struct AtomicFile {
    path: PathBuf,
}

impl AtomicFile {
    pub fn new(path: impl Into<PathBuf>) -> AtomicFile {
        AtomicFile { path: path.into() }
    }

    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::io(&self.path, &e).into()),
        }
    }

    pub fn read_string(&self) -> Result<Option<String>> {
        Ok(self
            .read()?
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        write_atomic(&self.path, bytes, None)
    }

    pub fn write_string(&self, text: &str) -> Result<()> {
        self.write(text.as_bytes())
    }

    pub fn delete(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(StorageError::io(&self.path, &e).into()),
        }
    }
}

/// How a [`SingleFileStore<T>`] turns the whole file into an item and back.
pub trait SingleFileStored: Sized {
    fn decode(bytes: &[u8]) -> Result<Self>;
    fn encode(&self) -> Result<Vec<u8>>;
    fn max_bytes() -> Option<u64> {
        None
    }
}

/// A typed single-file store over [`AtomicFile`].
pub struct SingleFileStore<T> {
    file: AtomicFile,
    _item: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for SingleFileStore<T> {
    fn clone(&self) -> Self {
        SingleFileStore {
            file: AtomicFile::new(self.file.path.clone()),
            _item: std::marker::PhantomData,
        }
    }
}

impl<T: SingleFileStored> SingleFileStore<T> {
    pub fn new(path: impl Into<PathBuf>) -> SingleFileStore<T> {
        SingleFileStore {
            file: AtomicFile::new(path),
            _item: std::marker::PhantomData,
        }
    }

    /// `None` when there is no file yet (or it is blank).
    pub fn load(&self) -> Result<Option<T>> {
        let Some(bytes) = self.file.read()? else {
            return Ok(None);
        };
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(None);
        }
        if let Some(max) = T::max_bytes() {
            if bytes.len() as u64 > max {
                return Err(StorageError::TooLarge {
                    id: self.file.path.display().to_string(),
                    max,
                }
                .into());
            }
        }
        T::decode(&bytes)
            .map(Some)
            .map_err(|e| StorageError::Decode(format!("{e:#}")).into())
    }

    pub fn save(&self, item: &T) -> Result<()> {
        let bytes = T::encode(item).map_err(|e| StorageError::Encode(format!("{e:#}")))?;
        self.file.write(&bytes)
    }

    #[cfg(test)]
    pub fn delete(&self) -> Result<()> {
        self.file.delete()
    }

    /// Run one read-modify-write transition on a worker.
    #[cfg(test)]
    pub async fn mutate_async<R, F>(
        &self,
        worker: &crate::services::StoreWorker,
        op: F,
    ) -> Result<R>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: FnOnce(&SingleFileStore<T>) -> Result<R> + Send + 'static,
    {
        let store = self.clone();
        worker
            .run(move || op(&store).map_err(StorageError::from_anyhow))
            .await
            .map_err(anyhow::Error::from)
    }
}

// ------------------------------------------------------------ active pointer

/// The tiny `active` file a store uses to name its current item. Trims the
/// stored id; a missing or blank file means no choice.
pub struct ActivePointer {
    path: PathBuf,
}

impl ActivePointer {
    pub fn new(path: impl Into<PathBuf>) -> ActivePointer {
        ActivePointer { path: path.into() }
    }

    pub fn read(&self) -> Result<Option<String>> {
        let Some(text) = AtomicFile::new(&self.path).read_string()? else {
            return Ok(None);
        };
        let id = text.trim().to_string();
        if id.is_empty() {
            Ok(None)
        } else {
            Ok(Some(id))
        }
    }

    pub fn write(&self, id: &str) -> Result<()> {
        AtomicFile::new(&self.path).write(format!("{}\n", id.trim()).as_bytes())
    }

    pub fn clear(&self) -> Result<()> {
        AtomicFile::new(&self.path).delete()
    }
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
        && !id
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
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

/// Which id rule a [`Store`] enforces on file names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IdRule {
    /// [`valid_id_strict`].
    Strict,
    /// [`valid_id_path`].
    Path,
}

/// How a [`Store<T>`] turns an item into the bytes of its file and back.
///
/// The stores keep their own on-disk shapes (persona YAML, preset JSON with
/// preserved unknown fields, lorebook JSON in the card shape); only the
/// directory walk, id rules, size cap and atomic write are shared.
pub trait Stored: Sized {
    fn decode(id: &str, bytes: &[u8]) -> Result<Self>;
    fn encode(&self) -> Result<Vec<u8>>;
    fn id(&self) -> &str;
    /// Whether a file with this id appears in the listing (presets hide the
    /// built-in `none.json` backing store).
    fn listed(_id: &str) -> bool {
        true
    }
    /// Refuse files larger than this many bytes, when the shape has a cap.
    fn max_bytes() -> Option<u64> {
        None
    }
}

/// A directory of `<id>.<ext>` files, one generic path for loading, listing,
/// saving and deleting the items of a store.
pub struct Store<T> {
    dir: PathBuf,
    ext: &'static str,
    id_rule: IdRule,
    _item: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Store {
            dir: self.dir.clone(),
            ext: self.ext,
            id_rule: self.id_rule,
            _item: std::marker::PhantomData,
        }
    }
}

impl<T: Stored> Store<T> {
    pub fn new(dir: impl Into<PathBuf>, ext: &'static str, id_rule: IdRule) -> Store<T> {
        Store {
            dir: dir.into(),
            ext,
            id_rule,
            _item: std::marker::PhantomData,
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
            return Err(StorageError::InvalidId(id.to_string()).into());
        }
        Ok(self.dir.join(format!("{id}.{}", self.ext)))
    }

    /// The bytes [`Store::save`] would write for `item`.
    pub fn encode(&self, item: &T) -> Result<Vec<u8>> {
        T::encode(item)
    }

    /// Write already-encoded bytes as `id` atomically.
    pub fn write_bytes(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let path = self.path_of(id)?;
        write_atomic(&path, bytes, None)
    }

    /// Read the bytes of `id`'s file, enforcing the item type's size cap.
    pub fn read_bytes(&self, id: &str) -> Result<Vec<u8>> {
        let path = self.path_of(id)?;
        if let Some(max) = T::max_bytes() {
            if std::fs::metadata(&path)
                .map(|m| m.len() > max)
                .unwrap_or(false)
            {
                return Err(StorageError::TooLarge {
                    id: id.to_string(),
                    max,
                }
                .into());
            }
        }
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        if let Some(max) = T::max_bytes() {
            if bytes.len() as u64 > max {
                return Err(StorageError::TooLarge {
                    id: id.to_string(),
                    max,
                }
                .into());
            }
        }
        Ok(bytes)
    }

    /// Decode `bytes` as the item of `id`.
    pub fn decode(&self, id: &str, bytes: &[u8]) -> Result<T> {
        T::decode(id, bytes)
    }

    /// Whether `id` has a file in this store.
    pub fn exists(&self, id: &str) -> bool {
        self.path_of(id).map(|p| p.is_file()).unwrap_or(false)
    }

    /// Load one item by id.
    pub fn load(&self, id: &str) -> Result<T> {
        let bytes = self.read_bytes(id)?;
        self.decode(id, &bytes)
    }

    /// Every file with this store's extension, as `(id, item)`, including the
    /// files that failed to load and why. A bad file never hides its
    /// neighbours.
    pub fn load_all_reporting(&self) -> (Vec<(String, T)>, Vec<String>) {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return (out, errors);
        };
        for e in rd.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some(self.ext) {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|x| x.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if !T::listed(&id) {
                continue;
            }
            if !self.valid_id(&id) {
                errors.push(format!(
                    "{}: not a usable file name (rename the file: no leading dot, no / \\ or :)",
                    id
                ));
                continue;
            }
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    errors.push(format!("{}: {:#}", id, e));
                    continue;
                }
            };
            if let Some(max) = T::max_bytes() {
                if bytes.len() as u64 > max {
                    errors.push(format!("{id}: file is larger than {max} bytes"));
                    continue;
                }
            }
            match T::decode(&id, &bytes) {
                Ok(item) => out.push((id, item)),
                Err(e) => errors.push(format!("{}: {:#}", id, e)),
            }
        }
        (out, errors)
    }

    /// Every item of the store; files whose id is illegal or whose body does
    /// not parse are skipped, so one bad file never hides its neighbours.
    pub fn load_all(&self) -> Vec<(String, T)> {
        self.load_all_reporting().0
    }

    /// Write `item` as its own id (creating the folder if needed).
    pub fn save(&self, item: &T) -> Result<()> {
        let bytes = T::encode(item)?;
        self.write_bytes(item.id(), &bytes)
    }

    /// Delete `id`'s file (nothing happens when it is already gone).
    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.path_of(id)?;
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("deleting {}", path.display()))?;
        }
        Ok(())
    }

    /// `base` or `base-N`, whichever file does not exist yet.
    pub fn unique_seq(&self, base: &str, reserved: &[&str]) -> String {
        unique_seq(base, reserved, |id| self.exists(id))
    }

    /// `base` plus random hex, whichever file does not exist yet.
    pub fn unique_random(&self, base: &str) -> String {
        unique_random(base, |id| self.exists(id))
    }

    // ---- async facades, serialized on the existing StoreWorker -------------

    /// [`Store::load_all`] on `worker` (off the caller's task).
    pub async fn load_all_async(
        &self,
        worker: &crate::services::StoreWorker,
    ) -> Result<Vec<(String, T)>, StorageError>
    where
        T: Send + 'static,
    {
        let store = self.clone();
        worker.run(move || Ok(store.load_all())).await
    }

    /// Run one whole read-modify-write transition on the store worker, so a
    /// concurrent operation cannot interleave between the read and the write.
    pub async fn mutate_async<R, F>(
        &self,
        worker: &crate::services::StoreWorker,
        op: F,
    ) -> Result<R>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: FnOnce(&Store<T>) -> Result<R> + Send + 'static,
    {
        let store = self.clone();
        worker
            .run(move || op(&store).map_err(StorageError::from_anyhow))
            .await
            .map_err(anyhow::Error::from)
    }

    /// [`Store::delete`] on `worker`.
    pub async fn delete_async(&self, worker: &crate::services::StoreWorker, id: &str) -> Result<()>
    where
        T: Send + 'static,
    {
        let store = self.clone();
        let id = id.to_string();
        worker
            .run(move || store.delete(&id).map_err(StorageError::from_anyhow))
            .await
            .map_err(anyhow::Error::from)
    }
}

// ------------------------------------------------------- line-oriented store

/// An item of a single-file JSONL store like the system prompts: the id lives
/// inside the line rather than in the file name.
pub trait LineItem: Sized {
    fn decode_line(line: &str) -> Option<Self>;
    fn encode_line(&self) -> Result<String>;
    /// Repair what a hand-edited file may carry after parsing (duplicate or
    /// missing ids, at most one active line, …).
    fn normalize(_items: &mut Vec<Self>) {}
}

/// A single text file with one item per line, written atomically as a whole.
/// This is the JSONL counterpart of [`Store<T>`] for stores whose layout is
/// one file instead of a directory of files.
pub struct LineStore<T> {
    path: PathBuf,
    _item: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for LineStore<T> {
    fn clone(&self) -> Self {
        LineStore {
            path: self.path.clone(),
            _item: std::marker::PhantomData,
        }
    }
}

impl<T: LineItem> LineStore<T> {
    pub fn new(path: impl Into<PathBuf>) -> LineStore<T> {
        LineStore {
            path: path.into(),
            _item: std::marker::PhantomData,
        }
    }

    /// Every parseable line, in file order, normalized by the item type,
    /// plus a diagnostic for each line or read error that was skipped.
    pub fn load_all_reporting(&self) -> (Vec<T>, Vec<String>) {
        let mut out: Vec<T> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (out, errors),
            Err(e) => {
                errors.push(format!(
                    "{}: {:#}",
                    self.path.display(),
                    anyhow::Error::from(StorageError::io(&self.path, &e))
                ));
                return (out, errors);
            }
        };
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(item) = T::decode_line(line) {
                out.push(item);
            } else {
                errors.push(format!(
                    "{}: line {}: not a valid entry",
                    self.path.display(),
                    n + 1
                ));
            }
        }
        T::normalize(&mut out);
        (out, errors)
    }

    /// Every parseable line, in file order, normalized by the item type.
    pub fn load_all(&self) -> Vec<T> {
        self.load_all_reporting().0
    }

    /// Write every item as one line, whole-file atomically (creating folders
    /// as needed).
    pub fn write_all(&self, items: &[T]) -> Result<()> {
        let mut text = String::new();
        for item in items {
            text.push_str(&T::encode_line(item)?);
            text.push('\n');
        }
        write_atomic(&self.path, text.as_bytes(), None)
    }

    /// [`LineStore::load_all`] on the existing store worker.
    pub async fn load_all_async(
        &self,
        worker: &crate::services::StoreWorker,
    ) -> Result<Vec<T>, StorageError>
    where
        T: Send + 'static,
    {
        let store = self.clone();
        worker.run(move || Ok(store.load_all())).await
    }

    /// Run one whole read-modify-write transition on the store worker, so a
    /// concurrent operation cannot interleave between the read and the write.
    pub async fn mutate_async<R, F>(
        &self,
        worker: &crate::services::StoreWorker,
        op: F,
    ) -> Result<R>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: FnOnce(&LineStore<T>) -> Result<R> + Send + 'static,
    {
        let store = self.clone();
        worker
            .run(move || op(&store).map_err(StorageError::from_anyhow))
            .await
            .map_err(anyhow::Error::from)
    }
}

#[cfg(test)]
pub(crate) mod contract {
    use super::*;
    use std::fmt::Debug;

    /// Shared directory-store contract: save/load/list, corruption diagnostics,
    /// delete and unique ids. Called by every [`Store`] implementation's tests.
    pub fn store_contract<T: Stored + Clone + PartialEq + Debug>(
        dir: &Path,
        ext: &'static str,
        rule: IdRule,
        sample: T,
    ) {
        let _ = std::fs::remove_dir_all(dir);
        let store = Store::<T>::new(dir, ext, rule);
        let id = sample.id().to_string();
        store.save(&sample).unwrap();
        assert!(store.exists(&id));
        let loaded = store.load(&id).unwrap();
        assert_eq!(
            store.encode(&loaded).unwrap(),
            store.encode(&sample).unwrap()
        );
        let all = store.load_all();
        assert!(all
            .iter()
            .any(|(i, item)| i == &id
                && store.encode(item).unwrap() == store.encode(&sample).unwrap()));
        let (_, errors) = store.load_all_reporting();
        assert!(errors.is_empty(), "valid store reported {errors:?}");
        // A corrupt file never hides its neighbors, and is reported.
        let broken = format!("broken.{ext}");
        std::fs::write(dir.join(&broken), b": not valid {{").unwrap();
        let (items, errors) = store.load_all_reporting();
        assert!(items.iter().any(|(i, _)| i == &id));
        assert!(
            errors.iter().any(|e| e.contains("broken")),
            "corrupt file diagnostic missing: {errors:?}"
        );
        store.delete(&id).unwrap();
        assert!(!store.exists(&id));
        assert!(store.load(&id).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shared JSONL line-store contract.
    pub fn line_store_contract<T: LineItem + Clone + PartialEq + Debug>(path: &Path, sample: T) {
        let dir = path.parent().unwrap();
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let store = LineStore::<T>::new(path);
        assert!(store.load_all().is_empty());
        store.write_all(std::slice::from_ref(&sample)).unwrap();
        assert_eq!(store.load_all(), vec![sample]);
        let (_, errors) = store.load_all_reporting();
        assert!(errors.is_empty(), "{errors:?}");
        // A broken line is reported without hiding the valid ones.
        let mut text = std::fs::read_to_string(path).unwrap();
        text.push_str("not a valid line\n");
        std::fs::write(path, text).unwrap();
        let (items, errors) = store.load_all_reporting();
        assert_eq!(items.len(), 1);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shared single-file store contract.
    pub fn single_file_contract<T: SingleFileStored + Clone + PartialEq + Debug>(
        path: &Path,
        sample: T,
    ) {
        let dir = path.parent().unwrap();
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let store = SingleFileStore::<T>::new(path);
        assert!(store.load().unwrap().is_none());
        store.save(&sample).unwrap();
        assert_eq!(store.load().unwrap(), Some(sample));
        store.delete().unwrap();
        assert!(store.load().unwrap().is_none());
        // Blank content also reads as "no file yet".
        AtomicFile::new(path).write_string("  \n").unwrap();
        assert!(store.load().unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shared active-pointer contract.
    pub fn active_pointer_contract(path: &Path) {
        let dir = path.parent().unwrap();
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let pointer = ActivePointer::new(path);
        assert_eq!(pointer.read().unwrap(), None);
        pointer.write("first\n").unwrap();
        assert_eq!(pointer.read().unwrap().as_deref(), Some("first"));
        pointer.write("second").unwrap();
        assert_eq!(pointer.read().unwrap().as_deref(), Some("second"));
        pointer.clear().unwrap();
        assert_eq!(pointer.read().unwrap(), None);
        pointer.clear().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Item {
        #[serde(skip)]
        id: String,
        name: String,
        n: i64,
    }

    impl Stored for Item {
        fn decode(id: &str, bytes: &[u8]) -> Result<Self> {
            let mut item: Item = serde_yaml::from_slice(bytes).context("decoding")?;
            item.id = id.to_string();
            Ok(item)
        }
        fn encode(&self) -> Result<Vec<u8>> {
            Ok(serde_yaml::to_string(self)
                .context("encoding")?
                .into_bytes())
        }
        fn id(&self) -> &str {
            &self.id
        }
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
    fn store_round_trips_and_skips_bad_files() {
        let dir = tmpdir("yaml");
        let s: Store<Item> = Store::new(&dir, "yaml", IdRule::Strict);
        let item = Item {
            id: "a".into(),
            name: "A".into(),
            n: 3,
        };
        s.save(&item).unwrap();
        let all = s.load_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "a");
        assert_eq!(all[0].1, item);
        // A junk file with the right extension is skipped, not fatal.
        std::fs::write(dir.join("broken.yaml"), b": not yaml").unwrap();
        // A file with an illegal id is skipped too.
        std::fs::write(dir.join("bad name.yaml"), b"name: x\nn: 1\n").unwrap();
        let all = s.load_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.name, "A");
        assert_eq!(s.load("a").unwrap().n, 3);
        s.delete("a").unwrap();
        assert!(s.load_all().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn store_reports_bad_files() {
        let dir = tmpdir("report");
        let s: Store<Item> = Store::new(&dir, "yaml", IdRule::Strict);
        std::fs::write(dir.join("bad name.yaml"), b"name: x\nn: 1\n").unwrap();
        std::fs::write(dir.join("broken.yaml"), b": not yaml").unwrap();
        let (items, errors) = s.load_all_reporting();
        assert!(items.is_empty());
        assert_eq!(errors.len(), 2, "{errors:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn store_unique_seq_and_random() {
        let dir = tmpdir("uniq");
        let s: Store<Item> = Store::new(&dir, "yaml", IdRule::Strict);
        let item = Item {
            id: "a".into(),
            name: "x".into(),
            n: 1,
        };
        s.save(&item).unwrap();
        assert_eq!(s.unique_seq("a", &[]), "a-2");
        assert_eq!(s.unique_seq("b", &[]), "b");
        let r = s.unique_random("a");
        assert!(r.starts_with("a-"));
        assert_ne!(r, "a-2");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn path_of_rejects_traversal() {
        let s: Store<Item> = Store::new("/tmp", "yaml", IdRule::Strict);
        assert!(s.path_of("../etc/passwd").is_err());
        let p: Store<Item> = Store::new("/tmp", "yaml", IdRule::Path);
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

    #[test]
    fn write_atomic_stages_under_a_unique_temp_name_and_cleans_up_failures() {
        let dir = tmpdir("atomic-unique");
        let path = dir.join("f.txt");
        // Another process's staging file (the old fixed name) is not reused.
        let stale = dir.join("f.txt.tmp");
        std::fs::write(&stale, b"stale").unwrap();
        write_atomic(&path, b"new", None).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&stale).unwrap(), b"stale");
        std::fs::remove_file(&stale).unwrap();

        // A failed rename removes this write's temp file and leaves no debris.
        let dir_target = dir.join("is-a-directory");
        std::fs::create_dir_all(&dir_target).unwrap();
        assert!(write_atomic(&dir_target, b"x", None).is_err());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_preserves_existing_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmpdir("atomic-perms");
        let path = dir.join("secret.yaml");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&path, b"new", None).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "existing mode preserved");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn async_facade_uses_the_store_worker() {
        let dir = tmpdir("async");
        let s: Store<Item> = Store::new(&dir, "yaml", IdRule::Strict);
        let worker = crate::services::StoreWorker::spawn("store-test");
        let item = Item {
            id: "a".into(),
            name: "A".into(),
            n: 1,
        };
        s.mutate_async(&worker, move |store| store.save(&item))
            .await
            .unwrap();
        let all = s.load_all_async(&worker).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.name, "A");
        s.delete_async(&worker, "a").await.unwrap();
        assert!(s.load_all_async(&worker).await.unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Line {
        id: String,
        text: String,
    }

    impl LineItem for Line {
        fn decode_line(line: &str) -> Option<Self> {
            let (id, text) = line.split_once('=')?;
            Some(Line {
                id: id.to_string(),
                text: text.to_string(),
            })
        }
        fn encode_line(&self) -> Result<String> {
            Ok(format!("{}={}", self.id, self.text))
        }
        fn normalize(items: &mut Vec<Self>) {
            for (i, item) in items.iter_mut().enumerate() {
                if item.id.is_empty() {
                    item.id = format!("item-{}", i + 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn line_store_round_trips_and_mutates_on_worker() {
        let dir = tmpdir("lines");
        let path = dir.join("items.jsonl");
        let store: LineStore<Line> = LineStore::new(&path);
        store
            .write_all(&[
                Line {
                    id: "a".into(),
                    text: "one".into(),
                },
                Line {
                    id: String::new(),
                    text: "two".into(),
                },
            ])
            .unwrap();
        let all = store.load_all();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].id, "item-2");

        let worker = crate::services::StoreWorker::spawn("line-test");
        let loaded = store.load_all_async(&worker).await.unwrap();
        assert_eq!(loaded, all);

        store
            .mutate_async(&worker, move |s| {
                let mut items = s.load_all();
                items.push(Line {
                    id: "c".into(),
                    text: "three".into(),
                });
                s.write_all(&items)?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(store.load_all().len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Blob(String);

    impl SingleFileStored for Blob {
        fn decode(bytes: &[u8]) -> Result<Self> {
            Ok(Blob(String::from_utf8_lossy(bytes).into_owned()))
        }
        fn encode(&self) -> Result<Vec<u8>> {
            Ok(self.0.as_bytes().to_vec())
        }
    }

    #[test]
    fn single_file_store_and_active_pointer_contracts() {
        let dir = tmpdir("single");
        let path = dir.join("doc.txt");
        contract::single_file_contract(&path, Blob("hello".into()));
        contract::active_pointer_contract(&dir.join("active"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn worker_keeps_typed_error_kind_and_reports_panics() {
        let w = crate::services::StoreWorker::spawn("typed-test");
        let err = w
            .run(|| {
                Err::<(), _>(StorageError::TooLarge {
                    id: "x".into(),
                    max: 4,
                })
            })
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::TooLarge { max: 4, .. }));
        let err: Result<(), StorageError> = w.run(|| panic!("boom")).await;
        assert!(
            matches!(err, Err(StorageError::WorkerPanicked(_))),
            "{err:?}"
        );
        // A typed error inside an anyhow chain is not flattened either.
        let store: SingleFileStore<Blob> = SingleFileStore::new("/tmp/never-written");
        let err = store
            .mutate_async(&w, |_| -> anyhow::Result<()> {
                Err(StorageError::WorkerUnavailable("inner".into()).into())
            })
            .await
            .unwrap_err();
        let typed = err.downcast_ref::<StorageError>().unwrap();
        assert!(matches!(typed, StorageError::WorkerUnavailable(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writer_handle_and_store_worker_share_a_file_safely() {
        let dir = tmpdir("concurrent");
        let path = dir.join("shared.txt");
        let services = crate::services::Services::new().unwrap();
        let writer = services.writer_for(&path);
        let worker = crate::services::StoreWorker::spawn("concurrent-test");
        let store: SingleFileStore<Blob> = SingleFileStore::new(&path);
        let a = "A".repeat(64 * 1024);
        let b = "B".repeat(64 * 1024);
        let wa = writer.clone();
        let ta = a.clone();
        let t_writer = tokio::spawn(async move {
            let mut written = 0usize;
            let mut conflicts = 0usize;
            for _ in 0..30 {
                match wa
                    .write_bytes_and_flush(ta.clone().into_bytes(), Duration::from_secs(5))
                    .await
                {
                    Ok(()) => written += 1,
                    Err(crate::services::FlushError::Failed(StorageError::Conflict(_))) => {
                        conflicts += 1
                    }
                    Err(e) => panic!("unexpected flush error: {e:?}"),
                }
            }
            assert!(written + conflicts > 0);
            written
        });
        let tc = b.clone();
        let t_worker = tokio::spawn(async move {
            for _ in 0..30 {
                let blob = Blob(tc.clone());
                store
                    .mutate_async(&worker, move |s| s.save(&blob))
                    .await
                    .unwrap();
            }
        });
        let written = t_writer.await.unwrap();
        t_worker.await.unwrap();
        let _ = written;
        let final_text = std::fs::read_to_string(&path).unwrap();
        assert!(final_text == a || final_text == b, "torn write");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn async_store_facades_propagate_worker_failures() {
        let dir = tmpdir("facade-error");
        let s: Store<Item> = Store::new(&dir, "yaml", IdRule::Strict);
        let worker = crate::services::StoreWorker::spawn("facade-error");
        worker.shutdown();
        assert!(matches!(
            s.load_all_async(&worker).await,
            Err(StorageError::WorkerUnavailable(_))
        ));
        let err = s
            .mutate_async(&worker, |_| Ok::<(), anyhow::Error>(()))
            .await
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<StorageError>(),
            Some(StorageError::WorkerUnavailable(_))
        ));
        let line: LineStore<Line> = LineStore::new(dir.join("x.jsonl"));
        assert!(matches!(
            line.load_all_async(&worker).await,
            Err(StorageError::WorkerUnavailable(_))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }
}
