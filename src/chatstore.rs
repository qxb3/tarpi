//! Chats: tarpi's own folder, `~/.config/tarpi/chats/`.
//!
//! One folder per character (named like the card's avatar without `.png`, e.g.
//! `chats/Tarpi/`), one `<chat>.jsonl` per chat. The files keep the SillyTavern
//! `.jsonl` layout: the first line is the header (`chat_metadata`, ...), every
//! other line a message, with unknown fields preserved. Swipe alternatives are
//! stored compactly as `tarpi_swipes` diffs against `mes` (a field SillyTavern
//! ignores); standard `swipes` arrays are still read on load, so a chat folder
//! copied from SillyTavern's `data/<user>/chats/` works as is.
//!
//! Saving refuses to overwrite a file whose `chat_metadata.integrity` differs
//! from the one being saved (another terminal or program changed it), the same
//! check SillyTavern made.
//!
//! That id does not change when somebody only adds messages to the same chat,
//! so it cannot tell that another device did (`tarpi connect` replaces the file
//! with the newer copy, `tarpi serve` takes the upload of another device). So
//! this process also remembers the contents of each chat file as it last read
//! or wrote it (a hash, see `SEEN`), and a save is refused when the file on
//! disk is no longer that: the chat open here is out of date.

use crate::config::{self, StorageRoot};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What this process last loaded or wrote for one chat file: its
/// content hash plus the length/mtime it had then. The metadata pair
/// lets `write_guarded_text` skip re-reading and re-hashing the whole
/// file when nothing else touched it (the common case): a file whose
/// size and mtime still match is the file the hash was taken from.
/// `Option` only because a `HashMap` cannot be made in a `static`.
#[derive(Clone)]
struct SeenEntry {
    hash: String,
    len: u64,
    mtime: u128,
    /// The `chat_metadata.integrity` of the remembered text: the fast
    /// path may only skip the on-disk checks when the text being saved
    /// carries the same integrity as the file last seen.
    integrity: Option<String>,
}

fn integrity_of_text(text: &str) -> Option<String> {
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| serde_json::from_str::<Value>(l).ok());
    integrity(first.as_ref())
}

static SEEN: Mutex<Option<HashMap<PathBuf, SeenEntry>>> = Mutex::new(None);

fn remember(path: &Path, text: &str) {
    // Stat after the write/read this entry describes; a missing stat
    // (mtime 0) simply never takes the fast path.
    let (len, mtime) = crate::cache::file_fingerprint(path).unwrap_or((text.len() as u64, 0));
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.get_or_insert_with(HashMap::new).insert(
        path.to_path_buf(),
        SeenEntry {
            hash: crate::mirror::hash_bytes(text.as_bytes()),
            len,
            mtime,
            integrity: integrity_of_text(text),
        },
    );
}

fn forget(path: &Path) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = seen.as_mut() {
        m.remove(path);
    }
}

/// Forget every chat file below `dir` (its folder was deleted).
fn forget_under(dir: &Path) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = seen.as_mut() {
        m.retain(|p, _| !p.starts_with(dir));
    }
}

fn seen(path: &Path) -> Option<SeenEntry> {
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.as_ref().and_then(|m| m.get(path).cloned())
}

fn root_in(root: &StorageRoot) -> Result<PathBuf> {
    root.chats_dir()
        .ok_or_else(|| anyhow!("no config directory on this system"))
}

fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', '\0'])
        && s.chars().count() <= 200
}

fn char_dir_in(root: &StorageRoot, avatar: &str) -> Result<PathBuf> {
    let stem = avatar.strip_suffix(".png").unwrap_or(avatar);
    if !safe_name(stem) {
        bail!("bad character file name '{}'", avatar);
    }
    Ok(root_in(root)?.join(stem))
}

fn chat_path_in(root: &StorageRoot, avatar: &str, file: &str) -> Result<PathBuf> {
    let name = file.strip_suffix(".jsonl").unwrap_or(file);
    if !safe_name(name) {
        bail!("bad chat name '{}'", file);
    }
    Ok(char_dir_in(root, avatar)?.join(format!("{}.jsonl", name)))
}

fn chat_path(avatar: &str, file: &str) -> Result<PathBuf> {
    chat_path_in(&config::storage_root(), avatar, file)
}

fn parse_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

fn integrity(first: Option<&Value>) -> Option<String> {
    first?
        .get("chat_metadata")?
        .get("integrity")?
        .as_str()
        .map(|s| s.to_string())
}

/// One chat file's listing metadata (typed view of the old JSON entry).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatInfo {
    pub file_name: String,
    pub file_id: String,
    pub last_mes: f64,
    pub chat_items: i64,
    pub file_size: String,
}

/// A chat file together with the avatar of the character whose folder holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterChat {
    pub avatar: String,
    pub info: ChatInfo,
}

/// The chat files of a character, plus a diagnostic for each file that could
/// not be read for its metadata. Each entry carries `file_name` (`x.jsonl`),
/// `file_id`, `last_mes` (file mtime, ms), `chat_items` (messages) and
/// `file_size`. No folder yet means no chats.
pub fn list_reporting_in(root: &StorageRoot, avatar: &str) -> Result<(Vec<ChatInfo>, Vec<String>)> {
    let dir = char_dir_in(root, avatar)?;
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(id) = p.file_stem().and_then(|x| x.to_str()).map(str::to_string) else {
            continue;
        };
        let meta = match e.metadata() {
            Ok(m) => m,
            Err(e) => {
                errors.push(format!("{}: {e:#}", p.display()));
                continue;
            }
        };
        let ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let items = match std::fs::read_to_string(&p) {
            Ok(t) => t
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
                .saturating_sub(1),
            Err(e) => {
                errors.push(format!("{}: {e:#}", p.display()));
                0
            }
        };
        out.push(ChatInfo {
            file_name: format!("{}.jsonl", id),
            file_id: id,
            last_mes: ms as f64,
            chat_items: items as i64,
            file_size: format!("{:.2}kb", meta.len() as f64 / 1024.0),
        });
    }
    Ok((out, errors))
}

/// Every chat file under `chats/`, with the avatar of the character folder it
/// belongs to, plus a diagnostic for each file that could not be read.
pub fn list_all_reporting_in(root: &StorageRoot) -> Result<(Vec<CharacterChat>, Vec<String>)> {
    let dir = root_in(root)?;
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let Some(stem) = p.file_name().and_then(|x| x.to_str()) else {
            continue;
        };
        if !safe_name(stem) {
            continue;
        }
        let avatar = format!("{}.png", stem);
        match list_reporting_in(root, &avatar) {
            Ok((list, errs)) => {
                errors.extend(errs);
                out.extend(list.into_iter().map(|info| CharacterChat {
                    avatar: avatar.clone(),
                    info,
                }));
            }
            Err(e) => errors.push(format!("{}: {e:#}", p.display())),
        }
    }
    Ok((out, errors))
}

#[cfg(test)]
fn read_path(path: &Path) -> Result<Vec<Value>> {
    match std::fs::read_to_string(path) {
        Ok(t) => {
            remember(path, &t);
            Ok(parse_lines(&t))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            forget(path);
            Ok(Vec::new())
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn serialize(lines: &[Value]) -> Result<String> {
    lines
        .iter()
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("writing the chat")
        .map(|parts| parts.join("\n"))
}

fn write_text(path: &Path, text: &str) -> Result<()> {
    crate::store::AtomicFile::new(path).write_string(text)?;
    remember(path, text);
    Ok(())
}

fn write(path: &Path, lines: &[Value]) -> Result<()> {
    write_text(path, &serialize(lines)?)
}

/// The guarded whole-chat write (integrity + seen-hash checks, then the
/// atomic rename via `write`): the sync `save` and the writer
/// actor's snapshot write both end here. (Production writes go
/// through `write_guarded_text`; this remains for tests.)
#[cfg(test)]
pub(crate) fn write_guarded(path: &Path, lines: &[Value]) -> Result<()> {
    write_guarded_text(path, &serialize(lines)?)
}

/// `write_guarded` over already-serialized chat text (the writer
/// actor's snapshot): when the file's size/mtime still match what this
/// process last read or wrote, the integrity/seen-hash checks it
/// would pass are skipped instead of re-reading and re-hashing the
/// whole file per save; any metadata mismatch falls back to them.
pub(crate) fn write_guarded_text(path: &Path, text: &str) -> Result<()> {
    let known = seen(path);
    let unchanged = match (&known, crate::cache::file_fingerprint(path)) {
        (Some(k), Some((len, mtime))) => {
            k.mtime != 0
                && k.len == len
                && k.mtime == mtime
                && k.integrity.is_some()
                && k.integrity == integrity_of_text(text)
        }
        _ => false,
    };
    if !unchanged {
        if let Ok(old) = std::fs::read_to_string(path) {
            let old_first = old
                .lines()
                .find(|l| !l.trim().is_empty())
                .and_then(|l| serde_json::from_str::<Value>(l).ok());
            let new_first = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .and_then(|l| serde_json::from_str::<Value>(l).ok());
            // An existing file with an integrity id must only be replaced by
            // a save carrying that same id: a save with no id at all is a
            // different chat (or a fresh header) and must not overwrite it.
            if let Some(a) = integrity(old_first.as_ref()) {
                if integrity(new_first.as_ref()).as_deref() != Some(a.as_str()) {
                    bail!(
                        "save refused: the chat file changed elsewhere (another terminal?). \
                         Reopen tarpi to reload it."
                    );
                }
            }
            // Same chat, but not the file this process last read or wrote: another
            // device (or terminal) added to it since, and what is open here does not
            // have those messages. Saving would erase them, here and, through the
            // sync, on every device.
            if let Some(known) = &known {
                if known.hash != crate::mirror::hash_bytes(old.as_bytes()) {
                    bail!(
                        "save refused: the chat file changed elsewhere (another device or terminal?). \
                         Reopen tarpi to reload it."
                    );
                }
            }
        }
    }
    write_text(path, text)
}

/// Delete every chat of a character (its folder).
pub fn delete_all_in(root: &StorageRoot, avatar: &str) -> Result<()> {
    let dir = char_dir_in(root, avatar)?;
    forget_under(&dir);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("deleting {}", dir.display())),
    }
}

/// The on-disk path of a chat (for the writer registry, ).
pub(crate) fn path_for_in(root: &StorageRoot, avatar: &str, file: &str) -> Result<PathBuf> {
    chat_path_in(root, avatar, file)
}

pub(crate) fn path_for(avatar: &str, file: &str) -> Result<PathBuf> {
    chat_path(avatar, file)
}

/// Async facade over the guarded `save`, through the file's writer
/// actor: publishes one snapshot and flushes its ack.
pub async fn save_async(
    services: &crate::services::Services,
    avatar: &str,
    file: &str,
    lines: &[Value],
) -> Result<()> {
    use crate::services::SnapshotData;
    let path = chat_path_in(&services.root(), avatar, file)?;
    let text = serialize(lines)?;
    let writer = services.writer_for(&path);
    crate::services::flush_outcome(
        writer
            .write_snapshot_and_flush(
                SnapshotData::ChatText(std::sync::Arc::new(text)),
                std::time::Duration::from_secs(2),
            )
            .await,
    )
}

/// Async facade over `load`, through the file's writer actor so a load
/// sees this process's newest published snapshot (read-your-writes).
pub async fn load_async(
    services: &crate::services::Services,
    avatar: &str,
    file: &str,
) -> Result<Vec<Value>> {
    use crate::services::Lane;
    let path = chat_path_in(&services.root(), avatar, file)?;
    let writer = services.writer_for(&path);
    match writer.read().await.map_err(|e| anyhow!(e))? {
        Some(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            remember(&path, &text);
            let _permit = services.lanes.acquire(Lane::Parse, &services.stats).await;
            tokio::task::spawn_blocking(move || parse_lines(&text))
                .await
                .map_err(|e| anyhow!(e))
        }
        None => {
            forget(&path);
            Ok(Vec::new())
        }
    }
}

/// Async facade over `list` on the Parse lane.
pub async fn list_async(
    services: &crate::services::Services,
    avatar: &str,
) -> Result<Vec<ChatInfo>> {
    use crate::services::Lane;
    let _permit = services.lanes.acquire(Lane::Parse, &services.stats).await;
    let avatar = avatar.to_string();
    let root = services.root();
    tokio::task::spawn_blocking(move || list_reporting_in(&root, &avatar).map(|(list, _)| list))
        .await
        .map_err(|e| anyhow!(e))?
}

/// Async facade over `list_all_reporting_in` on the Parse lane.
pub async fn list_all_async(services: &crate::services::Services) -> Result<Vec<CharacterChat>> {
    use crate::services::Lane;
    let _permit = services.lanes.acquire(Lane::Parse, &services.stats).await;
    let root = services.root();
    tokio::task::spawn_blocking(move || list_all_reporting_in(&root).map(|(list, _)| list))
        .await
        .map_err(|e| anyhow!(e))?
}

/// Async facade over `delete`, through the file's writer actor.
pub async fn delete_async(
    services: &crate::services::Services,
    avatar: &str,
    file: &str,
) -> Result<()> {
    let path = chat_path_in(&services.root(), avatar, file)?;
    forget(&path);
    services
        .writer_for(&path)
        .delete()
        .await
        .map_err(|e| anyhow!(e))
}

/// Async facade over `delete_all` on the Parse lane.
pub async fn delete_all_async(services: &crate::services::Services, avatar: &str) -> Result<()> {
    use crate::services::Lane;
    let _permit = services.lanes.acquire(Lane::Parse, &services.stats).await;
    let avatar = avatar.to_string();
    let root = services.root();
    tokio::task::spawn_blocking(move || delete_all_in(&root, &avatar))
        .await
        .map_err(|e| anyhow!(e))?
}

/// Async facade over `import` on the Save lane.
pub async fn import_async(
    services: &crate::services::Services,
    avatar: &str,
    file: &str,
    lines: Vec<Value>,
    overwrite: bool,
) -> Result<bool> {
    use crate::services::Lane;
    let _permit = services.lanes.acquire(Lane::Save, &services.stats).await;
    let avatar = avatar.to_string();
    let file = file.to_string();
    let root = services.root();
    tokio::task::spawn_blocking(move || {
        let path = chat_path_in(&root, &avatar, &file)?;
        if path.exists() && !overwrite {
            return Ok(false);
        }
        write(&path, &lines)?;
        Ok(true)
    })
    .await
    .map_err(|e| anyhow!(e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_path(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tarpi-test-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        d.join("c.jsonl")
    }

    /// A chat with the given messages (same header, so the same `integrity`).
    fn chat(messages: &[&str]) -> Vec<Value> {
        let mut v = vec![json!({ "chat_metadata": { "integrity": "abc" } })];
        for m in messages {
            v.push(json!({ "mes": m }));
        }
        v
    }

    fn as_file(lines: &[Value]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_chat_another_device_added_to_is_not_overwritten() {
        let p = temp_path("seen");
        write_guarded(&p, &chat(&["hi"])).unwrap();
        assert_eq!(read_path(&p).unwrap().len(), 2);
        // Saving what was loaded, and more, keeps working.
        write_guarded(&p, &chat(&["hi", "there"])).unwrap();

        // A sync replaces the file with another device's longer version of the
        // same chat (the same `integrity` id: only messages were added).
        std::fs::write(&p, as_file(&chat(&["hi", "there", "from the phone"]))).unwrap();
        let err = write_guarded(&p, &chat(&["hi", "there", "from here"])).unwrap_err();
        assert!(format!("{:#}", err).contains("save refused"));
        // Nothing was written over it.
        assert_eq!(read_path(&p).unwrap().len(), 4);

        // After reopening (loading it again) saving works again.
        write_guarded(&p, &chat(&["hi", "there", "from the phone", "and here"])).unwrap();
        assert_eq!(read_path(&p).unwrap().len(), 5);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn a_chat_never_opened_here_is_still_saved_by_its_integrity_id() {
        let p = temp_path("unknown");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, as_file(&chat(&["old"]))).unwrap();
        // Not loaded by this process: only the `integrity` check applies.
        write_guarded(&p, &chat(&["old", "new"])).unwrap();
        let mut other = chat(&["x"]);
        other[0] = json!({ "chat_metadata": { "integrity": "different" } });
        assert!(write_guarded(&p, &other).is_err());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn a_chat_with_an_integrity_id_is_not_overwritten_by_one_without() {
        let p = temp_path("noid");
        write_guarded(&p, &chat(&["hi"])).unwrap();
        let no_integrity = vec![json!({ "chat_metadata": {} }), json!({ "mes": "new" })];
        let err = write_guarded(&p, &no_integrity).unwrap_err();
        assert!(format!("{:#}", err).contains("save refused"));
        assert_eq!(read_path(&p).unwrap()[1]["mes"], "hi");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn a_deleted_chat_can_be_made_again() {
        let p = temp_path("deleted");
        write_guarded(&p, &chat(&["a"])).unwrap();
        std::fs::remove_file(&p).unwrap();
        forget(&p);
        // Another device's chat of the same name arrives, this one starts afresh.
        std::fs::write(&p, as_file(&chat(&["theirs"]))).unwrap();
        write_guarded(&p, &chat(&["mine"])).unwrap();
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
