//! Process-wide services, per-round sessions, revision stamps, worker
//! lanes and instrumentation.
//!
//! The spawn taxonomy (one strategy per task kind, deliberately —
//! production code has no bare spawns; the audit gate enforces it):
//! `Session::spawn` owns per-round jobs (cancelled + drained at round
//! teardown, panics surfaced on the tick; it returns an `AbortHandle`
//! for the one job a user can cancel directly, generation);
//! `Services::spawn_service` owns process-lived loops (scanner,
//! serve/connect sessions, model fetches — polled on the tick, with
//! an `AbortHandle` variant for connect's loops); plain threads are
//! the store workers and the fancy-regex pool, which run blocking
//! bodies under `catch_unwind`.
//!
//! `Services` is created once in `main` (and by `serve`/`connect`): the
//! shared HTTP client, lane semaphores, path-keyed writer registry and
//! the model-list cache. `Session` is per chat round: a cancellation
//! token and a `JoinSet` owning everything spawned for that round, so
//! round teardown can cancel and drain deterministically.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::conn::{self, Connection, ModelEntry};
use crate::gen::GenMsg;

// ------------------------------------------------------------------ stats

/// Counters behind `TARPI_ASYNC_STATS`: draw cost, generation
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
    flush_pendings: AtomicU64,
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

    pub fn inc_flush_pending(&self) {
        self.flush_pendings.fetch_add(1, Ordering::Relaxed);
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
             gen_batches_out={} stamp_drops={} job_failures={} lane_waits={} reporter_drops={} flush_pendings={}",
            draws,
            avg,
            self.draw_ms_max.load(Ordering::Relaxed),
            self.gen_chunks_in.load(Ordering::Relaxed),
            self.gen_batches_out.load(Ordering::Relaxed),
            self.stamp_drops.load(Ordering::Relaxed),
            self.job_failures.load(Ordering::Relaxed),
            self.lane_waits.load(Ordering::Relaxed),
            self.reporter_drops.load(Ordering::Relaxed),
            self.flush_pendings.load(Ordering::Relaxed),
        )
    }

    pub fn print(&self) {
        eprintln!("[async-stats] {}", self.summary());
    }
}

// ------------------------------------------------------------------ lanes

/// A worker lane: a permit budget gating entry into a blocking
/// section. Save permits are reserved for writers/serialization.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    Save,
    Prompt,
    Scan,
    Parse,
    External,
}

#[derive(Clone)]
pub struct Lanes {
    save: Arc<Semaphore>,
    prompt: Arc<Semaphore>,
    scan: Arc<Semaphore>,
    parse: Arc<Semaphore>,
    external: Arc<Semaphore>,
}

impl Lanes {
    pub fn new() -> Lanes {
        Lanes {
            save: Arc::new(Semaphore::new(2)),
            prompt: Arc::new(Semaphore::new(2)),
            scan: Arc::new(Semaphore::new(1)),
            parse: Arc::new(Semaphore::new(2)),
            external: Arc::new(Semaphore::new(1)),
        }
    }

    fn sem(&self, lane: Lane) -> &Arc<Semaphore> {
        match lane {
            Lane::Save => &self.save,
            Lane::Prompt => &self.prompt,
            Lane::Scan => &self.scan,
            Lane::Parse => &self.parse,
            Lane::External => &self.external,
        }
    }

    #[cfg(test)]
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
pub enum UiMsg {
    Gen(GenMsg),
    /// A terminal event from the crossterm forwarder task.
    Term(crossterm::event::Event),
    /// `/api` screen job results, forwarded from its private channels.
    ApiProbe(String, Result<crate::conn::Info, String>),
    ApiModels(String, Result<Vec<crate::conn::ModelEntry>, String>),
    /// An External-lane clipboard job finished: (tool, char count) or the error.
    ClipboardDone(Result<(&'static str, usize), String>),
    /// A lane formatting-save finished.
    FormattingSaved(Result<crate::formatting::Formatting, String>),
    /// A background regex-engine build finished.
    RegexReady {
        stamp: Stamp,
        engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    },
    /// A Prompt-lane prompt build finished.
    PromptReady {
        stamp: Stamp,
        prompt: Box<crate::textgen::TgPrompt>,
    },
    /// A Parse-lane character-image decode finished.
    ImageReady {
        stamp: Stamp,
        result: Result<crate::charimg::ImageModal, String>,
    },
    /// A background file-snapshot check finished (`None` = nothing on
    /// disk changed since the snapshots the UI already holds; `Some`
    /// carries the reloaded persona/sysprompt/active-preset).
    FileSnapshotsReady(Option<FileSnapshots>),
    /// A lorebook copy (lore-ask Yes) finished on the charstore worker.
    LoreCopyDone(crate::loreask::LoreCopyOutcome),
    /// The preset picker rows finished loading/linting on the Scan lane.
    PresetPickerReady {
        stamp: Stamp,
        items: Vec<crate::picker::Item>,
    },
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

/// What a snapshot write does: raw bytes, or a store-specific
/// whole-file write (the chat writer runs chatstore's guarded write,
/// preserving its integrity/seen-hash checks).
#[derive(Clone)]
pub enum SnapshotData {
    Bytes(Vec<u8>),
    /// Chat lines, written via chatstore's guarded write. Retryable:
    /// the data stays in the mailbox until a write succeeds, unlike a
    /// one-shot closure which a single failure would consume.
    ChatLines(std::sync::Arc<Vec<serde_json::Value>>),
}

/// Why a flush did not complete: the write *failed* (reported, and a
/// later flush retries it) vs it is *still pending* at the deadline
/// (the snapshot is retained and will land; callers must not treat
/// this as data loss — see `WriterHandle::flush`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlushError {
    Failed(crate::store::StorageError),
    Pending,
}

impl std::fmt::Display for FlushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FlushError::Failed(m) => write!(f, "{m}"),
            FlushError::Pending => write!(f, "still in progress (not yet written)"),
        }
    }
}

impl std::error::Error for FlushError {}

/// Fold a flush outcome for whole-file save facades: `Pending` is not
/// a failure (the snapshot is retained and lands; shutdown flushes
/// again), `Failed` is an error the caller surfaces (and may roll back).
pub fn flush_outcome(r: Result<(), FlushError>) -> anyhow::Result<()> {
    match r {
        Ok(()) | Err(FlushError::Pending) => Ok(()),
        Err(FlushError::Failed(e)) => Err(anyhow::Error::from(e)),
    }
}

pub struct Snapshot {
    pub rev: u64,
    data: StdMutex<Option<SnapshotData>>,
}

pub enum WriterCmd {
    Read {
        reply: tokio::sync::oneshot::Sender<
            Result<Option<Vec<u8>>, crate::store::StorageError>,
        >,
    },
    Delete {
        reply: tokio::sync::oneshot::Sender<Result<(), crate::store::StorageError>>,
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
    err_tx: watch::Sender<Option<(u64, crate::store::StorageError)>>,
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

/// One file's writer actor handle: cloneable, cheap. The actor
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


    #[cfg(test)]
    pub fn publish_bytes(&self, rev: u64, bytes: Vec<u8>) {
        self.publish(rev, SnapshotData::Bytes(bytes));
    }

    /// Publish bytes under the next writer-local revision and return it
    /// (for facades that always flush what they publish).
    pub fn publish_bytes_auto(&self, bytes: Vec<u8>) -> u64 {
        self.publish_auto(SnapshotData::Bytes(bytes))
    }

    /// Publish bytes and wait for the writer to acknowledge them (the shared
    /// whole-file write contract for async save facades).
    pub async fn write_bytes_and_flush(
        &self,
        bytes: Vec<u8>,
        timeout: Duration,
    ) -> Result<(), FlushError> {
        let rev = self.publish_bytes_auto(bytes);
        self.flush(rev, timeout).await
    }

    /// Publish a snapshot and wait for acknowledgement.
    pub async fn write_snapshot_and_flush(
        &self,
        data: SnapshotData,
        timeout: Duration,
    ) -> Result<(), FlushError> {
        let rev = self.publish_auto(data);
        self.flush(rev, timeout).await
    }

    /// Publish any snapshot under the next writer-local revision.
    pub fn publish_auto(&self, data: SnapshotData) -> u64 {
        let rev = self.inner.rev_counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.publish(rev, data);
        rev
    }

    /// Wait until the writer has acked `rev` (written it or a newer
    /// snapshot), with the flush deadline of contract #8.
    ///
    /// Outcomes are distinguished (review item 2):
    /// - `Ok()`: written (or a newer snapshot was — then `rev`'s
    ///   content is superseded on disk by design).
    /// - `Err(FlushError::Failed(msg))`: the write was *refused/failed*
    ///   for this revision (hand edit, guard, IO error). The snapshot
    ///   is retained: a later `flush(rev)` retries it.
    /// - `Err(FlushError::Pending)`: deadline hit with the write still
    ///   in flight or queued. The snapshot is retained and will land;
    ///   this is NOT data loss — callers must not roll back on it.
    pub async fn flush(&self, rev: u64, timeout: Duration) -> Result<(), FlushError> {
        self.ensure_spawned();
        // Kick a retry: republishing the current snapshot wakes the
        // writer loop even if its last attempt failed earlier.
        {
            let cur = self.inner.mailbox_tx.borrow().clone();
            if cur.rev == rev {
                let _ = self.inner.mailbox_tx.send_replace(cur);
            }
        }
        let mut ack = self.inner.ack_tx.subscribe();
        let mut err = self.inner.err_tx.subscribe();
        // A previous attempt's error for this rev is stale the moment we
        // kick a retry: clear it so the loop below only reports a
        // failure produced by *this* flush's attempts.
        if matches!(err.borrow().clone(), Some((r, _)) if r == rev) {
            let _ = self.inner.err_tx.send_replace(None);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if *ack.borrow() >= rev {
                return Ok(());
            }
            if let Some((r, msg)) = err.borrow().clone() {
                if r == rev {
                    return Err(FlushError::Failed(msg));
                }
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                self.inner.stats.inc_flush_pending();
                return Err(FlushError::Pending);
            }
            tokio::select! {
                biased;
                _ = ack.changed() => {}
                _ = err.changed() => {}
                _ = tokio::time::sleep(remain) => {}
            }
        }
    }

    pub async fn read(&self) -> Result<Option<Vec<u8>>, crate::store::StorageError> {
        self.ensure_spawned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner
            .cmds_tx
            .send(WriterCmd::Read { reply: tx })
            .await
            .map_err(|_| crate::store::StorageError::WorkerUnavailable("writer".into()))?;
        rx.await
            .map_err(|_| crate::store::StorageError::WorkerPanicked("writer".into()))?
    }


    pub async fn delete(&self) -> Result<(), crate::store::StorageError> {
        self.ensure_spawned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner
            .cmds_tx
            .send(WriterCmd::Delete { reply: tx })
            .await
            .map_err(|_| crate::store::StorageError::WorkerUnavailable("writer".into()))?;
        rx.await
            .map_err(|_| crate::store::StorageError::WorkerPanicked("writer".into()))?
    }
}

async fn write_snapshot_blocking(
    path: PathBuf,
    data: SnapshotData,
    expected: Option<(i64, u64)>,
) -> Result<Option<(i64, u64)>, crate::store::StorageError> {
    let err_path = path.clone();
    tokio::task::spawn_blocking(move || {
        if guard_changed(&path, expected) {
            return Err(crate::store::StorageError::Conflict(
                "the file changed on disk since tarpi last read/wrote it; \
                 not overwriting your edit"
                    .to_string(),
            ));
        }
        match data {
            SnapshotData::Bytes(bytes) => {
                crate::store::write_atomic(&path, &bytes, None)
                    .map_err(crate::store::StorageError::from_anyhow)?;
            }
            SnapshotData::ChatLines(lines) => {
                crate::chatstore::write_guarded(&path, &lines)
                    .map_err(crate::store::StorageError::from_anyhow)?
            }
        }
        Ok(stat_guard(&path))
    })
    .await
    .map_err(|e| {
        crate::store::StorageError::Io {
            path: Some(err_path.display().to_string()),
            message: format!("writer {}", describe_join_failure(e)),
        }
    })?
}

async fn flush_pending(
    path: &Path,
    mailbox: &mut watch::Receiver<Arc<Snapshot>>,
    mut acked: u64,
    guard: &mut Option<(i64, u64)>,
    ack_tx: &watch::Sender<u64>,
    err_tx: &watch::Sender<Option<(u64, crate::store::StorageError)>>,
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
    // Peek, don't take: the snapshot stays in the mailbox until a
    // write succeeds, so a failed write is retried on the next flush
    // instead of being dropped for good.
    let data = {
        let slot = snap.data.lock().unwrap_or_else(|e| e.into_inner());
        slot.clone()
    };
    let Some(data) = data else {
        return acked; // already consumed by a successful write
    };
    let _permit = lanes.acquire(Lane::Save, stats).await;
    match write_snapshot_blocking(path.to_path_buf(), data, *guard).await {
        Ok(new_guard) => {
            *guard = new_guard;
            let _ = err_tx.send_replace(None);
            {
                let mut slot = snap.data.lock().unwrap_or_else(|e| e.into_inner());
                *slot = None;
            }
            acked = snap.rev;
            let _ = ack_tx.send_replace(acked);
        }
        Err(e) => {
            let _ = err_tx.send_replace(Some((snap.rev, e)));
        }
    }
    acked
}

async fn writer_loop(
    path: PathBuf,
    mut cmds: tokio::sync::mpsc::Receiver<WriterCmd>,
    mut mailbox: watch::Receiver<Arc<Snapshot>>,
    ack_tx: watch::Sender<u64>,
    err_tx: watch::Sender<Option<(u64, crate::store::StorageError)>>,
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
                                Err(e) => Err(crate::store::StorageError::io(&p, &e)),
                            }
                        }).await;
                        let _ = reply.send(match res {
                            Ok(r) => r,
                            Err(e) => Err(crate::store::StorageError::Io {
                                path: Some(path.display().to_string()),
                                message: format!("writer {}", describe_join_failure(e)),
                            }),
                        });
                    }
                    Some(WriterCmd::Delete { reply }) => {
                        acked = flush_pending(&path, &mut mailbox, acked, &mut guard, &ack_tx, &err_tx, &lanes, &stats).await;
                        let p = path.clone();
                        let res = tokio::task::spawn_blocking(move || -> Result<(), crate::store::StorageError> {
                            match std::fs::remove_file(&p) {
                                Ok(()) => Ok(()),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                Err(e) => Err(crate::store::StorageError::io(&p, &e)),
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
                            Err(e) => Err(crate::store::StorageError::Io {
                                path: Some(path.display().to_string()),
                                message: format!("writer {}", describe_join_failure(e)),
                            }),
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

/// A serialized worker for a store directory or read-modify-write store: a
/// long-lived blocking thread executing queued closures FIFO. See the async
/// store I/O contract in [`crate::store`]; closures return typed
/// [`crate::store::StorageError`] values, and a panicking job is reported as
/// `WorkerPanicked` without killing the worker for later jobs.
#[derive(Clone)]
pub struct StoreWorker {
    name: String,
    tx: std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

impl StoreWorker {
    pub fn spawn(name: impl Into<String>) -> StoreWorker {
        let name: String = name.into();
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let _ = std::thread::Builder::new().name(name.clone()).spawn(move || {
            while let Ok(job) = rx.recv() {
                // A panicking job must not kill the worker for the rest
                // of the process: the caller's oneshot sees the drop and
                // its `run` returns an error; later jobs still execute.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        StoreWorker { name, tx }
    }

    pub async fn run<T, F>(&self, op: F) -> Result<T, crate::store::StorageError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, crate::store::StorageError> + Send + 'static,
    {
        let (rtx, rrx) = tokio::sync::oneshot::channel();
        self.tx
            .send(Box::new(move || {
                let _ = rtx.send(op());
            }))
            .map_err(|_| crate::store::StorageError::WorkerUnavailable(self.name.clone()))?;
        rrx.await
            .map_err(|_| crate::store::StorageError::WorkerPanicked(self.name.clone()))?
    }
}

// ------------------------------------------------------------------ services

/// Model-list cache value: keyed by the connection revision it
/// was fetched for, so a lagged reader resyncs from the value itself.
#[derive(Clone, Default)]
pub struct ModelCache {
    /// Publish sequence: incremented on every fetch result. Waiters in
    /// `models_for` wait for a value *newer* than the one they saw
    /// before claiming/joining, so a stale error (or expired success)
    /// already sitting in the cache is never returned to a caller who
    /// triggered a refetch.
    pub seq: u64,
    pub conn_rev: u64,
    pub fetched_at: Option<Instant>,
    pub entries: Arc<Vec<ModelEntry>>,
    pub error: Option<String>,
}

impl ModelCache {
    /// Only successes are fresh (5 min): an error is recorded so the
    /// callers who waited on that fetch can see it, but the *next*
    /// caller always refetches — a recovered server is retried on the
    /// next request, never stuck behind a cached failure.
    pub fn fresh(&self, conn_rev: u64) -> bool {
        self.conn_rev == conn_rev
            && self.error.is_none()
            && self
                .fetched_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(300))
    }
}

/// Process-wide services. Built once in `main` (and by
/// `serve`/`connect`); cloned `Arc` into every round.
pub struct Services {
    pub http: reqwest::Client,
    pub lanes: Lanes,
    pub stats: Arc<Stats>,
    model_cache: watch::Sender<ModelCache>,
    /// Held so `watch::send` never fails for lack of receivers (the cache
    /// must retain its value even when nobody is subscribed right now).
    _model_rx_keepalive: watch::Receiver<ModelCache>,
    /// (conn_rev, fetch token, claimed-at). A std mutex, not tokio's:
    /// the fetch task's drop guard must clear its own marker from
    /// `Drop` (blocking lock on a never-across-an-await section),
    /// and the unique token stops a finishing fetch from clearing a
    /// newer fetch's marker for the same revision.
    model_inflight: Arc<StdMutex<Option<(u64, u64, Instant)>>>,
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
            model_inflight: Arc::new(StdMutex::new(None)),
            model_seq: Arc::new(AtomicU64::new(0)),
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
        let taken: Vec<_> = std::mem::take(
            &mut *self.task_handles.lock().unwrap_or_else(|e| e.into_inner()),
        );
        let mut errs = Vec::new();
        let mut alive = Vec::new();
        for h in taken {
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
        *self.task_handles.lock().unwrap_or_else(|e| e.into_inner()) = alive;
        errs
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
        let ack_sum = |hs: &[WriterHandle]| -> u64 {
            hs.iter().map(|h| *h.inner.ack_tx.borrow()).sum()
        };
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
        // The cache sequence as seen before claiming/joining: the wait
        // below only accepts a publish newer than this.
        let seen_seq = {
            let c = self.model_cache.borrow();
            if c.fresh(conn_rev) {
                return match &c.error {
                    Some(e) => Err(e.clone()),
                    None => Ok(c.entries.clone()),
                };
            }
            c.seq
        };
        // Claim the fetch, or join the one already running for this rev.
        // A marker older than the fetch budget is stale (its task died
        // without clearing): steal it and fetch again.
        let (claim, token) = {
            let mut guard = self.model_inflight.lock().unwrap_or_else(|e| e.into_inner());
            let fresh_marker = guard.is_some_and(|(rev, _, at)| {
                rev == conn_rev && at.elapsed() < Duration::from_secs(35)
            });
            if fresh_marker {
                (false, 0)
            } else {
                let token = self.model_seq.fetch_add(1, Ordering::SeqCst) + 1;
                *guard = Some((conn_rev, token, Instant::now()));
                (true, token)
            }
        };
        if claim {
            let http = self.http.clone();
            let conn = conn.clone();
            let cache_tx = self.model_cache.clone();
            let inflight = self.model_inflight.clone();
            let seq_counter = self.model_seq.clone();
            self.spawn_service(async move {
                // Drop guard: clear *this fetch's* marker (matched by
                // unique token) on every exit path — completion, error,
                // panic — so it can never wedge, and a slow fetch can
                // never clear a newer fetch's marker for the same rev.
                struct ClearOnDrop(Arc<StdMutex<Option<(u64, u64, Instant)>>>, u64);
                impl Drop for ClearOnDrop {
                    fn drop(&mut self) {
                        if let Ok(mut g) = self.0.lock() {
                            if matches!(g.as_ref(), Some((_, tok, _)) if *tok == self.1) {
                                *g = None;
                            }
                        }
                    }
                }
                let _guard = ClearOnDrop(inflight, token);
                let (entries, error) = match conn::list_models(&http, &conn).await {
                    Ok(list) => (Arc::new(list), None),
                    Err(e) => (Arc::new(Vec::new()), Some(format!("{e:#}"))),
                };
                let seq = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = cache_tx.send_replace(ModelCache {
                    seq,
                    conn_rev,
                    fetched_at: Some(Instant::now()),
                    entries,
                    error,
                });
            });
        }
        // Wait for a publish newer than `seen_seq` for this revision.
        let mut rx = self.model_cache.subscribe();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            {
                let c = rx.borrow();
                if c.seq > seen_seq && c.conn_rev == conn_rev && c.fetched_at.is_some() {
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
        // without any real sleeping.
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
    async fn store_worker_survives_a_panicking_job() {
        let w = StoreWorker::spawn("test-panic");
        let r: Result<i32, crate::store::StorageError> = w.run(|| panic!("boom")).await;
        assert!(r.is_err(), "the panicking job reports an error");
        let ok = w.run(|| Ok(42)).await.unwrap();
        assert_eq!(ok, 42, "the worker keeps serving after a panic");
    }

    #[tokio::test]
    async fn flush_distinguishes_pending_from_failed_and_retries() {
        let services = Services::new().unwrap();
        let base = std::env::temp_dir().join(format!("tarpi-flush-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // The parent path is a regular file: the write cannot proceed.
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let path = blocker.join("chat.jsonl");
        let w = services.writer_for(&path);
        let rev = w.publish_bytes_auto(b"payload".to_vec());
        let first = w.flush(rev, Duration::from_secs(5)).await;
        assert!(
            matches!(&first, Err(FlushError::Failed(_))),
            "blocked write is Failed, got {first:?}"
        );
        // A rev that was never published is Pending, not Failed.
        let pending = w.flush(999, Duration::from_millis(100)).await;
        assert!(matches!(pending, Err(FlushError::Pending)), "got {pending:?}");
        // Unblock: the retained snapshot retries and lands.
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir_all(&blocker).unwrap();
        w.flush(rev, Duration::from_secs(5)).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"payload");
        // And a later flush of the same rev is a clean Ok, not the stale error.
        w.flush(rev, Duration::from_secs(1)).await.unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn models_for_cancelled_caller_does_not_wedge_the_marker() {
        let services = std::sync::Arc::new(Services::new().unwrap());
        let mut c = Connection::new("llamacpp", "t").unwrap();
        c.url = "http://127.0.0.1:1".to_string();
        let s2 = services.clone();
        let c2 = c.clone();
        let task = services
            .spawn_service_handle(async move {
                let _ = s2.models_for(&c2, 3).await;
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        task.abort();
        // The fetch itself (a refused connection) fails fast; the marker
        // must be cleared by the fetch task's drop guard either way, and
        // the next call must fail promptly — not wedge for 30 s and then
        // return an empty Ok.
        let t0 = Instant::now();
        let r = services.models_for(&c, 3).await;
        assert!(r.is_err(), "refused fetch is an error, got {r:?}");
        assert!(t0.elapsed() < Duration::from_secs(10), "promptly: {:?}", t0.elapsed());
        // The drop guard clears the marker as the fetch task ends (just
        // after it publishes); poll briefly instead of racing it. A
        // second call now also refetches (errors are never fresh), so
        // wait for that fetch's guard too.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if services.model_inflight.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "in-flight marker wedged");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn models_for_caller_triggering_refetch_gets_the_new_result() {
        // Regression (stale-while-revalidate): with the server down the
        // first call caches an error; when the server comes back, the
        // *next* caller triggers the refetch and must receive that
        // refetch's result — not the stale cached error it saw when it
        // claimed. (The old wait loop matched revision+fetched_at and
        // returned the stale entry immediately.)
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // nothing listening yet: first call fails
        let services = std::sync::Arc::new(Services::new().unwrap());
        let mut c = Connection::new("chat", "t").unwrap();
        c.url = format!("http://{addr}");
        let first = services.models_for(&c, 11).await;
        assert!(first.is_err(), "refused while down: {first:?}");
        // Server comes up on the same port and answers /v1/models.
        let server = services
            .spawn_service_handle(async move {
                let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else { break };
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"data":[{"id":"fresh-model"}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            })
            .unwrap();
        let second = services.models_for(&c, 11).await;
        let entries = second.expect("the refetching caller gets the new list, not the stale error");
        assert_eq!(entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["fresh-model"]);
        server.abort();
    }

    #[test]
    fn model_cache_errors_are_never_fresh_successes_are() {
        let mut c = ModelCache::default();
        assert!(!c.fresh(1), "empty cache is not fresh");
        c.conn_rev = 7;
        c.fetched_at = Some(Instant::now());
        c.error = None;
        assert!(c.fresh(7), "fresh success");
        assert!(!c.fresh(8), "wrong revision");
        c.error = Some("boom".to_string());
        assert!(!c.fresh(7), "an error is recorded for waiters, never served as fresh");
    }

    #[tokio::test]
    async fn flush_all_writers_reports_unflushed_and_retries() {
        let services = std::sync::Arc::new(Services::new().unwrap());
        let base = std::env::temp_dir().join(format!("tarpi-flushall-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let bad = services.writer_for(&blocker.join("chat.jsonl"));
        bad.publish_bytes_auto(b"stuck".to_vec());
        let good_path = base.join("good.jsonl");
        let good = services.writer_for(&good_path);
        good.publish_bytes_auto(b"fine".to_vec());
        let stuck = services.flush_all_writers(Duration::from_millis(400)).await;
        assert_eq!(stuck, 1, "the blocked writer is reported, the good one landed");
        assert_eq!(std::fs::read(&good_path).unwrap(), b"fine");
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir_all(&blocker).unwrap();
        assert_eq!(services.flush_all_writers(Duration::from_secs(5)).await, 0);
        assert_eq!(std::fs::read(blocker.join("chat.jsonl")).unwrap(), b"stuck");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn flush_all_waits_while_writes_make_progress() {
        // `timeout` is an idle budget: as long as acks keep advancing,
        // flush_all keeps waiting (a slow drain is not cut off at the
        // total deadline); the blocked writer is only reported after
        // a full idle window with no progress anywhere.
        let services = std::sync::Arc::new(Services::new().unwrap());
        let base = std::env::temp_dir().join(format!("tarpi-flushall-progress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let bad = services.writer_for(&blocker.join("chat.jsonl"));
        bad.publish_bytes_auto(b"stuck".to_vec());
        let good = services.writer_for(&base.join("good.jsonl"));
        good.publish_bytes_auto(b"fine".to_vec());
        // Simulate ongoing progress elsewhere: bump the good writer's
        // ack for ~1.5 s (as if a long queue were draining).
        let ack_tx = good.inner.ack_tx.clone();
        let bumper = std::thread::spawn(move || {
            for v in 2..40u64 {
                ack_tx.send_replace(v);
                std::thread::sleep(Duration::from_millis(40));
            }
        });
        let t0 = Instant::now();
        let stuck = services.flush_all_writers(Duration::from_millis(250)).await;
        let elapsed = t0.elapsed();
        bumper.join().unwrap();
        assert_eq!(stuck, 1, "only the blocked writer remains");
        assert!(
            elapsed >= Duration::from_secs(1),
            "flush_all outlived its 250ms timeout while progress continued: {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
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
        assert!(errs[0].contains("panicked (boom)"), "{}", errs[0]);
        assert!(!errs[0].contains("task "), "no raw JoinError speak: {}", errs[0]);
        assert!(services.poll_service_jobs().is_empty(), "reported once");
    }

    #[tokio::test]
    async fn join_failures_read_human_and_cancellations_are_silent() {
        // Cancelled: friendly verb phrase, never "task N was cancelled".
        let h = tokio::spawn(async { std::future::pending::<()>().await });
        h.abort();
        let e = h.await.unwrap_err();
        assert_eq!(describe_join_failure(e), "was cancelled");
        // Panicked: payload is surfaced, task id is not.
        let h = tokio::spawn(async { panic!("boom goes here") });
        let e = h.await.unwrap_err();
        let msg = describe_join_failure(e);
        assert_eq!(msg, "panicked (boom goes here)");
        assert!(!msg.contains("task"), "{msg}");
        // Session poll: a deliberately aborted job (Esc-stop, teardown)
        // is not reported as a failure at all.
        let mut session = Session::new();
        session.spawn(async {
            std::future::pending::<()>().await;
        });
        session.tasks.abort_all();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(session.poll_finished().is_empty(), "cancelled jobs stay silent");
    }

    #[test]
    fn lane_permits_match_plan_budgets() {
        let lanes = Lanes::new();
        assert_eq!(lanes.permits(Lane::Save), 2);
        assert_eq!(lanes.permits(Lane::Prompt), 2);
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
            seq: 1,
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
        assert!(
            matches!(&err, FlushError::Failed(m) if m.to_string().contains("changed on disk")),
            "{err:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"hand edited");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn writer_publish_and_delete() {
        let services = Services::new().unwrap();
        let path = temp_file("modify");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        let rev = w.publish_bytes_auto(b"created".to_vec());
        w.flush(rev, Duration::from_secs(5)).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"created");
        w.delete().await.unwrap();
        assert!(!path.exists());
    }
}
