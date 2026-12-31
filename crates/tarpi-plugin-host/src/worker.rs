//! Bounded worker-op execution with host-chosen deadlines, cooperative
//! cancellation, abandonment accounting, and quarantine.

use crate::runtime::PluginInstance;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tarpi_plugin_protocol::{
    error_code, op, CallContext, PluginError, WorkerRequest, DEFAULT_WORKER_DEADLINE_MS,
};

#[derive(Clone, Debug)]
pub struct WorkerLimits {
    pub max_in_flight_per_plugin: usize,
    pub abandoned_limit: usize,
    pub default_deadline_ms: u64,
}

impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            max_in_flight_per_plugin: 8,
            abandoned_limit: 3,
            default_deadline_ms: DEFAULT_WORKER_DEADLINE_MS,
        }
    }
}

/// Shared cancellation flags addressable from worker callbacks.
#[derive(Clone, Default)]
pub struct CancelRegistry {
    inner: Arc<Mutex<HashMap<u64, (Arc<AtomicBool>, String)>>>,
    next: Arc<AtomicU64>,
}

impl CancelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self) -> (u64, Arc<AtomicBool>) {
        self.register_for("")
    }

    pub fn register_for(&self, plugin_id: &str) -> (u64, Arc<AtomicBool>) {
        let token = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let flag = Arc::new(AtomicBool::new(false));
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, (flag.clone(), plugin_id.to_string()));
        (token, flag)
    }

    pub fn cancel(&self, token: u64) {
        if let Some((flag, _)) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&token)
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Mark every in-flight worker token belonging to this plugin cancelled.
    pub fn cancel_plugin(&self, plugin_id: &str) {
        let map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (flag, owner) in map.values() {
            if owner == plugin_id {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn is_cancelled(&self, token: u64) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&token)
            .map(|(f, _)| f.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    pub fn remove(&self, token: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&token);
    }
}

#[derive(Default)]
struct PoolState {
    in_flight: HashMap<String, usize>,
    abandoned: HashMap<String, usize>,
    spawned: u64,
    completed: u64,
    abandoned_total: u64,
    rejections: u64,
}

pub struct WorkerPool {
    limits: WorkerLimits,
    cancel: CancelRegistry,
    state: Arc<Mutex<PoolState>>,
    quarantines: Arc<Mutex<Vec<(String, String)>>>,
    has_quarantines: Arc<AtomicBool>,
}

impl WorkerPool {
    pub fn new(limits: WorkerLimits) -> Self {
        Self {
            limits,
            cancel: CancelRegistry::new(),
            state: Arc::new(Mutex::new(PoolState::default())),
            quarantines: Arc::new(Mutex::new(Vec::new())),
            has_quarantines: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn limits(&self) -> &WorkerLimits {
        &self.limits
    }

    pub fn cancellation(&self) -> CancelRegistry {
        self.cancel.clone()
    }

    pub fn snapshot(&self) -> WorkerStats {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        WorkerStats {
            in_flight: s.in_flight.values().sum(),
            spawned: s.spawned,
            completed: s.completed,
            abandoned: s.abandoned_total,
            rejections: s.rejections,
        }
    }

    pub fn abandoned_for(&self, plugin_id: &str) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abandoned
            .get(plugin_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn take_quarantines(&self) -> Vec<(String, String)> {
        if !self.has_quarantines.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        let out = std::mem::take(&mut *self.quarantines.lock().unwrap_or_else(|e| e.into_inner()));
        if !out.is_empty() {
            self.has_quarantines.store(true, Ordering::Release);
        }
        out
    }

    pub fn spawn(
        &self,
        plugin_id: &str,
        instance: Arc<PluginInstance>,
        op_name: &str,
        payload: serde_json::Value,
        deadline_ms: Option<u64>,
    ) -> Result<WorkerHandle, PluginError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let n = st.in_flight.get(plugin_id).copied().unwrap_or(0);
            if n >= self.limits.max_in_flight_per_plugin {
                st.rejections += 1;
                return Err(PluginError::new(
                    error_code::BUSY,
                    format!(
                        "plugin `{plugin_id}` has {} worker ops in flight (limit {})",
                        n, self.limits.max_in_flight_per_plugin
                    ),
                ));
            }
            st.in_flight.insert(plugin_id.to_string(), n + 1);
            st.spawned += 1;
        }
        let (token, _flag) = self.cancel.register_for(plugin_id);
        let deadline = deadline_ms.unwrap_or(self.limits.default_deadline_ms);
        let request = WorkerRequest {
            op: op_name.to_string(),
            payload,
            deadline_ms: deadline,
            cancel_token: token,
            context: CallContext {
                plugin_id: plugin_id.to_string(),
                mode: "worker".into(),
                surface: None,
                headless: false,
            },
        };
        let (tx, rx) = mpsc::channel();
        let pid = plugin_id.to_string();
        let state = self.state.clone();
        let cancel = self.cancel.clone();
        struct Cleanup {
            state: Arc<Mutex<PoolState>>,
            cancel: CancelRegistry,
            token: u64,
            plugin_id: String,
            completed: bool,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                self.cancel.remove(self.token);
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(n) = st.in_flight.get_mut(&self.plugin_id) {
                    *n = n.saturating_sub(1);
                }
                if self.completed {
                    st.completed += 1;
                }
            }
        }
        let spawned = std::thread::Builder::new()
            .name(format!("tarpi-plugin-{pid}"))
            .spawn(move || {
                let mut cleanup = Cleanup {
                    state: state.clone(),
                    cancel: cancel.clone(),
                    token,
                    plugin_id: pid.clone(),
                    completed: false,
                };
                let result = match serde_json::to_value(&request) {
                    Ok(v) => instance.dispatch(op::WORKER, &v),
                    Err(e) => Err(PluginError::new(
                        error_code::INVALID_REQUEST,
                        format!("encode worker request: {e}"),
                    )),
                };
                cleanup.completed = result.is_ok();
                let _ = tx.send(result);
                drop(cleanup);
            });
        if let Err(e) = spawned {
            self.cancel.remove(token);
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = st.in_flight.get_mut(plugin_id) {
                *n = n.saturating_sub(1);
            }
            st.spawned = st.spawned.saturating_sub(1);
            return Err(PluginError::new(
                error_code::UNAVAILABLE,
                format!("cannot spawn worker thread: {e}"),
            ));
        }
        Ok(WorkerHandle {
            plugin_id: plugin_id.to_string(),
            token,
            deadline,
            rx,
            started: Instant::now(),
            cancel: self.cancel.clone(),
            state: self.state.clone(),
            quarantines: self.quarantines.clone(),
            has_quarantines: self.has_quarantines.clone(),
            abandoned_limit: self.limits.abandoned_limit,
            finished: false,
            abandoned_flag: false,
        })
    }

    /// Blocking helper for worker calls with a deadline. Prefer `spawn` and
    /// poll from the UI/background task; this exists for sync/CLI engines.
    pub fn call(
        &self,
        plugin_id: &str,
        instance: Arc<PluginInstance>,
        op_name: &str,
        payload: serde_json::Value,
        deadline_ms: Option<u64>,
    ) -> Result<serde_json::Value, PluginError> {
        let handle = self.spawn(plugin_id, instance, op_name, payload, deadline_ms)?;
        handle.wait()
    }
}

pub struct WorkerHandle {
    plugin_id: String,
    token: u64,
    deadline: u64,
    rx: Receiver<Result<serde_json::Value, PluginError>>,
    started: Instant,
    cancel: CancelRegistry,
    state: Arc<Mutex<PoolState>>,
    quarantines: Arc<Mutex<Vec<(String, String)>>>,
    has_quarantines: Arc<AtomicBool>,
    abandoned_limit: usize,
    finished: bool,
    abandoned_flag: bool,
}

impl WorkerHandle {
    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn cancel(&self) {
        self.cancel.cancel(self.token);
    }

    pub fn try_recv(&mut self) -> Option<Result<serde_json::Value, PluginError>> {
        if self.finished {
            return None;
        }
        match self.rx.try_recv() {
            Ok(r) => {
                self.finished = true;
                Some(r)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.finished = true;
                Some(Err(PluginError::new(
                    error_code::PLUGIN_FAULT,
                    "worker thread disappeared",
                )))
            }
        }
    }

    /// Wait until `deadline` elapses or a result arrives. On timeout the call
    /// is marked abandoned and its eventual result is discarded.
    pub fn wait(mut self) -> Result<serde_json::Value, PluginError> {
        let remain = Duration::from_millis(self.deadline)
            .checked_sub(self.started.elapsed())
            .unwrap_or(Duration::from_millis(0));
        match self.rx.recv_timeout(remain) {
            Ok(r) => {
                self.finished = true;
                r
            }
            Err(RecvTimeoutError::Timeout) => match self.rx.try_recv() {
                Ok(r) => {
                    self.finished = true;
                    r
                }
                Err(_) => {
                    self.mark_abandoned();
                    Err(PluginError::new(
                        error_code::TIMEOUT,
                        format!(
                            "worker op for plugin `{}` timed out after {} ms",
                            self.plugin_id, self.deadline
                        ),
                    ))
                }
            },
            Err(RecvTimeoutError::Disconnected) => {
                self.finished = true;
                Err(PluginError::new(
                    error_code::PLUGIN_FAULT,
                    "worker thread disappeared",
                ))
            }
        }
    }

    /// Poll with an explicit host deadline; call on a UI/tick loop.
    pub fn poll(&mut self, now: Instant) -> Option<Result<serde_json::Value, PluginError>> {
        if let Some(r) = self.try_recv() {
            return Some(r);
        }
        if now.duration_since(self.started) >= Duration::from_millis(self.deadline) {
            self.mark_abandoned();
            self.finished = true;
            return Some(Err(PluginError::new(
                error_code::TIMEOUT,
                format!(
                    "worker op for plugin `{}` timed out after {} ms",
                    self.plugin_id, self.deadline
                ),
            )));
        }
        None
    }

    fn mark_abandoned(&mut self) {
        if self.abandoned_flag {
            return;
        }
        self.abandoned_flag = true;
        self.cancel.cancel(self.token);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.abandoned_total += 1;
        let c = st.abandoned.entry(self.plugin_id.clone()).or_insert(0);
        *c += 1;
        let abandoned = *c;
        let limit = self.abandoned_limit;
        drop(st);
        if abandoned >= limit {
            let reason = format!(
                "quarantined after {abandoned} abandoned worker ops (limit {limit})"
            );
            let mut q = self.quarantines.lock().unwrap_or_else(|e| e.into_inner());
            if !q.iter().any(|(id, _)| id == &self.plugin_id) {
                q.push((self.plugin_id.clone(), reason));
                self.has_quarantines.store(true, Ordering::Release);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WorkerStats {
    pub in_flight: usize,
    pub spawned: u64,
    pub completed: u64,
    pub abandoned: u64,
    pub rejections: u64,
}
