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

mod lanes;
mod runtime;
mod stats;
mod worker;
mod writer;

pub use self::lanes::Lane;
pub use self::runtime::{
    describe_join_failure, Effect, FileSnapshots, Services, Session, Stamp, UiMsg,
};
pub use self::stats::Stats;
pub use self::worker::StoreWorker;
pub use self::writer::{flush_outcome, FlushError, SnapshotData, WriterHandle};

/// Forward messages of a screen's private channel to the UI inbox until the
/// channel closes or the screen's token is cancelled.
pub fn forward_channel<T, F>(
    mut rx: tokio::sync::mpsc::Receiver<T>,
    tx: tokio::sync::mpsc::Sender<UiMsg>,
    token: tokio_util::sync::CancellationToken,
    map: F,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
where
    T: Send + 'static,
    F: Fn(T) -> UiMsg + Send + 'static,
{
    Box::pin(async move {
        loop {
            tokio::select! {
                biased;
                _ = token.cancelled() => break,
                msg = rx.recv() => match msg {
                    Some(msg) => {
                        if tx.send(map(msg)).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::lanes::Lanes;
    use super::runtime::ModelCache;
    use crate::conn::{Connection, ModelEntry};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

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
        let a = Stamp {
            session: 1,
            chat_rev: 2,
            settings_rev: 3,
            preset_rev: 4,
            conn_rev: 5,
            job_id: 9,
        };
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
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "virtual, not real, time"
        );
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
        assert!(
            matches!(pending, Err(FlushError::Pending)),
            "got {pending:?}"
        );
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
    async fn flush_reports_a_newer_snapshot_failure_to_the_superseded_revision() {
        let services = Services::new().unwrap();
        let base = std::env::temp_dir().join(format!(
            "tarpi-flush-superseded-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let w = services.writer_for(&blocker.join("chat.jsonl"));
        w.publish_bytes(1, b"one".to_vec());
        w.publish_bytes(2, b"two".to_vec());
        // Let the writer attempt the newest snapshot (rev 2) and fail.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = w.flush(1, Duration::from_millis(300)).await;
        assert!(
            matches!(r, Err(FlushError::Failed(_))),
            "a failed newer snapshot also means rev 1 never landed, got {r:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn failed_delete_does_not_acknowledge_a_pending_snapshot() {
        let services = Services::new().unwrap();
        let base = std::env::temp_dir().join(format!(
            "tarpi-flush-delete-fail-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = base.join("chat.jsonl");
        std::fs::create_dir_all(&path).unwrap();
        let w = services.writer_for(&path);
        let rev = w.publish_bytes_auto(b"pending".to_vec());
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(w.delete().await.is_err(), "removing a directory fails");
        let r = w.flush(rev, Duration::from_millis(200)).await;
        assert!(
            !matches!(r, Ok(())),
            "the failed delete must not ack the unwritten snapshot, got {r:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn models_for_cancelled_caller_does_not_wedge_the_marker() {
        let services = std::sync::Arc::new(Services::new().unwrap());
        let mut c = Connection::new("llamacpp_server", "t").unwrap();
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
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "promptly: {:?}",
            t0.elapsed()
        );
        // The drop guard clears the marker as the fetch task ends (just
        // after it publishes); poll briefly instead of racing it. A
        // second call now also refetches (errors are never fresh), so
        // wait for that fetch's guard too.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if services
                .model_inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
            {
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
        assert_eq!(
            entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["fresh-model"]
        );
        server.abort();
    }

    /// Tiny HTTP server answering `/v1/models` with each body in turn (the
    /// last body repeats). Returns its address, task abort handle and hit
    /// counter.
    async fn model_server(
        services: &Services,
        bodies: Vec<&'static str>,
    ) -> (
        std::net::SocketAddr,
        tokio::task::AbortHandle,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::sync::atomic::Ordering;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_task = hits.clone();
        let handle = services
            .spawn_service_handle(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else { break };
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let i = hits_task.fetch_add(1, Ordering::SeqCst);
                    let body = bodies[i.min(bodies.len() - 1)];
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            })
            .unwrap();
        (addr, handle, hits)
    }

    #[tokio::test]
    async fn model_lists_are_keyed_by_connection_not_just_revision() {
        let services = std::sync::Arc::new(Services::new().unwrap());
        let (addr_a, srv_a, hits_a) =
            model_server(&services, vec![r#"{"data":[{"id":"model-a"}]}"#]).await;
        let (addr_b, srv_b, hits_b) =
            model_server(&services, vec![r#"{"data":[{"id":"model-b"}]}"#]).await;
        let mut a = Connection::new("chat", "a").unwrap();
        a.url = format!("http://{addr_a}");
        let mut b = Connection::new("chat", "b").unwrap();
        b.url = format!("http://{addr_b}");
        // Same conn_rev for both, as every connection inside one /api screen
        // has: each must fetch and receive its own server's list.
        let list_a = services.models_for(&a, 11).await.unwrap();
        let list_b = services.models_for(&b, 11).await.unwrap();
        assert_eq!(
            list_a.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["model-a"]
        );
        assert_eq!(
            list_b.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["model-b"]
        );
        assert_eq!(hits_a.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Same address but another kind or API key is a different list too.
        let mut other_key = a.clone();
        other_key.api_key = "another-key".into();
        assert_ne!(a.model_list_key(), other_key.model_list_key());
        let mut other_kind = a.clone();
        other_kind.kind = "openai".into();
        assert_ne!(a.model_list_key(), other_kind.model_list_key());
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test]
    async fn refresh_models_bypasses_fresh_cache() {
        let services = std::sync::Arc::new(Services::new().unwrap());
        let (addr, srv, hits) = model_server(
            &services,
            vec![
                r#"{"data":[{"id":"old-model"}]}"#,
                r#"{"data":[{"id":"new-model"}]}"#,
            ],
        )
        .await;
        let mut c = Connection::new("chat", "r").unwrap();
        c.url = format!("http://{addr}");
        let first = services.models_for(&c, 12).await.unwrap();
        assert_eq!(first[0].id, "old-model");
        // Ordinary repeat is served from cache.
        let cached = services.models_for(&c, 12).await.unwrap();
        assert_eq!(cached[0].id, "old-model");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Explicit reload must hit the server again and replace the list.
        let refreshed = services.refresh_models(&c, 12).await.unwrap();
        assert_eq!(refreshed[0].id, "new-model");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        let cached = services.models_for(&c, 12).await.unwrap();
        assert_eq!(cached[0].id, "new-model");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        srv.abort();
    }

    #[test]
    fn model_cache_errors_are_never_fresh_successes_are() {
        let key = Connection::new("chat", "a").unwrap().model_list_key();
        let mut other_conn = Connection::new("chat", "b").unwrap();
        other_conn.url = "http://127.0.0.1:2".to_string();
        let other = other_conn.model_list_key();
        let mut c = ModelCache::default();
        assert!(!c.fresh(&key, 1), "empty cache is not fresh");
        c.key = key.clone();
        c.conn_rev = 7;
        c.fetched_at = Some(Instant::now());
        c.error = None;
        assert!(c.fresh(&key, 7), "fresh success");
        assert!(!c.fresh(&key, 8), "wrong revision");
        assert!(!c.fresh(&other, 7), "a different connection is never fresh");
        c.error = Some("boom".to_string());
        assert!(
            !c.fresh(&key, 7),
            "an error is recorded for waiters, never served as fresh"
        );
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
        assert_eq!(
            stuck, 1,
            "the blocked writer is reported, the good one landed"
        );
        assert_eq!(std::fs::read(&good_path).unwrap(), b"fine");
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir_all(&blocker).unwrap();
        assert_eq!(services.flush_all_writers(Duration::from_secs(5)).await, 0);
        assert_eq!(std::fs::read(blocker.join("chat.jsonl")).unwrap(), b"stuck");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flush_all_waits_while_writes_make_progress() {
        // `timeout` is an idle budget: as long as acks keep advancing,
        // flush_all keeps waiting (a slow drain is not cut off at the
        // total deadline); the blocked writer is only reported after
        // a full idle window with no progress anywhere.
        let services = std::sync::Arc::new(Services::new().unwrap());
        let base =
            std::env::temp_dir().join(format!("tarpi-flushall-progress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let bad = services.writer_for(&blocker.join("chat.jsonl"));
        bad.publish_bytes_auto(b"stuck".to_vec());
        let good = services.writer_for(&base.join("good.jsonl"));
        let good_rev = good.publish_bytes_auto(b"fine".to_vec());
        // Let the good writer ack its own snapshot before we take over its
        // ack channel; otherwise a late real ack (=1) could overwrite our
        // simulated progress and make the test depend on thread scheduling.
        good.flush(good_rev, Duration::from_secs(2)).await.unwrap();
        let ack_tx = good.inner.ack_tx.clone();
        let flush_services = services.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let flush = tokio::spawn(async move {
            let _ = started_tx.send(());
            flush_services
                .flush_all_writers(Duration::from_millis(250))
                .await
        });
        started_rx.await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Simulate ongoing progress elsewhere for over a second: a total
        // deadline would cut flush_all off after 250 ms, but it must keep
        // waiting while acks advance.
        for v in 2..28u64 {
            ack_tx.send_replace(v);
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(
                !flush.is_finished(),
                "flush_all stopped while progress continued (v={v})"
            );
        }
        // With progress stopped, one idle window reports the blocked writer.
        let stuck = flush.await.unwrap();
        assert_eq!(stuck, 1, "only the blocked writer remains");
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
        assert!(
            !errs[0].contains("task "),
            "no raw JoinError speak: {}",
            errs[0]
        );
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
        assert!(
            session.poll_finished().is_empty(),
            "cancelled jobs stay silent"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn polling_service_jobs_keeps_concurrently_spawned_handles() {
        let services = Arc::new(Services::new().unwrap());
        for _ in 0..300 {
            services.spawn_service(async {});
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let s2 = services.clone();
        let spawner = tokio::spawn(async move {
            for _ in 0..300 {
                s2.spawn_service(std::future::pending::<()>());
                tokio::task::yield_now().await;
            }
        });
        while !spawner.is_finished() {
            let _ = services.poll_service_jobs();
            tokio::task::yield_now().await;
        }
        spawner.await.unwrap();
        // Retire every finished handle; all 300 still-pending handles must be
        // tracked (a concurrent spawn during the poll sweep was not lost).
        let _ = services.poll_service_jobs();
        assert_eq!(
            services.service_task_count(),
            300,
            "handles spawned during poll_service_jobs were overwritten"
        );
    }

    #[test]
    fn lane_permits_match_plan_budgets() {
        let lanes = Lanes::new();
        assert_eq!(lanes.permits(Lane::Save), 2);
        assert_eq!(lanes.permits(Lane::Prompt), 2);
        assert_eq!(lanes.permits(Lane::Scan), 1);
        assert_eq!(lanes.permits(Lane::Parse), 2);
        assert_eq!(lanes.permits(Lane::External), 1);
        assert_eq!(lanes.permits(Lane::Tool), 1);
    }

    #[tokio::test]
    async fn model_cache_fresh_value_skips_the_network() {
        let services = Services::new().unwrap();
        let c = Connection::new("llamacpp_server", "cache-test").unwrap();
        let entries = Arc::new(vec![ModelEntry {
            id: "cached-model".into(),
            name: String::new(),
            context: None,
            max_output: None,
            price: String::new(),
            efforts: Vec::new(),
            reasoning: None,
        }]);
        services
            .model_cache
            .send(ModelCache {
                seq: 1,
                key: c.model_list_key(),
                conn_rev: 7,
                fetched_at: Some(Instant::now()),
                entries: entries.clone(),
                error: None,
            })
            .unwrap();
        // A connection that would fail any real request still gets the
        // fresh cache value for rev 7 — no fetch attempted.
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
    async fn store_async_save_succeeds_after_a_direct_save_changed_api_yaml() {
        use crate::conn::Store;
        let dir = std::env::temp_dir().join(format!(
            "tarpi-writer-resync-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let services = Services::new().unwrap();
        services.set_root(root.clone());

        let mut initial = Store {
            active: "mock".into(),
            connections: vec![Connection::new("chat", "mock").unwrap()],
        };
        initial.connections[0].set("model", serde_json::json!("old"));
        initial.save_in(&root).unwrap();
        // Reading through the writer spawns its actor, which records the file's
        // stat at this point.
        let _ = Store::load_async(&services).await.unwrap();

        // A direct save (what `/api` does) changes the file behind the writer.
        initial.connections[0].set("model", serde_json::json!("saved-in-api"));
        initial.save_in(&root).unwrap();

        // `/models` loads through the writer, then saves through it again.
        let mut loaded = Store::load_async(&services).await.unwrap();
        loaded.connections[0].set("model", serde_json::json!("picked-in-models"));
        loaded
            .save_async(&services)
            .await
            .expect("save after a direct save must not hit a stale conflict");
        let back = Store::load_in(&root).unwrap();
        assert_eq!(
            back.connections[0].params.get("model"),
            Some(&serde_json::json!("picked-in-models"))
        );
        let _ = std::fs::remove_dir_all(&dir);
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
    async fn writer_resyncs_guard_after_a_sync_round_writes_the_file() {
        let services = Services::new().unwrap();
        let path = temp_file("syncwrite");
        let _ = std::fs::remove_file(&path);
        let w = services.writer_for(&path);
        w.write_bytes_and_flush(b"local".to_vec(), Duration::from_secs(5))
            .await
            .unwrap();
        // A sync round replaces the file under the shared per-path lock.
        let changed = w
            .sync_modify_blocking(|p| {
                crate::store::write_atomic(p, b"pulled", None)
                    .map_err(crate::store::StorageError::from_anyhow)?;
                Ok(true)
            })
            .unwrap();
        assert!(changed);
        // The writer actor's hand-edit guard tracks the synced write rather
        // than reporting a stale "changed on disk" conflict forever.
        w.write_bytes_and_flush(b"local-next".to_vec(), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"local-next");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn synced_chat_pull_keeps_stale_open_chat_from_overwriting_the_remote_copy() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-sync-chat-guard-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(dir.join("chats/Tarpi")).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let path = dir.join("chats/Tarpi/Tarpi01.jsonl");
        let header = serde_json::json!({
            "user_name": "User",
            "character_name": "Tarpi",
            "chat_metadata": {"integrity": "abc"}
        });
        let first = serde_json::json!({"name": "Tarpi", "mes": "hello"});
        let remote_line = serde_json::json!({"name": "Tarpi", "mes": "from another device"});
        std::fs::write(&path, format!("{header}\n{first}")).unwrap();
        let services = Arc::new(Services::new().unwrap());
        services.set_root(root);
        let loaded = crate::chatstore::load_async(&services, "Tarpi.png", "Tarpi01")
            .await
            .unwrap();
        assert_eq!(loaded.len(), 2);
        let writer = services.writer_for(&path);
        // The sync round replaces the file while the chat is open here.
        let remote_text = format!("{header}\n{first}\n{remote_line}");
        writer
            .sync_modify_blocking(|p| {
                crate::store::write_atomic(p, remote_text.as_bytes(), None)
                    .map_err(crate::store::StorageError::from_anyhow)?;
                Ok(true)
            })
            .unwrap();
        // Saving the still-old screen must be refused by chatstore's seen
        // hash (no silent overwrite), and must not report the stale writer
        // hand-edit guard error after a sync-authored write.
        let local_text = format!(
            "{header}\n{first}\n{}",
            serde_json::json!({"name": "User", "mes": "local draft"})
        );
        let err = writer
            .write_snapshot_and_flush(
                SnapshotData::ChatText(Arc::new(local_text)),
                Duration::from_secs(2),
            )
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("save refused"), "{msg}");
        assert!(!msg.contains("changed on disk"), "{msg}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), remote_text);
        let _ = std::fs::remove_dir_all(&dir);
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

    #[tokio::test]
    async fn store_worker_has_bounded_lifecycle_and_handles_cancellation() {
        let w = StoreWorker::spawn("lifecycle-test");
        assert_eq!(w.name(), "lifecycle-test");
        let w2 = w.clone();
        let task = tokio::spawn(async move {
            w2.run(|| {
                std::thread::sleep(Duration::from_millis(10));
                Ok::<u32, crate::store::StorageError>(1)
            })
            .await
        });
        task.abort();
        let _ = task.await;
        // The worker stays healthy after a caller is cancelled.
        let v = w
            .run(|| Ok::<u32, crate::store::StorageError>(2))
            .await
            .unwrap();
        assert_eq!(v, 2);
        assert!(w.shutdown(), "first shutdown closes and joins");
        assert!(w.is_closed());
        let err = w
            .run(|| Ok::<u32, crate::store::StorageError>(3))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            crate::store::StorageError::WorkerUnavailable(_)
        ));
        assert!(!w.shutdown(), "second shutdown is idempotent");
    }

    #[tokio::test]
    async fn services_shutdown_workers_closes_store_workers() {
        let services = Services::new().unwrap();
        let w = services.store_worker("shutdown-test");
        services.shutdown_workers();
        assert!(w.is_closed());
    }
}
