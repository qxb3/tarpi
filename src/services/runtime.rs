//! Process-wide services, sessions, stamps, UI messages and model cache.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::conn::{self, Connection, ModelEntry, ModelListKey};
use crate::gen::GenMsg;

use super::lanes::Lanes;
use super::stats::Stats;
use super::worker::StoreWorker;
use super::writer::WriterHandle;

/// Revision stamp carried by every off-thread job. A result
/// applies only if the revisions it read still match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub session: u64,
    pub chat_rev: u64,
    pub settings_rev: u64,
    pub preset_rev: u64,
    pub conn_rev: u64,
    pub job_id: u64,
}

impl Stamp {
    /// Same session and no revision the job read has moved (job_id differs
    /// by construction and is ignored).
    pub fn is_current(&self, cur: &Stamp) -> bool {
        self.session == cur.session
            && self.chat_rev == cur.chat_rev
            && self.settings_rev == cur.settings_rev
            && self.preset_rev == cur.preset_rev
            && self.conn_rev == cur.conn_rev
    }
}

// ------------------------------------------------------------------ ui msg

/// Everything that can arrive on the one UI inbox: generation events,
/// terminal events from the crossterm forwarder, and stamped results
/// from lane/worker jobs.
#[allow(clippy::large_enum_variant)]
pub enum UiMsg {
    Gen(GenMsg),
    /// A terminal event from the crossterm forwarder task.
    Term(crossterm::event::Event),
    /// `/api` screen job results, forwarded from its private channels.
    /// Probe/list replies carry the request number so a result for an old
    /// connection (or an older request on the same one) is ignored.
    ApiProbe(u64, Result<crate::conn::Info, String>),
    ApiModels(
        u64,
        ModelListKey,
        Result<std::sync::Arc<Vec<crate::conn::ModelEntry>>, String>,
    ),
    /// `/embedding` screen test result: request number and dimensions/time (or error).
    EmbeddingTest(u64, Result<crate::embeddings::EmbeddingTestResult, String>),
    /// An External-lane clipboard job finished: (tool, char count) or the error.
    ClipboardDone(Result<(&'static str, usize), String>),
    /// An External-lane clipboard read finished for a stamped chat screen.
    ClipboardPasteReady(Stamp, Result<crate::clipboard::Paste, String>),
    /// A lane formatting-save finished.
    FormattingSaved(Result<crate::formatting::Formatting, String>),
    /// A background regex-engine build finished.
    RegexReady {
        stamp: Stamp,
        engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    },
    /// A Prompt-lane prompt build finished. `embedding_error` carries a
    /// semantic-lore failure from earlier in the same job so it can be shown
    /// after the prompt starts generation (instead of being cleared by the
    /// generation start).
    PromptReady {
        stamp: Stamp,
        prompt: Box<crate::textgen::TgPrompt>,
        embedding_error: Option<String>,
    },
    /// A Parse-lane character-image decode finished.
    ImageReady {
        stamp: Stamp,
        result: Result<crate::charimg::ImageModal, String>,
    },
    /// An inline chat image finished loading/decoding (the result is already
    /// in the inline image cache; the UI only needs to redraw).
    InlineImageReady,
    /// A background file-snapshot check finished (`None` = nothing on
    /// disk changed since the snapshots the UI already holds; `Some`
    /// carries the reloaded persona/sysprompt/active-preset).
    FileSnapshotsReady(Option<FileSnapshots>),
    /// A lorebook copy (lore-ask Yes) finished on the charstore worker.
    LoreCopyDone(crate::loreask::LoreCopyOutcome),
    /// The preset picker rows finished loading/linting on the Scan lane.
    /// A preset import finished off-thread: the composed status line,
    /// or the error text.
    PresetImported(Result<String, String>),
    /// A `/import` fetch finished: the classified card, lorebook or
    /// preset, or the one-line error (a panicked fetch reports
    /// "stopped").
    ImportPrepared(Result<crate::import::Prepared, String>),
    /// A standalone lorebook import finished on the lore store worker:
    /// the composed status line, or the error text.
    LorebookImported(Result<String, String>),
    /// An import's duplicate check (+ save when free) finished on the
    /// charstore worker; `apply_import_planned` applies it.
    ImportPlanned(crate::import::Planned),
    /// A confirmed duplicate import finished on the charstore worker.
    ImportAskDone(crate::import::AskOutcome),
    JobFailed(String),
    TokenError(String),
    /// Plugin build/worker/event/notice messages routed through the one UI inbox.
    Plugin(crate::plugins::PluginUiMsg),
}

/// Reloaded file snapshots from a background check (see
/// `UiMsg::FileSnapshotsReady`): only present fields changed.
#[derive(Clone)]
pub struct FileSnapshots {
    pub persona: crate::persona::Persona,
    pub sysprompt: Option<crate::sysprompt::SysPrompt>,
    /// The active preset reloaded from disk, when its fingerprint
    /// (or the active id) moved; `None` when unchanged.
    pub preset: Option<crate::preset::Preset>,
    /// The formatting file's contents as loaded off-thread.
    pub formatting: crate::formatting::Formatting,
    pub preset_fingerprint: Option<(u64, u128)>,
}

/// A terminal side effect: handlers never touch the terminal;
/// the loop's terminal owner executes these in order after each handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    SetMouse(bool),
    ClearScreen,
    WriteBytes(Vec<u8>),
    CopyClipboard(String),
    /// Read the system clipboard (image, file list or text) for this screen stamp.
    ReadClipboard(Stamp),
}

// ------------------------------------------------------------------ session

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

/// Human phrasing for a joined task's failure, for status rows:
/// never the raw `JoinError` display ("task 1415 was cancelled" /
/// "task 1415 panicked"). Returns a verb phrase completing
/// "<thing> {phrase}": "was cancelled", "panicked (<payload>)", or
/// "failed".
pub fn describe_join_failure(e: tokio::task::JoinError) -> String {
    if e.is_cancelled() {
        return "was cancelled".to_string();
    }
    if e.is_panic() {
        let payload = e.into_panic();
        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "internal error".to_string()
        };
        let msg: String = msg.split_whitespace().collect::<Vec<_>>().join(" ");
        let truncated: String = msg.chars().take(120).collect();
        return format!("panicked ({truncated})");
    }
    "failed".to_string()
}

/// Per-chat-round task ownership: one cancellation token and one
/// `JoinSet` for everything spawned for the round.
pub struct Session {
    pub id: u64,
    pub token: CancellationToken,
    pub(super) tasks: JoinSet<()>,
}

impl Session {
    pub fn new() -> Session {
        Session {
            id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            token: CancellationToken::new(),
            tasks: JoinSet::new(),
        }
    }

    pub fn child(&self) -> CancellationToken {
        self.token.child_token()
    }

    /// Spawn a round-owned task; the returned `AbortHandle` is for
    /// owners that must cancel one specific job (generation stop),
    /// instead of reaching for a bare spawn with its own handle.
    pub fn spawn<F>(&mut self, fut: F) -> tokio::task::AbortHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn(fut)
    }

    /// Drain finished tasks without blocking; panics become messages.
    /// Cancelled tasks are silent: cancellation is how stops/quits/
    /// teardown abort jobs on purpose, not a failure to report.
    pub fn poll_finished(&mut self) -> Vec<String> {
        let mut errs = Vec::new();
        while let Some(res) = self.tasks.try_join_next() {
            if let Err(e) = res {
                if !e.is_cancelled() {
                    errs.push(format!("background job {}", describe_join_failure(e)));
                }
            }
        }
        errs
    }

    /// Cancel the session and wait up to `timeout` for its tasks; abort
    /// stragglers and count them. Returns the number aborted.
    pub async fn drain(&mut self, timeout: Duration) -> usize {
        self.token.cancel();
        let joined = tokio::time::timeout(timeout, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        if joined.is_ok() {
            return 0;
        }
        let aborted = self.tasks.len();
        self.tasks.abort_all();
        // Bounded even here: an aborted task stuck somewhere uncooperative
        // must not stall shutdown (the runtime's own shutdown timeout is
        // the backstop, but drain should not rely on it alone).
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        aborted
    }
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

/// Model-list cache value: keyed by the connection identity and revision it
/// was fetched for, so a lagged reader resyncs from the value itself and one
/// connection never serves another connection's list.
#[derive(Clone, Default)]
pub struct ModelCache {
    /// Publish sequence: incremented on every fetch result. Waiters in
    /// `models_for` wait for a value *newer* than the one they saw
    /// before claiming/joining, so a stale error (or expired success)
    /// already sitting in the cache is never returned to a caller who
    /// triggered a refetch.
    pub seq: u64,
    pub key: ModelListKey,
    pub conn_rev: u64,
    pub fetched_at: Option<Instant>,
    pub entries: Arc<Vec<ModelEntry>>,
    pub error: Option<String>,
}

impl ModelCache {
    /// Only successes are fresh (5 min): an error is recorded so the
    /// callers who waited on that fetch can see it, but the *next*
    /// caller always refetches — a recovered server is retried on the
    /// next request, never stuck behind a cached failure. The key must
    /// match: revision alone is shared by every connection in `/api`.
    pub fn fresh(&self, key: &ModelListKey, conn_rev: u64) -> bool {
        self.key == *key
            && self.conn_rev == conn_rev
            && self.error.is_none()
            && self
                .fetched_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(300))
    }
}

/// In-flight model-list fetch markers: `(connection key, conn_rev)` ->
/// `(unique token, claimed-at)`.
type ModelInflight = Arc<StdMutex<HashMap<(ModelListKey, u64), (u64, Instant)>>>;

/// Process-wide services. Built once in `main` (and by
/// `serve`/`connect`); cloned `Arc` into every round.
pub struct Services {
    pub http: reqwest::Client,
    /// In-memory HTTP embedding vectors for lorebook semantic matching.
    pub(crate) embeddings: crate::embeddings::EmbeddingCache,
    /// Where this process's stores live (local config + shared data root).
    root: StdMutex<crate::config::StorageRoot>,
    pub lanes: Lanes,
    pub stats: Arc<Stats>,
    pub(super) model_cache: watch::Sender<ModelCache>,
    /// Held so `watch::send` never fails for lack of receivers (the cache
    /// must retain its value even when nobody is subscribed right now).
    _model_rx_keepalive: watch::Receiver<ModelCache>,
    /// In-flight fetch per (connection key, conn_rev): (token, claimed-at).
    /// A std mutex, not tokio's: the fetch task's drop guard must clear its
    /// own marker from `Drop` (blocking lock on a never-across-an-await
    /// section), and the unique token stops a finishing fetch from clearing a
    /// newer fetch's marker for the same connection.
    pub(super) model_inflight: ModelInflight,
    /// Monotonic counter for model-fetch tokens and publish sequences.
    model_seq: Arc<AtomicU64>,
    writers: Arc<StdMutex<HashMap<PathBuf, WriterHandle>>>,
    /// Serialized worker for directory-level charstore operations.
    pub charstore: StoreWorker,
    store_workers: Arc<StdMutex<HashMap<String, StoreWorker>>>,
    /// Supervised service tasks: long-lived loops (scanner,
    /// serve sessions, forwarders) spawned through `spawn_service`
    /// land here; the UI tick polls them and panics surface as status.
    task_handles: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// The `connect` reporter sink: set by
    /// `connect::run`, read by `report` from anywhere.
    reporter: watch::Sender<Option<tokio::sync::mpsc::Sender<String>>>,
    /// Process-wide plugin manager: local plugin directory, gates, registry.
    pub plugins: Arc<crate::plugins::PluginManager>,
    /// UI-thread plugin runtime shared with the App; None outside UI sessions.
    pub plugin_runtime: std::sync::OnceLock<
        Arc<std::sync::Mutex<crate::plugins::session::PluginSession>>,
    >,
}

impl Services {
    pub fn new() -> anyhow::Result<Services> {
        Self::new_with_root(crate::config::storage_root())
    }

    /// Test helper: construct services bound to an isolated storage root from
    /// the start, so the plugin manager directory is isolated too.
    #[cfg(test)]
    pub fn new_at(root: crate::config::StorageRoot) -> anyhow::Result<Services> {
        Self::new_with_root(root)
    }

    fn new_with_root(root0: crate::config::StorageRoot) -> anyhow::Result<Services> {
        let (model_cache, keepalive) = watch::channel(ModelCache::default());
        let plugins = crate::plugins::PluginManager::new(&root0);
        Ok(Services {
            http: conn::build_client()?,
            embeddings: crate::embeddings::EmbeddingCache::default(),
            root: StdMutex::new(root0),
            lanes: Lanes::new(),
            stats: Arc::new(Stats::new()),
            model_cache,
            _model_rx_keepalive: keepalive,
            model_inflight: Arc::new(StdMutex::new(HashMap::new())),
            model_seq: Arc::new(AtomicU64::new(0)),
            writers: Arc::new(StdMutex::new(HashMap::new())),
            charstore: StoreWorker::spawn("tarpi-charstore"),
            store_workers: Arc::new(StdMutex::new(HashMap::new())),
            task_handles: Arc::new(StdMutex::new(Vec::new())),
            reporter: watch::channel(None).0,
            plugins,
            plugin_runtime: std::sync::OnceLock::new(),
        })
    }

    /// Attach the UI-thread plugin session once at startup.
    pub fn set_plugin_runtime(
        &self,
        session: Arc<std::sync::Mutex<crate::plugins::session::PluginSession>>,
    ) {
        let _ = self.plugin_runtime.set(session);
    }

    pub fn plugin_runtime(
        &self,
    ) -> Option<Arc<std::sync::Mutex<crate::plugins::session::PluginSession>>> {
        self.plugin_runtime.get().cloned()
    }

    /// The storage root owned by these services. Store facades pass this to
    /// path resolution and cache keys instead of reading process globals.
    pub fn root(&self) -> crate::config::StorageRoot {
        self.root.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Update the root after `connect` points the shared data at its copy.
    pub fn set_root(&self, root: crate::config::StorageRoot) {
        *self.root.lock().unwrap_or_else(|e| e.into_inner()) = root;
    }

    /// A lazily-created serialized worker for a store directory,
    /// keyed by name (e.g. "persona").
    pub fn store_worker(&self, key: &'static str) -> StoreWorker {
        let mut map = self.store_workers.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string())
            .or_insert_with(|| StoreWorker::spawn(format!("tarpi-{key}")))
            .clone()
    }

    /// Spawn a long-lived service task under supervision: its
    /// handle is registered and polled on the UI tick; a panic surfaces
    /// as a status event instead of vanishing. No-op without a runtime
    /// (sync test contexts).
    pub fn spawn_service<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let _ = self.spawn_service_handle(fut);
    }

    /// [`Self::spawn_service`] returning the abort handle, for owners
    /// that must stop one specific service loop (connect's sync and
    /// reporter tasks). `None` without a runtime (sync test contexts).
    pub fn spawn_service_handle<F>(&self, fut: F) -> Option<tokio::task::AbortHandle>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let jh = handle.spawn(fut);
        let abort = jh.abort_handle();
        self.task_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(jh);
        Some(abort)
    }

    /// Drain finished service tasks; panics become error strings.
    pub fn poll_service_jobs(&self) -> Vec<String> {
        use futures_util::FutureExt;
        // Hold the registry lock across the sweep: taking the vec, dropping
        // the lock while inspecting handles, then assigning `alive` back
        // would overwrite (and lose from supervision) any handle spawned
        // concurrently in that window.
        let mut handles = self.task_handles.lock().unwrap_or_else(|e| e.into_inner());
        let mut errs = Vec::new();
        let mut alive = Vec::with_capacity(handles.len());
        for h in handles.drain(..) {
            if h.is_finished() {
                if let Some(Err(e)) = h.now_or_never() {
                    if !e.is_cancelled() {
                        errs.push(format!("background service {}", describe_join_failure(e)));
                    }
                }
            } else {
                alive.push(h);
            }
        }
        *handles = alive;
        errs
    }

    /// Number of service task handles still under supervision (test helper).
    #[cfg(test)]
    pub fn service_task_count(&self) -> usize {
        self.task_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Flush every registered writer that has an unacked snapshot
    /// (shutdown path). `timeout` is an *idle* budget, not a total
    /// cap: passes retry until every writer acks, and while writes
    /// keep making progress (the summed acked revisions keep
    /// advancing) the idle deadline keeps resetting — a slow disk
    /// draining a large queue is waited out, never cut off at an
    /// arbitrary total. Only a writer that makes no ack progress for
    /// a full `timeout` window is reported: the return value is how
    /// many writers were still unacked then, so callers can say so
    /// instead of silently losing the writes. A writer stuck on one
    /// snapshot gets short slices per pass so it cannot starve every
    /// later writer.
    pub async fn flush_all_writers(&self, timeout: Duration) -> usize {
        let handles: Vec<WriterHandle> = self
            .writers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let ack_sum =
            |hs: &[WriterHandle]| -> u64 { hs.iter().map(|h| *h.inner.ack_tx.borrow()).sum() };
        let mut progress = ack_sum(&handles);
        let mut idle_deadline = Instant::now() + timeout;
        loop {
            let pending: Vec<WriterHandle> = handles
                .iter()
                .filter(|h| h.inner.mailbox_tx.borrow().rev > *h.inner.ack_tx.borrow())
                .cloned()
                .collect();
            if pending.is_empty() {
                return 0;
            }
            let remain = idle_deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return pending.len();
            }
            let slice = remain.min(Duration::from_millis(500));
            for h in &pending {
                let rev = h.inner.mailbox_tx.borrow().rev;
                let _ = h.flush(rev, slice).await;
            }
            let now_sum = ack_sum(&handles);
            if now_sum > progress {
                progress = now_sum;
                idle_deadline = Instant::now() + timeout;
            } else {
                // Failed writes return fast; don't hot-spin the passes.
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    /// Explicit worker lifecycle: close every store-worker queue and join
    /// its thread (after the UI loop has finished its last store call).
    pub fn shutdown_workers(&self) {
        let mut workers: Vec<StoreWorker> = vec![self.charstore.clone()];
        workers.extend(
            self.store_workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned(),
        );
        for w in workers {
            w.shutdown();
        }
    }

    pub fn set_reporter(&self, tx: tokio::sync::mpsc::Sender<String>) {
        let _ = self.reporter.send_replace(Some(tx));
    }

    /// Detach the reporter sink (connect session finished).
    pub fn clear_reporter(&self) {
        let _ = self.reporter.send_replace(None);
    }

    /// Tell the server's log what this device just did (droppable class:
    /// a full reporter queue drops the line and counts it, never blocks).
    pub fn report(&self, text: impl Into<String>) {
        if let Some(tx) = self.reporter.borrow().as_ref() {
            if tx.try_send(text.into()).is_err() {
                self.stats.inc_reporter_drop();
            }
        }
    }

    /// The writer actor for `path`, creating it on first use.
    /// Local and synced writes to a path share this one actor.
    pub fn writer_for(&self, path: &Path) -> WriterHandle {
        let mut map = self.writers.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(path.to_path_buf())
            .or_insert_with(|| {
                WriterHandle::new(
                    path.to_path_buf(),
                    self.lanes.clone(),
                    self.stats.clone(),
                    self.task_handles.clone(),
                )
            })
            .clone()
    }

    /// Model list for `conn` at revision `conn_rev`, single-flighted:
    /// the fetch runs as a supervised service task (never inline in a
    /// caller), so cancelling a caller cannot wedge the in-flight
    /// marker; joiners wait on the cache `watch` for a publish *newer*
    /// than the value they saw before claiming/joining (so a stale
    /// error or expired success already cached is never handed to the
    /// caller who triggered the refetch), and a timeout is an
    /// *error*, never a silent empty list. Fresh successes serve from
    /// cache for 5 minutes; errors are never served from cache (the
    /// next caller refetches — see `ModelCache::fresh`).
    pub async fn models_for(
        &self,
        conn: &Connection,
        conn_rev: u64,
    ) -> Result<Arc<Vec<ModelEntry>>, String> {
        self.models_for_inner(conn, conn_rev, false).await
    }

    /// Fetch `conn`'s model list, bypassing a fresh success in the cache.
    /// Used by the picker's explicit reload key; an in-flight fetch for the
    /// same connection is still joined.
    pub async fn refresh_models(
        &self,
        conn: &Connection,
        conn_rev: u64,
    ) -> Result<Arc<Vec<ModelEntry>>, String> {
        self.models_for_inner(conn, conn_rev, true).await
    }

    async fn models_for_inner(
        &self,
        conn: &Connection,
        conn_rev: u64,
        force: bool,
    ) -> Result<Arc<Vec<ModelEntry>>, String> {
        if conn.kind == "plugin" {
            let backend = if conn.backend.is_empty() {
                conn.params.get("backend").and_then(|v| v.as_str()).unwrap_or("").to_string()
            } else {
                conn.backend.clone()
            };
            let mut settings = conn.params.clone();
            if !conn.api_key.is_empty() {
                settings.insert("api_key".into(), serde_json::Value::String(conn.api_key.clone()));
            }
            let _ = conn_rev;
            let _ = force;
            let list = crate::plugins::backend::list_models_sync(
                self,
                &backend,
                serde_json::Value::Object(settings),
            )?;
            let entries: Vec<ModelEntry> = list
                .into_iter()
                .map(|m| ModelEntry {
                    id: m.id,
                    name: m.label.unwrap_or_default(),
                    context: m.context_length.map(|n| n as i64),
                    max_output: None,
                    price: String::new(),
                    efforts: Vec::new(),
                    reasoning: None,
                })
                .collect();
            return Ok(Arc::new(entries));
        }
        let key = conn.model_list_key();
        // The cache sequence as seen before claiming/joining: the wait
        // below only accepts a publish newer than this.
        let seen_seq = {
            let c = self.model_cache.borrow();
            if !force && c.fresh(&key, conn_rev) {
                return match &c.error {
                    Some(e) => Err(e.clone()),
                    None => Ok(c.entries.clone()),
                };
            }
            c.seq
        };
        // Claim the fetch, or join the one already running for this
        // connection and revision. A marker older than the fetch budget is
        // stale (its task died without clearing): steal it and fetch again.
        let (claim, token) = {
            let mut guard = self
                .model_inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let marker_key = (key.clone(), conn_rev);
            let fresh_marker = guard
                .get(&marker_key)
                .is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(35));
            if fresh_marker {
                (false, 0)
            } else {
                let token = self.model_seq.fetch_add(1, Ordering::SeqCst) + 1;
                guard.insert(marker_key, (token, Instant::now()));
                (true, token)
            }
        };
        if claim {
            let http = self.http.clone();
            let conn = conn.clone();
            let cache_tx = self.model_cache.clone();
            let inflight = self.model_inflight.clone();
            let seq_counter = self.model_seq.clone();
            let fetch_key = key.clone();
            let marker_key = (key.clone(), conn_rev);
            self.spawn_service(async move {
                // Drop guard: clear *this fetch's* marker (matched by
                // unique token) on every exit path — completion, error,
                // panic — so it can never wedge, and a slow fetch can
                // never clear a newer fetch's marker for the same key.
                struct ClearOnDrop(ModelInflight, (ModelListKey, u64), u64);
                impl Drop for ClearOnDrop {
                    fn drop(&mut self) {
                        if let Ok(mut g) = self.0.lock() {
                            if matches!(g.get(&self.1), Some((tok, _)) if *tok == self.2) {
                                g.remove(&self.1);
                            }
                        }
                    }
                }
                let guard = ClearOnDrop(inflight, marker_key, token);
                let (entries, error) = match conn::list_models(&http, &conn).await {
                    Ok(list) => (Arc::new(list), None),
                    Err(e) => (Arc::new(Vec::new()), Some(format!("{e:#}"))),
                };
                // Clear the in-flight marker before publishing. A waiter that
                // joins a marker which has already published would otherwise
                // wait for a publish newer than a value it already saw (and
                // time out if another connection's list overwrote the cache
                // in between).
                drop(guard);
                let seq = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = cache_tx.send_replace(ModelCache {
                    seq,
                    key: fetch_key,
                    conn_rev,
                    fetched_at: Some(Instant::now()),
                    entries,
                    error,
                });
            });
        }
        // Wait for a publish newer than `seen_seq` for this connection.
        let mut rx = self.model_cache.subscribe();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            {
                let c = rx.borrow();
                if c.seq > seen_seq
                    && c.key == key
                    && c.conn_rev == conn_rev
                    && c.fetched_at.is_some()
                {
                    return match &c.error {
                        Some(e) => Err(e.clone()),
                        None => Ok(c.entries.clone()),
                    };
                }
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return Err("timed out waiting for the model list".to_string());
            }
            match tokio::time::timeout(remain, rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err("model cache closed".to_string()),
                Err(_) => return Err("timed out waiting for the model list".to_string()),
            }
        }
    }
}
