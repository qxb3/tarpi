//! Per-file writer actors: coalescing snapshots, guarded atomic writes and
//! flush acknowledgements.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use super::lanes::{Lane, Lanes};
use super::runtime::describe_join_failure;
use super::stats::Stats;

/// What a snapshot write does: raw bytes, or a store-specific
/// whole-file write (the chat writer runs chatstore's guarded write,
/// preserving its integrity/seen-hash checks).
#[derive(Clone)]
pub enum SnapshotData {
    Bytes(Vec<u8>),
    /// Serialized chat text (one JSON value per line), written via
    /// chatstore's guarded write. Retryable: the data stays in the
    /// mailbox until a write succeeds, unlike a one-shot closure which
    /// a single failure would consume. Text, not values: the UI thread
    /// serializes borrowed values in place instead of deep-cloning
    /// every message's JSON into a snapshot.
    ChatText(std::sync::Arc<String>),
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
        reply: tokio::sync::oneshot::Sender<Result<Option<Vec<u8>>, crate::store::StorageError>>,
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

type WriterRxSlot = (
    tokio::sync::mpsc::Receiver<WriterCmd>,
    watch::Receiver<Arc<Snapshot>>,
);

pub(super) struct WriterInner {
    pub(super) path: PathBuf,
    cmds_tx: tokio::sync::mpsc::Sender<WriterCmd>,
    pub(super) mailbox_tx: watch::Sender<Arc<Snapshot>>,
    pub(super) ack_tx: watch::Sender<u64>,
    err_tx: watch::Sender<Option<(u64, crate::store::StorageError)>>,
    spawned: AtomicBool,
    rev_counter: AtomicU64,
    rx_slot: StdMutex<Option<WriterRxSlot>>,
    lanes: Lanes,
    stats: Arc<Stats>,
    task_handles: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// The hand-edit stat fingerprint, shared with sync rounds that write
    /// through [`WriterHandle::sync_modify_blocking`]. Kept in the handle so
    /// a synced write can clear the stale guard without a round trip through
    /// the actor's async mailbox.
    guard: Arc<StdMutex<Option<(i64, u64)>>>,
    /// Serializes guard checks + atomic replacements for this path between
    /// the writer actor and sync-authored writes.
    write_lock: Arc<StdMutex<()>>,
}

/// One file's writer actor handle: cloneable, cheap. The actor
/// loop spawns lazily on first use from an async context, so handles can
/// be created anywhere (the mailbox retains the latest snapshot even
/// before the loop exists).
#[derive(Clone)]
pub struct WriterHandle {
    pub(super) inner: Arc<WriterInner>,
}

impl WriterHandle {
    pub(super) fn new(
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
                guard: Arc::new(StdMutex::new(None)),
                write_lock: Arc::new(StdMutex::new(())),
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
        let guard = self.inner.guard.clone();
        let write_lock = self.inner.write_lock.clone();
        let jh = handle.spawn(async move {
            writer_loop(
                path, cmds_rx, mailbox_rx, ack_tx, err_tx, lanes, stats, guard, write_lock,
            )
            .await;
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

    /// Run a sync-authored local modification under this path's write lock.
    /// `f` returns `Ok(true)` when it replaced or removed the file (the
    /// hand-edit guard is then resynced to the resulting on-disk stat),
    /// `Ok(false)` when it left the file alone, or an error. The closure runs
    /// synchronously on the caller's blocking section (sync rounds / writer
    /// blocking sections), never on the UI task.
    pub fn sync_modify_blocking<F>(&self, f: F) -> Result<bool, crate::store::StorageError>
    where
        F: FnOnce(&Path) -> Result<bool, crate::store::StorageError>,
    {
        let _lock = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let changed = f(&self.inner.path)?;
        if changed {
            *self.inner.guard.lock().unwrap_or_else(|e| e.into_inner()) =
                stat_guard(&self.inner.path);
        }
        Ok(changed)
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
        // Subscribe before touching the mailbox or clearing an old error:
        // a retry kicked below can finish (and record its outcome) before
        // this task gets to the polling loop.
        let mut ack = self.inner.ack_tx.subscribe();
        let mut err = self.inner.err_tx.subscribe();
        // A previous attempt's error for this rev is stale the moment we
        // kick a retry: clear it so the loop below only reports a failure
        // produced by *this* flush's attempts. Clear before the kick, not
        // after, so the retry's outcome cannot be wiped out right after
        // the writer records it.
        let _ = self.inner.err_tx.send_if_modified(|cur| {
            if matches!(cur.as_ref(), Some((r, _)) if *r == rev) {
                *cur = None;
                true
            } else {
                false
            }
        });
        // Kick a retry: republishing the current snapshot wakes the
        // writer loop even if its last attempt failed earlier.
        {
            let cur = self.inner.mailbox_tx.borrow().clone();
            if cur.rev == rev {
                let _ = self.inner.mailbox_tx.send_replace(cur);
            }
        }
        let deadline = Instant::now() + timeout;
        loop {
            if *ack.borrow() >= rev {
                return Ok(());
            }
            if let Some((r, msg)) = err.borrow().clone() {
                // A failed newer snapshot also failed this one: this revision
                // was superseded on disk by design and never landed.
                if r >= rev {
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
    guard: Arc<StdMutex<Option<(i64, u64)>>>,
    write_lock: Arc<StdMutex<()>>,
) -> Result<(), crate::store::StorageError> {
    let err_path = path.clone();
    tokio::task::spawn_blocking(move || {
        let _lock = write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let expected = *guard.lock().unwrap_or_else(|e| e.into_inner());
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
            SnapshotData::ChatText(text) => crate::chatstore::write_guarded_text(&path, &text)
                .map_err(crate::store::StorageError::from_anyhow)?,
        }
        *guard.lock().unwrap_or_else(|e| e.into_inner()) = stat_guard(&path);
        Ok(())
    })
    .await
    .map_err(|e| crate::store::StorageError::Io {
        path: Some(err_path.display().to_string()),
        message: format!("writer {}", describe_join_failure(e)),
    })?
}

#[allow(clippy::too_many_arguments)]
async fn flush_pending(
    path: &Path,
    mailbox: &mut watch::Receiver<Arc<Snapshot>>,
    mut acked: u64,
    guard: &Arc<StdMutex<Option<(i64, u64)>>>,
    write_lock: &Arc<StdMutex<()>>,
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
    match write_snapshot_blocking(path.to_path_buf(), data, guard.clone(), write_lock.clone()).await
    {
        Ok(()) => {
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

#[allow(clippy::too_many_arguments)]
async fn writer_loop(
    path: PathBuf,
    mut cmds: tokio::sync::mpsc::Receiver<WriterCmd>,
    mut mailbox: watch::Receiver<Arc<Snapshot>>,
    ack_tx: watch::Sender<u64>,
    err_tx: watch::Sender<Option<(u64, crate::store::StorageError)>>,
    lanes: Lanes,
    stats: Arc<Stats>,
    guard: Arc<StdMutex<Option<(i64, u64)>>>,
    write_lock: Arc<StdMutex<()>>,
) {
    let mut acked = 0u64;
    {
        let _lock = write_lock.lock().unwrap_or_else(|e| e.into_inner());
        *guard.lock().unwrap_or_else(|e| e.into_inner()) = stat_guard(&path);
    }
    loop {
        tokio::select! {
            biased;
            cmd = cmds.recv() => {
                match cmd {
                    None => break,
                    Some(WriterCmd::Read { reply }) => {
                        acked = flush_pending(&path, &mut mailbox, acked, &guard, &write_lock, &ack_tx, &err_tx, &lanes, &stats).await;
                        let p = path.clone();
                        let g = guard.clone();
                        let l = write_lock.clone();
                        let resync = mailbox.borrow().rev <= acked;
                        let res = tokio::task::spawn_blocking(move || {
                            let _lock = l.lock().unwrap_or_else(|e| e.into_inner());
                            let out = match std::fs::read(&p) {
                                Ok(b) => Ok(Some(b)),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                                Err(e) => Err(crate::store::StorageError::io(&p, &e)),
                            };
                            // A successful read sees whatever is on disk now, including
                            // changes written outside this actor (e.g. `/api`'s direct
                            // `Store::save` or a sync round). Resync the hand-edit
                            // guard to that file so the caller's read-modify-write
                            // from here is accepted; keep it when an older snapshot is
                            // still pending/conflicted.
                            if out.is_ok() && resync {
                                *g.lock().unwrap_or_else(|e| e.into_inner()) = stat_guard(&p);
                            }
                            out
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
                        acked = flush_pending(&path, &mut mailbox, acked, &guard, &write_lock, &ack_tx, &err_tx, &lanes, &stats).await;
                        let p = path.clone();
                        let g = guard.clone();
                        let l = write_lock.clone();
                        let res = tokio::task::spawn_blocking(move || -> Result<(), crate::store::StorageError> {
                            let _lock = l.lock().unwrap_or_else(|e| e.into_inner());
                            let out = match std::fs::remove_file(&p) {
                                Ok(()) => Ok(()),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                Err(e) => Err(crate::store::StorageError::io(&p, &e)),
                            };
                            // Only a delete that actually succeeded may drop the
                            // hand-edit guard and mark pending snapshots moot. A
                            // failed delete leaves both the file and the pending
                            // writes exactly as they were.
                            if out.is_ok() {
                                *g.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            }
                            out
                        }).await;
                        if matches!(res, Ok(Ok(()))) {
                            // Any pending snapshot is moot once the file is gone.
                            let latest = mailbox.borrow().rev;
                            if latest > acked {
                                acked = latest;
                                let _ = ack_tx.send_replace(acked);
                            }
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
                acked = flush_pending(&path, &mut mailbox, acked, &guard, &write_lock, &ack_tx, &err_tx, &lanes, &stats).await;
            }
        }
    }
}
