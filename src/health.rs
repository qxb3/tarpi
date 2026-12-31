//! Is the API connection alive? Asks the backend in the background, every few
//! seconds, whether it answers (the same probe as `t` in `/api`), so the top
//! bar can show the connection in red while it does not.
//!
//! an actor owns the probing. The UI pushes the current
//! `(connection, generating)` input on a `watch`; the actor probes on
//! change (new connection: at once) and then every few seconds on an
//! interval with `MissedTickBehavior::Skip`, yielding while a generation
//! to the same origin is in flight. Draw-time reads stay on the
//! lock-free atomics. The actor ends when its input channel closes
//! (the `App`/round that owned it is gone).

use crate::conn::{self, Connection};
use futures_util::FutureExt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Time between two probes.
const EVERY: Duration = Duration::from_secs(5);

const UNKNOWN: u8 = 0;
const ALIVE: u8 = 1;
const DOWN: u8 = 2;

#[derive(Clone)]
struct HealthInput {
    conn: Connection,
    generating: bool,
}

pub struct Health {
    state: Arc<AtomicU8>,
    busy: Arc<AtomicBool>,
    http: reqwest::Client,
    input_tx: tokio::sync::watch::Sender<Option<HealthInput>>,
    started: Arc<AtomicBool>,
    actor: Option<tokio::task::JoinHandle<()>>,
}

impl Default for Health {
    fn default() -> Self {
        Health::new()
    }
}

impl Health {
    pub fn new() -> Health {
        Health::new_with_http(conn::build_client().unwrap_or_else(|_| reqwest::Client::new()))
    }

    pub fn new_with_http(http: reqwest::Client) -> Health {
        Health {
            state: Arc::new(AtomicU8::new(UNKNOWN)),
            busy: Arc::new(AtomicBool::new(false)),
            http,
            input_tx: tokio::sync::watch::channel(None).0,
            started: Arc::new(AtomicBool::new(false)),
            actor: None,
        }
    }

    /// Forget what is known (the connection changed): a fresh actor
    /// probes the new connection at once on the next tick. The old
    /// actor ends when its input channel is dropped with `self`.
    pub fn reset(&mut self) {
        *self = Health::new_with_http(self.http.clone());
    }

    /// Push the current connection + generating flag. Cheap: a watch
    /// publish; the actor does any probing. Never waits for the network.
    /// Returns a panic message if the actor died since the last tick.
    pub fn tick(&mut self, c: Option<&Connection>, generating: bool) -> Option<String> {
        let panicked = if self.actor.as_ref().is_some_and(|h| h.is_finished()) {
            let h = self.actor.take().expect("checked above");
            self.started.store(false, Ordering::SeqCst);
            match h.now_or_never() {
                Some(Err(e)) if !e.is_cancelled() => Some(format!(
                    "health probe {}",
                    crate::services::describe_join_failure(e)
                )),
                _ => None,
            }
        } else {
            None
        };
        match c {
            Some(c) => {
                let _ = self.input_tx.send_replace(Some(HealthInput {
                    conn: c.clone(),
                    generating,
                }));
                self.ensure_actor();
            }
            None => {
                let _ = self.input_tx.send_replace(None);
            }
        }
        panicked
    }

    fn ensure_actor(&mut self) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.started.store(false, Ordering::SeqCst);
            return;
        };
        let state = self.state.clone();
        let busy = self.busy.clone();
        let http = self.http.clone();
        let mut rx = self.input_tx.subscribe();
        self.actor = Some(handle.spawn(async move {
            let mut last_probe: Option<Instant> = None;
            let mut last_key: Option<String> = None;
            let mut tick = tokio::time::interval(Duration::from_millis(250));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Prime: process the current input before waiting (a
            // subscriber created after the first push never sees a
            // `changed()` for that initial value).
            let mut primed = false;
            loop {
                if primed {
                    tokio::select! {
                        biased;
                        res = rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                        }
                        _ = tick.tick() => {}
                    }
                }
                primed = true;
                let Some(inp) = rx.borrow().clone() else {
                    continue;
                };
                if inp.generating {
                    continue;
                }
                let key = format!("{}|{}|{}", inp.conn.name, inp.conn.url, inp.conn.kind);
                let due = last_probe.is_none()
                    || last_key.as_deref() != Some(key.as_str())
                    || last_probe.is_some_and(|t| t.elapsed() >= EVERY);
                if !due || busy.swap(true, Ordering::Relaxed) {
                    continue;
                }
                last_probe = Some(Instant::now());
                last_key = Some(key);
                let ok = if inp.conn.kind == "plugin" {
                    true
                } else {
                    conn::probe(&http, &inp.conn).await.is_ok()
                };
                state.store(if ok { ALIVE } else { DOWN }, Ordering::Relaxed);
                busy.store(false, Ordering::Relaxed);
            }
        }));
    }

    /// The last probe got no good answer. `false` until the first one is back.
    pub fn down(&self) -> bool {
        self.state.load(Ordering::Relaxed) == DOWN
    }
}

impl Drop for Health {
    fn drop(&mut self) {
        // reset() replaces the whole value and the app drops the backend when
        // the screen closes: abort the actor so a probe in flight (up to the
        // 10 s request timeout) does not outlive its owner.
        if let Some(h) = self.actor.take() {
            h.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn tick_yields_while_generating() {
        let mut h = Health::new();
        let c = Connection::new("llamacpp_server", "t").unwrap();
        h.tick(Some(&c), true);
        assert!(!h.busy.load(Ordering::Relaxed), "no probe while generating");
    }

    #[tokio::test]
    async fn reset_aborts_an_in_flight_probe() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut h = Health::new();
        let mut c = Connection::new("llamacpp_server", "t").unwrap();
        c.url = format!("http://{addr}");
        h.tick(Some(&c), false);
        let (mut sock, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("probe connects")
            .unwrap();
        let mut buf = [0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
            .await
            .expect("probe sends its request")
            .unwrap();
        assert!(n > 0);
        // Backend::replace() calls reset(): the old probe must stop now, not
        // linger until its 10 s timeout and keep the socket open.
        h.reset();
        let mut b = [0u8; 1];
        let r = tokio::time::timeout(Duration::from_secs(1), sock.read(&mut b)).await;
        assert!(
            matches!(r, Ok(Ok(0))),
            "reset aborted the old probe and closed its socket, got {r:?}"
        );
    }

    #[tokio::test]
    async fn actor_probes_and_marks_down_on_refusal() {
        // A closed port refuses fast: the actor should mark the
        // connection down without any tick polling from the test.
        let mut h = Health::new();
        let mut c = Connection::new("llamacpp_server", "t").unwrap();
        c.url = "http://127.0.0.1:1".to_string();
        h.tick(Some(&c), false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !h.down() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(h.down(), "actor probed the dead backend and marked it down");
    }
}
