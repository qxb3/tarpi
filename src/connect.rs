//! `tarpi connect [token]`: use the chats, characters, personas, lorebooks,
//! system prompts, vector memory/embedding settings and API connection of the
//! machine that runs `tarpi serve` (`serve_url` in `config.yaml`), from this
//! device. It first asks the
//! server whether it wants a token (that is the server's `serve_trust_all`),
//! and only asks for one when it does.
//!
//! tarpi keeps working on plain files, so this device keeps a **copy** of the
//! server's data in `~/.config/tarpi/remote/<host>-<port>/` and the chat screen
//! runs on that copy exactly as it does on local data. The copy is brought up
//! to date before the screen opens, kept in step every few seconds while it is
//! open, and synced once more when you quit:
//!
//! - a file only the server changed is downloaded, a file only this device
//!   changed (or created) is uploaded, deletes are passed on;
//! - a file changed on both sides keeps the newer version, and the older one is
//!   kept next to it as `<file>.conflict-<time>` (not shown by tarpi, not shared);
//! - a file that one side changed and the other deleted is never deleted;
//! - a file that cannot be read (here or on the server) is not "deleted" either:
//!   it is left alone for that round (see `mirror::Scanner::unreadable`), and a
//!   copy that lists no files at all is filled from the server again instead of
//!   emptying the server;
//! - a file changed here after the listing is not replaced or deleted by the
//!   round that made the listing (see `copy_unchanged`).
//!
//! What was in step the last time is remembered in `.sync-state.json` inside
//! the copy. What is synced at all is the serving machine's choice (its
//! `sync: items:` — see `mirror::Scope`): this device syncs what the server
//! offers and cannot ask for more; with no list the server offers `chat`,
//! `api` and `system`, as it always has. The command history and the
//! spell-check dictionary stay on each device; `--local-api` keeps
//! `api.yaml` on this device too (a phone usually cannot reach a model at
//! the server's `127.0.0.1`), and without the server offering `api`,
//! `formatting` or `config` those files stay here as well.
//!
//! An open chat is not reloaded when another device changes it: saving it here
//! is then refused, as when another terminal changed the file (reopen the chat).
//!
//! Everything goes over one persistent TCP connection (see `wire`): the sync
//! requests, the token counts, the log lines for the server, the server's
//! "a file changed" notes and a beat in both directions. When that link goes
//! (the server stops, the network drops) the chat screen quits at once.
//!
//! `--migrate` is the one-shot version: instead of keeping a copy in step,
//! it downloads everything the server offers (`sync: items:` there) straight
//! into this device's own `~/.config/tarpi/`, then exits — no remote copy, no
//! background sync, no chat screen, and nothing is uploaded or deleted. A
//! file already identical here is left alone; a differing local file is kept
//! next to it as `<file>.conflict-<time>` before the server's replaces it,
//! and `config.yaml` is migrated last.

use crate::config;
use crate::mirror::{
    clean_sync_bytes, copy_unchanged_for, hash_bytes, is_skipped, is_sync_cleaned_file,
    merge_sync_bytes, mtime_ms, now_ms, plan, to_fs, valid_path, write_atomic, Action, Entry,
    Manifest, Scanner, Scope, DEFAULT_PORT, PROTO,
};
use crate::wire::{self, Message};
use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Parser, Debug)]
#[command(
    name = "tarpi connect",
    about = "Chat with the characters and chats of the machine named by `serve_url` (under `sync:`) in config.yaml",
    long_about = "Connect to the machine that runs `tarpi serve` (its address is `serve_url` \
                  in ~/.config/tarpi/config.yaml) and use its characters, chats, personas, \
                  lorebooks, system prompts, vector memory settings, embedding settings and API connection from this device. \
                  What is shared is the serving machine's choice (`sync: items:` in ITS config.yaml: \
                  chat, api, formatting, system, config, preset, command_hist; left out, chat, api and system): this device \
                  syncs what the server offers and cannot choose more. A copy of \
                  them is kept in ~/.config/tarpi/remote/ and brought up to date before the \
                  chat opens, every few seconds while it is open, and when you quit. Then \
                  you pick a character, as in plain `tarpi`. The token is the one `tarpi \
                  serve` prints; it is remembered for next time. tarpi asks the server whether \
                  it needs one, so with `serve_trust_all: true` (under `sync:`) on the server no token is asked for.",
    after_help = concat!(
        "EXAMPLES:\n",
        "  tarpi connect                 serve_url is set; the token is remembered (or not needed)\n",
        "  tarpi connect 1a2b3c...       give the token (first time, or after --new-token)\n",
        "  tarpi connect --local-api     keep this device's own API connection\n",
        "  tarpi connect --migrate       download everything the server offers into this device's own ~/.config/tarpi, then exit (no syncing, no chat screen)\n",
        "\n",
        "In ~/.config/tarpi/config.yaml:\n",
        "  sync:\n    serve_url: 192.168.1.20:7878\n",
        "What is shared is decided on the serving machine (its `sync: items:`)."
    )
)]
struct ConnectCli {
    /// The token `tarpi serve` printed (remembered after the first time; not
    /// asked for when the server needs none)
    #[arg(env = "TARPI_TOKEN", hide_env_values = true)]
    token: Option<String>,

    /// Do not share api.yaml: this device keeps its own API connections
    #[arg(long)]
    local_api: bool,

    /// Migrate instead of syncing: download every file the server offers
    /// (its `sync: items:`) into this device's own ~/.config/tarpi, then
    /// exit. One-way: nothing is uploaded or deleted, and no chat screen
    /// opens. A local file that differs is kept as <file>.conflict-<time>.
    #[arg(long)]
    migrate: bool,

    /// Provider for this run: `server` or `git` (overrides `sync: use:`).
    #[arg(long = "use", value_name = "PROVIDER", value_parser = ["server", "git"])]
    provider: Option<String>,
}

/// The server's address as `host:port` (the default port is added when there
/// is none; a leading `http://` or `tcp://`, as older versions of this setting
/// were written, is ignored).
fn normalize(address: &str) -> String {
    let t = address.trim().trim_end_matches('/');
    let rest = t.split_once("://").map(|(_, r)| r).unwrap_or(t);
    let host = rest.split('/').next().unwrap_or("");
    let has_port = if host.starts_with('[') {
        host.contains("]:")
    } else {
        host.contains(':')
    };
    if has_port {
        host.to_string()
    } else {
        format!("{}:{}", host, DEFAULT_PORT)
    }
}

/// A folder name for a server: `192.168.1.20:7878` becomes `192.168.1.20-7878`.
fn mirror_name(addr: &str) -> String {
    let host = addr.split('/').next().unwrap_or("");
    host.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '.' || c == '-' => c,
            ':' => '-',
            _ => '_',
        })
        .collect()
}

#[cfg(unix)]
fn private(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn private(_path: &std::path::Path) {}

fn ask_token() -> Result<String> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        bail!(
            "no token: run `tarpi connect <token>` (or set TARPI_TOKEN); `tarpi serve` prints it"
        );
    }
    print!("Token (printed by `tarpi serve`): ");
    io::stdout().flush().ok();
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let t = line.trim().to_string();
    if t.is_empty() {
        bail!("no token given");
    }
    Ok(t)
}

pub struct Stats {
    pub pulled: usize,
    pub pushed: usize,
    pub deleted: usize,
    pub conflicts: usize,
}

impl Stats {
    /// "2 downloaded, 1 uploaded", `None` when the round changed nothing.
    fn describe(&self) -> Option<String> {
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
            Some(parts.join(", "))
        }
    }
}

/// What one `--migrate` run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MigrateStats {
    /// Files written here (new, plus replacements).
    pub downloaded: usize,
    /// Of those, files that replaced a differing local file (kept as a
    /// `<file>.conflict-<time>` copy first).
    pub replaced: usize,
    /// Files already identical here, left alone (not downloaded again).
    pub unchanged: usize,
    /// Offered files the server could not read, skipped.
    pub unreadable: usize,
    /// The server's `config.yaml` was written here.
    pub config: bool,
}

/// What `--migrate` does with one offered file, given the hash of the local
/// copy (`None` when there is none) and the server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MigrateAction {
    /// Already identical: nothing to do.
    Skip,
    /// No local file: just write it.
    WriteNew,
    /// A differing local file: keep it as a conflict copy, then write.
    Replace,
}

fn migrate_action(local_hash: Option<&str>, remote_hash: &str) -> MigrateAction {
    match local_hash {
        None => MigrateAction::WriteNew,
        Some(h) if h == remote_hash => MigrateAction::Skip,
        Some(_) => MigrateAction::Replace,
    }
}

/// Order for migrated files: the manifest's order, except `config.yaml`
/// last — it is replaced only once everything else is in place (it is the
/// file that decides where the next connection goes, and this run is
/// already connected under the local one's say-so).
fn migrate_order(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_key(|e| e.path == "config.yaml");
    entries
}

// Telling the server's log what this device just did ("opened chat
// Tarpi03 with Tarpi") is `Services::report` now (no global
// static; the sink is installed by `connect::run` and cleared when the
// session finishes). Lines arrive in the order they were reported.

/// How long one request may wait for its answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the server's beats may stay away before the link counts as dead.
/// The server beats every 50 ms, so this only trips when the link is really
/// gone. A short limit (it was 300 ms) ended the link on any brief stall
/// (wifi hiccup, busy phone, a sync hashing big files), and the chat screen
/// quit with it.
const BEAT_TIMEOUT: Duration = Duration::from_secs(10);

struct RpcInner {
    tx: wire::Sender,
    /// The link loops, supervised here (dropped with the Rpc).
    _tasks: std::sync::Mutex<tokio::task::JoinSet<()>>,
    tok: tokio_util::sync::CancellationToken,
    /// The binding of an encrypted link (what the token proofs are tied to).
    binding: Option<[u8; 32]>,
    /// Requests waiting for their answer, by number.
    pending: std::sync::Mutex<HashMap<u32, oneshot::Sender<Message>>>,
    next: AtomicU32,
}

/// Route replies from the wire inbox to their waiting callers. Holds only a
/// Weak reference to the Rpc so the dispatch task cannot keep the link (and
/// its wire tasks) alive after every Rpc handle is dropped, e.g. when
/// `connect::open` fails after the handshake.
fn spawn_dispatch(
    services: &crate::services::Services,
    inner: &Arc<RpcInner>,
    mut inbox: tokio::sync::mpsc::Receiver<Message>,
) {
    let dispatch = Arc::downgrade(inner);
    let tok = inner.tok.clone();
    services.spawn_service(async move {
        while let Some(m) = inbox.recv().await {
            if m.id == 0 {
                if m.op() == "changed" {
                    WAKE.notify_one();
                }
                continue;
            }
            let Some(inner) = dispatch.upgrade() else {
                break;
            };
            let waiter = inner
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&m.id);
            drop(inner);
            if let Some(w) = waiter {
                let _ = w.send(m);
            }
        }
        if let Some(inner) = dispatch.upgrade() {
            // The link is gone: nothing more will be answered.
            LOST.store(true, Ordering::Relaxed);
            inner
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        tok.cancel();
    });
}

/// The persistent connection to `tarpi serve`: requests go out numbered and
/// their answers find their way back to whoever asked, so a sync, a token
/// count and a log line can all use the one link at the same time. Cheap to
/// clone.
#[derive(Clone)]
pub struct Rpc(Arc<RpcInner>);

impl Rpc {
    /// Open the connection, do the greeting and start listening. The server's
    /// "a file changed" notes wake the sync; the end of the link sets [`LOST`].
    async fn connect(
        addr: &str,
        encrypted: bool,
        services: &std::sync::Arc<crate::services::Services>,
    ) -> Result<Rpc> {
        let mut sock = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::net::TcpStream::connect(addr),
        )
        .await
        .map_err(|_| anyhow!("timed out reaching tarpi serve at {}", addr))?
        .with_context(|| format!("could not reach tarpi serve at {}", addr))?;
        let link = match wire::client_handshake(&mut sock, encrypted).await {
            Ok(link) => link,
            Err(e) => {
                // Two tarpis that are set differently about `encrypted` did
                // answer like tarpi serve: say what to change instead.
                if let Some(m) = e.downcast_ref::<wire::EncryptionMismatch>() {
                    bail!("{}", m.explain(addr));
                }
                return Err(e.context(format!("{} did not answer like tarpi serve", addr)));
            }
        };
        let binding = link.binding();
        let mut tasks = tokio::task::JoinSet::new();
        let tok = tokio_util::sync::CancellationToken::new();
        let (tx, inbox) = wire::start(&mut tasks, tok.clone(), sock, BEAT_TIMEOUT, link);
        let inner = Arc::new(RpcInner {
            tx,
            binding,
            _tasks: std::sync::Mutex::new(tasks),
            tok: tok.clone(),
            // NOTE: this map's lock is held only for insert/remove,
            // never across an `.await` — measured/verified hold-time is
            // the reason it stays a Mutex instead of an actor.
            pending: std::sync::Mutex::new(HashMap::new()),
            next: AtomicU32::new(1),
        });
        spawn_dispatch(services, &inner, inbox);
        Ok(Rpc(inner))
    }

    fn forget(&self, id: u32) {
        self.0
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Send a request and wait for its answer (which may be a refusal: see [`Rpc::checked`]).
    async fn call(&self, head: Value, body: Vec<u8>) -> Result<Message> {
        // While a request is out, a stall (a big file over wifi) is not yet a dead link.
        let _busy = self.0.tx.busy();
        let (tx, rx) = oneshot::channel();
        let id = loop {
            let id = self.0.next.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                break id;
            }
        };
        self.0
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        if !self.0.tx.send_async(Message::new(id, head, body)).await {
            self.forget(id);
            bail!("lost the connection to the server");
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(m)) => Ok(m),
            Ok(Err(_)) => bail!("lost the connection to the server"),
            Err(_) => {
                self.forget(id);
                bail!("the server did not answer in time")
            }
        }
    }

    /// Tell the server something that needs no answer (queued, never waits).
    fn notify(&self, head: Value) {
        let _ = self.0.tx.send(Message::new(0, head, Vec::new()));
    }

    /// Turn a refused request into an error that says why.
    fn checked(m: Message) -> Result<Message> {
        if m.is_ok() {
            return Ok(m);
        }
        if m.code() == 401 {
            bail!(
                "the server wants a valid token: run `tarpi connect <token>` with the one \
                 `tarpi serve` prints (or set `serve_trust_all: true` under `sync:` on the serving machine)"
            );
        }
        bail!("the server answered {}: {}", m.code(), m.error())
    }

    /// Token count of `text` from the serving machine's backend. `None` when
    /// that server does not know the request (an older tarpi): count directly instead.
    pub async fn tokenize(&self, text: &str, connection: &str) -> Result<Option<usize>> {
        let m = self
            .call(
                json!({ "op": "tokenize", "text": text, "connection": connection }),
                Vec::new(),
            )
            .await?;
        if !m.is_ok() && m.code() == 404 {
            return Ok(None);
        }
        let m = Rpc::checked(m)?;
        m.head
            .get("tokens")
            .and_then(|n| n.as_u64())
            .map(|n| Some(n as usize))
            .ok_or_else(|| anyhow!("the server gave no token count"))
    }

    /// Send what is still queued and hang up.
    async fn close(&self) {
        self.0.tok.cancel();
        self.0.tx.close(Duration::from_secs(2)).await;
    }
}

/// The state of one connection: where the server is, where the copy is, and
/// what both sides agreed on last time.
pub struct Client {
    rpc: Rpc,
    /// The server as `host:port`.
    addr: String,
    root: PathBuf,
    /// What the server offers (`sync: items:` on the serving machine),
    /// narrowed by `--local-api`; only these files are synced.
    scope: Scope,
    /// Server's `sync.server.clean_api_keys`: API/embedding keys are cleaned
    /// on the wire and merged locally, preserving this device's own keys.
    clean_api_keys: bool,
    state: HashMap<String, String>,
    scanner: Arc<std::sync::Mutex<Scanner>>,
}

impl Client {
    fn new(addr: String, rpc: Rpc, root: PathBuf, scope: Scope, clean_api_keys: bool) -> Client {
        let state = std::fs::read_to_string(root.join(".sync-state.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<HashMap<String, String>>(&t).ok())
            .unwrap_or_default();
        Client {
            rpc,
            addr,
            scanner: Arc::new(std::sync::Mutex::new(Scanner::new(root.clone(), scope))),
            root,
            scope,
            clean_api_keys,
            state,
        }
    }

    /// The server's files, and what it has but could not read (those are not
    /// in the first list, and must not be taken for deleted).
    async fn remote_manifest(&self) -> Result<(HashMap<String, Entry>, Vec<String>)> {
        let m = self
            .rpc
            .call(json!({ "op": "manifest" }), Vec::new())
            .await
            .with_context(|| format!("could not reach tarpi serve at {}", self.addr))?;
        let m = Rpc::checked(m)?;
        let m: Manifest =
            serde_json::from_slice(&m.body).context("reading the server's file list")?;
        let unreadable = m.unreadable;
        let files = m
            .files
            .into_iter()
            .filter(|e| valid_path(&e.path) && self.scope.includes(&e.path))
            .map(|e| (e.path.clone(), e))
            .collect();
        Ok((files, unreadable))
    }

    /// A file's bytes and modification time.
    async fn download(&self, rel: &str) -> Result<(Vec<u8>, u64)> {
        let m = self
            .rpc
            .call(json!({ "op": "get", "path": rel }), Vec::new())
            .await
            .with_context(|| format!("downloading {}", rel))?;
        let m = Rpc::checked(m).with_context(|| format!("downloading {}", rel))?;
        let mtime = m
            .head
            .get("mtime")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(now_ms);
        Ok((m.body, mtime))
    }

    /// Send a file, provided the server's copy still has hash `base` (`None`:
    /// provided it has none). `false` when it changed in the meantime.
    async fn upload(
        &self,
        rel: &str,
        bytes: Vec<u8>,
        base: Option<&str>,
        mtime: u64,
    ) -> Result<bool> {
        if bytes.len() > wire::MAX_FILE {
            bail!(
                "{} is too large to share (over {} MB)",
                rel,
                wire::MAX_FILE / (1024 * 1024)
            );
        }
        let m = self
            .rpc
            .call(
                json!({ "op": "put", "path": rel, "base": base.unwrap_or(""), "mtime": mtime }),
                bytes,
            )
            .await
            .with_context(|| format!("uploading {}", rel))?;
        if !m.is_ok() && m.code() == 409 {
            return Ok(false);
        }
        Rpc::checked(m).with_context(|| format!("uploading {}", rel))?;
        Ok(true)
    }

    /// Delete a file on the server, provided it still has hash `base`.
    async fn delete_remote(&self, rel: &str, base: Option<&str>) -> Result<bool> {
        let m = self
            .rpc
            .call(
                json!({ "op": "delete", "path": rel, "base": base.unwrap_or("") }),
                Vec::new(),
            )
            .await
            .with_context(|| format!("deleting {}", rel))?;
        if !m.is_ok() && m.code() == 409 {
            return Ok(false);
        }
        Rpc::checked(m).with_context(|| format!("deleting {}", rel))?;
        Ok(true)
    }

    async fn pull(&mut self, rel: &str) -> Result<()> {
        let (bytes, mtime) = self.download(rel).await?;
        let dest = to_fs(&self.root, rel);
        let cleaned = is_sync_cleaned_file(rel, self.clean_api_keys);
        let write_bytes = if cleaned {
            let old = std::fs::read(&dest).ok();
            merge_sync_bytes(rel, old.as_deref(), &bytes, self.clean_api_keys)
        } else {
            bytes.clone()
        };
        tokio::task::spawn_blocking(move || write_atomic(&dest, &write_bytes, Some(mtime)))
            .await
            .map_err(|e| anyhow!(e))??;
        self.state.insert(rel.to_string(), hash_bytes(&bytes));
        Ok(())
    }

    async fn push(&mut self, rel: &str, remote_hash: Option<String>) -> Result<()> {
        let path = to_fs(&self.root, rel);
        let (bytes, mtime) = {
            let p = path.clone();
            tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, u64)> {
                let bytes =
                    std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
                let mtime = std::fs::metadata(&p)
                    .map(|m| mtime_ms(&m))
                    .unwrap_or_else(|_| now_ms());
                Ok((bytes, mtime))
            })
            .await
            .map_err(|e| anyhow!(e))??
        };
        let send_bytes = if is_sync_cleaned_file(rel, self.clean_api_keys) {
            clean_sync_bytes(rel, &bytes, self.clean_api_keys)
        } else {
            bytes
        };
        let hash = hash_bytes(&send_bytes);
        if self
            .upload(rel, send_bytes, remote_hash.as_deref(), mtime)
            .await?
        {
            self.state.insert(rel.to_string(), hash);
        }
        // Not accepted: the server's copy changed since the listing. The next
        // round sees both versions and settles it.
        Ok(())
    }

    /// Keep this device's version of a file before the server's replaces it.
    async fn backup_local(&self, rel: &str) -> Result<()> {
        let path = to_fs(&self.root, rel);
        let rel_owned = rel.to_string();
        tokio::task::spawn_blocking(move || crate::mirror::backup_to_conflict(&path))
            .await
            .map_err(|e| anyhow!(e))?
            .with_context(|| format!("keeping a copy of {} before replacing it", rel_owned))?;
        Ok(())
    }

    /// Keep the server's version of a file here before this device's replaces it.
    async fn backup_remote(&self, rel: &str) -> Result<()> {
        let (bytes, _) = self.download(rel).await?;
        let path = to_fs(&self.root, rel);
        tokio::task::spawn_blocking(move || crate::mirror::write_conflict_copy(&path, &bytes))
            .await
            .map_err(|e| anyhow!(e))?
            .map(|_| ())
            .map_err(|e| e.context(format!("keeping the server's copy of {}", rel)))
    }

    async fn apply(
        &mut self,
        action: Action,
        local: &HashMap<String, Entry>,
        remote: &HashMap<String, Entry>,
        stats: &mut Stats,
    ) -> Result<()> {
        match action {
            Action::Settled(p) => match local.get(&p) {
                Some(e) => {
                    self.state.insert(p, e.hash.clone());
                }
                None => {
                    self.state.remove(&p);
                }
            },
            Action::Pull(p) => {
                // The listing is a moment old (the server's copy may take a
                // while to arrive): if this device changed the file since, the
                // download would wipe that change out. Leave it; the next
                // round sees both versions and settles it as a conflict.
                if !copy_unchanged_for(
                    &to_fs(&self.root, &p),
                    &p,
                    local.get(&p).map(|e| e.hash.as_str()),
                    self.clean_api_keys,
                ) {
                    return Ok(());
                }
                self.pull(&p).await?;
                stats.pulled += 1;
            }
            Action::ConflictPull(p) => {
                // Same race guard as a plain pull: a file saved here after the
                // listing must not be replaced (even with a conflict copy of
                // the newest content) by the round that made the listing.
                if !copy_unchanged_for(
                    &to_fs(&self.root, &p),
                    &p,
                    local.get(&p).map(|e| e.hash.as_str()),
                    self.clean_api_keys,
                ) {
                    return Ok(());
                }
                self.backup_local(&p).await?;
                self.pull(&p).await?;
                stats.pulled += 1;
                stats.conflicts += 1;
            }
            Action::DeleteLocal(p) => {
                // Same reason as for a download: never delete a file that was
                // changed here after the listing (a chat that just got a new message).
                let dest = to_fs(&self.root, &p);
                let unchanged = {
                    let d = dest.clone();
                    let want = local.get(&p).map(|e| e.hash.clone());
                    let rel = p.clone();
                    let clean = self.clean_api_keys;
                    tokio::task::spawn_blocking(move || {
                        copy_unchanged_for(&d, &rel, want.as_deref(), clean)
                    })
                    .await
                    .unwrap_or(false)
                };
                if !unchanged {
                    return Ok(());
                }
                match tokio::task::spawn_blocking(move || std::fs::remove_file(&dest)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => {}
                    Ok(Err(e)) => return Err(e).with_context(|| format!("deleting {}", p)),
                    Err(e) => return Err(anyhow!(e)),
                }
                self.state.remove(&p);
                stats.deleted += 1;
            }
            Action::Push(p) => {
                let rh = remote.get(&p).map(|e| e.hash.clone());
                self.push(&p, rh).await?;
                stats.pushed += 1;
            }
            Action::ConflictPush(p) => {
                self.backup_remote(&p).await?;
                let rh = remote.get(&p).map(|e| e.hash.clone());
                self.push(&p, rh).await?;
                stats.pushed += 1;
                stats.conflicts += 1;
            }
            Action::DeleteRemote(p) => {
                let rh = remote.get(&p).map(|e| e.hash.clone());
                if self.delete_remote(&p, rh.as_deref()).await? {
                    self.state.remove(&p);
                    stats.deleted += 1;
                }
            }
        }
        Ok(())
    }

    async fn save_state(&self) {
        if let Ok(text) = serde_json::to_vec(&self.state) {
            let path = self.root.join(".sync-state.json");
            let _ = tokio::task::spawn_blocking(move || write_atomic(&path, &text, None)).await;
        }
    }

    /// One round: compare, then bring both sides level. Carries on past a file
    /// that fails (and reports the first failure at the end).
    pub async fn cycle(&mut self) -> Result<Stats> {
        let _lock = crate::config::local_dir()
            .map(|d| crate::mirror::SyncLock::acquire(&d.join(".sync.lock")))
            .transpose()?;
        let (remote, remote_unreadable) = self.remote_manifest().await?;
        if remote.is_empty() && self.state.keys().any(|p| self.scope.includes(p)) {
            bail!(
                "the server lists no files, but this copy has been in step with it before; \
                 nothing is deleted (is tarpi serve using another config folder?)"
            );
        }
        let sc = self.scanner.clone();
        let root = self.root.clone();
        let clean = self.clean_api_keys;
        let (found, local_unreadable) = tokio::task::spawn_blocking(move || {
            let mut scanner = sc.lock().unwrap_or_else(|e| e.into_inner());
            let mut found = scanner.scan();
            let unreadable = scanner.unreadable();
            for e in &mut found {
                if is_sync_cleaned_file(&e.path, clean) {
                    if let Ok(raw) = std::fs::read(to_fs(&root, &e.path)) {
                        let cleaned = clean_sync_bytes(&e.path, &raw, clean);
                        e.hash = hash_bytes(&cleaned);
                        e.size = cleaned.len() as u64;
                    }
                }
            }
            (found, unreadable)
        })
        .await
        .context("listing the local files")?;
        let local: HashMap<String, Entry> =
            found.into_iter().map(|e| (e.path.clone(), e)).collect();

        // This side lists nothing at all, yet it has been in step with the
        // server before: the shared files are gone from here (the folder was
        // wiped or moved, a storage was not mounted), not deleted one by one.
        // Passing that on would delete everything on the server, and from
        // there on every device. Forget what was agreed on, so that the
        // server's files are simply downloaded again.
        if local.is_empty()
            && local_unreadable.is_empty()
            && self.state.keys().any(|p| self.scope.includes(p))
        {
            // Forget only what this scope covers: entries for kinds the
            // server no longer offers stay remembered (and untouched), so
            // offering them again later resumes where it left off.
            self.state.retain(|p, _| !self.scope.includes(p));
        }

        // Files either side has but could not read are neither deleted nor
        // overwritten this round: not being in a list is no sign of a delete.
        let mut skip = local_unreadable;
        skip.extend(remote_unreadable);
        let mut actions = plan(&self.state, &local, &remote);
        // Only the offered kinds are ever acted on. A path remembered from
        // an earlier, wider offer is left exactly as it is (not settled,
        // not deleted) while the server does not offer it.
        actions.retain(|a| self.scope.includes(a.path()) && !is_skipped(&skip, a.path()));
        let mut stats = Stats {
            pulled: 0,
            pushed: 0,
            deleted: 0,
            conflicts: 0,
        };
        let mut first_err: Option<anyhow::Error> = None;
        for a in actions {
            if let Err(e) = self.apply(a, &local, &remote, &mut stats).await {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        self.save_state().await;
        match first_err {
            Some(e) => Err(e),
            None => Ok(stats),
        }
    }

    /// `--migrate`: download every file the server offers (already filtered
    /// to this scope by [`Client::remote_manifest`]) into this client's root
    /// — the local data folder, not a sync copy. One-way: nothing is
    /// uploaded, nothing here is deleted, and no sync state is kept. A file
    /// that fails is reported at the end (the rest still migrate; running
    /// again picks up where it left off).
    pub async fn migrate(&mut self) -> Result<MigrateStats> {
        let (remote, remote_unreadable) = self.remote_manifest().await?;
        let unreadable = remote_unreadable
            .iter()
            .filter(|p| valid_path(p) && self.scope.includes(p))
            .count();
        let mut stats = MigrateStats {
            unreadable,
            ..Default::default()
        };
        let mut first_err: Option<anyhow::Error> = None;
        for entry in migrate_order(remote.into_values().collect()) {
            let rel = entry.path.clone();
            let dest = to_fs(&self.root, &rel);
            let local_hash = {
                let d = dest.clone();
                let rel = rel.clone();
                let clean_api_keys = self.clean_api_keys;
                let cleaned = is_sync_cleaned_file(&rel, clean_api_keys);
                tokio::task::spawn_blocking(move || {
                    std::fs::read(&d).ok().map(|raw| {
                        let b = if cleaned {
                            clean_sync_bytes(&rel, &raw, clean_api_keys)
                        } else {
                            raw
                        };
                        hash_bytes(&b)
                    })
                })
                .await
                .unwrap_or(None)
            };
            let act = migrate_action(local_hash.as_deref(), &entry.hash);
            if act == MigrateAction::Skip {
                stats.unchanged += 1;
                continue;
            }
            let step = async {
                if act == MigrateAction::Replace {
                    self.backup_local(&rel).await?;
                }
                let (bytes, mtime) = self.download(&rel).await?;
                // The bytes must be the file the manifest described.
                if hash_bytes(&bytes) != entry.hash {
                    bail!("{} changed on the server while migrating (got different bytes than listed)", rel);
                }
                let clean_api_keys = self.clean_api_keys;
                let cleaned = is_sync_cleaned_file(&rel, clean_api_keys);
                let rel_for_write = rel.clone();
                tokio::task::spawn_blocking(move || {
                    let write_bytes = if cleaned {
                        let old = std::fs::read(&dest).ok();
                        merge_sync_bytes(&rel_for_write, old.as_deref(), &bytes, clean_api_keys)
                    } else {
                        bytes
                    };
                    write_atomic(&dest, &write_bytes, Some(mtime))
                })
                .await
                .map_err(|e| anyhow!(e))??;
                Ok::<(), anyhow::Error>(())
            };
            match step.await {
                Ok(()) => {
                    stats.downloaded += 1;
                    if act == MigrateAction::Replace {
                        stats.replaced += 1;
                    }
                    if rel == "config.yaml" {
                        stats.config = true;
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(stats),
        }
    }
}

/// Set when the link to `tarpi serve` has ended: the server stopped, the
/// network dropped, or it went silent (see `Rpc::connect`).
static LOST: AtomicBool = AtomicBool::new(false);

/// `true` once the server this device is connected to has gone away. The chat
/// screen checks it and quits.
pub fn server_lost() -> bool {
    LOST.load(Ordering::Relaxed)
}

/// Set when the server says a shared file changed, so the sync runs at once.
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// How long the sync may go without a reason: the server's notes and the
/// local check (every 200 ms) make it run at once, this is only a safety net.
const SYNC_EVERY: Duration = Duration::from_secs(30);

/// The background sync of a running chat screen.
pub struct Session {
    client: Arc<tokio::sync::Mutex<Client>>,
    rpc: Rpc,
    /// Abort handles of the supervised bg-sync / reporter service tasks.
    task: tokio::task::AbortHandle,
    reporter: tokio::task::AbortHandle,
    services: std::sync::Arc<crate::services::Services>,
}

impl Session {
    /// Stop the background sync and sync one last time (after the screen has
    /// been closed, so a failure may be printed).
    pub async fn finish(self) {
        self.task.abort();
        if server_lost() {
            self.reporter.abort();
            let c = self.client.lock().await;
            eprintln!(
                "tarpi: lost the connection to {} (is `tarpi serve` still running?); quit.\n\
                 (your changes are kept here and are sent next time you connect)",
                c.addr
            );
            return;
        }
        {
            let mut c = self.client.lock().await;
            // Bounded like the git session's finish: a hung server must not
            // stall the exit (the cycle is a plain async future, so the
            // timeout drops it).
            match tokio::time::timeout(Duration::from_secs(15), c.cycle()).await {
                Ok(Ok(s)) => {
                    if let Some(t) = s.describe() {
                        self.services.report(format!("synced on quit: {}", t));
                    }
                }
                Ok(Err(e)) => eprintln!(
                    "tarpi: the last sync with {} failed: {:#}\n(your changes are kept here and are sent next time you connect)",
                    c.addr, e
                ),
                Err(_) => eprintln!(
                    "tarpi: the last sync with {} timed out\n(your changes are kept here and are sent next time you connect)",
                    c.addr
                ),
            }
        }
        // Let the server hear what is still queued, then close the link (the
        // server logs that the device left). Clearing the reporter drops
        // the channel sender, so the reporter task drains its queue and
        // ends on its own; wait (bounded) for that instead of aborting.
        self.services.clear_reporter();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !self.reporter.is_finished() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), self.rpc.close()).await;
    }
}

/// One line about how the last background sync went, for whoever wonders
/// (`~/.config/tarpi/remote/<server>/sync.log`). Nothing may be printed while
/// the chat screen is open.
fn log_status(root: &std::path::Path, res: &Result<Stats>) {
    let when = chrono::Local::now().format("%F %T");
    let line = match res {
        Ok(s) => format!(
            "{} ok: {} downloaded, {} uploaded, {} deleted, {} conflicts\n",
            when, s.pulled, s.pushed, s.deleted, s.conflicts
        ),
        Err(e) => format!("{} error: {:#}\n", when, e),
    };
    let _ = std::fs::write(root.join("sync.log"), line);
}

/// What the server offers, from its `hello` answer's `sync` list (its
/// `sync: items:`). `None` when it sends none (an older tarpi, which shares
/// the legacy set) or something unusable.
fn offered_scope(head: &Value) -> Option<Scope> {
    let items: Vec<String> = head
        .get("sync")?
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect::<Option<_>>()?;
    Scope::parse(&items).ok()
}

/// The scope this device syncs: what the server offers (the legacy set when
/// it does not say), narrowed only by `--local-api` keeping `api.yaml` here.
/// The connecting side cannot widen it: its own `sync: items:`, if any, is
/// ignored — what the server offers is what there is.
fn effective_scope(offered: Option<Scope>, local_api: bool) -> Scope {
    let mut s = offered.unwrap_or(Scope::LEGACY);
    if local_api {
        s.api = false;
    }
    s
}

/// Find the server named by `serve_url`, make sure of the token, set the copy
/// in `~/.config/tarpi/remote/` as the data folder and check the server answers.
/// The returned client holds the open connection. With `migrate`, the data
/// folder stays this device's own (files land there directly) and no
/// shared-api/formatting/config switches are touched.
async fn open(
    token_arg: Option<String>,
    local_api: bool,
    migrate: bool,
    services: &std::sync::Arc<crate::services::Services>,
) -> Result<Client> {
    let cfg = config::load()?;
    let sync = cfg.sync();
    let address = sync
        .serve_url
        .clone()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "no server address: set `serve_url: host:port` under `sync:` in {}",
                config::config_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "config.yaml".to_string())
            )
        })?;
    let addr = normalize(&address);

    let local = config::local_dir().ok_or_else(|| anyhow!("no config directory on this system"))?;
    // The sync copy's folder (also where the remembered token lives, for
    // both modes). A migration writes into `local` itself instead.
    let root = local.join("remote").join(mirror_name(&addr));
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    let dest = if migrate { local } else { root.clone() };

    // From here on every store reads and writes the copy. (Whether api,
    // formatting or config come from the copy is decided below, once the
    // server has said what it offers.)
    if !migrate {
        config::set_data_dir(root.clone());
    }

    let rpc = Rpc::connect(&addr, sync.encrypted, services).await?;

    // The greeting is answered without a token: it says which protocol the
    // server speaks and whether it wants a token.
    let hello = rpc
        .call(json!({ "op": "hello", "proto": PROTO }), Vec::new())
        .await?;
    let hello =
        Rpc::checked(hello).with_context(|| format!("{} did not answer like tarpi serve", addr))?;
    let proto = hello
        .head
        .get("proto")
        .and_then(|p| p.as_u64())
        .unwrap_or(0);
    if proto != PROTO as u64 {
        bail!(
            "the server speaks protocol {} and this tarpi {}: update the older one",
            proto,
            PROTO
        );
    }
    // What the serving machine offers (`sync: items:` there; an older server
    // says nothing and shares the legacy set). Set before anything reads the
    // data, so a kind that is not offered keeps this device's own file.
    let scope = effective_scope(offered_scope(&hello.head), local_api);
    if !migrate {
        config::set_api_local(!scope.api);
        config::set_formatting_shared(scope.formatting);
        config::set_config_shared(scope.config);
        config::set_command_hist_shared(scope.command_hist);
    }
    services.set_root(config::storage_root());
    let wants_token = hello
        .head
        .get("token")
        .and_then(|t| t.as_bool())
        .unwrap_or(true);

    // If the server wants no token, none is asked for or sent. If it does:
    // the one given now, else the one remembered, else ask.
    if wants_token {
        let token_file = root.join(".token");
        let (token, is_new) = match token_arg
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
        {
            Some(t) => (t, true),
            None => match std::fs::read_to_string(&token_file)
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
            {
                Some(t) => (t, false),
                None => (ask_token()?, true),
            },
        };
        // On an encrypted link the token is proved, not sent, and the server has
        // to prove it knows it too: someone in the middle can do neither.
        let request = match rpc.0.binding {
            Some(b) => json!({ "op": "auth", "proof": wire::proof(&token, &b, "client") }),
            None => json!({ "op": "auth", "token": token }),
        };
        let answer = rpc.call(request, Vec::new()).await?;
        let answer = Rpc::checked(answer)?;
        if let Some(b) = rpc.0.binding {
            let want = wire::proof(&token, &b, "server");
            if answer.str("proof") != Some(want.as_str()) {
                bail!("the server could not prove that it knows the token: it may not be the tarpi serve you meant");
            }
        }
        if is_new {
            let _ = std::fs::write(&token_file, format!("{}\n", token));
            private(&token_file);
        }
    }
    let clean_api_keys = hello
        .head
        .get("clean_api_keys")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !clean_api_keys {
        println!(
            "warning: the server has sync.server.clean_api_keys false: raw API keys in api.yaml/embeddings.yaml are synced over this link"
        );
    }
    Ok(Client::new(addr, rpc, dest, scope, clean_api_keys))
}

/// `--migrate`: connect, download everything the server offers into this
/// device's own `~/.config/tarpi/`, tell the server's log, and hang up. No
/// sync session, no chat screen.
async fn migrate(
    token: Option<String>,
    local_api: bool,
    services: &std::sync::Arc<crate::services::Services>,
) -> Result<()> {
    let mut client = open(token, local_api, true, services).await?;
    let addr = client.addr.clone();
    let dest = client.root.clone();
    if client.scope.names().is_empty() {
        println!(
            "Migrating from {} (the server offers nothing) into {} ...",
            addr,
            dest.display()
        );
    } else {
        println!(
            "Migrating from {} ({}) into {} ...",
            addr,
            client.scope.names().join(", "),
            dest.display()
        );
    }
    let stats = client.migrate().await?;
    let what = format!(
        "migrated {}: {} downloaded ({} replaced, {} already here)",
        client.scope.names().join(", "),
        stats.downloaded,
        stats.replaced,
        stats.unchanged
    );
    client.rpc.notify(json!({ "op": "event", "text": what }));
    client.rpc.close().await;
    if stats.config {
        println!(
            "note: config.yaml came from the server, replacing this device's own — \
             check that its `sync: serve_url` still points at the server"
        );
    }
    println!(
        "migrated: {} downloaded, {} replaced (local copies kept as <file>.conflict-<time>), {} already up to date{}",
        stats.downloaded,
        stats.replaced,
        stats.unchanged,
        if stats.unreadable > 0 {
            format!(", {} could not be read on the server and were skipped", stats.unreadable)
        } else {
            String::new()
        }
    );
    Ok(())
}

/// What `connect::run` chose to do: start the server provider's session, the
/// Git provider's session, or exit (after `--migrate`).
pub enum ConnectRun {
    Session(Session),
    Git(crate::gitsync::Session),
    Done,
}

/// Connect, bring the local copy up to date, and start keeping it in step.
/// Returns the running sync; the caller then opens the chat as usual and calls
/// `Session::finish` after it. With `--migrate` there is no session: the
/// migration has already happened and `Done` tells the caller to exit.
pub async fn run(services: std::sync::Arc<crate::services::Services>) -> Result<ConnectRun> {
    // argv is `tarpi connect ...`; drop the program name so "connect" plays
    // the part of the binary name in clap's messages.
    // `tarpi c` is short for `tarpi connect`; usage texts should say the long name.
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = argv.first_mut() {
        if first == "c" {
            *first = "connect".to_string();
        }
    }
    let cli = ConnectCli::parse_from(argv);
    let cfg = config::load()?;
    let sync = cfg.sync();
    let which = cli
        .provider
        .clone()
        .unwrap_or_else(|| sync.use_provider.clone());
    if which == "git" {
        if !sync.git.is_configured() {
            bail!(
                "--use git: `sync.git.remote` is not set in config.yaml (add sync: git: remote: ...)"
            );
        }
        if cli.migrate {
            let stats = crate::gitsync::migrate_with_config(&cfg).await?;
            crate::gitsync::print_migrated(&stats);
            crate::gitsync::print_warnings(sync.git.clean_api_keys);
            return Ok(ConnectRun::Done);
        }
        // A Git connect session works on its own copy of the repository data
        // (under `remote/git-<hash>`), not on this device's `~/.config/tarpi`:
        // plain local sessions and connected sessions stay separate, and a
        // local delete does not remove the chat from the repository.
        let local =
            config::local_dir().ok_or_else(|| anyhow!("no config directory on this system"))?;
        let copy_root = crate::gitsync::connect_root(&local, &sync.git);
        std::fs::create_dir_all(&copy_root)
            .with_context(|| format!("creating {}", copy_root.display()))?;
        config::set_data_dir(copy_root);
        services.set_root(config::storage_root());
        // The repository's `.item-settings` drives the shared/API/config
        // flags once the initial round has loaded it.
        let session =
            crate::gitsync::start_session(services.clone(), &cfg, true, true, Some(local), true)
                .await?;
        return match session {
            Some(s) => Ok(ConnectRun::Git(s)),
            None => bail!("--use git: `sync.git.remote` is not set in config.yaml"),
        };
    }
    if cli.migrate {
        migrate(cli.token.clone(), cli.local_api, &services).await?;
        return Ok(ConnectRun::Done);
    }
    let mut client = open(cli.token.clone(), cli.local_api, false, &services).await?;
    let root = client.root.clone();
    let addr = client.addr.clone();
    let rpc = client.rpc.clone();
    // The shared connection's address belongs to the server: it counts tokens,
    // and a loopback / 0.0.0.0 address is read as the server's host. Only when
    // the server actually offers `api` (and it was not kept local) is its
    // backend this device's backend.
    if client.scope.api {
        crate::conn::set_remote_tokenizer(rpc.clone());
        crate::conn::set_remote_host(&addr);
    }

    // What this device does is told to the server's log (see `report`).
    let (report_tx, mut report_rx) = tokio::sync::mpsc::channel::<String>(256);
    services.set_reporter(report_tx);
    let reporter = {
        let rpc = rpc.clone();
        // Supervised service task; the Session keeps the abort handle
        // so `finish` can stop and drain it before closing the link.
        services
            .spawn_service_handle(async move {
                while let Some(text) = report_rx.recv().await {
                    rpc.notify(json!({ "op": "event", "text": text }));
                }
            })
            .expect("connect runs on the tokio runtime")
    };

    if client.scope.names().is_empty() {
        println!("Syncing with {} (the server offers nothing) ...", addr);
    } else {
        println!(
            "Syncing with {} ({}) ...",
            addr,
            client.scope.names().join(", ")
        );
    }
    let stats = client.cycle().await?;
    services.report(match stats.describe() {
        Some(t) => format!("first sync: {}", t),
        None => "first sync: already in step".to_string(),
    });
    println!(
        "{} downloaded, {} uploaded, {} deleted{}",
        stats.pulled,
        stats.pushed,
        stats.deleted,
        if stats.conflicts > 0 {
            format!(
                ", {} changed on both sides (the older version is kept as <file>.conflict-<time>)",
                stats.conflicts
            )
        } else {
            String::new()
        }
    );

    let scanner = client.scanner.clone();
    // The scanner actor owns the 200 ms scan interval; this
    // device's sync loop below wakes on its digest edges instead of polling.
    let actor = crate::mirror::ScannerActor::spawn(scanner, services.clone());
    let mut digest_rx = actor.digest_rx();
    let client = Arc::new(tokio::sync::Mutex::new(client));
    let bg = client.clone();
    let log_root = root.clone();
    // Sync as soon as something changed: here (looked at every 200 ms) or on
    // the server (it tells us over the connection), and every so often as a
    // safety net.
    let bg_services = services.clone();
    let task = services
        .spawn_service_handle(async move {
            let _actor_keepalive = actor;
            let mut last_err: Option<String> = None;
            let mut last = digest_rx.borrow().digest;
            let mut since = std::time::Instant::now();
            loop {
                tokio::select! {
                    _ = WAKE.notified() => {}
                    _ = digest_rx.changed() => {
                        if digest_rx.borrow().digest == last && since.elapsed() < SYNC_EVERY {
                            continue;
                        }
                    }
                }
                let res = bg.lock().await.cycle().await;
                log_status(&log_root, &res);
                match &res {
                    Ok(s) => {
                        last_err = None;
                        if let Some(t) = s.describe() {
                            bg_services.report(format!("synced: {}", t));
                        }
                    }
                    // The same failure every few seconds is told once.
                    Err(e) => {
                        let m = format!("sync failed: {:#}", e);
                        if last_err.as_deref() != Some(m.as_str()) {
                            bg_services.report(m.clone());
                        }
                        last_err = Some(m);
                    }
                }
                // What the sync itself downloaded is not a new change (the
                // actor's next digest is the baseline; if a download races the
                // scan, one extra no-op cycle follows, as with the old poll).
                last = digest_rx.borrow().digest;
                since = std::time::Instant::now();
            }
        })
        .expect("connect runs on the tokio runtime");

    Ok(ConnectRun::Session(Session {
        client,
        rpc,
        task,
        reporter,
        services,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_get_a_port() {
        assert_eq!(normalize("192.168.1.20:9000"), "192.168.1.20:9000");
        assert_eq!(normalize("192.168.1.20"), "192.168.1.20:7878");
        assert_eq!(normalize("http://host:1/"), "host:1");
        assert_eq!(normalize("tcp://host"), "host:7878");
        assert_eq!(normalize("[::1]:5"), "[::1]:5");
        assert_eq!(normalize("[::1]"), "[::1]:7878");
    }

    fn temp_file(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tarpi-test-{}-{}",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d.join("f.jsonl")
    }

    #[test]
    fn a_copy_changed_since_the_listing_is_not_replaced() {
        use crate::mirror::copy_unchanged;
        let p = temp_file("unchanged");
        std::fs::write(&p, b"one").unwrap();
        let listed = hash_bytes(b"one");
        assert!(copy_unchanged(&p, Some(listed.as_str())));
        // The chat screen saved a new message after the listing.
        std::fs::write(&p, b"one two").unwrap();
        assert!(!copy_unchanged(&p, Some(listed.as_str())));
        // The listing saw no file, but there is one now.
        assert!(!copy_unchanged(&p, None));
        // Deleted since the listing: fine to treat as unchanged only if none was listed.
        std::fs::remove_file(&p).unwrap();
        assert!(!copy_unchanged(&p, Some(listed.as_str())));
        assert!(copy_unchanged(&p, None));
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn the_scope_is_what_the_server_offers() {
        // An older server says nothing: the legacy set, as always.
        assert_eq!(effective_scope(None, false), Scope::LEGACY);
        // The server's list is taken as it is, formatting, config and
        // command_hist included.
        let offered =
            Scope::parse(&["chat".into(), "config".into(), "command_hist".into()]).unwrap();
        assert_eq!(effective_scope(Some(offered), false), offered);
        assert!(effective_scope(Some(offered), false).command_hist);
        assert_eq!(
            offered_scope(&json!({ "sync": ["chat", "config", "command_hist"] })),
            Some(offered)
        );
        assert_eq!(offered_scope(&json!({ "proto": PROTO })), None);
        assert_eq!(offered_scope(&json!({ "sync": "chat" })), None);
        assert_eq!(offered_scope(&json!({ "sync": ["bogus"] })), None);
        assert_eq!(offered_scope(&json!({ "sync": ["chat", 42] })), None);
        // --local-api is the one narrowing this side may do.
        let s = effective_scope(None, true);
        assert!(!s.api && s.chat && s.system);
        // And nothing offered means nothing synced.
        assert_eq!(
            effective_scope(Some(Scope::default()), false),
            Scope::default()
        );
    }

    #[test]
    fn a_migration_skips_identical_files_and_backs_up_differing_ones() {
        assert_eq!(migrate_action(None, "h1"), MigrateAction::WriteNew);
        assert_eq!(migrate_action(Some("h1"), "h1"), MigrateAction::Skip);
        assert_eq!(migrate_action(Some("h0"), "h1"), MigrateAction::Replace);
    }

    #[test]
    fn config_yaml_migrates_last() {
        let e = |p: &str| Entry {
            path: p.into(),
            size: 1,
            mtime: 1,
            hash: "h".into(),
        };
        let ordered = migrate_order(vec![
            e("config.yaml"),
            e("chats/Tarpi/Tarpi01.jsonl"),
            e("api.yaml"),
        ]);
        let paths: Vec<&str> = ordered.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(
            paths,
            ["chats/Tarpi/Tarpi01.jsonl", "api.yaml", "config.yaml"]
        );
    }

    #[test]
    fn migrate_is_a_connect_flag() {
        let cli = ConnectCli::parse_from(["connect", "--migrate"]);
        assert!(cli.migrate);
        assert!(!cli.local_api);
        assert!(cli.provider.is_none());
        let cli = ConnectCli::parse_from(["connect", "tok123"]);
        assert!(!cli.migrate);
        assert_eq!(cli.token.as_deref(), Some("tok123"));
        let cli = ConnectCli::parse_from(["connect", "--use", "git"]);
        assert_eq!(cli.provider.as_deref(), Some("git"));
        let cli = ConnectCli::parse_from(["connect", "--use=server"]);
        assert_eq!(cli.provider.as_deref(), Some("server"));
        assert!(ConnectCli::try_parse_from(["connect", "--use", "bogus"]).is_err());
    }

    #[test]
    fn mirror_folders_are_plain_names() {
        assert_eq!(mirror_name("192.168.1.20:7878"), "192.168.1.20-7878");
        assert_eq!(mirror_name("[::1]:5"), "_--1_-5");
        assert_eq!(mirror_name("phone.local:1"), "phone.local-1");
    }

    async fn tcp_pair() -> (tokio::net::TcpStream, tokio::net::TcpStream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, accepted) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        (client.unwrap(), accepted.unwrap().0)
    }

    fn manual_rpc(
        services: &std::sync::Arc<crate::services::Services>,
        sock: tokio::net::TcpStream,
    ) -> Rpc {
        let mut tasks = tokio::task::JoinSet::new();
        let tok = tokio_util::sync::CancellationToken::new();
        let (tx, inbox) = wire::start(
            &mut tasks,
            tok.clone(),
            sock,
            Duration::from_secs(5),
            wire::Link::Plain,
        );
        let inner = Arc::new(RpcInner {
            tx,
            _tasks: std::sync::Mutex::new(tasks),
            tok,
            binding: None,
            pending: std::sync::Mutex::new(HashMap::new()),
            next: AtomicU32::new(1),
        });
        spawn_dispatch(services, &inner, inbox);
        Rpc(inner)
    }

    #[tokio::test]
    async fn dropping_rpc_closes_the_link_instead_of_leaking_the_dispatch_cycle() {
        use tokio::io::AsyncReadExt as _;
        let services = Arc::new(crate::services::Services::new().unwrap());
        let (client_sock, mut server_sock) = tcp_pair().await;
        let rpc = manual_rpc(&services, client_sock);
        drop(rpc);
        let mut buf = [0u8; 64];
        let r = tokio::time::timeout(Duration::from_secs(1), server_sock.read(&mut buf)).await;
        assert!(
            matches!(r, Ok(Ok(0))),
            "dropping the last Rpc closes the socket (no dispatch cycle), got {r:?}"
        );
    }

    #[tokio::test]
    async fn conflict_pull_leaves_a_copy_changed_since_the_listing_alone() {
        let services = Arc::new(crate::services::Services::new().unwrap());
        let (client_sock, server_sock) = tcp_pair().await;
        let rpc = manual_rpc(&services, client_sock);
        let mut srv_tasks = tokio::task::JoinSet::new();
        let srv_tok = tokio_util::sync::CancellationToken::new();
        let (srv_tx, mut srv_inbox) = wire::start(
            &mut srv_tasks,
            srv_tok.clone(),
            server_sock,
            Duration::from_secs(5),
            wire::Link::Plain,
        );
        let responder = tokio::spawn(async move {
            while let Some(m) = srv_inbox.recv().await {
                if m.op() == "get" {
                    let reply =
                        Message::ok(m.id, json!({ "mtime": 7 })).with_body(b"remote".to_vec());
                    let _ = srv_tx.send_async(reply).await;
                }
            }
        });

        let root = std::env::temp_dir().join(format!(
            "tarpi-connect-conflict-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rel = "chats/Tarpi/c.jsonl";
        let path = crate::mirror::to_fs(&root, rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"one").unwrap();
        let entry = |bytes: &[u8]| Entry {
            path: rel.to_string(),
            size: bytes.len() as u64,
            mtime: 1,
            hash: hash_bytes(bytes),
        };
        let local: HashMap<String, Entry> =
            [(rel.to_string(), entry(b"one"))].into_iter().collect();
        let remote: HashMap<String, Entry> =
            [(rel.to_string(), entry(b"remote"))].into_iter().collect();
        let mut client = Client::new("test".into(), rpc, root.clone(), Scope::ALL, false);
        // A local save landed after this round's listing was made.
        std::fs::write(&path, b"two").unwrap();
        let mut stats = Stats {
            pulled: 0,
            pushed: 0,
            deleted: 0,
            conflicts: 0,
        };
        client
            .apply(
                Action::ConflictPull(rel.to_string()),
                &local,
                &remote,
                &mut stats,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(stats.pulled + stats.conflicts, 0);
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["c.jsonl"], "no conflicting pull was applied");
        responder.abort();
        srv_tok.cancel();
        let _ = std::fs::remove_dir_all(&root);
    }
}
