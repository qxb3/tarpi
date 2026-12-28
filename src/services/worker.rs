//! The serialized store worker: a bounded FIFO queue served by one
//! process-lifetime blocking thread, with an explicit shutdown/join path.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use crate::store::StorageError;

type Job = Box<dyn FnOnce() + Send>;

struct WorkerInner {
    name: String,
    tx: tokio::sync::mpsc::Sender<Option<Job>>,
    join: StdMutex<Option<std::thread::JoinHandle<()>>>,
    closed: AtomicBool,
}

/// A serialized worker for a store directory or read-modify-write store: a
/// long-lived blocking thread executing queued closures FIFO. The queue is
/// bounded ([`WORKER_QUEUE`]); `run` applies async backpressure when it is
/// full. See the async store I/O contract in [`crate::store`]; closures
/// return typed [`crate::store::StorageError`] values, a panicking job is
/// reported as `WorkerPanicked` without killing the worker for later jobs,
/// and [`StoreWorker::shutdown`] closes the queue and joins the thread.
const WORKER_QUEUE: usize = 256;

#[derive(Clone)]
pub struct StoreWorker {
    inner: Arc<WorkerInner>,
}

impl StoreWorker {
    pub fn spawn(name: impl Into<String>) -> StoreWorker {
        let name: String = name.into();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<Job>>(WORKER_QUEUE);
        let join = std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                while let Some(Some(job)) = rx.blocking_recv() {
                    // A panicking job must not kill the worker for the rest
                    // of the process: the caller's oneshot sees the drop and
                    // its `run` returns `WorkerPanicked`; later jobs still run.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            })
            .ok();
        StoreWorker {
            inner: Arc::new(WorkerInner {
                name,
                tx,
                join: StdMutex::new(join),
                closed: AtomicBool::new(false),
            }),
        }
    }

    #[cfg(test)]
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    pub async fn run<T, F>(&self, op: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, StorageError> + Send + 'static,
    {
        if self.is_closed() {
            return Err(StorageError::WorkerUnavailable(self.inner.name.clone()));
        }
        let (rtx, rrx) = tokio::sync::oneshot::channel();
        let mut job: Option<Job> = Some(Box::new(move || {
            let _ = rtx.send(op());
        }));
        loop {
            if self.is_closed() {
                return Err(StorageError::WorkerUnavailable(self.inner.name.clone()));
            }
            match self
                .inner
                .tx
                .try_send(Some(job.take().expect("job present")))
            {
                Ok(()) => break,
                Err(tokio::sync::mpsc::error::TrySendError::Full(Some(j))) => {
                    job = Some(j);
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                Err(tokio::sync::mpsc::error::TrySendError::Full(None)) => {
                    // Only a shutdown sentinel is ahead; try again.
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    return Err(StorageError::WorkerUnavailable(self.inner.name.clone()));
                }
            }
        }
        rrx.await
            .map_err(|_| StorageError::WorkerPanicked(self.inner.name.clone()))?
    }

    /// Close the queue, let already-queued jobs finish, and join the thread.
    /// Idempotent; returns whether this call performed the shutdown.
    pub fn shutdown(&self) -> bool {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return false;
        }
        // One `None` sentinel after any queued jobs. Wait however long the
        // bounded queue stays full: giving up without queueing the sentinel
        // (the old fixed retry budget) left the worker blocked on recv
        // forever after it drained the jobs, hanging `join` below.
        let mut sentinel = Some(None);
        loop {
            match self.inner.tx.try_send(sentinel.take().expect("sentinel")) {
                Ok(()) => break,
                Err(tokio::sync::mpsc::error::TrySendError::Full(j)) => {
                    sentinel = Some(j);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
            }
        }
        if let Some(handle) = self
            .inner
            .join
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        true
    }
}
