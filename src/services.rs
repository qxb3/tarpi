//! Process-wide services, per-round sessions, revision stamps, worker
//! lanes and instrumentation — the ownership tiers from `ASYNC_PLAN.md` §4.
//!
//! `Services` is created once in `main` (and by `serve`/`connect`): the
//! shared HTTP client, lane semaphores, path-keyed writer registry and
//! the model-list cache. `Session` is per chat round: a cancellation
//! token and a `JoinSet` owning everything spawned for that round, so
//! round teardown can cancel and drain deterministically (§4.1, §4.7).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::{watch, Mutex as TokioMutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::conn::{self, Connection, ModelEntry};
use crate::gen::GenMsg;

// ------------------------------------------------------------------ stats

/// Counters behind `TARPI_ASYNC_STATS` (F1): draw cost, generation
/// batching, stamp drops, job failures, lane waits. Printed on quit.
#[derive(Default)]
pub struct Stats {
    draws: AtomicU64,
    draw_ms_total: AtomicU64,
    draw_ms_max: AtomicU64,
    gen_chunks_in: AtomicU64,
    gen_batches_out: AtomicU64,
    stamp_drops: AtomicU64,
    job_failures: AtomicU64,
    lane_waits: AtomicU64,
    reporter_drops: AtomicU64,
}

impl Stats {
    pub fn new() -> Stats {
        Stats::default()
    }

    pub fn record_draw(&self, d: Duration) {
        self.draws.fetch_add(1, Ordering::Relaxed);
        let ms = d.as_millis() as u64;
        self.draw_ms_total.fetch_add(ms, Ordering::Relaxed);
        self.draw_ms_max.fetch_max(ms, Ordering::Relaxed);
    }

    pub fn inc_gen_chunk(&self) {
        self.gen_chunks_in.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_gen_batch(&self) {
        self.gen_batches_out.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_stamp_drop(&self) {
        self.stamp_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_job_failures(&self, n: u64) {
        self.job_failures.fetch_add(n, Ordering::Relaxed);
    }

    pub fn inc_lane_wait(&self) {
        self.lane_waits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_reporter_drop(&self) {
        self.reporter_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub fn summary(&self) -> String {
        let draws = self.draws.load(Ordering::Relaxed);
        let avg = if draws > 0 {
            self.draw_ms_total.load(Ordering::Relaxed) as f64 / draws as f64
        } else {
            0.0
        };
        format!(
            "draws={} draw_ms_avg={:.2} draw_ms_max={} gen_chunks_in={} \
             gen_batches_out={} stamp_drops={} job_failures={} lane_waits={} reporter_drops={}",
            draws,
            avg,
            self.draw_ms_max.load(Ordering::Relaxed),
            self.gen_chunks_in.load(Ordering::Relaxed),
            self.gen_batches_out.load(Ordering::Relaxed),
            self.stamp_drops.load(Ordering::Relaxed),
            self.job_failures.load(Ordering::Relaxed),
            self.lane_waits.load(Ordering::Relaxed),
            self.reporter_drops.load(Ordering::Relaxed),
        )
    }

    pub fn print(&self) {
        eprintln!("[async-stats] {}", self.summary());
    }
}

// ------------------------------------------------------------------ lanes

/// A worker lane (§4.4): a permit budget gating entry into a blocking
/// section. Save permits are reserved for writers/serialization.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    Save,
    Prompt,
    Fancy,
    Scan,
    Parse,
    External,
}

#[derive(Clone)]
pub struct Lanes {
    save: Arc<Semaphore>,
    prompt: Arc<Semaphore>,
    fancy: Arc<Semaphore>,
    scan: Arc<Semaphore>,
    parse: Arc<Semaphore>,
    external: Arc<Semaphore>,
}

impl Lanes {
    pub fn new() -> Lanes {
        Lanes {
            save: Arc::new(Semaphore::new(2)),
            prompt: Arc::new(Semaphore::new(2)),
            fancy: Arc::new(Semaphore::new(2)),
            scan: Arc::new(Semaphore::new(1)),
            parse: Arc::new(Semaphore::new(2)),
            external: Arc::new(Semaphore::new(1)),
        }
    }

    fn sem(&self, lane: Lane) -> &Arc<Semaphore> {
        match lane {
            Lane::Save => &self.save,
            Lane::Prompt => &self.prompt,
            Lane::Fancy => &self.fancy,
            Lane::Scan => &self.scan,
            Lane::Parse => &self.parse,
            Lane::External => &self.external,
        }
    }

    pub fn permits(&self, lane: Lane) -> usize {
        self.sem(lane).available_permits()
    }

    pub async fn acquire(&self, lane: Lane, stats: &Stats) -> OwnedSemaphorePermit {
        let sem = self.sem(lane).clone();
        if sem.available_permits() == 0 {
            stats.inc_lane_wait();
        }
        sem.acquire_owned().await.expect("lane semaphore closed")
    }
}

impl Default for Lanes {
    fn default() -> Self {
        Lanes::new()
    }
}

// ------------------------------------------------------------------ stamp

/// Revision stamp carried by every off-thread job (§4.2). A result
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

/// Everything that can arrive on the one UI inbox (§4.2). Keyboard/mouse
/// stay a direct `EventStream` branch until Phase 2's forwarder lands.
pub enum UiMsg {
    Gen(GenMsg),
    /// A terminal event from the crossterm forwarder task (Phase 2).
    Term(crossterm::event::Event),
    /// `/api` screen job results, forwarded from its private channels.
    ApiProbe(String, Result<crate::conn::Info, String>),
    ApiModels(String, Result<Vec<crate::conn::ModelEntry>, String>),
    /// An External-lane clipboard job finished: (tool, char count) or the error.
    ClipboardDone(Result<(&'static str, usize), String>),
    /// A lane formatting-save finished (Phase 4).
    FormattingSaved(Result<crate::formatting::Formatting, String>),
    /// A background regex-engine build finished (Phase 3 swap).
    RegexReady {
        stamp: Stamp,
        engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    },
    /// A Prompt-lane prompt build finished (Phase 3).
    PromptReady {
        stamp: Stamp,
        prompt: Box<crate::textgen::TgPrompt>,
    },
    /// A Parse-lane character-image decode finished (Phase 3).
    ImageReady {
        stamp: Stamp,
        result: Result<crate::charimg::ImageModal, String>,
    },
    JobFailed(String),
    TokenError(String),
}

/// A terminal side effect (§4.6): handlers never touch the terminal;
/// the loop's terminal owner executes these in order after each handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    SetMouse(bool),
    ClearScreen,
    RedrawForce,
    WriteBytes(Vec<u8>),
    CopyClipboard(String),
}

// ------------------------------------------------------------------ session

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

/// Per-chat-round task ownership (§4.1): one cancellation token and one
/// `JoinSet` for everything spawned for the round.
pub struct Session {
    pub id: u64,
    pub token: CancellationToken,
    tasks: JoinSet<()>,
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

    pub fn spawn<F>(&mut self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn(fut);
    }

    /// Drain finished tasks without blocking; panics become messages.
    pub fn poll_finished(&mut self) -> Vec<String> {
        let mut errs = Vec::new();
        while let Some(res) = self.tasks.try_join_next() {
            if let Err(e) = res {
                errs.push(format!("background job failed: {e}"));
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
        while self.tasks.join_next().await.is_some() {}
        aborted
    }
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

// ------------------------------------------------------------------ writers

/// What a snapshot write does (§4.3): raw bytes, or a store-specific
/// whole-file write (the chat writer runs chatstore's guarded write,
/// preserving its integrity/seen-hash checks).
pub enum SnapshotData {
    Bytes(Vec<u8>),
    Write(Box<dyn FnOnce(&Path) -> Result<(), String> + Send>),
}

pub struct Snapshot {
    pub rev: u64,
    data: StdMutex<Option<SnapshotData>>,
}

pub enum WriterCmd {
    Read {
        reply: tokio::sync::oneshot::Sender<Result<Option<Vec<u8>>, String>>,
    },
    Modify {
        transform: Box<dyn FnOnce(Option<Vec<u8>>) -> Result<Vec<u8>, String> + Send>,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    Delete {
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
}

/// `(mtime_ms, size)` of a file, the hand-edit guard fingerprint.
fn stat_guard(path: &Path) -> Option<(i64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Some((ms, meta.len()))
}

fn guard_changed(path: &Path, expected: Option<(i64, u64)>) -> bool {
    match (expected, stat_guard(path)) {
        (None, None) => false,
        (None, Some(_)) => true, // appeared underneath us
        (Some(_), None) => true, // vanished underneath us
        (Some(a), Some(b)) => a != b,
    }
}

struct WriterInner {
    path: PathBuf,
    cmds_tx: tokio::sync::mpsc::Sender<WriterCmd>,
    mailbox_tx: watch::Sender<Arc<Snapshot>>,
    ack_tx: watch::Sender<u64>,
    err_tx: watch::Sender<Option<String>>,
    spawned: AtomicBool,
    rev_counter: AtomicU64,
    rx_slot: StdMutex<Option<(
        tokio::sync::mpsc::Receiver<WriterCmd>,
        watch::Receiver<Arc<Snapshot>>,
    )>>,
    lanes: Lanes,
    stats: Arc<Stats>,
    task_handles: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
}

/// One file's writer actor handle (§4.3): cloneable, cheap. The actor
/// loop spawns lazily on first use from an async context, so handles can
/// be created anywhere (the mailbox retains the latest snapshot even
/// before the loop exists).
#[derive(Clone)]
pub struct WriterHandle {
    inner: Arc<WriterInner>,
}

impl WriterHandle {
    fn new(
        path: PathBuf,
        lanes: Lanes,
        stats: Arc<Stats>,
        task_handles: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
    ) -> WriterHandle {
        let (cmds_tx, cmds_rx) = tokio::sync::mpsc::channel(64);
        let (mailbox_tx, mailbox_rx) = watch::channel(Arc::new(Snapshot {
            rev: 0,
            data: StdMutex::new(Some(SnapshotData::Bytes(Vec::new()))),
        }));
        let (ack_tx, _ack_rx) = watch::channel(0u64);
        let (err_tx, _err_rx) = watch::channel(None);
        WriterHandle {
            inner: Arc::new(WriterInner {
                path,
                cmds_tx,
                mailbox_tx,
                ack_tx,
                err_tx,
                spawned: AtomicBool::new(false),
                rev_counter: AtomicU64::new(0),
                rx_slot: StdMutex::new(Some((cmds_rx, mailbox_rx))),
                lanes,
                stats,
                task_handles,
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    fn ensure_spawned(&self) {
        if self.inner.spawned.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.inner.spawned.store(false, Ordering::SeqCst);
            return;
        };
        let taken = self
            .inner
            .rx_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some((cmds_rx, mailbox_rx)) = taken else {
            self.inner.spawned.store(false, Ordering::SeqCst);
            return;
        };
        let path = self.inner.path.clone();
        let ack_tx = self.inner.ack_tx.clone();
        let err_tx = self.inner.err_tx.clone();
        let lanes = self.inner.lanes.clone();
        let stats = self.inner.stats.clone();
        let jh = handle.spawn(async move {
            writer_loop(path, cmds_rx, mailbox_rx, ack_tx, err_tx, lanes, stats).await;
        });
        self.inner
            .task_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(jh);
    }

    /// Publish the newest snapshot (coalescing: only the latest survives
    /// until the writer takes it).
    pub fn publish(&self, rev: u64, data: SnapshotData) {
        self.ensure_spawned();
        let _ = self.inner.mailbox_tx.send_replace(Arc::new(Snapshot {
            rev,
            data: StdMutex::new(Some(data)),
        }));
    }

    pub fn publish_bytes(&self, rev: u64, bytes: Vec<u8>) {
        self.publish(rev, SnapshotData::Bytes(bytes));
    }

    /// Publish bytes under the next writer-local revision and return it
    /// (for facades that always flush what they publish).
    pub fn publish_bytes_auto(&self, bytes: Vec<u8>) -> u64 {
        self.publish_auto(SnapshotData::Bytes(bytes))
    }

    /// Publish any snapshot under the next writer-local revision.
    pub fn publish_auto(&self, data: SnapshotData) -> u64 {
        let rev = self.inner.rev_counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.publish(rev, data);
        rev
    }

    /// Wait until the writer has acked `rev` (written it or a newer
    /// snapshot), with the flush deadline of contract #8.
    pub async fn flush(&self, rev: u64, timeout: Duration) -> Result<(), String> {
        self.ensure_spawned();
        let mut ack = self.inner.ack_tx.subscribe();
        let deadline = Instant::now() + timeout;
        loop {
            if *ack.borrow() >= rev {
                return Ok(());
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                let err = self.inner.err_tx.borrow().clone();
                return Err(err.unwrap_or_else(|| {
                    "timed out waiting for the file writer".to_string()
                }));
            }
            match tokio::time::timeout(remain, ack.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err("writer went away".into()),
                Err(_) => {
                    let err = self.inner.err_tx.borrow().clone();
                    return Err(err.unwrap_or_else(|| {
                        "timed out waiting for the file writer".to_string()
                    }));
                }
            }
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.inner.err_tx.borrow().clone()
    }

    pub async fn read(&self) -> Result<Option<Vec<u8>>, String> {
        self.ensure_spawned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner
            .cmds_tx
            .send(WriterCmd::Read { reply: tx })
            .await
            .map_err(|_| "writer went away".to_string())?;
        rx.await.map_err(|_| "writer died".to_string())?
    }

    pub async fn modify<F>(&self, transform: F) -> Result<(), String>
    where
        F: FnOnce(Option<Vec<u8>>) -> Result<Vec<u8>, String> + Send + 'static,
    {
        self.ensure_spawned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner
            .cmds_tx
            .send(WriterCmd::Modify {
                transform: Box::new(transform),
                reply: tx,
            })
            .await
            .map_err(|_| "writer went away".to_string())?;
        rx.await.map_err(|_| "writer died".to_string())?
    }

    pub async fn delete(&self) -> Result<(), String> {
        self.ensure_spawned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner
            .cmds_tx
            .send(WriterCmd::Delete { reply: tx })
            .await
            .map_err(|_| "writer went away".to_string())?;
        rx.await.map_err(|_| "writer died".to_string())?
    }
}

async fn write_snapshot_blocking(
    path: PathBuf,
    data: SnapshotData,
    expected: Option<(i64, u64)>,
) -> Result<Option<(i64, u64)>, String> {
    tokio::task::spawn_blocking(move || {
        if guard_changed(&path, expected) {
            return Err(
                "the file changed on disk since tarpi last read/wrote it; \
                 not overwriting your edit"
                    .to_string(),
            );
        }
        match data {
            SnapshotData::Bytes(bytes) => {
                crate::mirror::write_atomic(&path, &bytes, None)
                    .map_err(|e| format!("{e:#}"))?;
            }
            SnapshotData::Write(f) => f(&path)?,
        }
        Ok(stat_guard(&path))
    })
    .await
    .map_err(|e| format!("writer task failed: {e}"))?
}

async fn flush_pending(
    path: &Path,
    mailbox: &mut watch::Receiver<Arc<Snapshot>>,
    mut acked: u64,
    guard: &mut Option<(i64, u64)>,
    ack_tx: &watch::Sender<u64>,
    err_tx: &watch::Sender<Option<String>>,
    lanes: &Lanes,
    stats: &Stats,
) -> u64 {
    let snap = {
        let cur = mailbox.borrow().clone();
        if cur.rev <= acked {
            return acked;
        }
        cur
    };
    let data = {
        let mut slot = snap.data.lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    let Some(data) = data else {
        // Already taken (a racing flush); nothing to write for this rev.
        return acked;
    };
    let _permit = lanes.acquire(Lane::Save, stats).await;
    match write_snapshot_blocking(path.to_path_buf(), data, *guard).await {
        Ok(new_guard) => {
            *guard = new_guard;
            let _ = err_tx.send_replace(None);
            acked = snap.rev;
            let _ = ack_tx.send_replace(acked);
        }
        Err(e) => {
            let _ = err_tx.send_replace(Some(e));
        }
    }
    acked
}

async fn writer_loop(
    path: PathBuf,
    mut cmds: tokio::sync::mpsc::Receiver<WriterCmd>,
    mut mailbox: watch::Receiver<Arc<Snapshot>>,
    ack_tx: watch::Sender<u64>,
    err_tx: watch::Sender<Option<String>>,
    lanes: Lanes,
    stats: Arc<Stats>,
) {
    let mut acked = 0u64;
    let mut guard = stat_guard(&path);
    loop {
        tokio::select! {
            biased;
            cmd = cmds.recv() => {
                match cmd {
                    None => break,
                    Some(WriterCmd::Read { reply }) => {
                        acked = flush_pending(&path, &mut mailbox, acked, &mut guard, &ack_tx, &err_tx, &lanes, &stats).await;
                        let p = path.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            match std::fs::read(&p) {
                                Ok(b) => Ok(Some(b)),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                                Err(e) => Err(format!("reading {}: {e:#}", p.display())),
                            }
                        }).await;
                        let _ = reply.send(match res {
                            Ok(r) => r,
                            Err(e) => Err(format!("writer task failed: {e}")),
                        });
                    }
                    Some(WriterCmd::Modify { transform, reply }) => {
                        acked = flush_pending(&path, &mut mailbox, acked, &mut guard, &ack_tx, &err_tx, &lanes, &stats).await;
                        let _permit = lanes.acquire(Lane::Save, &stats).await;
                        let p = path.clone();
                        let res = tokio::task::spawn_blocking(move || -> Result<Option<(i64, u64)>, String> {
                            let g1 = stat_guard(&p);
                            let cur = match std::fs::read(&p) {
                                Ok(b) => Some(b),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                                Err(e) => return Err(format!("reading {}: {e:#}", p.display())),
                            };
                            let new = transform(cur)?;
                            if guard_changed(&p, g1) {
                                return Err("the file changed on disk since tarpi read it; not overwriting your edit".to_string());
                            }
                            crate::mirror::write_atomic(&p, &new, None).map_err(|e| format!("{e:#}"))?;
                            Ok(stat_guard(&p))
                        }).await;
                        match res {
                            Ok(Ok(new_guard)) => {
                                guard = new_guard;
                                let _ = err_tx.send_replace(None);
                                let _ = reply.send(Ok(()));
                            }
                            Ok(Err(e)) => {
                                let _ = err_tx.send_replace(Some(e.clone()));
                                let _ = reply.send(Err(e));
                            }
                            Err(e) => {
                                let msg = format!("writer task failed: {e}");
                                let _ = err_tx.send_replace(Some(msg.clone()));
                                let _ = reply.send(Err(msg));
                            }
                        }
                    }
                    Some(WriterCmd::Delete { reply }) => {
                        acked = flush_pending(&path, &mut mailbox, acked, &mut guard, &ack_tx, &err_tx, &lanes, &stats).await;
                        let p = path.clone();
                        let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                            match std::fs::remove_file(&p) {
                                Ok(()) => Ok(()),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                Err(e) => Err(format!("deleting {}: {e:#}", p.display())),
                            }
                        }).await;
                        guard = None;
                        // Any pending snapshot is moot once the file is gone.
                        let latest = mailbox.borrow().rev;
                        if latest > acked {
                            acked = latest;
                            let _ = ack_tx.send_replace(acked);
                        }
                        let _ = reply.send(match res {
                            Ok(r) => r,
                            Err(e) => Err(format!("writer task failed: {e}")),
                        });
                    }
                }
            }
            _ = mailbox.changed() => {
                acked = flush_pending(&path, &mut mailbox, acked, &mut guard, &ack_tx, &err_tx, &lanes, &stats).await;
            }
        }
    }
}

/// A serialized worker for a store directory (§4.3's directory-level
/// RMW): a long-lived blocking thread executing queued closures FIFO.
/// Used for charstore, whose operations probe the whole directory
/// (stem selection, duplicate names) and cannot be per-file snapshots.
#[derive(Clone)]
pub struct StoreWorker {
    tx: std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

impl StoreWorker {
    pub fn spawn(name: &str) -> StoreWorker {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let _ = std::thread::Builder::new().name(name.to_string()).spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        });
        StoreWorker { tx }
    }

    pub async fn run<T, F>(&self, op: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        let (rtx, rrx) = tokio::sync::oneshot::channel();
        self.tx
            .send(Box::new(move || {
                let _ = rtx.send(op());
            }))
            .map_err(|_| "store worker gone".to_string())?;
        rrx.await.map_err(|_| "store worker died".to_string())?
    }
}

// ------------------------------------------------------------------ services

/// Model-list cache value (§4.5): keyed by the connection revision it
/// was fetched for, so a lagged reader resyncs from the value itself.
#[derive(Clone, Default)]
pub struct ModelCache {
    pub conn_rev: u64,
    pub fetched_at: Option<Instant>,
    pub entries: Arc<Vec<ModelEntry>>,
    pub error: Option<String>,
}

impl ModelCache {
    pub fn fresh(&self, conn_rev: u64) -> bool {
        self.conn_rev == conn_rev
            && self
                .fetched_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(300))
    }
}

/// Process-wide services (§4.1). Built once in `main` (and by
/// `serve`/`connect`); cloned `Arc` into every round.
pub struct Services {
    pub http: reqwest::Client,
    pub lanes: Lanes,
    pub stats: Arc<Stats>,
    model_cache: watch::Sender<ModelCache>,
    /// Held so `watch::send` never fails for lack of receivers (the cache
    /// must retain its value even when nobody is subscribed right now).
    _model_rx_keepalive: watch::Receiver<ModelCache>,
    model_inflight: Arc<TokioMutex<Option<u64>>>,
    writers: Arc<StdMutex<HashMap<PathBuf, WriterHandle>>>,
    /// Serialized worker for directory-level charstore operations.
    pub charstore: StoreWorker,
    store_workers: Arc<StdMutex<HashMap<String, StoreWorker>>>,
    /// Supervised service tasks (§4.1): long-lived loops (scanner,
    /// serve sessions, forwarders) spawned through `spawn_service`
    /// land here; the UI tick polls them and panics surface as status.
    task_handles: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// The `connect` reporter sink (§4.2 droppable class): set by
    /// `connect::run`, read by `report` from anywhere.
    reporter: watch::Sender<Option<tokio::sync::mpsc::Sender<String>>>,
}

impl Services {
    pub fn new() -> anyhow::Result<Services> {
        let (model_cache, keepalive) = watch::channel(ModelCache::default());
        Ok(Services {
            http: conn::build_client()?,
            lanes: Lanes::new(),
            stats: Arc::new(Stats::new()),
            model_cache,
            _model_rx_keepalive: keepalive,
            model_inflight: Arc::new(TokioMutex::new(None)),
            writers: Arc::new(StdMutex::new(HashMap::new())),
            charstore: StoreWorker::spawn("tarpi-charstore"),
            store_workers: Arc::new(StdMutex::new(HashMap::new())),
            task_handles: Arc::new(StdMutex::new(Vec::new())),
            reporter: watch::channel(None).0,
        })
    }

    /// A lazily-created serialized worker for a store directory,
    /// keyed by name (e.g. "persona").
    pub fn store_worker(&self, key: &'static str) -> StoreWorker {
        let mut map = self.store_workers.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string())
            .or_insert_with(|| StoreWorker::spawn(&format!("tarpi-{key}")))
            .clone()
    }

    /// Run a sync store body on a lane's blocking section (§4.4): the
    /// bridge for cold-path facades whose bodies stay sync in Phase 1.
    pub async fn block_on_lane<T, F>(
        &self,
        lane: Lane,
        op: F,
    ) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    {
        let _permit = self.lanes.acquire(lane, &self.stats).await;
        tokio::task::spawn_blocking(op)
            .await
            .map_err(|e| anyhow::anyhow!("store task failed: {e}"))?
    }

    /// Spawn a long-lived service task under supervision (§4.1): its
    /// handle is registered and polled on the UI tick; a panic surfaces
    /// as a status event instead of vanishing. No-op without a runtime
    /// (sync test contexts).
    pub fn spawn_service<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let jh = handle.spawn(fut);
        self.task_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(jh);
    }

    /// Drain finished service tasks; panics become error strings.
    pub fn poll_service_jobs(&self) -> Vec<String> {
        use futures_util::FutureExt;
        let taken: Vec<_> = std::mem::take(
            &mut *self.task_handles.lock().unwrap_or_else(|e| e.into_inner()),
        );
        let mut errs = Vec::new();
        let mut alive = Vec::new();
        for mut h in taken {
            if h.is_finished() {
                if let Some(Err(e)) = h.now_or_never() {
                    errs.push(format!("background service failed: {e}"));
                }
            } else {
                alive.push(h);
            }
        }
        *self.task_handles.lock().unwrap_or_else(|e| e.into_inner()) = alive;
        errs
    }

    /// Install the `connect` reporter sink (called by `connect::run`).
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

    pub fn model_cache_rx(&self) -> watch::Receiver<ModelCache> {
        self.model_cache.subscribe()
    }

    /// The writer actor for `path` (§4.3), creating it on first use.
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
    /// concurrent callers for the same revision share one HTTP fetch and
    /// one `watch` publish. Fresh cache values (same revision, <5 min)
    /// return without any request. Errors publish into the cache too, so
    /// every waiter sees the same failure instead of stampeding.
    pub async fn models_for(
        &self,
        conn: &Connection,
        conn_rev: u64,
    ) -> Result<Arc<Vec<ModelEntry>>, String> {
        {
            let c = self.model_cache.borrow();
            if c.fresh(conn_rev) {
                return match &c.error {
                    Some(e) => Err(e.clone()),
                    None => Ok(c.entries.clone()),
                };
            }
        }
        let mut guard = self.model_inflight.lock().await;
        if guard.is_some_and(|rev| rev == conn_rev) {
            drop(guard);
            let mut rx = self.model_cache.subscribe();
            let _ = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    {
                        let c = rx.borrow();
                        if c.conn_rev == conn_rev && c.fetched_at.is_some() {
                            return;
                        }
                    }
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            })
            .await;
            let c = rx.borrow().clone();
            return match &c.error {
                Some(e) => Err(e.clone()),
                None => Ok(c.entries.clone()),
            };
        }
        *guard = Some(conn_rev);
        drop(guard);

        let out = match conn::list_models(&self.http, conn).await {
            Ok(list) => {
                let arc = Arc::new(list);
                let _ = self.model_cache.send(ModelCache {
                    conn_rev,
                    fetched_at: Some(Instant::now()),
                    entries: arc.clone(),
                    error: None,
                });
                Ok(arc)
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let _ = self.model_cache.send(ModelCache {
                    conn_rev,
                    fetched_at: Some(Instant::now()),
                    entries: Arc::new(Vec::new()),
                    error: Some(msg.clone()),
                });
                Err(msg)
            }
        };
        *self.model_inflight.lock().await = None;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_summary_counts_and_formats() {
        let s = Stats::new();
        s.record_draw(Duration::from_millis(4));
        s.record_draw(Duration::from_millis(8));
        s.inc_gen_chunk();
        s.inc_gen_batch();
        s.inc_stamp_drop();
        let sum = s.summary();
        assert!(sum.contains("draws=2"), "{sum}");
        assert!(sum.contains("draw_ms_avg=6.00"), "{sum}");
        assert!(sum.contains("draw_ms_max=8"), "{sum}");
        assert!(sum.contains("gen_chunks_in=1"), "{sum}");
        assert!(sum.contains("gen_batches_out=1"), "{sum}");
        assert!(sum.contains("stamp_drops=1"), "{sum}");
    }

    #[test]
    fn stamp_currency_ignores_job_id_only() {
        let a = Stamp { session: 1, chat_rev: 2, settings_rev: 3, preset_rev: 4, conn_rev: 5, job_id: 9 };
        let mut b = a;
        b.job_id = 10;
        assert!(a.is_current(&b));
        b.chat_rev = 3;
        assert!(!a.is_current(&b));
        b.chat_rev = 2;
        b.session = 2;
        assert!(!a.is_current(&b));
    }

    #[tokio::test]
    async fn session_drain_cancels_parked_tasks() {
        let mut session = Session::new();
        let tok = session.child();
        session.spawn(async move {
            tok.cancelled().await;
        });
        let aborted = session.drain(Duration::from_secs(2)).await;
        assert_eq!(aborted, 0);
        assert!(session.token.is_cancelled());
        assert!(session.poll_finished().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn session_drain_obeys_virtual_time() {
        // Paused clock: the 50 ms drain deadline elapses in virtual time
        // without any real sleeping (F1 paused-time test).
        let mut session = Session::new();
        session.spawn(async {
            std::future::pending::<()>().await;
        });
        let t0 = std::time::Instant::now();
        let aborted = session.drain(Duration::from_millis(50)).await;
        assert_eq!(aborted, 1);
        assert!(t0.elapsed() < Duration::from_secs(1), "virtual, not real, time");
    }

    #[tokio::test]
    async fn session_drain_aborts_wedged_tasks() {
        let mut session = Session::new();
        session.spawn(async {
            std::future::pending::<()>().await;
        });
        let aborted = session.drain(Duration::from_millis(50)).await;
        assert_eq!(aborted, 1);
    }

    #[tokio::test]
    async fn supervised_panic_surfaces_on_poll() {
        let services = Services::new().unwrap();
        services.spawn_service(async {
            panic!("boom");
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let errs = services.poll_service_jobs();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].contains("failed"), "{}", errs[0]);
        assert!(services.poll_service_jobs().is_empty(), "reported once");
    }

    #[test]
    fn lane_permits_match_plan_budgets() {
        let lanes = Lanes::new();
        assert_eq!(lanes.permits(Lane::Save), 2);
        assert_eq!(lanes.permits(Lane::Prompt), 2);
        assert_eq!(lanes.permits(Lane::Fancy), 2);
        assert_eq!(lanes.permits(Lane::Scan), 1);
        assert_eq!(lanes.permits(Lane::Parse), 2);
        assert_eq!(lanes.permits(Lane::External), 1);
    }

    #[tokio::test]
    async fn model_cache_fresh_value_skips_the_network() {
        let services = Services::new().unwrap();
        let entries = Arc::new(vec![ModelEntry {
            id: "cached-model".into(),
            name: String::new(),
            context: None,
            price: String::new(),
            efforts: Vec::new(),
            reasoning: None,
        }]);
        services.model_cache.send(ModelCache {
            conn_rev: 7,
            fetched_at: Some(Instant::now()),
            entries: entries.clone(),
            error: None,
        }).unwrap();
        // A connection that would fail any real request still gets the
        // fresh cache value for rev 7 — no fetch attempted.
        let c = Connection::new("llamacpp", "cache-test").unwrap();
        let got = services.models_for(&c, 7).await.unwrap();
        assert_eq!(got[0].id, "cached-model");
        let _ = services.model_cache_rx();
    }

    fn temp_file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tarpi-writer-test-{}-{}.txt",
            tag,
            std::process::id()
        ))
    }

    #[tokio::test]
    async fn writer_coalesces_snapshots_and_acks_the_newest() {
        let services = Services::new().unwrap();
        let path = temp_file("coalesce");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        let w2 = services.writer_for(&path);
        assert!(w.inner.path == w2.inner.path);
        for i in 1..=5u64 {
            w.publish_bytes(i, format!("value-{i}").into_bytes());
        }
        w.flush(5, Duration::from_secs(5)).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"value-5");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn writer_read_sees_its_own_pending_snapshot() {
        let services = Services::new().unwrap();
        let path = temp_file("readown");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        w.publish_bytes(1, b"pending".to_vec());
        let got = w.read().await.unwrap();
        assert_eq!(got.as_deref(), Some(b"pending".as_slice()));
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn writer_refuses_to_clobber_a_hand_edit() {
        let services = Services::new().unwrap();
        let path = temp_file("handedit");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        w.publish_bytes(1, b"ours".to_vec());
        w.flush(1, Duration::from_secs(5)).await.unwrap();
        // An external edit lands between our writes.
        std::thread::sleep(Duration::from_millis(5));
        std::fs::write(&path, b"hand edited").unwrap();
        w.publish_bytes(2, b"ours-again".to_vec());
        let err = w.flush(2, Duration::from_millis(500)).await.unwrap_err();
        assert!(err.contains("changed on disk"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"hand edited");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn writer_modify_and_delete() {
        let services = Services::new().unwrap();
        let path = temp_file("modify");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        w.modify(|cur| {
            assert!(cur.is_none());
            Ok(b"created".to_vec())
        })
        .await
        .unwrap();
        w.modify(|cur| {
            let mut b = cur.unwrap();
            b.extend_from_slice(b"+more");
            Ok(b)
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"created+more");
        w.delete().await.unwrap();
        assert!(!path.exists());
    }
}
