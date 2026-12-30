//! Git-backed storage provider for `sync:`.
//!
//! A configured `sync.git:` block stores the same shared files as the
//! existing `serve` / `connect` provider in any Git repository (GitHub,
//! GitLab, Codeberg, a self-hosted Gitea/Forgejo, or any bare Git repo).
//! The remote URL is the provider: GitHub is not a special case.
//!
//! The provider uses the system `git` executable and its plumbing commands
//! against a per-provider bare cache repo, so there is never a working-tree
//! checkout. Each round:
//!
//! 1. scans local files with `mirror::Scanner` (reusing its content-hash cache),
//! 2. fetches only the configured branch into the cache,
//! 3. reads the remote tree with `ls-tree` (no blobs downloaded for files that
//!    did not change),
//! 4. plans with `mirror::plan` against the last agreed blob OIDs,
//! 5. pulls only changed blobs with one `cat-file --batch`, and pushes only
//!    changed local files by writing blobs with `hash-object`, building the
//!    tree with a temporary index + `write-tree` and one `commit-tree`, then
//!    one non-force `git push`.
//!
//! Conflict copies are local `<file>.conflict-<time>` files, never committed.
//! With `clean_api_keys: true` (the default) `api_key` fields in synced
//! `api.yaml` / `embeddings.yaml` are stripped before entering the repository,
//! while each device keeps its own keys locally; `clean_api_keys: false`
//! stores raw API keys and is an explicit risky choice. Embedding model paths
//! and `onnx_device` always stay local.

use crate::config::{self, GitSyncConfig};
use crate::mirror::{
    backup_to_conflict, clean_sync_bytes, copy_unchanged, hash_bytes, is_skipped,
    is_sync_cleaned_file, merge_sync_bytes, mtime_ms, now_ms, plan, to_fs, valid_path,
    write_atomic, write_conflict_copy, Action, Entry, Scanner, Scope, SyncLock,
};
use crate::wire::MAX_FILE;
use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Local snapshot maps returned by the repository scan: entries, FNV hashes,
/// unreadable paths, and whether the scan was partial.
type LocalData = (
    HashMap<String, Entry>,
    HashMap<String, String>,
    Vec<String>,
    bool,
);

/// One-line-ish sync counts for CLI/log output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub pulled: usize,
    pub pushed: usize,
    pub deleted: usize,
    pub conflicts: usize,
    pub conflict_paths: Vec<String>,
    /// Blobs fetched from the remote or pushed into the cache/pack.
    pub blobs_fetched: usize,
    pub blobs_pushed: usize,
    pub commits_pushed: usize,
}

impl Stats {
    pub fn describe(&self) -> Option<String> {
        let mut parts = Vec::new();
        for (n, what) in [
            (self.pulled, "downloaded"),
            (self.pushed, "uploaded"),
            (self.deleted, "deleted"),
            (self.conflicts, "changed on both sides"),
        ] {
            if n > 0 {
                parts.push(format!("{} {}", n, what));
            }
        }
        if parts.is_empty() {
            None
        } else {
            if !self.conflict_paths.is_empty() {
                parts.push(format!(
                    "conflict copies: {}",
                    self.conflict_paths.join(", ")
                ));
            }
            Some(parts.join(", "))
        }
    }

    fn merge(&mut self, other: Stats) {
        self.pulled += other.pulled;
        self.pushed += other.pushed;
        self.deleted += other.deleted;
        self.conflicts += other.conflicts;
        self.conflict_paths.extend(other.conflict_paths);
        self.blobs_fetched += other.blobs_fetched;
        self.blobs_pushed += other.blobs_pushed;
        self.commits_pushed += other.commits_pushed;
    }
}

/// Result of `--migrate` / `connect --use git --migrate`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MigrateStats {
    pub downloaded: usize,
    pub replaced: usize,
    pub unchanged: usize,
    pub unreadable: usize,
    pub config: bool,
    pub blobs_fetched: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct BlobCache {
    size: u64,
    mtime: u64,
    fnv: String,
    blob: String,
    /// Whether this blob was hashed after cleaning API keys. The same local
    /// file has a different blob OID when `clean_api_keys` changes.
    #[serde(default)]
    cleaned: bool,
}

/// Repository file that stores the items every client syncs.
const ITEM_SETTINGS_FILE: &str = ".item-settings";

/// Parse the `--set-items` argument (`chat, api, formatting` or newline-separated).
pub fn parse_git_items_arg(raw: &str) -> Result<Scope> {
    let parts: Vec<String> = raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Scope::parse(&parts).map_err(|e| anyhow!("--set-items: {e}"))
}

fn item_settings_bytes(scope: Scope) -> Vec<u8> {
    let names = scope.names();
    if names.is_empty() {
        Vec::new()
    } else {
        format!("{}\n", names.join("\n")).into_bytes()
    }
}

fn parse_item_settings_bytes(bytes: &[u8]) -> Result<Vec<String>> {
    let text = std::str::from_utf8(bytes).context(".item-settings is not UTF-8")?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let raw_items: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .with_context(|| "parsing remote .item-settings as a JSON list")?
    } else {
        trimmed
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let scope = Scope::parse(&raw_items).map_err(|e| anyhow!("remote .item-settings: {e}"))?;
    Ok(scope.names().into_iter().map(str::to_string).collect())
}

/// `None` means no `.item-settings` file is in the repository (legacy
/// default); `Some([])` means the file exists and selects nothing.
fn scope_from_item_names(items: Option<&[String]>) -> Result<Scope> {
    match items {
        None => Ok(Scope::LEGACY),
        Some(names) => Scope::parse(names).map_err(|e| anyhow!(".item-settings: {e}")),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RemoteTreeCache {
    commit: String,
    #[serde(default)]
    commit_time_ms: u64,
    scope: Vec<String>,
    /// Path → blob OID for the fetched remote tree. Only the OID is kept:
    /// the size duplicated the `base`/`blobs` maps, and the authoritative
    /// size check happens on the fetched blob header (`cat-file`).
    #[serde(deserialize_with = "de_oid_entries")]
    entries: HashMap<String, String>,
}

/// Remote-tree entries as stored on disk: new files write `path → oid`
/// strings; older files wrote `path → [size, oid]` tuples. Accept both so
/// an upgraded state file keeps its base map (a parse failure would reset
/// it and look like mass conflicts on the next round).
fn de_oid_entries<'de, D>(d: D) -> std::result::Result<HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Old((u64, String)),
        New(String),
    }
    let raw = HashMap::<String, Stored>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .map(|(p, v)| {
            (
                p,
                match v {
                    Stored::Old((_, oid)) => oid,
                    Stored::New(oid) => oid,
                },
            )
        })
        .collect())
}

impl RemoteTreeCache {
    fn from_entries(
        commit: &str,
        commit_time_ms: u64,
        scope: &[String],
        entries: &HashMap<String, Entry>,
    ) -> Self {
        RemoteTreeCache {
            commit: commit.to_string(),
            commit_time_ms,
            scope: scope.to_vec(),
            entries: entries
                .iter()
                .map(|(path, e)| (path.clone(), e.hash.clone()))
                .collect(),
        }
    }

    fn to_entries(&self) -> HashMap<String, Entry> {
        self.entries
            .iter()
            .map(|(path, oid)| {
                (
                    path.clone(),
                    Entry {
                        path: path.clone(),
                        // Sizes are not cached anymore (see the field doc);
                        // the fetched blob's header size is authoritative.
                        size: 0,
                        mtime: 0,
                        hash: oid.clone(),
                    },
                )
            })
            .collect()
    }

    fn apply_ops(&mut self, ops: &[TreeOp], local: &HashMap<String, Entry>) {
        for op in ops {
            match op {
                TreeOp::Put { rel, oid } => {
                    if local.contains_key(rel) {
                        self.entries.insert(rel.clone(), oid.clone());
                    }
                }
                TreeOp::Delete { rel } => {
                    self.entries.remove(rel);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SyncState {
    #[serde(default = "state_version")]
    version: u32,
    #[serde(default)]
    remote_commit: Option<String>,
    /// The provider identity this state belongs to. If the configured remote,
    /// branch or path changes, the old base map must not be applied to the new
    /// repository (it would look like mass deletion or bogus conflicts).
    #[serde(default)]
    remote: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    prefix: Option<String>,
    /// Last agreed path → Git blob OID (what both sides had at the last sync).
    #[serde(default)]
    base: HashMap<String, String>,
    /// Local path metadata cache so unchanged files do not spawn `git hash-object`.
    #[serde(default)]
    blobs: HashMap<String, BlobCache>,
    /// The remote tree of the last fetched commit, so a round with an
    /// unchanged remote commit skips spawning and parsing `git ls-tree`.
    #[serde(default)]
    remote_tree: Option<RemoteTreeCache>,
    /// Item names from the repository `.item-settings` at the last synced
    /// commit. `None` means the file was absent (legacy default scope).
    #[serde(default)]
    items: Option<Vec<String>>,
}

fn state_version() -> u32 {
    2
}

impl Default for SyncState {
    fn default() -> Self {
        SyncState {
            version: state_version(),
            remote_commit: None,
            remote: None,
            branch: None,
            prefix: None,
            base: HashMap::new(),
            blobs: HashMap::new(),
            remote_tree: None,
            items: None,
        }
    }
}

/// The selection mode for one `GitClient::cycle_mode` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    Once,
    /// One-way pull: apply remote changes locally, never push/delete remotely.
    Pull,
    /// One-way push: apply local changes remotely, never pull/delete locally.
    Push,
}

enum TreeOp {
    Put { rel: String, oid: String },
    Delete { rel: String },
}

/// Test-only callbacks kept behind plain Options so the async-audit scanner can
/// see the whole production file (it treats any `#[cfg(test)]` item as the start
/// of the test module). Production leaves these `None`.
#[derive(Default)]
struct Hooks {
    before_push: Option<Box<dyn FnMut() + Send>>,
    before_apply: Option<Box<dyn FnMut() + Send>>,
    before_list: Option<Box<dyn FnMut() + Send>>,
}

fn load_state(cache_dir: &Path) -> SyncState {
    load_state_with_bytes(cache_dir).0
}

/// Load the state file and keep its exact bytes, so `save_state` can tell
/// "unchanged" without re-reading the file on every save.
fn load_state_with_bytes(cache_dir: &Path) -> (SyncState, Option<Vec<u8>>) {
    let bytes = std::fs::read(cache_dir.join(".sync-state.json")).ok();
    let state = bytes
        .as_deref()
        .and_then(|b| serde_json::from_slice::<SyncState>(b).ok())
        .unwrap_or_default();
    (state, bytes)
}

fn valid_branch(s: &str) -> bool {
    config::valid_git_branch(s)
}

fn valid_prefix(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 400
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains(['\\', '\0'])
        && !s.chars().any(char::is_control)
        && s.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

fn redact_remote(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find("://") {
        out.push_str(&rest[..pos + 3]);
        rest = &rest[pos + 3..];
        let end = rest
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(rest.len());
        let authority = &rest[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn auth_env(gc: &GitSyncConfig, cache_dir: &Path) -> Result<Vec<(String, String)>> {
    let mut env: Vec<(String, String)> = Vec::new();
    match gc.auth.as_str() {
        "auto" | "helper" => {
            env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        }
        "ssh" => {
            env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
            if std::env::var_os("GIT_SSH_COMMAND").is_none() {
                env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
            }
        }
        "token" => {
            let name = gc.token_env.as_deref().unwrap_or("TARPI_GIT_TOKEN");
            let token = std::env::var(name)
                .ok()
                .filter(|t| !t.is_empty())
                .ok_or_else(|| {
                    anyhow!("sync.git.auth: token needs environment variable {name} to be set")
                })?;
            let script = cache_dir.join("askpass.sh");
            let script_text = "#!/bin/sh\ncase \"$1\" in\n  *sername*|*SSH*) printf '%s\\n' \"${TARPI_GIT_USERNAME:-x-access-token}\" ;;\n  *) printf '%s\\n' \"$TARPI_GIT_TOKEN\" ;;\nesac\n";
            if std::fs::read_to_string(&script).ok().as_deref() != Some(script_text) {
                std::fs::create_dir_all(cache_dir)
                    .with_context(|| format!("creating {}", cache_dir.display()))?;
                std::fs::write(&script, script_text)
                    .with_context(|| format!("writing {}", script.display()))?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700));
            }
            env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
            // Git for Windows runs GIT_ASKPASS through its bundled POSIX
            // shell, which wants forward slashes in the script path.
            let script_path = if cfg!(windows) {
                script.display().to_string().replace('\\', "/")
            } else {
                script.display().to_string()
            };
            env.push(("GIT_ASKPASS".into(), script_path));
            env.push(("TARPI_GIT_TOKEN".into(), token));
        }
        other => bail!("sync.git.auth: expected auto, ssh, token or helper, got `{other}`"),
    }
    Ok(env)
}

/// Where the bare cache and sync state live. The default data folder keeps
/// the documented `remote/git/`; other data roots (for example a `connect`
/// server copy that also uses Git alongside the server provider) get their own
/// cache so their base maps and blob objects never mix.
fn cache_dir_for(local: &Path, root: &Path) -> PathBuf {
    if root == local {
        local.join("remote").join("git")
    } else {
        let key = hash_bytes(root.to_string_lossy().as_bytes());
        local.join("remote").join(format!("git-{key}"))
    }
}

/// The data copy `tarpi connect --use git` works in. It is separate from the
/// device's own `~/.config/tarpi` (like the server provider's
/// `remote/<host>-<port>` copy), so local sessions and a connected session do
/// not share their files and deletes in one do not sync the other. The key
/// covers the remote, branch and path so different repositories keep separate
/// copies.
pub fn connect_root(local: &Path, gc: &GitSyncConfig) -> PathBuf {
    let id = format!(
        "{}\n{}\n{}",
        gc.remote.as_deref().unwrap_or("").trim(),
        gc.branch,
        gc.path.as_deref().unwrap_or("")
    );
    let key = hash_bytes(id.as_bytes());
    local.join("remote").join(format!("git-{key}"))
}

/// Seed a fresh connect copy from this device's own data when the repository
/// has no files in scope yet (first-time setup). Existing repository data
/// always wins over local files.
fn seed_copy_from_local(local: &Path, root: &Path, scope: Scope) -> Result<()> {
    let mut scanner = Scanner::new(local.to_path_buf(), scope);
    let found = scanner.scan();
    for e in found {
        let src = to_fs(local, &e.path);
        let dst = to_fs(root, &e.path);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::copy(&src, &dst)
            .with_context(|| format!("copying {} to connect copy", src.display()))?;
    }
    Ok(())
}

pub fn print_warnings(clean_api_keys: bool) {
    if !clean_api_keys {
        println!("warning: sync.git.clean_api_keys is false: raw API keys in api.yaml/embeddings.yaml are synced into the repository");
    }
}

fn eprint_warnings(clean_api_keys: bool) {
    if !clean_api_keys {
        eprintln!("warning: sync.git.clean_api_keys is false: raw API keys in api.yaml/embeddings.yaml are synced into the repository");
    }
}

fn is_non_fast_forward(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("non-fast-forward")
        || t.contains("fetch first")
        || t.contains("tip of your current branch is behind")
        || t.contains("updates were rejected because the remote contains work")
}

fn config_without_sync_bytes(bytes: &[u8]) -> Vec<u8> {
    // config.yaml can be synced, but a device's own `sync:` provider block is
    // machine-local. Store shared configuration without that block.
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

fn merge_config_sync(local: Option<&[u8]>, remote: &[u8]) -> Vec<u8> {
    let local_sync = local
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|t| serde_yaml::from_str::<serde_yaml::Value>(t).ok())
        .and_then(|v| match v {
            serde_yaml::Value::Mapping(map) => map
                .get(serde_yaml::Value::String("sync".to_string()))
                .cloned(),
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

/// A configured Git storage provider bound to one data root and one cache.
pub struct GitClient {
    root: PathBuf,
    cache_dir: PathBuf,
    repo: PathBuf,
    lock_path: PathBuf,
    remote: String,
    branch: String,
    prefix: Option<String>,
    scope: Scope,
    clean_api_keys: bool,
    env: Vec<(String, String)>,
    /// `auth: token` supplies credentials via GIT_ASKPASS; configured Git
    /// credential helpers must not override that token with stale stored
    /// credentials.
    token_auth: bool,
    state: SyncState,
    /// The state file's bytes as last loaded/written, so `save_state` can
    /// skip the write (and the re-read) when nothing changed.
    saved_state: Option<Vec<u8>>,
    scanner: Arc<Mutex<Scanner>>,
    hooks: Hooks,
    /// Ordinary (non-strict) sessions may skip a network round when the
    /// digest is unchanged and the remote was checked moments ago.
    allow_recent_skip: bool,
    /// When the remote head was last confirmed over the network.
    last_check: Option<Instant>,
    /// Digest of the local files as of the last successful round.
    last_round_digest: Option<u64>,
    /// Set by `Session::finish` (shared with the session) to stop a round
    /// in flight: `wait_child_timeout` kills the current git child when it
    /// flips, and `cycle_mode` returns at once. This is what bounds exit:
    /// a blocking git task detached by a timeout would otherwise keep the
    /// process alive at runtime shutdown.
    cancel: Arc<AtomicBool>,
}

/// Per-command git timeout: network operations get a shorter bound than
/// local plumbing, so a dead or hung remote fails in seconds instead of
/// hanging startup/exit on an OS-level TCP timeout.
fn git_timeout(args: &[&str]) -> Duration {
    match args.first().copied() {
        Some("fetch" | "push" | "ls-remote") => Duration::from_secs(30),
        _ => Duration::from_secs(60),
    }
}

/// Stop a git child and everything it spawned (ssh, remote helpers). On Unix
/// the child is placed in its own process group, so signalling `-pid` reaches
/// grandchildren that would otherwise keep inherited pipes open and outlive a
/// cancelled/timed-out round. Sends SIGTERM first so git can clean its lock
/// files, then SIGKILL after a short grace period.
fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut exited = false;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
        // The group id remains reserved while any grandchild is alive; if the
        // whole group is already gone this is a harmless ESRCH.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        if !exited {
            let _ = child.kill();
        }
    }
    if cfg!(not(unix)) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Spawn reader threads draining stdout/stderr (so a large batch — many
/// `cat-file` blobs out, many `hash-object` paths in — cannot deadlock on
/// full pipes), feed any stdin from a thread, and wait with a deadline:
/// on expiry the child tree is stopped and a timeout error returns.
fn wait_child_timeout(
    mut child: Child,
    input: Option<&[u8]>,
    timeout: Duration,
    what: &str,
    cancel: &AtomicBool,
) -> Result<Output> {
    fn drain<R: Read + Send + 'static>(mut r: R) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        rx
    }
    let stdout_rx = child.stdout.take().map(drain);
    let stderr_rx = child.stderr.take().map(drain);
    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), input) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) {
                    stop_child(&mut child);
                    bail!("git {what} cancelled");
                }
                if Instant::now() >= deadline {
                    stop_child(&mut child);
                    bail!("git {what} timed out after {}s", timeout.as_secs());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) => {
                stop_child(&mut child);
                return Err(e).with_context(|| format!("waiting for git {what}"));
            }
        }
    };
    // The child tree is gone; its pipes drain at once unless a grandchild
    // (e.g. ssh) inherited a descriptor — bound the total wait for both
    // streams, not each one separately.
    let grace = Instant::now() + Duration::from_secs(5);
    let recv = |rx: Option<std::sync::mpsc::Receiver<Vec<u8>>>| {
        rx.and_then(|rx| {
            let remaining = grace.saturating_duration_since(Instant::now());
            rx.recv_timeout(remaining).ok()
        })
        .unwrap_or_default()
    };
    let stdout = recv(stdout_rx);
    let stderr = recv(stderr_rx);
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

impl GitClient {
    pub fn open(
        root: PathBuf,
        cache_dir: PathBuf,
        lock_path: PathBuf,
        gc: &GitSyncConfig,
    ) -> Result<GitClient> {
        let remote = gc
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| anyhow!("sync.git.remote is not set"))?
            .to_string();
        if remote.chars().any(char::is_control) || remote.starts_with('-') {
            bail!("sync.git.remote: expected a Git URL or path without control characters");
        }
        if let Some((scheme, rest)) = remote.split_once("://") {
            let authority = rest.split('/').next().unwrap_or("");
            if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
                && authority.contains('@')
            {
                bail!(
                    "sync.git.remote must not embed credentials in an http(s) URL; use auth/token_env or a credential helper"
                );
            }
        }
        if !valid_branch(&gc.branch) {
            bail!("sync.git.branch: invalid branch name `{}`", gc.branch);
        }
        if let Some(path) = &gc.path {
            if !valid_prefix(path) {
                bail!("sync.git.path: invalid repository path `{path}`");
            }
        }
        if !matches!(gc.auth.as_str(), "auto" | "ssh" | "token" | "helper") {
            bail!(
                "sync.git.auth: expected auto, ssh, token or helper, got `{}`",
                gc.auth
            );
        }
        config::validate_git_remote_auth(&remote, &gc.auth)?;
        std::fs::create_dir_all(&cache_dir)
            .with_context(|| format!("creating {}", cache_dir.display()))?;
        let repo = cache_dir.join("repo.git");
        let newly_created = !repo.exists();
        if newly_created {
            let out = Command::new("git")
                .args(["init", "--bare", "--quiet"])
                .arg(&repo)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .context("could not run git (is Git installed?)")?;
            if !out.status.success() {
                bail!(
                    "git init --bare {} failed: {}",
                    repo.display(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
        let (mut state, state_bytes) = load_state_with_bytes(&cache_dir);
        if state.version < state_version() {
            // Blob cache entries from an older state format may lack the
            // cleaning flag; rehash local files once (the base map stays).
            state.blobs.clear();
            state.version = state_version();
        }
        if newly_created {
            // Blob objects from an older cache are gone; rehash local files next round.
            state.blobs.clear();
        }
        let legacy_identity =
            state.remote.is_none() && state.branch.is_none() && state.prefix.is_none();
        let identity_changed = !legacy_identity
            && (state.remote.as_deref() != Some(remote.as_str())
                || state.branch.as_deref() != Some(gc.branch.as_str())
                || state.prefix != gc.path);
        if identity_changed {
            // Different remote/branch/path: keep the local blob cache (Git blob
            // OIDs don't depend on the path) but forget the old shared base.
            state.base.clear();
            state.remote_commit = None;
            state.remote_tree = None;
            state.items = None;
        }
        if newly_created {
            state.remote_tree = None;
        }
        state.remote = Some(remote.clone());
        state.branch = Some(gc.branch.clone());
        state.prefix = gc.path.clone();
        let scope = scope_from_item_names(state.items.as_deref()).unwrap_or(Scope::LEGACY);
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        let env = auth_env(gc, &cache_dir)?;
        let mut scanner = Scanner::new(root.clone(), scope);
        scanner.seed_cache(
            state
                .blobs
                .iter()
                .map(|(path, b)| (path.clone(), b.size, b.mtime, b.fnv.clone())),
        );
        let scanner = Arc::new(Mutex::new(scanner));
        Ok(GitClient {
            root,
            cache_dir,
            repo,
            lock_path,
            remote,
            branch: gc.branch.clone(),
            prefix: gc.path.clone(),
            scope,
            clean_api_keys: gc.clean_api_keys,
            env,
            token_auth: gc.auth == "token",
            state,
            saved_state: state_bytes,
            scanner,
            hooks: Hooks::default(),
            allow_recent_skip: false,
            last_check: None,
            last_round_digest: None,
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Shared scanner handle (used by the background session's ScannerActor).
    pub fn scanner(&self) -> Arc<Mutex<Scanner>> {
        self.scanner.clone()
    }

    /// The item scope currently loaded from the repository.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    fn apply_scope(&mut self, scope: Scope) {
        if self.scope != scope {
            self.scope = scope;
            let sc = self.scanner.clone();
            sc.lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_scope(scope);
        }
    }

    /// Read `.item-settings` from the fetched remote head. `None` when the
    /// file is absent (legacy default scope), `Some(vec![])` when it is
    /// present and selects nothing.
    fn remote_items(&self, head: &str) -> Result<Option<Vec<String>>> {
        let path = self.full_repo_path(ITEM_SETTINGS_FILE);
        let out = self.exec_ok(&["ls-tree", "-z", head, "--", &path], &self.root, None, &[])?;
        if out.is_empty() {
            return Ok(None);
        }
        let chunk = out
            .split(|b| *b == 0)
            .find(|c| !c.is_empty())
            .ok_or_else(|| anyhow!("malformed git ls-tree output for {path}"))?;
        let tab = chunk
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(|| anyhow!("malformed git ls-tree output for {path}"))?;
        let meta = std::str::from_utf8(&chunk[..tab])
            .context("malformed git ls-tree metadata for .item-settings")?;
        let mut parts = meta.split_whitespace();
        let mode = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        if kind != "blob" || !matches!(mode, "100644" | "100755") || oid.is_empty() {
            bail!("unsupported .item-settings entry in remote Git tree ({mode} {kind})");
        }
        let bytes = self.exec_ok(&["cat-file", "blob", oid], &self.root, None, &[])?;
        Ok(Some(parse_item_settings_bytes(&bytes)?))
    }

    /// Load the scope for `head` (from cache when that exact commit was
    /// already listed), apply it to the scanner and report whether the
    /// persisted item setting changed.
    fn load_scope_for(&mut self, head: Option<&str>) -> Result<bool> {
        let items = match head {
            Some(h) => {
                if self
                    .state
                    .remote_tree
                    .as_ref()
                    .is_some_and(|c| c.commit == h)
                {
                    self.state.items.clone()
                } else {
                    self.remote_items(h)?
                }
            }
            None => None,
        };
        let scope = scope_from_item_names(items.as_deref())?;
        self.apply_scope(scope);
        let changed = self.state.items != items;
        if changed {
            self.state.items = items;
        }
        Ok(changed)
    }

    /// Push `.item-settings` with the selected items, so every client uses
    /// the same repository-wide scope.
    pub fn set_items(&mut self, scope: Scope) -> Result<()> {
        let _lock = SyncLock::acquire(&self.lock_path)?;
        self.clean_stale_git_state();
        let names: Vec<String> = scope.names().into_iter().map(str::to_string).collect();
        let bytes = item_settings_bytes(scope);
        let out = self.exec_ok(
            &["hash-object", "-w", "--stdin"],
            &self.root,
            Some(&bytes),
            &[],
        )?;
        let oid = String::from_utf8_lossy(&out).trim().to_string();
        if oid.is_empty() {
            bail!("git hash-object returned no id for .item-settings");
        }
        let mut last_race: Option<String> = None;
        for _ in 0..3 {
            let head = self.fetch_head()?;
            let ops = [TreeOp::Put {
                rel: ITEM_SETTINGS_FILE.to_string(),
                oid: oid.clone(),
            }];
            let commit = self.build_commit(head.as_deref(), &ops)?;
            match self.push_commit(&commit)? {
                Ok(()) => {
                    self.update_remote_ref(&commit);
                    self.state.items = Some(names.clone());
                    self.state.remote_commit = Some(commit);
                    self.state.remote_tree = None;
                    self.save_state()?;
                    self.apply_scope(scope);
                    return Ok(());
                }
                Err(race) => last_race = Some(race),
            }
        }
        bail!(
            "saving .item-settings kept racing with another device: {}",
            last_race.unwrap_or_default()
        )
    }

    fn full_repo_path(&self, rel: &str) -> String {
        match &self.prefix {
            Some(p) => format!("{p}/{rel}"),
            None => rel.to_string(),
        }
    }

    fn remote_ref(&self) -> String {
        format!("refs/remotes/tarpi/{}", self.branch)
    }

    fn command(&self, args: &[&str], cwd: &Path, extra_env: &[(&str, &str)]) -> Command {
        let mut c = Command::new("git");
        // Parent git environment variables (for example when tarpi is
        // launched from a git hook, IDE terminal or test) would override the
        // private bare cache, its index or its object store. Always remove
        // them; our own --git-dir / GIT_INDEX_FILE / GIT_* below are explicit.
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
        ] {
            c.env_remove(key);
        }
        // Point hooks at a folder that is never created: works on every
        // platform (unlike /dev/null, which does not exist on Windows).
        let no_hooks = self.cache_dir.join("hooks-disabled");
        c.arg("-c")
            .arg(format!("core.hooksPath={}", no_hooks.display()));
        if self.token_auth {
            // An empty helper value resets the helper list from system,
            // global and repository config, so the token askpass helper is
            // used instead of stale credentials in `store`, `cache`,
            // credential managers, or `gh auth git-credential`.
            c.arg("-c").arg("credential.helper=");
        }
        c.arg("--git-dir")
            .arg(&self.repo)
            .args(args)
            .current_dir(cwd);
        // Keep the git process and its children (ssh/remote helpers) in one
        // process group so a cancellation or timeout can stop all of them.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        for (k, v) in &self.env {
            c.env(k, v);
        }
        c.env("LC_ALL", "C");
        for (k, v) in extra_env {
            c.env(k, v);
        }
        c
    }

    fn exec(
        &self,
        args: &[&str],
        cwd: &Path,
        input: Option<&[u8]>,
        extra_env: &[(&str, &str)],
    ) -> Result<Output> {
        let mut cmd = self.command(args, cwd, extra_env);
        cmd.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().with_context(|| {
            format!(
                "could not run git {} (is Git installed?)",
                args.first().unwrap_or(&"")
            )
        })?;
        wait_child_timeout(
            child,
            input,
            git_timeout(args),
            args.first().copied().unwrap_or(""),
            &self.cancel,
        )
    }

    fn exec_ok(
        &self,
        args: &[&str],
        cwd: &Path,
        input: Option<&[u8]>,
        extra_env: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let what = args.first().copied().unwrap_or("command");
        let out = self.exec(args, cwd, input, extra_env)?;
        if !out.status.success() {
            bail!(
                "git {} failed: {}",
                what,
                redact_remote(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        Ok(out.stdout)
    }

    fn save_state(&mut self) -> Result<()> {
        // Compact JSON keeps a large state file small and faster to parse on
        // every startup; it is machine state, not meant for reading. The
        // in-memory copy of the last written bytes skips the re-read that
        // used to compare against the file on every save.
        let bytes = serde_json::to_vec(&self.state)?;
        if self.saved_state.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
        let path = self.cache_dir.join(".sync-state.json");
        write_atomic(&path, &bytes, None)?;
        self.saved_state = Some(bytes);
        Ok(())
    }

    /// Remove leftovers a killed/cancelled git child can leave in the private
    /// cache: stale `.lock` files (which otherwise make every later fetch or
    /// update-index fail with "File exists" forever) and temporary indexes
    /// from an interrupted commit build. Called under the sync round lock.
    fn clean_stale_git_state(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.cache_dir) {
            for e in rd.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("index.tarpi") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        fn remove_locks(dir: &Path, depth: usize) {
            if depth > 8 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let path = e.path();
                let Ok(ft) = e.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    remove_locks(&path, depth + 1);
                } else if ft.is_file() && e.file_name().to_string_lossy().ends_with(".lock") {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        remove_locks(&self.repo, 0);
        if let Ok(rd) = std::fs::read_dir(self.repo.join("objects").join("pack")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("tmp_") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    /// Point the cache's remote-tracking ref at a commit we just pushed, so
    /// the commit stays reachable (and never depends on `remote_commit` in
    /// state JSON alone) and the next fast path has an accurate local ref.
    fn update_remote_ref(&self, commit: &str) {
        let _ = self.exec_ok(
            &["update-ref", &self.remote_ref(), commit],
            &self.root,
            None,
            &[],
        );
    }

    /// The OID stored in the cache's loose ref, without spawning `git rev-parse`
    /// in the common case. Packed refs or missing refs fall back to Git.
    fn read_ref_oid(&self) -> Option<String> {
        let raw = std::fs::read_to_string(self.repo.join(self.remote_ref())).ok()?;
        let oid = raw.trim();
        if matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit()) {
            Some(oid.to_string())
        } else {
            None
        }
    }

    fn log_status(&self, res: &Result<Stats>) {
        let when = chrono::Local::now().format("%F %T");
        let line = match res {
            Ok(s) => {
                let commit = self
                    .state
                    .remote_commit
                    .as_deref()
                    .map(|c| &c[..c.len().min(12)])
                    .unwrap_or("-");
                format!(
                    "{} ok: {} downloaded, {} uploaded, {} deleted, {} conflicts; blobs {}/{}; commit {}{}\n",
                    when,
                    s.pulled,
                    s.pushed,
                    s.deleted,
                    s.conflicts,
                    s.blobs_fetched,
                    s.blobs_pushed,
                    commit,
                    if s.conflict_paths.is_empty() {
                        String::new()
                    } else {
                        format!("; conflicts: {}", s.conflict_paths.join(", "))
                    }
                )
            }
            Err(e) => format!("{} error: {:#}\n", when, e),
        };
        let _ = std::fs::write(self.cache_dir.join("sync.log"), line);
    }

    fn ls_remote_head(&self, branch_ref: &str) -> Result<Option<String>> {
        let ls = self.exec(
            &["ls-remote", "--heads", &self.remote, branch_ref],
            &self.root,
            None,
            &[],
        )?;
        if !ls.status.success() {
            bail!(
                "git ls-remote from {} failed: {}",
                redact_remote(&self.remote),
                redact_remote(String::from_utf8_lossy(&ls.stderr).trim())
            );
        }
        let text = std::str::from_utf8(&ls.stdout).context("git ls-remote output not UTF-8")?;
        for line in text.lines() {
            if let Some(oid) = line.split_whitespace().next() {
                if matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Ok(Some(oid.to_string()));
                }
            }
        }
        Ok(None)
    }

    /// Fetch the configured branch into the bare cache; returns its commit OID
    /// (`None` when the remote repository has no such branch yet). When the
    /// remote's current commit is already the cached one, a lightweight
    /// `ls-remote` confirms it instead of running a full fetch.
    fn fetch_head(&mut self) -> Result<Option<String>> {
        let cached_oid = self
            .state
            .remote_tree
            .as_ref()
            .filter(|c| self.state.remote_commit.as_deref() == Some(c.commit.as_str()))
            .map(|c| c.commit.clone());
        let branch_ref = format!("refs/heads/{}", self.branch);
        if let Some(cached) = cached_oid {
            let Some(remote_oid) = self.ls_remote_head(&branch_ref)? else {
                self.last_check = Some(Instant::now());
                return Ok(None);
            };
            self.last_check = Some(Instant::now());
            if remote_oid == cached {
                return Ok(Some(cached));
            }
        }
        let refspec = format!("+refs/heads/{0}:refs/remotes/tarpi/{0}", self.branch);
        let args = ["fetch", "--quiet", "--no-tags", &self.remote, &refspec];
        let out = self.exec(&args, &self.root, None, &[])?;
        if out.status.success() {
            self.last_check = Some(Instant::now());
            if let Some(oid) = self.read_ref_oid() {
                return Ok(Some(oid));
            }
            let rev = self.exec_ok(
                &["rev-parse", "--verify", &self.remote_ref()],
                &self.root,
                None,
                &[],
            )?;
            let oid = String::from_utf8_lossy(&rev).trim().to_string();
            if oid.is_empty() {
                return Ok(None);
            }
            return Ok(Some(oid));
        }
        let fetch_err = redact_remote(String::from_utf8_lossy(&out.stderr).trim());
        let ls = self.exec(
            &["ls-remote", "--heads", &self.remote, &branch_ref],
            &self.root,
            None,
            &[],
        )?;
        if ls.status.success() && ls.stdout.iter().all(|b| b.is_ascii_whitespace()) {
            self.last_check = Some(Instant::now());
            return Ok(None);
        }
        bail!(
            "git fetch from {} failed: {}",
            redact_remote(&self.remote),
            fetch_err
        );
    }

    fn head_commit_ms(&self, head: &str) -> u64 {
        self.exec_ok(&["show", "-s", "--format=%ct", head], &self.root, None, &[])
            .ok()
            .and_then(|b| String::from_utf8_lossy(&b).trim().parse::<u64>().ok())
            .map(|s| s.saturating_mul(1000))
            .unwrap_or_else(now_ms)
    }

    fn path_commit_ms(&self, head: &str, rel: &str) -> u64 {
        let full = self.full_repo_path(rel);
        self.exec_ok(
            &["log", "-1", "--format=%ct", head, "--", &full],
            &self.root,
            None,
            &[],
        )
        .ok()
        .and_then(|b| String::from_utf8_lossy(&b).trim().parse::<u64>().ok())
        .map(|s| s.saturating_mul(1000))
        .unwrap_or_else(|| self.head_commit_ms(head))
    }

    fn remote_entries(&self, head: &str) -> Result<HashMap<String, Entry>> {
        let out = self.exec_ok(&["ls-tree", "-r", "-z", "-l", head], &self.root, None, &[])?;
        let mut entries = HashMap::new();
        for chunk in out.split(|b| *b == 0) {
            if chunk.is_empty() {
                continue;
            }
            let Some(tab) = chunk.iter().position(|b| *b == b'\t') else {
                bail!("malformed git ls-tree output");
            };
            let meta =
                std::str::from_utf8(&chunk[..tab]).context("malformed git ls-tree metadata")?;
            let Ok(raw_path) = std::str::from_utf8(&chunk[tab + 1..]) else {
                // A non-UTF-8 path cannot be one of tarpi's shared files;
                // leave it alone in the tree rather than failing the sync.
                continue;
            };
            let mut parts = meta.split_whitespace();
            let mode = parts.next().unwrap_or("");
            let kind = parts.next().unwrap_or("");
            let oid = parts.next().unwrap_or("");
            let size = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let rel = if let Some(prefix) = &self.prefix {
                let Some(rest) = raw_path.strip_prefix(&format!("{prefix}/")) else {
                    continue;
                };
                rest.to_string()
            } else {
                raw_path.to_string()
            };
            if !valid_path(&rel) {
                if raw_path.split('/').any(|c| {
                    c.is_empty()
                        || c == "."
                        || c == ".."
                        || c.contains('\\')
                        || c.chars().any(char::is_control)
                }) {
                    bail!("malformed path in remote Git tree: {raw_path:?}");
                }
                continue;
            }
            if kind != "blob" || !matches!(mode, "100644" | "100755") {
                if self.scope.includes(&rel) {
                    bail!("unsupported remote Git entry {raw_path:?} ({mode} {kind})");
                }
                continue;
            }
            if !self.scope.includes(&rel) {
                continue;
            }
            entries.insert(
                rel.clone(),
                Entry {
                    path: rel,
                    size,
                    mtime: 0,
                    hash: oid.to_string(),
                },
            );
        }
        Ok(entries)
    }

    fn list_remote(
        &mut self,
        head: &str,
        scope_names: &[String],
    ) -> Result<(HashMap<String, Entry>, u64, bool)> {
        let cached = self
            .state
            .remote_tree
            .as_ref()
            .filter(|c| c.commit == head && c.scope == scope_names)
            .map(|c| (c.to_entries(), c.commit_time_ms));
        if let Some((entries, mut time)) = cached {
            let mut changed = false;
            if time == 0 {
                time = self.head_commit_ms(head);
                if let Some(c) = self.state.remote_tree.as_mut() {
                    c.commit_time_ms = time;
                }
                changed = true;
            }
            return Ok((entries, time, changed));
        }
        if let Some(hook) = self.hooks.before_list.as_mut() {
            hook();
        }
        let entries = self.remote_entries(head)?;
        let time = self.head_commit_ms(head);
        self.state.remote_tree = Some(RemoteTreeCache::from_entries(
            head,
            time,
            scope_names,
            &entries,
        ));
        Ok((entries, time, true))
    }

    /// Whether the remote branch has any file that this scope syncs. Only
    /// used when preparing a fresh `connect` copy (empty remote → seed from
    /// local; otherwise the remote data wins).
    fn remote_has_scoped_files(&mut self) -> Result<bool> {
        let _lock = SyncLock::acquire(&self.lock_path)?;
        self.clean_stale_git_state();
        let head = self.fetch_head()?;
        let _ = self.load_scope_for(head.as_deref())?;
        let Some(head) = head else {
            return Ok(false);
        };
        Ok(!self.remote_entries(&head)?.is_empty())
    }

    fn local_data(&mut self, found: &[Entry], extra_unreadable: Vec<String>) -> Result<LocalData> {
        let mut skip = extra_unreadable;
        let mut pending: Vec<&Entry> = Vec::new();
        let mut new_blobs: HashMap<String, BlobCache> = HashMap::new();
        let mut local_fnv: HashMap<String, String> = HashMap::new();
        for e in found {
            local_fnv.insert(e.path.clone(), e.hash.clone());
            let expected_cleaned = is_sync_cleaned_file(&e.path, self.clean_api_keys);
            if let Some(c) = self.state.blobs.get(&e.path) {
                if c.cleaned == expected_cleaned
                    && c.size == e.size
                    && c.mtime == e.mtime
                    && c.fnv == e.hash
                {
                    new_blobs.insert(e.path.clone(), c.clone());
                    continue;
                }
            }
            pending.push(e);
        }
        let mut batch: Vec<&Entry> = Vec::new();
        let mut singles: Vec<&Entry> = Vec::new();
        let clean_api = self.clean_api_keys;
        for e in pending {
            if e.path == "config.yaml"
                || is_sync_cleaned_file(&e.path, clean_api)
                || e.path.contains('\n')
            {
                singles.push(e);
            } else {
                batch.push(e);
            }
        }
        if !batch.is_empty() {
            let mut input = String::new();
            for e in &batch {
                input.push_str(&e.path);
                input.push('\n');
            }
            let batch_oids = match self.exec(
                &["hash-object", "-w", "--stdin-paths"],
                &self.root,
                Some(input.as_bytes()),
                &[],
            ) {
                Ok(out) if out.status.success() => std::str::from_utf8(&out.stdout)
                    .ok()
                    .map(|text| {
                        text.lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .filter(|oids| oids.len() == batch.len()),
                // A file vanished or became unreadable between the scan and
                // this batch, or git printed fewer ids. Try each path on its
                // own so one transient file never fails the whole round.
                Ok(_) => None,
                Err(e) => return Err(e),
            };
            if let Some(oids) = batch_oids {
                for (e, oid) in batch.iter().zip(oids) {
                    new_blobs.insert(
                        e.path.clone(),
                        BlobCache {
                            size: e.size,
                            mtime: e.mtime,
                            fnv: e.hash.clone(),
                            blob: oid,
                            cleaned: false,
                        },
                    );
                }
            } else {
                for e in &batch {
                    let path = to_fs(&self.root, &e.path);
                    let bytes = match std::fs::read(&path) {
                        Ok(b) => b,
                        Err(_) => {
                            skip.push(e.path.clone());
                            continue;
                        }
                    };
                    let out = self.exec_ok(
                        &["hash-object", "-w", "--stdin"],
                        &self.root,
                        Some(&bytes),
                        &[],
                    )?;
                    let oid = String::from_utf8_lossy(&out).trim().to_string();
                    let (size, mtime) = std::fs::metadata(&path)
                        .map(|m| (m.len(), mtime_ms(&m)))
                        .unwrap_or((bytes.len() as u64, e.mtime));
                    new_blobs.insert(
                        e.path.clone(),
                        BlobCache {
                            size,
                            mtime,
                            fnv: hash_bytes(&bytes),
                            blob: oid,
                            cleaned: false,
                        },
                    );
                }
            }
        }
        for e in singles {
            let path = to_fs(&self.root, &e.path);
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(_) => {
                    skip.push(e.path.clone());
                    continue;
                }
            };
            let cleaned = is_sync_cleaned_file(&e.path, self.clean_api_keys);
            let to_hash: Vec<u8> = if e.path == "config.yaml" {
                config_without_sync_bytes(&bytes)
            } else if cleaned {
                clean_sync_bytes(&e.path, &bytes, self.clean_api_keys)
            } else {
                bytes.clone()
            };
            let out = self.exec_ok(
                &["hash-object", "-w", "--stdin"],
                &self.root,
                Some(&to_hash),
                &[],
            )?;
            let oid = String::from_utf8_lossy(&out).trim().to_string();
            let (size, mtime) = std::fs::metadata(&path)
                .map(|m| (m.len(), mtime_ms(&m)))
                .unwrap_or((bytes.len() as u64, e.mtime));
            new_blobs.insert(
                e.path.clone(),
                BlobCache {
                    size,
                    mtime,
                    fnv: hash_bytes(&bytes),
                    blob: oid,
                    cleaned,
                },
            );
        }
        let blobs_changed = self.state.blobs != new_blobs;
        self.state.blobs = new_blobs;
        let mut local = HashMap::new();
        for e in found {
            if let Some(c) = self.state.blobs.get(&e.path) {
                local.insert(
                    e.path.clone(),
                    Entry {
                        path: e.path.clone(),
                        size: c.size,
                        mtime: c.mtime,
                        hash: c.blob.clone(),
                    },
                );
            }
        }
        Ok((local, local_fnv, skip, blobs_changed))
    }

    fn fetch_blobs_batch(&self, oids: &HashSet<String>) -> Result<HashMap<String, Vec<u8>>> {
        if oids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut list: Vec<&String> = oids.iter().collect();
        list.sort();
        let mut input = String::new();
        for oid in &list {
            input.push_str(oid);
            input.push('\n');
        }
        let out = self.exec_ok(
            &["cat-file", "--batch"],
            &self.root,
            Some(input.as_bytes()),
            &[],
        )?;
        let mut map = HashMap::new();
        let mut pos = 0usize;
        for want in list {
            let rest = &out[pos..];
            let nl = rest
                .iter()
                .position(|b| *b == b'\n')
                .ok_or_else(|| anyhow!("malformed git cat-file output for {want}"))?;
            let header = String::from_utf8_lossy(&rest[..nl]);
            let mut hp = header.split_whitespace();
            let oid = hp.next().unwrap_or("");
            let kind = hp.next().unwrap_or("");
            let size: usize = hp
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| anyhow!("malformed git cat-file header: {header:?}"))?;
            if kind != "blob" {
                bail!("remote object {oid} is not a blob ({kind})");
            }
            if size > MAX_FILE {
                bail!(
                    "remote file is too large to sync ({} bytes, limit {} MB)",
                    size,
                    MAX_FILE / (1024 * 1024)
                );
            }
            let start = pos + nl + 1;
            let end = start
                .checked_add(size)
                .ok_or_else(|| anyhow!("git cat-file size overflow"))?;
            if end > out.len() {
                bail!("truncated git cat-file output for {want}");
            }
            map.insert(oid.to_string(), out[start..end].to_vec());
            pos = end + if out.get(end) == Some(&b'\n') { 1 } else { 0 };
        }
        Ok(map)
    }

    fn pull_oid(&mut self, rel: &str, oid: &str, bytes: &[u8], mtime: u64) -> Result<()> {
        let dest = to_fs(&self.root, rel);
        let written: Vec<u8> = if rel == "config.yaml" {
            let local_old = std::fs::read(&dest).ok();
            let merged = merge_config_sync(local_old.as_deref(), bytes);
            write_atomic(&dest, &merged, Some(mtime))?;
            merged
        } else if is_sync_cleaned_file(rel, self.clean_api_keys) {
            let local_old = std::fs::read(&dest).ok();
            let merged = merge_sync_bytes(rel, local_old.as_deref(), bytes, self.clean_api_keys);
            write_atomic(&dest, &merged, Some(mtime))?;
            merged
        } else {
            write_atomic(&dest, bytes, Some(mtime))?;
            bytes.to_vec()
        };
        if let Ok(meta) = std::fs::metadata(&dest) {
            self.state.blobs.insert(
                rel.to_string(),
                BlobCache {
                    size: meta.len(),
                    mtime: mtime_ms(&meta),
                    fnv: hash_bytes(&written),
                    blob: oid.to_string(),
                    cleaned: is_sync_cleaned_file(rel, self.clean_api_keys),
                },
            );
        }
        Ok(())
    }

    fn backup_local(&self, rel: &str) -> Result<PathBuf> {
        let path = to_fs(&self.root, rel);
        backup_to_conflict(&path)
    }

    fn backup_remote(&self, rel: &str, bytes: &[u8]) -> Result<PathBuf> {
        let path = to_fs(&self.root, rel);
        write_conflict_copy(&path, bytes)
    }

    fn build_commit(&self, head: Option<&str>, ops: &[TreeOp]) -> Result<String> {
        // A distinct index path per build cannot collide with a stale index
        // or lock left by a killed/cancelled previous round.
        let index = self
            .cache_dir
            .join(format!("index.tarpi-{}", uuid::Uuid::new_v4().simple()));
        let index_lock = self.cache_dir.join(format!(
            "{}.lock",
            index
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("index")
        ));
        let index_str = index.to_string_lossy().to_string();
        let extra = [("GIT_INDEX_FILE", index_str.as_str())];
        let result = (|| -> Result<String> {
            match head {
                Some(h) => {
                    self.exec_ok(&["read-tree", h], &self.root, None, &extra)?;
                }
                None => {
                    self.exec_ok(&["read-tree", "--empty"], &self.root, None, &extra)?;
                }
            }
            let zero_len = head
                .map(str::len)
                .filter(|n| matches!(n, 40 | 64))
                .unwrap_or(40);
            for op in ops {
                match op {
                    TreeOp::Put { rel, oid } => {
                        let full = self.full_repo_path(rel);
                        let cacheinfo = format!("100644,{oid},{full}");
                        self.exec_ok(
                            &["update-index", "--add", "--cacheinfo", &cacheinfo],
                            &self.root,
                            None,
                            &extra,
                        )?;
                    }
                    TreeOp::Delete { rel } => {
                        let full = self.full_repo_path(rel);
                        // `update-index --force-remove` refuses to run in a bare
                        // repository ("must be run in a work tree"); the index-info
                        // form removes the path without needing one.
                        let zero = "0".repeat(zero_len);
                        let input = format!("0 {zero}\t{full}\n");
                        self.exec_ok(
                            &["update-index", "--index-info"],
                            &self.root,
                            Some(input.as_bytes()),
                            &extra,
                        )?;
                    }
                }
            }
            let tree_out = self.exec_ok(&["write-tree"], &self.root, None, &extra)?;
            let tree = String::from_utf8_lossy(&tree_out).trim().to_string();
            if tree.is_empty() {
                bail!("git write-tree returned no tree");
            }
            let message = format!("tarpi sync: {} file(s)", ops.len());
            let ident = [
                ("GIT_AUTHOR_NAME", "tarpi"),
                ("GIT_AUTHOR_EMAIL", "tarpi@localhost"),
                ("GIT_COMMITTER_NAME", "tarpi"),
                ("GIT_COMMITTER_EMAIL", "tarpi@localhost"),
            ];
            let mut args: Vec<&str> = vec!["commit-tree", &tree];
            if let Some(h) = head {
                args.push("-p");
                args.push(h);
            }
            args.push("-m");
            args.push(&message);
            let out = self.exec_ok(&args, &self.root, None, &ident)?;
            let commit = String::from_utf8_lossy(&out).trim().to_string();
            if commit.is_empty() {
                bail!("git commit-tree returned no commit");
            }
            Ok(commit)
        })();
        let _ = std::fs::remove_file(&index);
        let _ = std::fs::remove_file(&index_lock);
        result
    }

    fn push_commit(&self, commit: &str) -> Result<std::result::Result<(), String>> {
        let refspec = format!("{commit}:refs/heads/{}", self.branch);
        let out = self.exec(
            &["push", "--quiet", "--no-verify", &self.remote, &refspec],
            &self.root,
            None,
            &[],
        )?;
        if out.status.success() {
            return Ok(Ok(()));
        }
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let clean = redact_remote(text.trim());
        if is_non_fast_forward(&text) {
            return Ok(Err(clean));
        }
        bail!(
            "git push to {} failed: {}",
            redact_remote(&self.remote),
            clean
        );
    }

    /// How long a network-remote check stays skippable in an ordinary
    /// session when nothing changed locally (see `allow_recent_skip`).
    const RECENT_CHECK_WINDOW: Duration = Duration::from_secs(120);

    /// Digest of the local synced files right now (one scanner pass).
    fn digest_now(&self) -> u64 {
        let sc = self.scanner.clone();
        let mut scanner = sc.lock().unwrap_or_else(|e| e.into_inner());
        crate::mirror::digest(&scanner.scan())
    }

    /// Whether this device has ever completed a sync round (persisted
    /// state exists): a fresh device must sync before its (empty) local
    /// data is trusted, a previously-synced one can defer to background.
    fn needs_initial_sync(&self) -> bool {
        self.state.remote_commit.is_none()
            && self.state.base.is_empty()
            && self.state.remote_tree.is_none()
    }

    pub fn cycle_mode(&mut self, mode: SyncMode) -> Result<Stats> {
        // Cancelled (session finishing past its deadline): report nothing
        // done instead of starting another round.
        if self.cancel.load(Ordering::Relaxed) {
            return Ok(Stats::default());
        }
        // Ordinary sessions only: nothing changed locally and the remote
        // was confirmed moments ago — a fresh network round trip would
        // learn nothing new.
        if self.allow_recent_skip
            && mode == SyncMode::Once
            && self
                .last_check
                .is_some_and(|t| t.elapsed() < Self::RECENT_CHECK_WINDOW)
            && self
                .last_round_digest
                .is_some_and(|d| d == self.digest_now())
        {
            return Ok(Stats::default());
        }
        let _lock = SyncLock::acquire(&self.lock_path)?;
        self.clean_stale_git_state();
        let mut total = Stats::default();
        for _ in 0..3 {
            match self.round(mode) {
                Ok((stats, race)) => {
                    total.merge(stats);
                    if !race {
                        self.last_round_digest = Some(self.digest_now());
                        self.log_status(&Ok(total.clone()));
                        return Ok(total);
                    }
                }
                Err(e) => {
                    self.log_status(&Err(anyhow!("{:#}", e)));
                    return Err(e);
                }
            }
        }
        let err = anyhow!(
            "push kept racing with another device after 3 attempts; local changes are kept for the next round"
        );
        self.log_status(&Err(anyhow!("{:#}", err)));
        Err(err)
    }

    pub fn cycle(&mut self) -> Result<Stats> {
        self.cycle_mode(SyncMode::Once)
    }

    fn round(&mut self, mode: SyncMode) -> Result<(Stats, bool)> {
        let head = self.fetch_head()?;
        let mut state_dirty = self.load_scope_for(head.as_deref())?;
        let scope_names: Vec<String> = self.scope.names().into_iter().map(str::to_string).collect();
        let (mut remote, head_time_ms, remote_dirty) = match &head {
            Some(h) => self.list_remote(h, &scope_names)?,
            None => {
                let dirty = self.state.remote_tree.take().is_some();
                (HashMap::new(), now_ms(), dirty)
            }
        };
        state_dirty |= remote_dirty;

        let sc = self.scanner.clone();
        let (found, local_unreadable) = {
            let mut scanner = sc.lock().unwrap_or_else(|e| e.into_inner());
            let found = scanner.scan();
            (found, scanner.unreadable())
        };
        let (local, local_fnv, skip, blobs_changed) = self.local_data(&found, local_unreadable)?;
        state_dirty |= blobs_changed;

        if remote.is_empty() && self.state.base.keys().any(|p| self.scope.includes(p)) {
            bail!(
                "the remote repository lists no files, but this device has synced files before; \
                 nothing is deleted (is the repository/branch still the same?)"
            );
        }
        if local.is_empty()
            && skip.is_empty()
            && self.state.base.keys().any(|p| self.scope.includes(p))
        {
            let before = self.state.base.len();
            self.state.base.retain(|p, _| !self.scope.includes(p));
            if self.state.base.len() != before {
                state_dirty = true;
            }
        }

        if let Some(h) = &head {
            for (path, r) in remote.iter_mut() {
                let l = local.get(path);
                let b = self.state.base.get(path);
                let l_changed = l.map(|e| e.hash.as_str()) != b.map(String::as_str);
                let r_changed = r.hash.as_str() != b.map(String::as_str).unwrap_or("");
                if l.is_some()
                    && l_changed
                    && r_changed
                    && l.map(|e| e.hash.as_str()) != Some(r.hash.as_str())
                {
                    r.mtime = self.path_commit_ms(h, path);
                } else {
                    r.mtime = head_time_ms;
                }
            }
        }

        let mut actions = plan(&self.state.base, &local, &remote);
        actions.retain(|a| self.scope.includes(a.path()) && !is_skipped(&skip, a.path()));

        let mut need_oids: HashSet<String> = HashSet::new();
        for a in &actions {
            let wanted = match (a, mode) {
                (Action::Pull(p), SyncMode::Once | SyncMode::Pull)
                | (Action::ConflictPull(p), SyncMode::Once | SyncMode::Pull) => {
                    remote.get(p).map(|e| e.hash.clone())
                }
                (Action::ConflictPush(p), SyncMode::Once | SyncMode::Push) => {
                    remote.get(p).map(|e| e.hash.clone())
                }
                _ => None,
            };
            if let Some(oid) = wanted {
                if let Some(entry) = remote.values().find(|e| e.hash == oid) {
                    if entry.size > MAX_FILE as u64 {
                        bail!(
                            "{} is too large to sync ({} bytes, limit {} MB)",
                            entry.path,
                            entry.size,
                            MAX_FILE / (1024 * 1024)
                        );
                    }
                }
                need_oids.insert(oid);
            }
        }
        let blobs = self.fetch_blobs_batch(&need_oids)?;

        let mut stats = Stats {
            blobs_fetched: blobs.len(),
            ..Default::default()
        };
        if let Some(hook) = self.hooks.before_apply.as_mut() {
            hook();
        }
        let mut base_local = self.state.base.clone();
        let mut base_all = self.state.base.clone();
        let mut ops: Vec<TreeOp> = Vec::new();
        let mut pushed_count = 0usize;
        let mut deleted_remote_count = 0usize;
        let mut conflict_count = 0usize;
        let mut conflict_paths: Vec<String> = Vec::new();

        for a in actions {
            match (a, mode) {
                (Action::Settled(p), _) => match local.get(&p) {
                    Some(e) => {
                        base_local.insert(p.clone(), e.hash.clone());
                        base_all.insert(p, e.hash.clone());
                    }
                    None => {
                        base_local.remove(&p);
                        base_all.remove(&p);
                    }
                },
                (Action::Pull(p), SyncMode::Once | SyncMode::Pull) => {
                    if !copy_unchanged(
                        &to_fs(&self.root, &p),
                        local_fnv.get(&p).map(String::as_str),
                    ) {
                        continue;
                    }
                    let Some(r) = remote.get(&p) else { continue };
                    let Some(bytes) = blobs.get(&r.hash) else {
                        continue;
                    };
                    self.pull_oid(&p, &r.hash, bytes, r.mtime)?;
                    base_local.insert(p.clone(), r.hash.clone());
                    base_all.insert(p, r.hash.clone());
                    stats.pulled += 1;
                }
                (Action::ConflictPull(p), SyncMode::Once | SyncMode::Pull) => {
                    // Same guard as a plain pull: if this device saved the file
                    // after the scan, leave the newer local version alone for
                    // the next round instead of overwriting it.
                    if !copy_unchanged(
                        &to_fs(&self.root, &p),
                        local_fnv.get(&p).map(String::as_str),
                    ) {
                        continue;
                    }
                    let conflict = self.backup_local(&p)?;
                    let Some(r) = remote.get(&p) else { continue };
                    let Some(bytes) = blobs.get(&r.hash) else {
                        continue;
                    };
                    conflict_paths.push(format!(
                        "{p} -> {} (remote kept)",
                        conflict
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("conflict copy")
                    ));
                    self.pull_oid(&p, &r.hash, bytes, r.mtime)?;
                    base_local.insert(p.clone(), r.hash.clone());
                    base_all.insert(p, r.hash.clone());
                    stats.pulled += 1;
                    stats.conflicts += 1;
                }
                (Action::DeleteLocal(p), SyncMode::Once | SyncMode::Pull) => {
                    if !copy_unchanged(
                        &to_fs(&self.root, &p),
                        local_fnv.get(&p).map(String::as_str),
                    ) {
                        continue;
                    }
                    let dest = to_fs(&self.root, &p);
                    match std::fs::remove_file(&dest) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e).with_context(|| format!("deleting {p}")),
                    }
                    base_local.remove(&p);
                    base_all.remove(&p);
                    self.state.blobs.remove(&p);
                    stats.deleted += 1;
                }
                (Action::Push(p), SyncMode::Once | SyncMode::Push) => {
                    let Some(l) = local.get(&p) else { continue };
                    if l.size > MAX_FILE as u64 {
                        bail!(
                            "{} is too large to share (over {} MB)",
                            p,
                            MAX_FILE / (1024 * 1024)
                        );
                    }
                    ops.push(TreeOp::Put {
                        rel: p.clone(),
                        oid: l.hash.clone(),
                    });
                    base_all.insert(p.clone(), l.hash.clone());
                    pushed_count += 1;
                }
                (Action::ConflictPush(p), SyncMode::Once | SyncMode::Push) => {
                    let Some(l) = local.get(&p) else { continue };
                    if l.size > MAX_FILE as u64 {
                        bail!(
                            "{} is too large to share (over {} MB)",
                            p,
                            MAX_FILE / (1024 * 1024)
                        );
                    }
                    let Some(r) = remote.get(&p) else { continue };
                    let Some(bytes) = blobs.get(&r.hash) else {
                        continue;
                    };
                    let conflict = self.backup_remote(&p, bytes)?;
                    conflict_paths.push(format!(
                        "{p} -> {} (local kept)",
                        conflict
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("conflict copy")
                    ));
                    ops.push(TreeOp::Put {
                        rel: p.clone(),
                        oid: l.hash.clone(),
                    });
                    base_all.insert(p.clone(), l.hash.clone());
                    pushed_count += 1;
                    conflict_count += 1;
                }
                (Action::DeleteRemote(p), SyncMode::Once | SyncMode::Push) => {
                    ops.push(TreeOp::Delete { rel: p.clone() });
                    base_all.remove(&p);
                    deleted_remote_count += 1;
                }
                _ => {}
            }
        }

        if pushed_count > 0 {
            stats.blobs_pushed = ops
                .iter()
                .filter_map(|op| match op {
                    TreeOp::Put { oid, .. } => Some(oid.as_str()),
                    _ => None,
                })
                .collect::<HashSet<_>>()
                .len();
        }

        // No conflict path list for a pull-only/conflict-pull round with no push.
        if ops.is_empty() {
            let base_changed = self.state.base != base_all;
            let head_changed = self.state.remote_commit != head;
            self.state.base = base_all;
            self.state.remote_commit = head;
            if state_dirty || base_changed || head_changed {
                self.save_state()?;
            }
            stats.conflict_paths = conflict_paths;
            return Ok((stats, false));
        }

        if let Some(hook) = self.hooks.before_push.as_mut() {
            hook();
        }

        let commit = match self.build_commit(head.as_deref(), &ops) {
            Ok(c) => c,
            Err(e) => {
                self.state.base = base_local;
                let _ = self.save_state();
                return Err(e);
            }
        };
        let pushed = match self.push_commit(&commit) {
            Ok(Ok(())) => true,
            Ok(Err(_race)) => false,
            Err(e) => {
                self.state.base = base_local;
                let _ = self.save_state();
                return Err(e);
            }
        };
        if !pushed {
            self.state.base = base_local;
            let _ = self.save_state();
            return Ok((stats, true));
        }
        self.state.base = base_all;
        self.state.remote_commit = Some(commit.clone());
        self.update_remote_ref(&commit);
        let commit_time_ms = self.head_commit_ms(&commit);
        let mut cache = self
            .state
            .remote_tree
            .take()
            .unwrap_or_else(|| RemoteTreeCache {
                commit: commit.clone(),
                commit_time_ms,
                scope: scope_names.clone(),
                entries: HashMap::new(),
            });
        cache.commit = commit;
        cache.commit_time_ms = commit_time_ms;
        cache.scope = scope_names;
        cache.apply_ops(&ops, &local);
        self.state.remote_tree = Some(cache);
        self.save_state()?;
        stats.pushed += pushed_count;
        stats.deleted += deleted_remote_count;
        stats.conflicts += conflict_count;
        stats.conflict_paths = conflict_paths;
        stats.commits_pushed += 1;
        Ok((stats, false))
    }

    /// One-way pull of everything the remote offers into this data root,
    /// keeping differing local copies as conflict files. No state is saved.
    pub fn migrate(&mut self) -> Result<MigrateStats> {
        let _lock = SyncLock::acquire(&self.lock_path)?;
        self.clean_stale_git_state();
        let head = self.fetch_head()?;
        let Some(head) = head else {
            return Ok(MigrateStats::default());
        };
        let _ = self.load_scope_for(Some(&head))?;
        let scope_names: Vec<String> = self.scope.names().into_iter().map(str::to_string).collect();
        let (remote, head_time, _) = self.list_remote(&head, &scope_names)?;

        // Hash local files in one batch (and reuse the blob cache when there
        // is one) and compare blob OIDs: unchanged files never need their
        // remote blob downloaded just to be skipped.
        let sc = self.scanner.clone();
        let (found, local_unreadable) = {
            let mut scanner = sc.lock().unwrap_or_else(|e| e.into_inner());
            let found = scanner.scan();
            let unreadable = scanner.unreadable();
            let found: Vec<Entry> = found
                .into_iter()
                .filter(|e| remote.contains_key(&e.path))
                .collect();
            (found, unreadable)
        };
        let (local, _local_fnv, skip, _blobs_changed) =
            self.local_data(&found, local_unreadable)?;
        let mut need_oids: HashSet<String> = HashSet::new();
        for e in remote.values() {
            if is_skipped(&skip, &e.path) {
                continue;
            }
            if !local.get(&e.path).is_some_and(|l| l.hash == e.hash) {
                need_oids.insert(e.hash.clone());
            }
        }
        let blobs = self.fetch_blobs_batch(&need_oids)?;
        let mut entries: Vec<Entry> = remote.into_values().collect();
        entries.sort_by_key(|e| e.path == "config.yaml");
        let mut stats = MigrateStats {
            blobs_fetched: blobs.len(),
            ..Default::default()
        };
        let mut first_err: Option<anyhow::Error> = None;
        for e in entries {
            if is_skipped(&skip, &e.path) {
                stats.unreadable += 1;
                continue;
            }
            // The local blob OID already matches the remote one (including
            // cleaned API keys and config without the machine-local sync block).
            if local.get(&e.path).is_some_and(|l| l.hash == e.hash) {
                stats.unchanged += 1;
                continue;
            }
            let Some(bytes) = blobs.get(&e.hash) else {
                continue;
            };
            let dest = to_fs(&self.root, &e.path);
            let cleaned = is_sync_cleaned_file(&e.path, self.clean_api_keys);
            match std::fs::read(&dest) {
                Ok(_) => {
                    if let Err(err) = backup_to_conflict(&dest) {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        continue;
                    }
                    stats.replaced += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    stats.unreadable += 1;
                    continue;
                }
            }
            let to_write: Vec<u8> = if e.path == "config.yaml" {
                let old = std::fs::read(&dest).ok();
                merge_config_sync(old.as_deref(), bytes)
            } else if cleaned {
                let old = std::fs::read(&dest).ok();
                merge_sync_bytes(&e.path, old.as_deref(), bytes, self.clean_api_keys)
            } else {
                bytes.clone()
            };
            if let Err(err) = write_atomic(&dest, &to_write, Some(head_time)) {
                if first_err.is_none() {
                    first_err = Some(err);
                }
                continue;
            }
            stats.downloaded += 1;
            if e.path == "config.yaml" {
                stats.config = true;
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(stats)
    }
}

/// Human-readable status for `tarpi git-sync --status`.
pub fn status_text(gc: &GitSyncConfig, cache_dir: &Path) -> String {
    let mut out = String::new();
    out.push_str("git sync status\n");
    if !gc.is_configured() {
        out.push_str("  configured: no (set sync.git.remote in config.yaml)\n");
        return out;
    }
    out.push_str(&format!(
        "  remote: {}\n",
        redact_remote(gc.remote.as_deref().unwrap_or(""))
    ));
    out.push_str(&format!("  branch: {}\n", gc.branch));
    out.push_str(&format!(
        "  path: {}\n",
        gc.path.as_deref().unwrap_or("(repository root)")
    ));
    let state = load_state(cache_dir);
    let scope = scope_from_item_names(state.items.as_deref()).unwrap_or(Scope::LEGACY);
    let items = if scope.names().is_empty() {
        "nothing".to_string()
    } else {
        scope.names().join(", ")
    };
    out.push_str(&format!("  items: {items}\n"));
    if gc.clean_api_keys {
        out.push_str(
            "  api keys: cleaned (clean_api_keys: true; local keys stay on each device)\n",
        );
    } else {
        out.push_str(
            "  api keys: NOT cleaned (clean_api_keys: false; raw API keys will be stored in the repository)\n",
        );
    }
    out.push_str(&format!(
        "  last commit: {}\n",
        state.remote_commit.as_deref().unwrap_or("none")
    ));
    match std::fs::read_to_string(cache_dir.join("sync.log")) {
        Ok(log) if !log.trim().is_empty() => {
            out.push_str(&format!("  last log: {}\n", log.trim()));
        }
        _ => out.push_str("  last log: none\n"),
    }
    out
}

/// Background sync session for a running chat.
pub struct Session {
    client: Arc<Mutex<GitClient>>,
    task: tokio::task::AbortHandle,
    /// Shared with the client: set on finish, so a round in flight stops
    /// (its current git child is killed) instead of outliving the exit.
    cancel: Arc<AtomicBool>,
}

impl Session {
    /// Stop the background loop and return at once — deliberately **no
    /// final round on quit**. The loop already syncs continuously while
    /// the chat runs (debounced after saves, plus the periodic timer), so
    /// a final round at exit would only re-sync what is already synced,
    /// or force the deferred first round of a just-started session to
    /// happen at quit for no reason. Anything unsynced (the last
    /// seconds' changes, or a round cancelled here) stays local and goes
    /// out at the next session's first round.
    ///
    /// A round in flight when this runs is cancelled (its current git
    /// child is killed, a queued round returns at once on the lock), and
    /// finish waits briefly — bounded — for the client lock to come free,
    /// so no detached blocking work outlives the process exit.
    pub async fn finish(self) {
        self.task.abort();
        self.cancel.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.client.try_lock().is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Apply a `connect --use git` copy's repository item scope to the shared
/// paths the UI reads (api/formatting/config/command history).
fn apply_git_scope_config(scope: Scope, services: &crate::services::Services) {
    config::set_api_local(!scope.api);
    config::set_formatting_shared(scope.formatting);
    config::set_config_shared(scope.config);
    config::set_command_hist_shared(scope.command_hist);
    services.set_root(config::storage_root());
}

/// Open the configured provider and optionally run the first round. Returns
/// `None` when no `sync.git:` remote is configured.
pub async fn start_session(
    services: Arc<crate::services::Services>,
    cfg: &config::FileConfig,
    strict_initial: bool,
    announce: bool,
    seed_from: Option<PathBuf>,
    apply_config_scope: bool,
) -> Result<Option<Session>> {
    let sync = cfg.sync();
    let gc = sync.git;
    if !gc.is_configured() {
        return Ok(None);
    }
    let local = config::local_dir().ok_or_else(|| anyhow!("no config directory on this system"))?;
    let root = config::data_root().unwrap_or_else(|| local.clone());
    let cache_dir = cache_dir_for(&local, &root);
    let lock_path = local.join(".sync.lock");
    let clean_api = gc.clean_api_keys;
    let remote_label = redact_remote(gc.remote.as_deref().unwrap_or(""));
    let branch = gc.branch.clone();
    let interval_secs = gc.interval_secs;

    let open_root = root.clone();
    let open_cache = cache_dir.clone();
    let open_lock = lock_path.clone();
    let open_gc = gc.clone();
    let mut opened = tokio::task::spawn_blocking(move || {
        GitClient::open(open_root, open_cache, open_lock, &open_gc)
    })
    .await
    .map_err(|e| anyhow!("opening git sync: {}", e))??;
    // Ordinary sessions may skip a just-checked remote; strict sessions
    // (`tarpi connect --use git`) always do the network round.
    opened.allow_recent_skip = !strict_initial;
    let cancel = Arc::new(AtomicBool::new(false));
    opened.cancel = cancel.clone();
    // A device that has never synced must pull before its local data is
    // trusted (blocking, as before). A previously-synced device opens on
    // its local copy and defers the first round to the background loop,
    // so startup no longer waits on the network.
    let needs_initial = strict_initial || opened.needs_initial_sync();
    let client = Arc::new(Mutex::new(opened));

    // A fresh `connect --use git` copy starts empty. If the repository has no
    // scoped files yet, seed it from the device's local data so first-time
    // setup can upload what is already here; otherwise the initial round
    // pulls the repository into the copy and local files are left untouched.
    if let Some(seed) = seed_from.as_deref().filter(|seed| *seed != root.as_path()) {
        let c = client.clone();
        let seed = seed.to_path_buf();
        let copy_root = root.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let empty = std::fs::read_dir(&copy_root)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false);
            if !empty {
                return Ok(());
            }
            let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
            if g.remote_has_scoped_files()? {
                return Ok(());
            }
            let scope = g.scope();
            seed_copy_from_local(&seed, &copy_root, scope)
        })
        .await
        .map_err(|e| anyhow!("preparing git sync copy: {}", e))??;
    }

    if !announce {
        // Ordinary `tarpi` sessions sync silently; still surface risky options.
        eprint_warnings(clean_api);
    }
    if announce {
        println!("Syncing with git {} {} ...", remote_label, branch);
        print_warnings(clean_api);
    }

    let deferred_initial = !needs_initial;
    let mut initial_failed = false;
    if needs_initial {
        let first = {
            let c = client.clone();
            tokio::task::spawn_blocking(move || {
                let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
                g.cycle()
            })
            .await
            .map_err(|e| anyhow!("git sync task failed: {}", e))?
        };
        match &first {
            Ok(stats) => {
                if announce {
                    match stats.describe() {
                        Some(t) => println!("{}", t),
                        None => println!("already in step"),
                    }
                }
            }
            Err(e) => {
                if strict_initial {
                    return Err(anyhow!("{:#}", e));
                }
                initial_failed = true;
                if announce {
                    eprintln!(
                        "tarpi: git sync failed: {:#} (local changes kept; will retry)",
                        e
                    );
                }
            }
        }
    }

    let initial_scope = client.lock().unwrap_or_else(|e| e.into_inner()).scope();
    if apply_config_scope {
        apply_git_scope_config(initial_scope, &services);
    }
    let mut applied_scope = initial_scope;
    let scanner = client.lock().unwrap_or_else(|e| e.into_inner()).scanner();
    let actor = crate::mirror::ScannerActor::spawn(scanner, services.clone());
    let mut digest_rx = actor.digest_rx();
    let bg = client.clone();
    let services_bg = services.clone();
    let task = services
        .spawn_service_handle(async move {
            let _actor_keepalive = actor;
            // A failed round (including a failed first round) retries on a
            // short backoff even when the local files did not change and the
            // periodic timer is disabled. The delay doubles up to one minute
            // and resets after any successful round.
            let mut retry_delay: Option<Duration> = if initial_failed {
                Some(Duration::from_secs(5))
            } else {
                None
            };
            if deferred_initial {
                // Previously-synced device: the first round runs here, in
                // the background, instead of blocking startup.
                let c = bg.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
                    g.cycle()
                })
                .await;
                if !matches!(outcome, Ok(Ok(_))) {
                    retry_delay = Some(Duration::from_secs(5));
                }
                if apply_config_scope {
                    let scope = bg.lock().unwrap_or_else(|e| e.into_inner()).scope();
                    if scope != applied_scope {
                        applied_scope = scope;
                        apply_git_scope_config(scope, &services_bg);
                    }
                }
            }
            let mut last = digest_rx.borrow().digest;
            let mut interval = if interval_secs > 0 {
                let mut iv = tokio::time::interval(Duration::from_secs(interval_secs.max(1)));
                iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                iv.tick().await; // consume the immediate first tick
                Some(iv)
            } else {
                None
            };
            loop {
                let retry_wait = retry_delay;
                tokio::select! {
                    changed = digest_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let now = digest_rx.borrow().digest;
                        if now == last {
                            continue;
                        }
                        // Coalesce a burst of local saves into one round.
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        while digest_rx.has_changed().unwrap_or(false) {
                            let _ = digest_rx.borrow_and_update();
                        }
                        last = digest_rx.borrow().digest;
                    }
                    _ = async move {
                        match retry_wait {
                            Some(delay) => tokio::time::sleep(delay).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => {}
                    _ = async {
                        match interval.as_mut() {
                            Some(iv) => {
                                iv.tick().await;
                            }
                            None => std::future::pending::<()>().await,
                        }
                    } => {}
                }
                let c = bg.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
                    g.cycle()
                })
                .await;
                let ok = matches!(outcome, Ok(Ok(_)));
                if apply_config_scope {
                    let scope = bg.lock().unwrap_or_else(|e| e.into_inner()).scope();
                    if scope != applied_scope {
                        applied_scope = scope;
                        apply_git_scope_config(scope, &services_bg);
                    }
                }
                retry_delay = if ok {
                    None
                } else {
                    Some(
                        retry_delay
                            .map(|d| (d * 2).min(Duration::from_secs(60)))
                            .unwrap_or(Duration::from_secs(5)),
                    )
                };
            }
        })
        .expect("git sync runs on the tokio runtime");

    Ok(Some(Session {
        client,
        task,
        cancel,
    }))
}

/// Parse/execute `tarpi git-sync [...]`.
#[derive(Parser, Debug)]
#[command(
    name = "tarpi git-sync",
    about = "Sync locally with the Git repository configured under `sync.git:`",
    after_help = concat!(
        "EXAMPLES:\n",
        "  tarpi git-sync --once      one two-way sync round (default)\n",
        "  tarpi git-sync --pull      download remote changes only\n",
        "  tarpi git-sync --push      upload local changes only\n",
        "  tarpi git-sync --status    show provider/scope/last commit/log status\n",
        "  tarpi git-sync --migrate   one-way download everything remote offers into ~/.config/tarpi\n",
        "  tarpi git-sync --set-items chat,api,formatting,system,config,preset,command_hist\n",
        "                            save the synced items for every client in .item-settings\n",
        "\n",
        "In config.yaml:\n",
        "  sync:\n",
        "    git:\n",
        "      remote: git@github.com:you/tarpi-data.git\n",
        "      clean_api_keys: true   # false stores raw API keys in the repository"
    )
)]
struct GitSyncCli {
    #[arg(long)]
    status: bool,
    #[arg(long)]
    once: bool,
    #[arg(long)]
    pull: bool,
    #[arg(long)]
    push: bool,
    #[arg(long)]
    migrate: bool,
    #[arg(long, value_name = "ITEMS")]
    set_items: Option<String>,
}

enum CliDone {
    Synced(Stats),
    Migrated(MigrateStats),
    ItemsSet(Scope),
}

/// Run a migrate with an already parsed config (used by `connect --use git --migrate`).
pub async fn migrate_with_config(cfg: &config::FileConfig) -> Result<MigrateStats> {
    let sync = cfg.sync();
    let gc = sync.git;
    if !gc.is_configured() {
        bail!("no git sync configured: set sync.git.remote in config.yaml");
    }
    let local = config::local_dir().ok_or_else(|| anyhow!("no config directory on this system"))?;
    let root = config::data_root().unwrap_or_else(|| local.clone());
    let cache_dir = cache_dir_for(&local, &root);
    let lock = local.join(".sync.lock");
    tokio::task::spawn_blocking(move || -> Result<MigrateStats> {
        let mut client = GitClient::open(root, cache_dir, lock, &gc)?;
        client.migrate()
    })
    .await
    .map_err(|e| anyhow!("git sync task failed: {}", e))?
}

pub async fn run_cli() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cli = GitSyncCli::parse_from(argv);
    let selected = [cli.status, cli.once, cli.pull, cli.push, cli.migrate]
        .iter()
        .filter(|b| **b)
        .count()
        + usize::from(cli.set_items.is_some());
    if selected > 1 {
        bail!("choose only one of --status, --once, --pull, --push, --migrate, --set-items");
    }
    let cfg = config::load()?;
    let sync = cfg.sync();
    let gc = sync.git;
    let local = config::local_dir().ok_or_else(|| anyhow!("no config directory on this system"))?;
    let root = config::data_root().unwrap_or_else(|| local.clone());
    let cache_dir = cache_dir_for(&local, &root);
    if cli.status {
        print!("{}", status_text(&gc, &cache_dir));
        return Ok(());
    }
    if !gc.is_configured() {
        bail!("no git sync configured: set sync.git.remote in config.yaml");
    }
    let clean_api = gc.clean_api_keys;
    let set_scope = match &cli.set_items {
        Some(raw) => Some(parse_git_items_arg(raw)?),
        None => None,
    };
    let mode = if cli.pull {
        Some(SyncMode::Pull)
    } else if cli.push {
        Some(SyncMode::Push)
    } else if cli.migrate {
        None
    } else {
        Some(SyncMode::Once)
    };
    let lock = local.join(".sync.lock");
    let done = tokio::task::spawn_blocking(move || -> Result<CliDone> {
        let mut client = GitClient::open(root, cache_dir, lock, &gc)?;
        if let Some(scope) = set_scope {
            client.set_items(scope)?;
            return Ok(CliDone::ItemsSet(scope));
        }
        match mode {
            Some(m) => client.cycle_mode(m).map(CliDone::Synced),
            None => client.migrate().map(CliDone::Migrated),
        }
    })
    .await
    .map_err(|e| anyhow!("git sync task failed: {}", e))??;

    match done {
        CliDone::Synced(stats) => {
            match stats.describe() {
                Some(t) => println!("git sync: {}", t),
                None => println!("git sync: already in step"),
            }
            print_warnings(clean_api);
        }
        CliDone::Migrated(stats) => {
            print_migrated(&stats);
            print_warnings(clean_api);
        }
        CliDone::ItemsSet(scope) => {
            let names = scope.names();
            if names.is_empty() {
                println!("git sync items saved to .item-settings: nothing");
            } else {
                println!(
                    "git sync items saved to .item-settings: {}",
                    names.join(", ")
                );
            }
            print_warnings(clean_api);
        }
    }
    Ok(())
}

pub fn print_migrated(stats: &MigrateStats) {
    println!(
        "migrated: {} downloaded, {} replaced, {} already up to date{}",
        stats.downloaded,
        stats.replaced,
        stats.unchanged,
        if stats.unreadable > 0 {
            format!(", {} unreadable and skipped", stats.unreadable)
        } else {
            String::new()
        }
    );
    if stats.config {
        println!(
            "note: config.yaml was migrated without replacing this device's sync provider settings"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-gitsync-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn gc(remote: &str) -> GitSyncConfig {
        GitSyncConfig {
            remote: Some(remote.to_string()),
            ..GitSyncConfig::default()
        }
    }

    fn scope_of(names: &[&str]) -> Scope {
        let items: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        Scope::parse(&items).unwrap()
    }

    fn set_items(client: &mut GitClient, names: &[&str]) {
        client.set_items(scope_of(names)).unwrap();
    }

    fn git_plain(args: &[&str], cwd: &Path) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn make_remote(tag: &str) -> (PathBuf, PathBuf) {
        let base = temp_dir(tag);
        let remote = base.join("remote.git");
        let out = Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(&remote)
            .output()
            .unwrap();
        assert!(out.status.success());
        (base, remote)
    }

    fn open_client(base: &Path, root: &Path, remote: &Path, gc: &GitSyncConfig) -> GitClient {
        let cache = base.join("cache");
        let lock = base.join("sync.lock");
        GitClient::open(
            root.to_path_buf(),
            cache,
            lock,
            &gc_with_remote(gc, &remote.to_string_lossy()),
        )
        .unwrap()
    }

    fn gc_with_remote(gc: &GitSyncConfig, remote: &str) -> GitSyncConfig {
        let mut g = gc.clone();
        g.remote = Some(remote.to_string());
        g
    }

    fn write_root_file(root: &Path, rel: &str, content: &str, mtime_ms: u64) {
        let path = to_fs(root, rel);
        write_atomic(&path, content.as_bytes(), Some(mtime_ms)).unwrap();
    }

    #[test]
    fn auth_resolution_and_validation() {
        let base = temp_dir("auth");
        let script_text = |env: &[(String, String)]| {
            let path = env
                .iter()
                .find(|(k, _)| k == "GIT_ASKPASS")
                .map(|(_, v)| v.clone())
                .unwrap();
            std::fs::read_to_string(path).unwrap()
        };
        let mut g = gc("file:///tmp/repo.git");
        g.auth = "token".into();
        g.token_env = Some("TARPI_GIT_TEST_TOKEN_UNSET".into());
        std::env::remove_var("TARPI_GIT_TEST_TOKEN_UNSET");
        assert!(auth_env(&g, &base).is_err());
        std::env::set_var("TARPI_GIT_TEST_TOKEN_UNSET", "secret-token");
        let env = auth_env(&g, &base).unwrap();
        assert!(env
            .iter()
            .any(|(k, v)| k == "GIT_ASKPASS" && v.ends_with("askpass.sh")));
        assert!(env.iter().any(|(k, _)| k == "TARPI_GIT_TOKEN"));
        // The token is passed through the child environment, not the script or
        // any command-line argument.
        assert!(!script_text(&env).contains("secret-token"));
        std::env::remove_var("TARPI_GIT_TEST_TOKEN_UNSET");

        g.auth = "ssh".into();
        let env = auth_env(&g, &base).unwrap();
        assert!(env
            .iter()
            .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0"));
        g.auth = "bogus".into();
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sync.git.auth"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn token_auth_resets_ambient_credential_helpers() {
        let base = temp_dir("token-helper");
        let var = "TARPI_GIT_TEST_TOKEN_HELPER_SET";
        std::env::set_var(var, "secret-token");
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut g = gc("https://example.com/r.git");
        g.auth = "token".into();
        g.token_env = Some(var.into());
        let client =
            GitClient::open(root.clone(), base.join("cache"), base.join("sync.lock"), &g).unwrap();
        let args: Vec<String> = client
            .command(&["ls-remote", "origin"], &root, &[])
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-c" && w[1] == "credential.helper="),
            "token auth must reset configured credential helpers: {args:?}"
        );

        // Other auth modes leave the user's credential helpers alone.
        let base_auto = temp_dir("helper-auto");
        let mut ga = gc("file:///tmp/unused.git");
        ga.auth = "auto".into();
        let client = open_client(&base_auto, &root, &base_auto.join("remote.git"), &ga);
        let args: Vec<String> = client
            .command(&["ls-remote", "origin"], &root, &[])
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !args
                .windows(2)
                .any(|w| w[0] == "-c" && w[1] == "credential.helper="),
            "auto auth should not disable credential helpers: {args:?}"
        );
        std::env::remove_var(var);
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&base_auto);
    }

    #[test]
    fn clean_api_keys_defaults_true_and_items_parse_from_repo_settings() {
        let g = gc("file:///tmp/x");
        assert!(g.clean_api_keys, "API keys are cleaned by default");
        // Legacy default includes chat + api + system; keys are cleaned by default.
        assert_eq!(
            scope_from_item_names(None).unwrap().names(),
            vec!["chat", "api", "system"]
        );
        assert_eq!(
            parse_git_items_arg("chat, command_hist").unwrap().names(),
            vec!["chat", "command_hist"]
        );
        let scope = scope_of(&["chat", "api", "system"]);
        let bytes = item_settings_bytes(scope);
        assert_eq!(
            parse_item_settings_bytes(&bytes).unwrap(),
            vec!["chat", "api", "system"]
        );
        // Present but empty selects nothing, unlike an absent file.
        assert!(scope_from_item_names(Some(&[])).unwrap().names().is_empty());
    }

    #[test]
    fn command_history_syncs_only_when_the_command_hist_item_is_listed() {
        let (base, remote) = make_remote("commandhist");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        write_root_file(&root_a, "characters/Tarpi.json", "{}", 1_000);
        write_root_file(&root_a, "command_history", "/help\nhello\n", 1_000);

        // The legacy default (chat, api, system) leaves command_history local.
        let g = gc("unused");
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        let s1 = a.cycle().unwrap();
        assert_eq!(s1.pushed, 1, "{s1:?}");
        let tree = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(tree.contains("characters/Tarpi.json"), "{tree}");
        assert!(!tree.contains("command_history"), "{tree}");

        // Listing command_hist in repo .item-settings syncs the history file.
        let mut a2 = open_client(&base.join("a"), &root_a, &remote, &g);
        set_items(&mut a2, &["chat", "command_hist"]);
        let s2 = a2.cycle().unwrap();
        assert_eq!(s2.pushed, 1, "{s2:?}");
        let tree = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(tree.contains("command_history"), "{tree}");
        assert_eq!(
            git_plain(&["show", "refs/heads/main:command_history"], &remote),
            "/help\nhello"
        );

        // Another device reads the repository settings and pulls the same history.
        std::fs::create_dir_all(&root_b).unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        let s3 = b.cycle().unwrap();
        assert!(s3.pulled >= 1, "{s3:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("command_history")).unwrap(),
            "/help\nhello\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn first_push_cleans_api_keys_and_second_round_is_noop() {
        let (base, remote) = make_remote("basic");
        let root_a = base.join("a/tarpi");
        let g = gc("unused");
        write_root_file(
            &root_a,
            "characters/Tarpi.json",
            "{\"name\":\"Tarpi\"}",
            1_700_000_000_000,
        );
        let a_api = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: A-SECRET-KEY\n";
        write_root_file(&root_a, "api.yaml", a_api, 1_700_000_000_000);
        write_root_file(
            &root_a,
            "config.yaml",
            "sync:\n  use: git\n  git:\n    remote: x\nchars_per_token: 3.2\n",
            1_700_000_000_000,
        );
        let mut a = open_client(&base, &root_a, &remote, &g);
        set_items(&mut a, &["chat", "api", "system", "config"]);
        let s1 = a.cycle().unwrap();
        assert_eq!(s1.pushed, 3, "character + api + config: {s1:?}");
        assert_eq!(s1.commits_pushed, 1);
        // Remote api.yaml is cleaned and config.yaml has no sync block.
        let tree = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(tree.contains("characters/Tarpi.json"), "{tree}");
        assert!(tree.contains("config.yaml"), "{tree}");
        assert!(tree.contains("api.yaml"), "{tree}");
        let api_blob = git_plain(&["show", "refs/heads/main:api.yaml"], &remote);
        assert!(!api_blob.contains("A-SECRET-KEY"), "{api_blob}");
        assert!(api_blob.contains("openai"), "{api_blob}");
        assert!(
            std::fs::read_to_string(root_a.join("api.yaml"))
                .unwrap()
                .contains("A-SECRET-KEY"),
            "local api key stays on the device"
        );
        let cfg_blob = git_plain(&["show", "refs/heads/main:config.yaml"], &remote);
        assert!(cfg_blob.contains("chars_per_token"), "{cfg_blob}");
        assert!(!cfg_blob.contains("use: git"), "{cfg_blob}");

        // No-op second round: no commit, no blob transfer, same remote tip.
        let tip1 = git_plain(&["rev-parse", "refs/heads/main"], &remote);
        let s2 = a.cycle().unwrap();
        assert_eq!(s2.commits_pushed, 0, "{s2:?}");
        assert_eq!(s2.blobs_pushed, 0, "{s2:?}");
        assert_eq!(s2.blobs_fetched, 0, "{s2:?}");
        assert_eq!(git_plain(&["rev-parse", "refs/heads/main"], &remote), tip1);

        // Second device pulls cleaned api/config and keeps its own API key locally.
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_b).unwrap();
        let b_api = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://old:1/v1\n    api_key: B-OWN-KEY\n";
        write_root_file(&root_b, "api.yaml", b_api, 1_000);
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        let s3 = b.cycle().unwrap();
        assert_eq!(s3.pulled, 3, "{s3:?}");
        assert!(root_b.join("characters/Tarpi.json").exists());
        let b_pulled = std::fs::read_to_string(root_b.join("api.yaml")).unwrap();
        assert!(b_pulled.contains("127.0.0.1:8080/v1"), "{b_pulled}");
        assert!(b_pulled.contains("B-OWN-KEY"), "{b_pulled}");
        assert!(!b_pulled.contains("A-SECRET-KEY"), "{b_pulled}");
        assert!(
            !git_plain(&["show", "refs/heads/main:api.yaml"], &remote).contains("B-OWN-KEY"),
            "local B key was not pushed back"
        );
        let local_cfg = std::fs::read_to_string(root_b.join("config.yaml")).unwrap();
        assert!(local_cfg.contains("chars_per_token"), "{local_cfg}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn one_file_change_transfers_one_blob_and_conflicts_keep_copies() {
        let (base, remote) = make_remote("change");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "one\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();
        assert_eq!(
            std::fs::read_to_string(root_b.join("chats/Tarpi/Tarpi01.jsonl")).unwrap(),
            "one\n"
        );

        // A changes one file and pushes: exactly one blob pushed.
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "one\ntwo\n", 2_000);
        let sa = a.cycle().unwrap();
        assert_eq!(sa.blobs_pushed, 1, "{sa:?}");
        assert_eq!(sa.commits_pushed, 1, "{sa:?}");
        // B pulls: exactly one blob fetched.
        let sb = b.cycle().unwrap();
        assert_eq!(sb.blobs_fetched, 1, "{sb:?}");
        assert_eq!(sb.pulled, 1, "{sb:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("chats/Tarpi/Tarpi01.jsonl")).unwrap(),
            "one\ntwo\n"
        );

        // Both change same path: B's newer local wins over remote A's older push.
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "A-version\n", 3_000);
        a.cycle().unwrap();
        let newer_local = now_ms() + 60_000;
        write_root_file(
            &root_b,
            "chats/Tarpi/Tarpi01.jsonl",
            "B-version\n",
            newer_local,
        );
        let sb2 = b.cycle().unwrap();
        assert_eq!(sb2.conflicts, 1, "{sb2:?}");
        assert!(!sb2.conflict_paths.is_empty());
        let dir = root_b.join("chats/Tarpi");
        let conflicts: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".conflict-"))
            .collect();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("Tarpi01.jsonl")).unwrap(),
            "B-version\n"
        );
        let remote_txt = git_plain(
            &["show", "refs/heads/main:chats/Tarpi/Tarpi01.jsonl"],
            &remote,
        );
        assert_eq!(remote_txt, "B-version");

        // Remote wins: A changes then B changes older after fetching? Make B change old and A newer push.
        write_root_file(
            &root_a,
            "chats/Tarpi/Tarpi01.jsonl",
            "A-newer\n",
            now_ms() + 120_000,
        );
        a.cycle().unwrap();
        // B has base B-version; change with an older mtime than remote's path commit time
        write_root_file(&root_b, "chats/Tarpi/Tarpi01.jsonl", "B-older\n", 1);
        let sb3 = b.cycle().unwrap();
        assert_eq!(sb3.conflicts, 1, "{sb3:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("Tarpi01.jsonl")).unwrap(),
            "A-newer\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn delete_modify_and_prefix_preserve_unrelated_files() {
        let (base, remote) = make_remote("prefix");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let mut g = gc("unused");
        g.path = Some("tarpi-data".into());
        // Seed an unrelated file in the remote via a temporary clone.
        let seed = base.join("seed");
        git_plain(
            &[
                "clone",
                "--quiet",
                &remote.to_string_lossy(),
                &seed.to_string_lossy(),
            ],
            &base,
        );
        std::fs::write(seed.join("README.md"), "keep me\n").unwrap();
        git_plain(&["add", "README.md"], &seed);
        git_plain(&["commit", "--quiet", "-m", "seed"], &seed);
        git_plain(
            &["push", "--quiet", "origin", "HEAD:refs/heads/main"],
            &seed,
        );

        write_root_file(&root_a, "characters/Tarpi.json", "{}", 1_000);
        write_root_file(&root_a, "persona/user.yaml", "name: User\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        let sa = a.cycle().unwrap();
        assert_eq!(sa.commits_pushed, 1, "{sa:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("README.md"), "{names}");
        assert!(
            names.contains("tarpi-data/characters/Tarpi.json"),
            "{names}"
        );

        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();
        assert!(root_b.join("characters/Tarpi.json").exists());

        // Modify-vs-delete: A modifies while B deletes; the modification survives.
        write_root_file(&root_a, "characters/Tarpi.json", "{\"x\":1}", 2_000);
        a.cycle().unwrap();
        std::fs::remove_file(root_b.join("characters/Tarpi.json")).unwrap();
        let sb = b.cycle().unwrap();
        assert_eq!(sb.pulled, 1, "{sb:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("characters/Tarpi.json")).unwrap(),
            "{\"x\":1}"
        );

        // Deleting a prefixed file removes only that path and leaves the
        // repository's unrelated root files alone.
        std::fs::remove_file(root_a.join("characters/Tarpi.json")).unwrap();
        let sd = a.cycle().unwrap();
        assert_eq!(sd.deleted, 1, "{sd:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("README.md"), "{names}");
        assert!(
            !names.contains("tarpi-data/characters/Tarpi.json"),
            "{names}"
        );
        assert!(names.contains("tarpi-data/persona/user.yaml"), "{names}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rejected_push_race_retries_and_converges() {
        let (base, remote) = make_remote("race");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "seed\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();

        // A pushes a remote change, then B (without fetching it yet) pushes a
        // different file. During B's first push attempt, A pushes again so B's
        // push is rejected. B must re-fetch, replan and converge.
        write_root_file(&root_a, "characters/Other.json", "{\"a\":1}", 2_000);
        a.cycle().unwrap();

        write_root_file(&root_b, "persona/user.yaml", "name: B\n", 3_000);
        // Install hook: on first before_push, A pushes a new remote change after B fetched.
        let root_a2 = root_a.clone();
        let base_a2 = base.join("a");
        let remote2 = remote.clone();
        let mut a_push = open_client(&base_a2, &root_a2, &remote2, &g);
        let mut fired = false;
        b.hooks.before_push = Some(Box::new(move || {
            if !fired {
                fired = true;
                write_root_file(&root_a2, "lorebooks/extra.json", "{}", 4_000);
                a_push.cycle().unwrap();
            }
        }));
        let sb = b.cycle().unwrap();
        // B should have retried: pulled A's remote additions (or converged) and pushed persona.
        assert!(sb.commits_pushed >= 1, "{sb:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("persona/user.yaml"), "{names}");
        assert!(names.contains("characters/Other.json"), "{names}");
        assert!(names.contains("lorebooks/extra.json"), "{names}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_force_push_and_empty_guards() {
        let (base, remote) = make_remote("force");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "one\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();

        // Rewrite remote history from an unrelated clone (force push).
        let writer = base.join("writer");
        git_plain(
            &[
                "clone",
                "--quiet",
                &remote.to_string_lossy(),
                &writer.to_string_lossy(),
            ],
            &base,
        );
        std::fs::create_dir_all(writer.join("chats/Tarpi")).unwrap();
        std::fs::write(writer.join("chats/Tarpi/Tarpi01.jsonl"), "rewritten\n").unwrap();
        git_plain(&["add", "-A"], &writer);
        git_plain(&["commit", "--quiet", "-m", "rewrite"], &writer);
        git_plain(
            &[
                "push",
                "--quiet",
                "--force",
                "origin",
                "HEAD:refs/heads/main",
            ],
            &writer,
        );
        let sb = b.cycle().unwrap();
        assert_eq!(sb.pulled, 1, "{sb:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("chats/Tarpi/Tarpi01.jsonl")).unwrap(),
            "rewritten\n"
        );

        // Empty local data after previous sync is refilled from the remote, not treated as mass delete.
        let _ = std::fs::remove_dir_all(&root_b);
        std::fs::create_dir_all(&root_b).unwrap();
        let sb2 = b.cycle().unwrap();
        assert_eq!(sb2.pulled, 1, "{sb2:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("chats/Tarpi/Tarpi01.jsonl")).unwrap(),
            "rewritten\n"
        );

        // Empty remote with base state refuses to delete local files.
        git_plain(&["update-ref", "-d", "refs/heads/main"], &remote);
        let err = b.cycle().unwrap_err().to_string();
        assert!(err.contains("nothing is deleted"), "{err}");
        assert!(
            root_b.join("chats/Tarpi/Tarpi01.jsonl").exists(),
            "local file kept when remote branch disappears"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn api_keys_raw_only_when_clean_api_keys_false_and_embeddings_cleaned() {
        let (base, remote) = make_remote("apiopt");
        let root_a = base.join("a/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        let mut g = gc("unused");
        g.clean_api_keys = false;
        let raw = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: RAW-SECRET\n";
        write_root_file(&root_a, "api.yaml", raw, 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        set_items(&mut a, &["api"]);
        let s = a.cycle().unwrap();
        assert_eq!(s.pushed, 1, "{s:?}");
        let blob = git_plain(&["show", "refs/heads/main:api.yaml"], &remote);
        assert!(
            blob.contains("RAW-SECRET"),
            "raw key stored when clean false: {blob}"
        );

        // Default cleaning covers embeddings.yaml API connections too.
        let (base2, remote2) = make_remote("embedclean");
        let root_b = base2.join("b/tarpi");
        std::fs::create_dir_all(&root_b).unwrap();
        let ge = gc("unused");
        assert!(ge.clean_api_keys);
        let emb = "connections:\n  - id: c1\n    name: Mock API\n    kind: api\n    url: http://127.0.0.1:8081/v1\n    api_key: EMBED-SECRET\n    model: m\n";
        write_root_file(&root_b, "embeddings.yaml", emb, 1_000);
        let mut b = open_client(&base2.join("b"), &root_b, &remote2, &ge);
        set_items(&mut b, &["system"]);
        assert_eq!(b.cycle().unwrap().pushed, 1);
        let blob = git_plain(&["show", "refs/heads/main:embeddings.yaml"], &remote2);
        assert!(!blob.contains("EMBED-SECRET"), "{blob}");
        assert!(std::fs::read_to_string(root_b.join("embeddings.yaml"))
            .unwrap()
            .contains("EMBED-SECRET"));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&base2);
    }

    #[test]
    fn embeddings_model_path_and_device_stay_local_in_git_sync() {
        for clean_api in [true, false] {
            let tag = if clean_api {
                "embedlocal-clean"
            } else {
                "embedlocal-raw"
            };
            let (base, remote) = make_remote(tag);
            let root_a = base.join("a/tarpi");
            let root_b = base.join("b/tarpi");
            std::fs::create_dir_all(&root_b).unwrap();
            let mut g = gc("unused");
            g.clean_api_keys = clean_api;
            let emb_a = "connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /device-a/model.onnx\n    onnx_device: gpu\n    runtime: tract\n";
            write_root_file(&root_a, "embeddings.yaml", emb_a, 1_000);
            let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
            set_items(&mut a, &["system"]);
            assert_eq!(a.cycle().unwrap().pushed, 1);

            let blob = git_plain(&["show", "refs/heads/main:embeddings.yaml"], &remote);
            assert!(!blob.contains("/device-a/"), "{blob}");
            assert!(!blob.contains("onnx_device"), "{blob}");
            assert!(blob.contains("runtime: tract"), "{blob}");
            assert!(blob.contains("name: Local"), "{blob}");

            // Device B pulls the cleaned entry and adds its own local path/device.
            let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
            assert_eq!(b.cycle().unwrap().pulled, 1);
            let emb_b = "connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /device-b/model.onnx\n    onnx_device: cpu\n    runtime: tract\n";
            write_root_file(&root_b, "embeddings.yaml", emb_b, 2_000);
            let s = b.cycle().unwrap();
            assert_eq!((s.pushed, s.pulled), (0, 0), "{s:?}");

            // A syncs a runtime change; B pulls it while keeping its own path/device.
            let emb_a2 = "connections:\n  - id: c1\n    name: Local\n    kind: local_onnx\n    model_path: /device-a/new.onnx\n    onnx_device: gpu\n    runtime: ort\n";
            write_root_file(&root_a, "embeddings.yaml", emb_a2, 3_000);
            assert_eq!(a.cycle().unwrap().pushed, 1);
            let blob = git_plain(&["show", "refs/heads/main:embeddings.yaml"], &remote);
            assert!(!blob.contains("/device-a/"), "{blob}");
            assert!(!blob.contains("onnx_device"), "{blob}");
            assert!(blob.contains("runtime: ort"), "{blob}");
            assert_eq!(b.cycle().unwrap().pulled, 1);
            let local_b = std::fs::read_to_string(root_b.join("embeddings.yaml")).unwrap();
            assert!(local_b.contains("/device-b/model.onnx"), "{local_b}");
            assert!(local_b.contains("onnx_device: cpu"), "{local_b}");
            assert!(local_b.contains("runtime: ort"), "{local_b}");
            let blob = git_plain(&["show", "refs/heads/main:embeddings.yaml"], &remote);
            assert!(!blob.contains("/device-b/"), "{blob}");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn local_edit_after_scan_is_not_overwritten_by_pull() {
        let (base, remote) = make_remote("raceguard");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "seed\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();
        // A pushes a remote change; B's local file is still old and will be Pull.
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "from-a\n", now_ms());
        a.cycle().unwrap();
        // Simulate chat screen saving B's local file after B's scan but before the pull applies.
        let local_path = root_b.join("chats/Tarpi/Tarpi01.jsonl");
        let save_path = local_path.clone();
        b.hooks.before_apply = Some(Box::new(move || {
            write_atomic(&save_path, b"local-during-round\n", None).unwrap();
        }));
        let sb = b.cycle().unwrap();
        assert_eq!(sb.pulled, 0, "{sb:?}");
        assert_eq!(
            std::fs::read_to_string(&local_path).unwrap(),
            "local-during-round\n"
        );
        // Next round sees both changed and creates a conflict copy rather than losing either.
        b.hooks.before_apply = None;
        let sb2 = b.cycle().unwrap();
        assert_eq!(sb2.conflicts, 1, "{sb2:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scope_narrowing_and_unreadable_files() {
        let (base, remote) = make_remote("scope");
        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        let g = gc("unused");
        write_root_file(&root, "characters/Tarpi.json", "{}", 1_000);
        write_root_file(&root, "system-prompt.jsonl", "{\"id\":\"a\"}\n", 1_000);
        let mut c = open_client(&base, &root, &remote, &g);
        set_items(&mut c, &["chat", "system"]);
        assert_eq!(c.cycle().unwrap().pushed, 2);

        // Narrow scope to chat only; system-prompt is left out of new plans and
        // removed from future rounds without deleting the local file.
        c.set_items(scope_of(&["chat"])).unwrap();
        let cache = base.join("cache");
        let lock = base.join("sync.lock");
        let mut c2 = GitClient::open(
            root.clone(),
            cache,
            lock,
            &gc_with_remote(&g, &remote.to_string_lossy()),
        )
        .unwrap();
        let stats = c2.cycle().unwrap();
        assert_eq!(stats.pushed, 0, "{stats:?}");
        assert!(root.join("system-prompt.jsonl").exists());

        // An unreadable local file is skipped, not treated as a delete.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = root.join("characters/Tarpi.json");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
            let stats = c2.cycle().unwrap();
            assert_eq!(stats.pushed, 0, "{stats:?}");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn open_rejects_bad_options_and_nonfastforward_classifier() {
        let base = temp_dir("bad");
        let mut g = gc("https://user:pass@example.com/r.git");
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("must not embed credentials"), "{err}");
        g.remote = Some("file:///tmp/x".into());
        g.branch = "bad branch".into();
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sync.git.branch"), "{err}");
        for bad in [".hidden", "foo.lock", "a/.b"] {
            g.branch = bad.into();
            let err = GitClient::open(base.join("r"), base.join("c2"), base.join("l"), &g)
                .err()
                .unwrap()
                .to_string();
            assert!(err.contains("sync.git.branch"), "{bad}: {err}");
        }
        g.branch = "main".into();
        g.path = Some("../x".into());
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sync.git.path"), "{err}");
        g.path = None;
        g.auth = "token".into();
        g.remote = Some("git@github.com:me/r.git".into());
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sync.git.auth"), "{err}");
        assert!(err.contains("requires an http(s) remote"), "{err}");
        g.auth = "ssh".into();
        g.remote = Some("https://github.com/me/r.git".into());
        let err = GitClient::open(base.join("r"), base.join("c"), base.join("l"), &g)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sync.git.auth"), "{err}");
        assert!(err.contains("requires an SSH remote"), "{err}");
        assert!(is_non_fast_forward(
            "! [rejected] main -> main (non-fast-forward)"
        ));
        assert!(is_non_fast_forward(
            "! [rejected] main -> main (fetch first)"
        ));
        assert!(!is_non_fast_forward(
            "remote: error: GH006: Protected branch update failed"
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn migrate_is_one_way_and_keeps_local_conflict_copies() {
        let (base, remote) = make_remote("migrate");
        let root_a = base.join("a/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        let g = gc("unused");
        write_root_file(
            &root_a,
            "characters/Tarpi.json",
            "{\"name\":\"Tarpi\"}",
            1_000,
        );
        write_root_file(
            &root_a,
            "config.yaml",
            "sync:\n  git:\n    remote: x\nchars_per_token: 3.2\n",
            1_000,
        );
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        set_items(&mut a, &["chat", "system", "config"]);
        a.cycle().unwrap();

        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_b).unwrap();
        write_root_file(
            &root_b,
            "characters/Tarpi.json",
            "{\"name\":\"Local\"}",
            1_000,
        );
        let gb = g.clone();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &gb);
        let stats = b.migrate().unwrap();
        assert_eq!(stats.downloaded, 2, "{stats:?}");
        assert_eq!(stats.replaced, 1, "{stats:?}");
        assert_eq!(stats.blobs_fetched, 2, "{stats:?}");
        assert!(stats.config);
        assert_eq!(
            std::fs::read_to_string(root_b.join("characters/Tarpi.json")).unwrap(),
            "{\"name\":\"Tarpi\"}"
        );
        // Conflict copy of local file exists.
        let names: Vec<_> = std::fs::read_dir(root_b.join("characters"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().any(|n| n.contains(".conflict-")), "{names:?}");
        // Repeated migrate is a no-op: config.yaml is unchanged once its local
        // sync block is excluded, and no extra conflict copy appears.
        let conflicts_before = std::fs::read_dir(&root_b)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".conflict-"))
            .count();
        let stats2 = b.migrate().unwrap();
        assert_eq!(stats2.downloaded, 0, "{stats2:?}");
        assert_eq!(stats2.replaced, 0, "{stats2:?}");
        assert_eq!(stats2.blobs_fetched, 0, "{stats2:?}");
        assert!(!stats2.config);
        let conflicts_after = std::fs::read_dir(&root_b)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".conflict-"))
            .count();
        assert_eq!(conflicts_before, conflicts_after);
        let _ = gb;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn unsupported_remote_entries_are_rejected() {
        let (base, remote) = make_remote("badtree");
        let seed = base.join("seed");
        std::fs::create_dir_all(seed.join("chats/Tarpi")).unwrap();
        git_plain(&["init", "--quiet", "."], &seed);
        std::os::unix::fs::symlink("other", seed.join("chats/Tarpi/link")).unwrap();
        git_plain(&["add", "-A"], &seed);
        git_plain(&["commit", "--quiet", "-m", "bad symlink"], &seed);
        git_plain(
            &[
                "push",
                "--quiet",
                &remote.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
            &seed,
        );
        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        let g = gc("unused");
        let mut c = open_client(&base.join("a"), &root, &remote, &g);
        let err = c.cycle().unwrap_err().to_string();
        assert!(err.contains("unsupported remote Git entry"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn toggling_clean_api_keys_rehashes_cached_api_blobs() {
        let (base, remote) = make_remote("toggleclean");
        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        let mut g = gc("unused");
        let raw = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: TOGGLE-SECRET\n";
        write_root_file(&root, "api.yaml", raw, 1_000);

        let mut a = open_client(&base, &root, &remote, &g);
        set_items(&mut a, &["api"]);
        assert_eq!(a.cycle().unwrap().pushed, 1);
        assert!(
            !git_plain(&["show", "refs/heads/main:api.yaml"], &remote).contains("TOGGLE-SECRET")
        );

        // Switching to raw keys must rehash the unchanged local file instead
        // of reusing the cleaned blob from the state cache.
        g.clean_api_keys = false;
        let mut raw_client = open_client(&base, &root, &remote, &g);
        let s = raw_client.cycle().unwrap();
        assert_eq!(s.pushed, 1, "raw toggle pushes: {s:?}");
        assert!(git_plain(&["show", "refs/heads/main:api.yaml"], &remote).contains("TOGGLE-SECRET"));

        // Switching back to cleaned must not reuse the raw blob either: the
        // repository gets the cleaned copy again and the local key stays local.
        g.clean_api_keys = true;
        let mut clean_client = open_client(&base, &root, &remote, &g);
        let s = clean_client.cycle().unwrap();
        assert_eq!(s.pushed, 1, "clean toggle pushes: {s:?}");
        assert!(
            !git_plain(&["show", "refs/heads/main:api.yaml"], &remote).contains("TOGGLE-SECRET")
        );
        assert!(std::fs::read_to_string(root.join("api.yaml"))
            .unwrap()
            .contains("TOGGLE-SECRET"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn changing_remote_branch_or_path_resets_the_shared_base() {
        let (base, remote) = make_remote("switch1");
        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        write_root_file(
            &root,
            "characters/Tarpi.json",
            "{\"name\":\"Tarpi\"}",
            1_000,
        );
        let g = gc("unused");
        let mut a = open_client(&base, &root, &remote, &g);
        assert_eq!(a.cycle().unwrap().pushed, 1);

        // A brand-new empty remote must not trip the empty-remote wipe guard.
        let remote2 = base.join("remote2.git");
        git_plain(
            &["init", "--bare", "--quiet", remote2.to_str().unwrap()],
            &base,
        );
        let mut b = open_client(&base, &root, &remote2, &g);
        let s = b.cycle().unwrap();
        assert_eq!(s.pushed, 1, "new remote push: {s:?}");
        assert!(git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote2
        )
        .contains("characters/Tarpi.json"));

        // Switching to a branch that does not exist yet also starts cleanly.
        let mut gb = g.clone();
        gb.branch = "other".into();
        let mut c = open_client(&base, &root, &remote2, &gb);
        let s = c.cycle().unwrap();
        assert_eq!(s.pushed, 1, "new branch push: {s:?}");
        assert!(git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/other"],
            &remote2
        )
        .contains("characters/Tarpi.json"));

        // Changing `path:` pushes under the new prefix without deleting the
        // repository's existing files at the root.
        let mut gp = g.clone();
        gp.path = Some("sub".into());
        let mut d = open_client(&base, &root, &remote2, &gp);
        let s = d.cycle().unwrap();
        assert_eq!(s.pushed, 1, "new prefix push: {s:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote2,
        );
        assert!(names.contains("characters/Tarpi.json"), "{names}");
        assert!(names.contains("sub/characters/Tarpi.json"), "{names}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn deletions_propagate_to_remote_and_back() {
        let (base, remote) = make_remote("delete");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "characters/A.json", "{\"a\":1}", 1_000);
        write_root_file(&root_a, "characters/B.json", "{\"b\":1}", 1_000);
        write_root_file(&root_a, "characters/C.json", "{\"c\":1}", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();

        // Local delete on A becomes a remote delete; B receives it.
        std::fs::remove_file(root_a.join("characters/A.json")).unwrap();
        let sa = a.cycle().unwrap();
        assert_eq!(sa.deleted, 1, "{sa:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(!names.contains("characters/A.json"), "{names}");
        assert!(names.contains("characters/B.json"), "{names}");
        assert!(names.contains("characters/C.json"), "{names}");
        let sb = b.cycle().unwrap();
        assert_eq!(sb.deleted, 1, "{sb:?}");
        assert!(!root_b.join("characters/A.json").exists());
        assert!(root_b.join("characters/B.json").exists());

        // A deletion on B propagates to the remote and then to A.
        std::fs::remove_file(root_b.join("characters/B.json")).unwrap();
        let sb2 = b.cycle().unwrap();
        assert_eq!(sb2.deleted, 1, "{sb2:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(!names.contains("characters/B.json"), "{names}");
        assert!(names.contains("characters/C.json"), "{names}");
        let sa2 = a.cycle().unwrap();
        assert_eq!(sa2.deleted, 1, "{sa2:?}");
        assert!(!root_a.join("characters/B.json").exists());
        assert!(root_a.join("characters/C.json").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn local_edit_after_scan_is_not_overwritten_by_conflict_pull() {
        let (base, remote) = make_remote("conflictguard");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "chats/Tarpi/Tarpi01.jsonl", "seed\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.cycle().unwrap();

        let path = "chats/Tarpi/Tarpi01.jsonl";
        write_root_file(&root_a, path, "from-a\n", now_ms() + 60_000);
        a.cycle().unwrap();
        // Local B changed too, with an older mtime: a conflict pull.
        write_root_file(&root_b, path, "from-b-old\n", 1);
        let local_path = root_b.join(path);
        let save_path = local_path.clone();
        b.hooks.before_apply = Some(Box::new(move || {
            write_atomic(&save_path, b"local-during-round\n", None).unwrap();
        }));
        let sb = b.cycle().unwrap();
        assert_eq!(sb.pulled, 0, "{sb:?}");
        assert_eq!(sb.conflicts, 0, "{sb:?}");
        assert_eq!(
            std::fs::read_to_string(&local_path).unwrap(),
            "local-during-round\n"
        );
        let conflicts = std::fs::read_dir(root_b.join("chats/Tarpi"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".conflict-"))
            .count();
        assert_eq!(conflicts, 0, "no conflict copy before it can apply");

        // Next round settles it normally and keeps the losing copy.
        b.hooks.before_apply = None;
        let sb2 = b.cycle().unwrap();
        assert_eq!(sb2.conflicts, 1, "{sb2:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn server_copy_data_root_gets_its_own_cache_dir() {
        let local = temp_dir("rootcache");
        let default = cache_dir_for(&local, &local);
        assert_eq!(default, local.join("remote").join("git"));
        let copy_root = local.join("remote").join("127.0.0.1-7878");
        let copy_cache = cache_dir_for(&local, &copy_root);
        assert_ne!(copy_cache, default);
        assert_eq!(copy_cache.parent(), Some(local.join("remote").as_path()));
        assert!(copy_cache
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("git-")));
        assert_eq!(copy_cache, cache_dir_for(&local, &copy_root));
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn large_batch_stdin_does_not_deadlock() {
        let (base, remote) = make_remote("bigbatch");
        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        let g = gc("unused");
        let c = open_client(&base, &root, &remote, &g);
        let blob = base.join("blob.txt");
        std::fs::write(&blob, "payload\n").unwrap();
        let oid = git_plain(
            &[
                "--git-dir",
                c.repo.to_str().unwrap(),
                "hash-object",
                "-w",
                blob.to_str().unwrap(),
            ],
            &base,
        );
        let mut input = String::new();
        for _ in 0..5000 {
            input.push_str(&oid);
            input.push('\n');
        }
        let out = c
            .exec(&["cat-file", "--batch"], &root, Some(input.as_bytes()), &[])
            .unwrap();
        assert!(out.status.success());
        assert!(out.stdout.len() > 100_000);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_remote_paths_outside_shared_data_are_ignored() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let (base, remote) = make_remote("nonutf8");
        let seed = base.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git_plain(&["init", "--quiet", "."], &seed);
        let weird = OsString::from_vec(b"bad\xff.txt".to_vec());
        std::fs::write(seed.join(weird), "keep\n").unwrap();
        git_plain(&["add", "-A"], &seed);
        git_plain(&["commit", "--quiet", "-m", "seed"], &seed);
        git_plain(
            &[
                "push",
                "--quiet",
                &remote.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
            &seed,
        );

        let root = base.join("a/tarpi");
        std::fs::create_dir_all(&root).unwrap();
        write_root_file(&root, "characters/Tarpi.json", "{}", 1_000);
        let g = gc("unused");
        let mut c = open_client(&base.join("a"), &root, &remote, &g);
        assert_eq!(c.cycle().unwrap().pushed, 1);
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("characters/Tarpi.json"), "{names}");
        assert!(names.contains("bad"), "{names}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unchanged_remote_commit_reuses_cached_remote_tree() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (base, remote) = make_remote("treecache");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(
            &root_a,
            "characters/Tarpi.json",
            "{\"name\":\"Tarpi\"}",
            1_000,
        );
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        a.cycle().unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        b.hooks.before_list = Some(Box::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(b.cycle().unwrap().pulled, 1);
        assert_eq!(calls.load(Ordering::Relaxed), 1, "initial tree listed once");

        // Same remote commit: the cached tree is reused, no ls-tree spawn.
        let s = b.cycle().unwrap();
        assert_eq!(s.blobs_fetched, 0);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // A local push updates the cache for the newly pushed commit too.
        write_root_file(&root_b, "characters/New.json", "{\"name\":\"New\"}", 2_000);
        let s = b.cycle().unwrap();
        assert_eq!(s.pushed, 1, "{s:?}");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let s = b.cycle().unwrap();
        assert_eq!(s.commits_pushed, 0, "{s:?}");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn item_settings_are_pushed_and_shared_by_every_client() {
        let (base, remote) = make_remote("itemsettings");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let g = gc("unused");
        write_root_file(&root_a, "characters/Tarpi.json", "{\"a\":1}", 1_000);
        write_root_file(&root_a, "api.yaml", "active: one\n", 1_000);
        let mut a = open_client(&base.join("a"), &root_a, &remote, &g);
        set_items(&mut a, &["chat", "api"]);
        let s = a.cycle().unwrap();
        assert_eq!(s.pushed, 2, "{s:?}");
        assert_eq!(
            git_plain(&["show", "refs/heads/main:.item-settings"], &remote),
            "chat\napi"
        );
        assert_eq!(a.scope().names(), vec!["chat", "api"]);
        let status = status_text(&g, &base.join("a").join("cache"));
        assert!(status.contains("items: chat, api"), "{status}");

        // Device B reads the repository settings and pulls those items.
        let mut b = open_client(&base.join("b"), &root_b, &remote, &g);
        let sb = b.cycle().unwrap();
        assert_eq!(sb.pulled, 2, "{sb:?}");
        assert_eq!(b.scope().names(), vec!["chat", "api"]);
        assert!(root_b.join("characters/Tarpi.json").exists());
        assert!(root_b.join("api.yaml").exists());

        // A later update on A changes B's scope on its next round, without
        // deleting local files that are no longer selected.
        a.set_items(scope_of(&["api"])).unwrap();
        write_root_file(&root_a, "api.yaml", "active: two\n", 2_000);
        a.cycle().unwrap();
        write_root_file(&root_b, "command_history", "/help\n", 2_000);
        let sb2 = b.cycle().unwrap();
        assert_eq!(b.scope().names(), vec!["api"]);
        assert_eq!(sb2.pulled, 1, "{sb2:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("api.yaml")).unwrap(),
            "active: two\n"
        );
        assert!(root_b.join("characters/Tarpi.json").exists());
        assert!(!git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote
        )
        .contains("command_history"));

        // A malformed repository setting is a clear error, not a silent scope.
        let bad = base.join("badremote.git");
        git_plain(&["init", "--bare", "--quiet", bad.to_str().unwrap()], &base);
        let seed = base.join("badseed");
        std::fs::create_dir_all(&seed).unwrap();
        git_plain(&["init", "--quiet", "."], &seed);
        std::fs::write(seed.join(".item-settings"), "chat, nope\n").unwrap();
        git_plain(&["add", ".item-settings"], &seed);
        git_plain(&["commit", "--quiet", "-m", "bad items"], &seed);
        git_plain(
            &[
                "push",
                "--quiet",
                &bad.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
            &seed,
        );
        let bad_root = base.join("bad/tarpi");
        std::fs::create_dir_all(&bad_root).unwrap();
        let mut bad_client = open_client(&base.join("bad"), &bad_root, &bad, &g);
        let err = bad_client.cycle().unwrap_err().to_string();
        assert!(err.contains(".item-settings"), "{err}");
        assert!(err.contains("nope"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn item_settings_live_under_the_configured_path_prefix() {
        let (base, remote) = make_remote("itemprefix");
        let root = base.join("a/tarpi");
        let mut g = gc("unused");
        g.path = Some("tarpi-data".into());
        let mut a = open_client(&base, &root, &remote, &g);
        set_items(&mut a, &["chat"]);
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("tarpi-data/.item-settings"), "{names}");
        assert!(!names.lines().any(|l| l == ".item-settings"), "{names}");
        assert_eq!(
            git_plain(
                &["show", "refs/heads/main:tarpi-data/.item-settings"],
                &remote
            ),
            "chat"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn status_reports_api_cleaning() {
        let base = temp_dir("status");
        let mut g = gc("file:///tmp/repo.git");
        let text = status_text(&g, &base);
        assert!(
            text.contains("api keys: cleaned (clean_api_keys: true"),
            "{text}"
        );
        g.clean_api_keys = false;
        let text = status_text(&g, &base);
        assert!(
            text.contains("api keys: NOT cleaned (clean_api_keys: false"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_tree_cache_reads_old_and_new_entry_forms() {
        // Old on-disk form: path -> [size, oid]. New form: path -> oid.
        // Both must load (a reset base map would look like mass conflicts).
        let old = r#"{"version":2,"remote_commit":"abc","base":{"api.yaml":"o1"},
            "remote_tree":{"commit":"abc","commit_time_ms":5,"scope":["api"],
            "entries":{"api.yaml":[99,"o1"],"chat.jsonl":[3,"o2"]}}}"#;
        let st: SyncState = serde_json::from_str(old).unwrap();
        let tree = st.remote_tree.as_ref().unwrap();
        assert_eq!(tree.entries.get("api.yaml").map(String::as_str), Some("o1"));
        assert_eq!(
            tree.entries.get("chat.jsonl").map(String::as_str),
            Some("o2")
        );

        let new = r#"{"version":2,"remote_commit":"abc","base":{"api.yaml":"o1"},
            "remote_tree":{"commit":"abc","commit_time_ms":5,"scope":["api"],
            "entries":{"api.yaml":"o1"}}}"#;
        let st: SyncState = serde_json::from_str(new).unwrap();
        assert_eq!(
            st.remote_tree
                .unwrap()
                .entries
                .get("api.yaml")
                .map(String::as_str),
            Some("o1")
        );

        // Serializing writes the slim string form (no size tuples).
        let mut st = SyncState::default();
        st.remote_tree = Some(RemoteTreeCache {
            commit: "c".into(),
            commit_time_ms: 1,
            scope: vec!["api".into()],
            entries: HashMap::from([("api.yaml".to_string(), "oid".to_string())]),
        });
        let text = serde_json::to_string(&st).unwrap();
        assert!(text.contains(r#""api.yaml":"oid""#), "{text}");
        assert!(!text.contains("[99,"), "{text}");
    }

    #[test]
    fn stale_git_locks_and_temp_indexes_are_cleaned_before_a_round() {
        let (base, remote) = make_remote("stalelocks");
        let root = base.join("a/tarpi");
        write_root_file(&root, "characters/Tarpi.json", "{}", 1_000);
        let g = gc("unused");
        let mut c = open_client(&base, &root, &remote, &g);
        // Leftovers from a killed/cancelled git child.
        std::fs::write(base.join("cache").join("index.tarpi"), b"x").unwrap();
        std::fs::write(base.join("cache").join("index.tarpi.lock"), b"x").unwrap();
        let ref_lock = base
            .join("cache")
            .join("repo.git")
            .join("refs/remotes/tarpi/main.lock");
        std::fs::create_dir_all(ref_lock.parent().unwrap()).unwrap();
        std::fs::write(&ref_lock, b"x").unwrap();
        std::fs::write(base.join("cache/repo.git/packed-refs.lock"), b"x").unwrap();

        let stats = c.cycle().unwrap();
        assert_eq!(stats.pushed, 1, "{stats:?}");
        assert!(!ref_lock.exists());
        assert!(!base.join("cache/repo.git/packed-refs.lock").exists());
        assert!(!base.join("cache/index.tarpi.lock").exists());
        // The cache's tracking ref follows our pushed commit instead of
        // staying on an older fetch, keeping that commit reachable.
        let tip = git_plain(&["rev-parse", "refs/heads/main"], &remote);
        let tracked = git_plain(
            &[
                "--git-dir",
                c.repo.to_str().unwrap(),
                "rev-parse",
                "refs/remotes/tarpi/main",
            ],
            &base,
        );
        assert_eq!(tracked, tip);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn vanished_file_during_batch_hashing_is_skipped_not_fatal() {
        let (base, remote) = make_remote("vanish");
        let root = base.join("a/tarpi");
        write_root_file(&root, "characters/A.json", "{\"a\":1}", 1_000);
        write_root_file(&root, "characters/B.json", "{\"b\":1}", 1_000);
        let g = gc("unused");
        let mut c = open_client(&base, &root, &remote, &g);
        let mut scanner = Scanner::new(root.clone(), c.scope);
        let found = scanner.scan();
        assert_eq!(found.len(), 2, "{found:?}");
        // Simulate a chat/card file removed between the scan and hashing.
        std::fs::remove_file(root.join("characters/B.json")).unwrap();
        let (local, _fnv, skip, changed) = c.local_data(&found, Vec::new()).unwrap();
        assert!(local.contains_key("characters/A.json"));
        assert!(!local.contains_key("characters/B.json"));
        assert!(skip.iter().any(|s| s == "characters/B.json"), "{skip:?}");
        assert!(changed);
        // The next round can sync the still-existing file without error.
        let stats = c.cycle().unwrap();
        assert_eq!(stats.pushed, 1, "{stats:?}");
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(names.contains("characters/A.json"), "{names}");
        assert!(!names.contains("characters/B.json"), "{names}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cache_commands_drop_inherited_git_environment_variables() {
        let base = temp_dir("gitenv");
        let root = base.join("root");
        let g = gc("unused");
        let c = open_client(&base, &root, &base.join("remote.git"), &g);
        let cmd = c.command(&["status"], &root, &[]);
        let removed: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            assert!(
                removed.iter().any(|k| k == key),
                "{key} not removed: {removed:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn exec_timeout_kills_a_hung_child_and_feeds_stdin() {
        use std::process::Stdio as Stdio2;
        let spawn = |prog: &str, args: &[&str]| {
            Command::new(prog)
                .args(args)
                .stdin(Stdio2::piped())
                .stdout(Stdio2::piped())
                .stderr(Stdio2::piped())
                .spawn()
                .unwrap()
        };
        // Hung child: killed at the deadline, error says timed out.
        let start = Instant::now();
        let no_cancel = AtomicBool::new(false);
        let err = wait_child_timeout(
            spawn("sleep", &["10"]),
            None,
            Duration::from_millis(150),
            "sleep",
            &no_cancel,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        // Fast child: output captured normally.
        let out = wait_child_timeout(
            spawn("echo", &["hi"]),
            None,
            Duration::from_secs(5),
            "echo",
            &no_cancel,
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
        // Stdin is fed while stdout drains.
        let out = wait_child_timeout(
            spawn("cat", &[]),
            Some(b"abc"),
            Duration::from_secs(5),
            "cat",
            &no_cancel,
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "abc");
        // Cancellation kills a hung child at once (the exit path sets this
        // when the final-round deadline passes).
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            setter.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        let err = wait_child_timeout(
            spawn("sleep", &["10"]),
            None,
            Duration::from_secs(60),
            "sleep",
            &cancel,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cancelled"), "{err}");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );

        // A timed-out git child that spawned its own child (ssh/remote helper)
        // must have the whole tree stopped: otherwise the grandchild holds the
        // pipes open and the round stalls on the drain timeout.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30 & wait"])
            .stdin(Stdio2::null())
            .stdout(Stdio2::piped())
            .stderr(Stdio2::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn().unwrap();
        let start = Instant::now();
        let err = wait_child_timeout(
            child,
            None,
            Duration::from_millis(150),
            "sleep-tree",
            &no_cancel,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "grandchild kept pipes open: {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn session_finish_stops_without_pushing_a_final_round() {
        let (base, remote) = make_remote("finish");
        let root = base.join("tarpi");
        let g = gc("unused");
        write_root_file(&root, "api.yaml", "active: one\n", 1_700_000_000_000);
        let mut c = open_client(&base, &root, &remote, &g);
        set_items(&mut c, &["api"]);
        c.cycle().unwrap();
        let tip = git_plain(&["rev-parse", "refs/heads/main"], &remote);
        // A later local change is pending, but quitting must not push it:
        // finish only cancels and returns (it goes out next session).
        write_root_file(&root, "api.yaml", "active: two\n", 1_700_000_001_000);
        let cancel = c.cancel.clone();
        let session = Session {
            client: Arc::new(Mutex::new(c)),
            task: tokio::spawn(async {}).abort_handle(),
            cancel: cancel.clone(),
        };
        let start = Instant::now();
        session.finish().await;
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert!(cancel.load(Ordering::Relaxed), "finish cancels the client");
        assert_eq!(
            git_plain(&["rev-parse", "refs/heads/main"], &remote),
            tip,
            "nothing was pushed on quit"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn needs_initial_sync_only_before_the_first_round() {
        let (base, remote) = make_remote("initial");
        let root = base.join("tarpi");
        let g = gc("unused");
        write_root_file(&root, "api.yaml", "active: x\n", 1_700_000_000_000);
        let mut c = open_client(&base, &root, &remote, &g);
        assert!(c.needs_initial_sync(), "fresh device must pull first");
        c.cycle().unwrap();
        assert!(!c.needs_initial_sync(), "synced device can defer");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_cancelled_client_skips_its_round() {
        let (base, remote) = make_remote("cancelled");
        let root = base.join("tarpi");
        let g = gc("unused");
        write_root_file(&root, "api.yaml", "active: three\n", 1_700_000_002_000);
        let mut c = open_client(&base, &root, &remote, &g);
        c.cancel.store(true, Ordering::Relaxed);
        assert_eq!(c.cycle().unwrap(), Stats::default());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recent_check_skip_only_within_the_window() {
        let (base, remote) = make_remote("recent");
        let root_a = base.join("a/tarpi");
        let root_b = base.join("b/tarpi");
        let g = gc("unused");
        write_root_file(&root_a, "api.yaml", "active: a1\n", 1_700_000_000_000);
        let mut a = open_client(&base.join("ca"), &root_a, &remote, &g);
        set_items(&mut a, &["api"]);
        a.cycle().unwrap();

        // B syncs once (pulls), enabling the recent-check skip.
        std::fs::create_dir_all(&root_b).unwrap();
        let mut b = open_client(&base.join("cb"), &root_b, &remote, &g);
        b.allow_recent_skip = true;
        b.cycle().unwrap();
        assert_eq!(
            std::fs::read_to_string(root_b.join("api.yaml")).unwrap(),
            "active: a1\n"
        );
        assert!(b.last_check.is_some(), "the round confirmed the remote");

        // A pushes a change; within the recent window B skips the network
        // round entirely and does not pull it yet.
        write_root_file(&root_a, "api.yaml", "active: a2\n", 1_700_000_002_000);
        a.cycle().unwrap();
        let s = b.cycle().unwrap();
        assert_eq!(s, Stats::default(), "recent check skips: {s:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("api.yaml")).unwrap(),
            "active: a1\n",
            "still the old content inside the window"
        );

        // Backdate the check past the window: the next round pulls.
        b.last_check = Some(Instant::now() - Duration::from_secs(600));
        let s = b.cycle().unwrap();
        assert_eq!(s.pulled, 1, "{s:?}");
        assert_eq!(
            std::fs::read_to_string(root_b.join("api.yaml")).unwrap(),
            "active: a2\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn connect_copy_root_is_separate_and_keyed_by_provider() {
        let local = temp_dir("connectroot-local");
        let a = gc("https://example.com/a.git");
        let b = gc("https://example.com/b.git");
        let mut branch = a.clone();
        branch.branch = "dev".into();
        let mut path = a.clone();
        path.path = Some("tarpi".into());
        let ra = connect_root(&local, &a);
        assert_eq!(ra, connect_root(&local, &a));
        assert!(ra.starts_with(local.join("remote")));
        assert_ne!(ra, connect_root(&local, &b));
        assert_ne!(ra, connect_root(&local, &branch));
        assert_ne!(ra, connect_root(&local, &path));
        assert_ne!(ra, local);
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn seeding_a_fresh_copy_copies_only_scoped_files() {
        let base = temp_dir("seedcopy");
        let local = base.join("local");
        let copy = base.join("copy");
        std::fs::create_dir_all(&copy).unwrap();
        write_root_file(&local, "chats/Tarpi/Tarpi01.jsonl", "chat\n", 1_000);
        write_root_file(&local, "characters/Tarpi.json", "{}", 1_000);
        write_root_file(&local, "api.yaml", "key: secret\n", 1_000);
        write_root_file(&local, "dictionary.txt", "word\n", 1_000);
        write_root_file(&local, "chats/Tarpi/Tarpi01.jsonl.conflict-1", "x", 1_000);
        let scope = Scope::parse(&["chat".into()]).unwrap();
        seed_copy_from_local(&local, &copy, scope).unwrap();
        assert!(copy.join("chats/Tarpi/Tarpi01.jsonl").exists());
        assert!(copy.join("characters/Tarpi.json").exists());
        assert!(!copy.join("api.yaml").exists());
        assert!(!copy.join("dictionary.txt").exists());
        assert!(!copy.join("chats/Tarpi/Tarpi01.jsonl.conflict-1").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_connect_copy_does_not_see_plain_local_deletions() {
        let (base, remote) = make_remote("connectiso");
        let local_root = base.join("plain/tarpi");
        let copy_root = base.join("copy/tarpi");
        std::fs::create_dir_all(&local_root).unwrap();
        std::fs::create_dir_all(&copy_root).unwrap();
        let g = gc("unused");
        write_root_file(
            &local_root,
            "chats/Tarpi/Tarpi01.jsonl",
            "{\"mes\":\"hi\"}\n",
            1_000,
        );
        let mut plain = open_client(&base.join("plain"), &local_root, &remote, &g);
        plain.cycle().unwrap();
        // The connect session has its own copy pulled from the repository.
        let mut connected = open_client(&base.join("copy"), &copy_root, &remote, &g);
        connected.cycle().unwrap();
        assert!(copy_root.join("chats/Tarpi/Tarpi01.jsonl").exists());
        assert!(connected.remote_has_scoped_files().unwrap());

        // Clearing the chat in a plain local session does not touch the
        // connected copy, so the connected session keeps the remote chat.
        std::fs::remove_file(local_root.join("chats/Tarpi/Tarpi01.jsonl")).unwrap();
        let stats = connected.cycle().unwrap();
        assert_eq!(stats.deleted, 0, "{stats:?}");
        assert!(copy_root.join("chats/Tarpi/Tarpi01.jsonl").exists());
        let names = git_plain(
            &["ls-tree", "-r", "--name-only", "refs/heads/main"],
            &remote,
        );
        assert!(
            names.contains("chats/Tarpi/Tarpi01.jsonl"),
            "plain local delete leaked into remote:\n{names}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
