//! The serialized store worker: a long-lived FIFO thread for directory and
//! read-modify-write store operations.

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

