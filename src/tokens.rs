//! Token count of the whole prompt for the status row.
//!
//! The exact count is asked from the API connection's own tokenizer
//! (`conn::count_tokens`) in the background. The text being counted is the
//! complete prompt: system prompt, character card, persona, examples,
//! instruct formatting and every message. Until the answer arrives (or when
//! nothing can count, e.g. there is no connection), the characters /
//! `chars_per_token` estimate stands in.

use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// After a failed request, wait this long before asking the server again.
const RETRY_AFTER: Duration = Duration::from_secs(20);
/// Remember at most this many counted prompts.
const MAX_CACHED: usize = 8;

/// Which backend should tokenize.
#[derive(Clone)]
pub struct Backend {
    pub api_type: String,
    pub server: String,
    /// Model name of the selected Text Completion type (part of the cache key).
    pub model: String,
    /// The standalone connection (`/api`): its own tokenizer is asked
    /// directly.
    pub conn: Option<crate::conn::Connection>,
}

impl Backend {
    fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.api_type.hash(&mut h);
        self.server.hash(&mut h);
        self.model.hash(&mut h);
        if let Some(c) = &self.conn {
            c.name.hash(&mut h);
            c.api_key.hash(&mut h);
        }
        h.finish()
    }
}

/// Count of a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Totals {
    pub tokens: usize,
    /// `false` while it is still an estimate.
    pub exact: bool,
}

#[derive(Default)]
struct State {
    /// (backend, text) hash -> token count.
    counts: HashMap<u64, usize>,
    /// Hash last handed to the actor (dedupes pushes).
    last_sent: Option<u64>,
    /// The actor task has been spawned.
    actor_started: bool,
    /// Backend that failed last, and when.
    failed: Option<(u64, Instant)>,
    /// The actor task handle (polled for panics in `request`).
    actor_handle: Option<tokio::task::JoinHandle<()>>,
    /// Why the last request failed, until `take_error` hands it out
    /// (only when no inbox is attached; with one, the error travels as
    /// a `UiMsg::TokenError` edge instead —).
    last_error: Option<String>,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn text_key(backend: u64, payload: &crate::conn::PromptPayload) -> u64 {
    let mut h = DefaultHasher::new();
    backend.hash(&mut h);
    payload.text.hash(&mut h);
    // Chat kinds with the same rendered text but different role boundaries
    // must not share a cached exact count.
    serde_json::to_string(&payload.messages)
        .unwrap_or_default()
        .hash(&mut h);
    h.finish()
}

/// One counting job handed to the token actor.
#[derive(Clone)]
struct TokenJob {
    hash: u64,
    payload: crate::conn::PromptPayload,
    backend: Backend,
}

/// The token counter as an actor: the UI *pushes* the newest
/// (backend, text) when the prompt fingerprint changes (`request`);
/// the actor counts it on the Prompt lane, publishes exact totals on
/// a `watch`, and reports failures as inbox edges. The old
/// mutating-poll `total()` (called from the draw/stats path, spawning
/// ad-hoc workers) is gone.
#[derive(Clone)]
pub struct Counter {
    state: Arc<Mutex<State>>,
    services: Arc<crate::services::Services>,
    input_tx: tokio::sync::watch::Sender<Option<TokenJob>>,
    inbox: Arc<Mutex<Option<tokio::sync::mpsc::Sender<crate::services::UiMsg>>>>,
}

impl Default for Counter {
    fn default() -> Self {
        Counter::new(Arc::new(
            crate::services::Services::new().expect("build shared HTTP client"),
        ))
    }
}

impl Counter {
    pub fn new(services: Arc<crate::services::Services>) -> Counter {
        let (input_tx, _) = tokio::sync::watch::channel(None);
        Counter {
            state: Arc::new(Mutex::new(State::default())),
            services,
            input_tx,
            inbox: Arc::new(Mutex::new(None)),
        }
    }

    /// Attach the UI inbox: failures then travel as `UiMsg::TokenError`
    /// edges instead of the `take_error` poll.
    pub fn attach_inbox(&self, tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>) {
        *self.inbox.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    /// Push `text` to the actor (when it changed) and return the best
    /// current count: exact from the cache, else the estimate. Never
    /// waits for the network or spawns work per call — the actor is
    /// spawned once, lazily, from the first async context.
    pub fn request(
        &self,
        backend: Option<&Backend>,
        text: &str,
        messages: &[crate::prompt::ChatMsg],
        cpt: f32,
    ) -> Totals {
        // A panicked actor surfaces once (edge or poll) and may restart
        // on the next push.
        {
            use futures_util::FutureExt;
            let panicked = {
                let mut st = lock(&self.state);
                if st.actor_handle.as_ref().is_some_and(|h| h.is_finished()) {
                    let h = st.actor_handle.take().expect("checked above");
                    st.actor_started = false;
                    match h.now_or_never() {
                        Some(Err(e)) if !e.is_cancelled() => Some(format!(
                            "token counter {}",
                            crate::services::describe_join_failure(e)
                        )),
                        _ => None,
                    }
                } else {
                    None
                }
            };
            if let Some(msg) = panicked {
                let attached = self.inbox.lock().unwrap_or_else(|x| x.into_inner()).clone();
                match attached {
                    Some(tx) => {
                        let _ = tx.try_send(crate::services::UiMsg::TokenError(msg));
                    }
                    None => {
                        lock(&self.state).last_error = Some(msg);
                    }
                }
            }
        }
        let cpt = if cpt < 1.0 { 3.2 } else { cpt };
        let media_tokens = crate::media::attached_tokens(messages);
        let estimate = (text.chars().count() as f32 / cpt).ceil() as usize + media_tokens;
        if text.is_empty() && media_tokens == 0 {
            return Totals {
                tokens: 0,
                exact: true,
            };
        }
        let Some(b) = backend else {
            return Totals {
                tokens: estimate,
                exact: false,
            };
        };
        let key = b.key();
        let payload = crate::conn::PromptPayload {
            text: text.to_string(),
            messages: messages.to_vec(),
        };
        let h = text_key(key, &payload);
        let send = {
            let mut st = lock(&self.state);
            if let Some(&n) = st.counts.get(&h) {
                return Totals {
                    tokens: n,
                    exact: true,
                };
            }
            let failed =
                matches!(st.failed, Some((k, at)) if k == key && at.elapsed() < RETRY_AFTER);
            if failed {
                return Totals {
                    tokens: estimate,
                    exact: false,
                };
            }
            let retrying =
                matches!(st.failed, Some((k, at)) if k == key && at.elapsed() >= RETRY_AFTER);
            let send = retrying || st.last_sent != Some(h);
            if send {
                st.failed = None;
                st.last_sent = Some(h);
            }
            send
        };
        if send {
            let _ = self.input_tx.send_replace(Some(TokenJob {
                hash: h,
                payload,
                backend: b.clone(),
            }));
            self.ensure_actor();
        }
        Totals {
            tokens: estimate,
            exact: false,
        }
    }

    /// The reason for the latest failure, once (only when no inbox is
    /// attached; with one, failures arrive as `UiMsg::TokenError`).
    pub fn take_error(&self) -> Option<String> {
        lock(&self.state).last_error.take()
    }

    fn ensure_actor(&self) {
        {
            let mut st = lock(&self.state);
            if st.actor_started {
                return;
            }
            st.actor_started = true;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            lock(&self.state).actor_started = false;
            return;
        };
        let state = self.state.clone();
        let services = self.services.clone();
        let inbox = self.inbox.clone();
        let mut rx = self.input_tx.subscribe();
        let jh = handle.spawn(async move {
            let mut last_done: Option<u64> = None;
            // Prime: process the current value before waiting (a
            // subscriber created after the first push never sees a
            // `changed()` for that initial value).
            let mut primed = false;
            loop {
                if primed && rx.changed().await.is_err() {
                    break;
                }
                primed = true;
                let Some(job) = rx.borrow().clone() else {
                    continue;
                };
                if Some(job.hash) == last_done {
                    continue;
                }
                {
                    let st = lock(&state);
                    let failed = matches!(st.failed, Some((k, at))
                        if k == job.backend.key() && at.elapsed() < RETRY_AFTER);
                    if failed {
                        continue;
                    }
                }
                let _permit = services
                    .lanes
                    .acquire(crate::services::Lane::Prompt, &services.stats)
                    .await;
                let res = match &job.backend.conn {
                    Some(c) if c.kind == "plugin" => {
                        let svc = services.clone();
                        let c = c.clone();
                        let text = job.payload.text.clone();
                        match tokio::task::spawn_blocking(move || {
                            crate::plugins::backend::count_tokens_connection_sync(&svc, &c, &text)
                        })
                        .await
                        {
                            Ok(r) => r.map_err(|e| anyhow::anyhow!(e)),
                            Err(e) => Err(anyhow::anyhow!("token count task failed: {e}")),
                        }
                    }
                    Some(c) => {
                        crate::conn::count_tokens_for(
                            &services.http,
                            c,
                            &job.payload.text,
                            &job.payload.messages,
                        )
                        .await
                    }
                    None => Err(anyhow::anyhow!("no API connection")),
                };
                match res {
                    Ok(n) => {
                        last_done = Some(job.hash);
                        let mut st = lock(&state);
                        if st.counts.len() >= MAX_CACHED {
                            st.counts.clear();
                        }
                        st.counts.insert(job.hash, n);
                        st.failed = None;
                    }
                    Err(e) => {
                        // Server down, or no tokenizer for this backend: give
                        // up for a while and keep showing the estimate.
                        let msg = format!("{e:#}");
                        let attached = inbox.lock().unwrap_or_else(|x| x.into_inner()).clone();
                        {
                            let mut st = lock(&state);
                            if attached.is_none() {
                                st.last_error = Some(msg.clone());
                            }
                            st.failed = Some((job.backend.key(), Instant::now()));
                        }
                        if let Some(tx) = attached {
                            let _ = tx.send(crate::services::UiMsg::TokenError(msg)).await;
                        }
                    }
                }
            }
        });
        lock(&self.state).actor_handle = Some(jh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn repeated_push_is_deduped_and_the_error_edges_once() {
        let counter = Counter::new(std::sync::Arc::new(
            crate::services::Services::new().unwrap(),
        ));
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        counter.attach_inbox(tx);
        let backend = Backend {
            api_type: "llamacpp".to_string(),
            server: "http://127.0.0.1:1".to_string(),
            model: String::new(),
            conn: None, // nothing can count: the actor fails once, then backs off
        };
        for _ in 0..3 {
            let t = counter.request(Some(&backend), "hello prompt", &[], 3.2);
            assert!(!t.exact);
        }
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("one TokenError edge")
            .expect("inbox open");
        assert!(
            matches!(msg, crate::services::UiMsg::TokenError(_)),
            "expected the single error edge"
        );
        // Backoff + dedup: no second edge arrives for the same text.
        let again = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
        assert!(again.is_err(), "no duplicate error edge");
        // With an inbox attached, the poll path stays quiet.
        assert!(counter.take_error().is_none());
    }
    #[tokio::test]
    async fn failed_count_is_retried_after_the_backoff() {
        let counter = Counter::new(std::sync::Arc::new(
            crate::services::Services::new().unwrap(),
        ));
        let backend = Backend {
            api_type: "llamacpp".to_string(),
            server: "http://127.0.0.1:1".to_string(),
            model: String::new(),
            conn: None,
        };
        let _ = counter.request(Some(&backend), "hello prompt", &[], 3.2);
        // Wait for the first job to fail and record its backoff stamp.
        let mut waited = 0;
        loop {
            if lock(&counter.state).failed.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            waited += 1;
            assert!(waited < 200, "actor should fail quickly with no connection");
        }
        let key = backend.key();
        {
            let mut st = lock(&counter.state);
            st.failed = Some((key, Instant::now() - RETRY_AFTER - Duration::from_secs(1)));
        }
        let mut rx = counter.input_tx.subscribe();
        let _ = counter.request(Some(&backend), "hello prompt", &[], 3.2);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), rx.changed())
                .await
                .is_ok(),
            "the same prompt is pushed again after the retry window"
        );
    }

    #[test]
    fn estimate_includes_image_attachment_tokens() {
        let counter = Counter::new(std::sync::Arc::new(
            crate::services::Services::new().unwrap(),
        ));
        let msg = crate::prompt::ChatMsg {
            role: "user".into(),
            content: "look [image: dot]".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: vec![crate::media::MediaAttachment {
                mime: "image/png".into(),
                data: "QUJD".into(),
                alt: "dot".into(),
            }],
            local_media_trusted: false,
        };
        let t = counter.request(None, "look [image: dot]", &[msg], 3.2);
        let text_est = ("look [image: dot]".chars().count() as f32 / 3.2).ceil() as usize;
        assert_eq!(t.tokens, text_est + crate::media::IMAGE_TOKENS_ESTIMATE);
        assert!(!t.exact);
    }

    #[test]
    fn cache_key_includes_structured_messages() {
        use crate::conn::PromptPayload;
        use crate::prompt::ChatMsg;
        let msg = |role: &str, content: &str| ChatMsg {
            role: role.to_string(),
            content: content.to_string(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        };
        let plain = PromptPayload {
            text: "Hello".into(),
            messages: Vec::new(),
        };
        let user = PromptPayload {
            text: "Hello".into(),
            messages: vec![msg("user", "Hello")],
        };
        let system = PromptPayload {
            text: "Hello".into(),
            messages: vec![msg("system", "Hello")],
        };
        let a = text_key(1, &plain);
        let b = text_key(1, &user);
        let c = text_key(1, &system);
        assert_ne!(a, b, "structured messages change the cache identity");
        assert_ne!(b, c, "role boundaries change the cache identity");
        assert_eq!(b, text_key(1, &user), "same payload is stable");
    }
}
