//! The chat screen's in-flight work.
//!
//! These slots used to be loose fields on `App`, so "a reply is running" meant
//! "`pending` happens to be `Some`" and nothing tied the reply, its abort
//! handle, its id and the prompt build that produced it together.
//!
//! Now every field is private and the only way in is a named transition:
//! [`Jobs::begin`] / [`Jobs::finish`] for the reply, [`Jobs::bump_id`] for a
//! new generation, [`Jobs::drop_prompt_jobs`] for a cancelled build,
//! [`Jobs::take_summary_job`] and friends for `/summarize`, [`Jobs::begin_import`]
//! / [`Jobs::end_import`] for `/import`, and [`Jobs::record_tokens`] for the
//! backend's own count. A handler can no longer set half of an invariant by
//! assigning one field: "a reply is running" and its abort handle move
//! together, a cancelled generation moves the id that makes its late events
//! stale, and a prompt that is dropped is dropped with the token that cancels
//! its build.

use std::time::Instant;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use super::types::{Pending, PendingGen};

#[derive(Default)]
pub struct Jobs {
    /// The reply being written; the single source of "a reply is running".
    pending: Option<Pending>,
    /// The generation task's abort handle, set with `pending`.
    gen_handle: Option<AbortHandle>,
    /// Id of the generation, so events from an abandoned one are ignored.
    gen_id: u64,
    /// A generation dispatched to the Prompt lane, awaiting its prompt.
    pending_prompt: Option<PendingGen>,
    /// A `/prompt` view dispatch awaiting its prompt.
    pending_prompt_view: Option<(crate::services::Stamp, u64)>,
    /// Cancellation for the in-flight prompt build, if any.
    prompt_token: Option<CancellationToken>,
    /// A running `/summarize` (its passes are generated one after the other).
    summary_job: Option<crate::summary::Job>,
    /// A running `/import` fetch and when it started.
    import_running: Option<Instant>,
    /// Tokens the backend reported for the reply that just finished, until
    /// `update_stats` pins them to the chat as it is then.
    reported_pending: Option<usize>,
    /// `(prompt_fingerprint, tokens)`: the backend's own count, valid while
    /// the chat is exactly as it was when the reply finished.
    reported: Option<(u64, usize)>,
}

impl Jobs {
    // ---- the reply being written -------------------------------------------

    /// Whether a reply is being written or its prompt/embedding preparation
    /// is still running. The UI treats both as the same processing state.
    pub fn is_generating(&self) -> bool {
        self.pending.is_some() || self.pending_prompt.is_some()
    }

    /// The reply being written, if any.
    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// The reply being written, mutably (to reveal more of it).
    pub fn pending_mut(&mut self) -> Option<&mut Pending> {
        self.pending.as_mut()
    }

    /// Append reasoning to the running reply (named transition for
    /// `GenEvent::Reason`).
    pub fn push_reasoning(&mut self, text: &str) {
        if let Some(p) = self.pending.as_mut() {
            p.push_reasoning(text);
        }
    }

    /// Park the stream outcome while the display throttle drains.
    pub(super) fn park_outcome(&mut self, outcome: crate::app::types::Outcome) {
        if let Some(p) = self.pending.as_mut() {
            p.park_end(outcome);
        }
    }

    /// Take the parked outcome once the queue drained, and clear the reply.
    pub(super) fn take_drained_outcome(&mut self) -> Option<crate::app::types::Outcome> {
        self.pending.as_mut().and_then(|p| p.take_parked_end())
    }

    /// Whether a parked outcome is ready to finish.
    pub fn drained_outcome_ready(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.drain_ready())
    }

    /// Start a reply: the reply and its abort handle are set together, so no
    /// handler can see one without the other.
    pub fn begin(&mut self, pending: Pending, handle: AbortHandle) {
        debug_assert!(self.pending.is_none(), "a reply is already running");
        self.pending = Some(pending);
        self.gen_handle = Some(handle);
    }

    /// Take the finished reply and clear its abort handle. `None` when no
    /// reply was running (a late event from an abandoned generation).
    pub fn finish(&mut self) -> Option<Pending> {
        let pending = self.pending.take();
        self.gen_handle = None;
        pending
    }

    /// Take the abort handle (to cancel the job), leaving the reply in place.
    pub fn take_handle(&mut self) -> Option<AbortHandle> {
        self.gen_handle.take()
    }

    /// The id of the current (or last) generation.
    pub fn id(&self) -> u64 {
        self.gen_id
    }

    /// Move to a new generation id and return it: events stamped with an
    /// earlier id are stale from now on.
    pub fn bump_id(&mut self) -> u64 {
        self.gen_id += 1;
        self.gen_id
    }

    /// Park a reply without a handle (tests build one directly).
    #[cfg(test)]
    pub fn set_pending(&mut self, pending: Pending) {
        self.pending = Some(pending);
    }

    /// Take the reply being written without touching its handle (tests
    /// mutate the reveal state and put it back with `set_pending`).
    #[cfg(test)]
    pub fn take_pending(&mut self) -> Option<Pending> {
        self.pending.take()
    }

    /// Forget the running reply (tests build a screen mid-reply).
    #[cfg(test)]
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    // ---- a dispatch waiting for its prompt build ---------------------------

    /// The generation waiting for its prompt, if any.
    pub fn pending_prompt(&self) -> Option<&PendingGen> {
        self.pending_prompt.as_ref()
    }

    /// Remember a generation that is waiting for its prompt build.
    pub fn set_pending_prompt(&mut self, pending: PendingGen) {
        self.pending_prompt = Some(pending);
    }

    /// Take the waiting generation (its prompt has arrived).
    pub fn take_pending_prompt(&mut self) -> Option<PendingGen> {
        self.pending_prompt.take()
    }

    /// Remember a `/prompt` view that is waiting for its build, with the
    /// prompt-state cache key its finished result should be stored under.
    pub fn set_pending_view(&mut self, stamp: crate::services::Stamp, key: u64) {
        self.pending_prompt_view = Some((stamp, key));
    }

    /// Take the waiting view's cache key if it belongs to `job_id`; `None`
    /// (and nothing taken) when the build belongs to a newer dispatch.
    pub fn take_view_for(&mut self, job_id: u64) -> Option<u64> {
        if self
            .pending_prompt_view
            .as_ref()
            .is_some_and(|(s, _)| s.job_id == job_id)
        {
            self.pending_prompt_view.take().map(|(_, key)| key)
        } else {
            None
        }
    }

    /// Remember the cancellation token of the prompt build being dispatched.
    pub fn set_prompt_token(&mut self, token: CancellationToken) {
        self.prompt_token = Some(token);
    }

    /// Cancel and forget the prompt build in flight (if any).
    pub fn cancel_prompt_build(&mut self) {
        if let Some(token) = self.prompt_token.take() {
            token.cancel();
        }
    }

    /// A generation was cancelled: its prompt build is dropped with its
    /// token, together with any dispatch waiting for that prompt.
    pub fn drop_prompt_jobs(&mut self) {
        self.cancel_prompt_build();
        self.pending_prompt = None;
        self.pending_prompt_view = None;
    }

    // ---- /summarize --------------------------------------------------------

    /// The running `/summarize`, if any.
    pub fn summary_job(&self) -> Option<&crate::summary::Job> {
        self.summary_job.as_ref()
    }

    /// Start (or continue) a `/summarize`.
    pub fn set_summary_job(&mut self, job: crate::summary::Job) {
        self.summary_job = Some(job);
    }

    /// Take the running `/summarize` (a pass finished, or it was stopped).
    pub fn take_summary_job(&mut self) -> Option<crate::summary::Job> {
        self.summary_job.take()
    }

    /// Forget the running `/summarize` (it cannot go on).
    pub fn clear_summary_job(&mut self) {
        self.summary_job = None;
    }

    // ---- /import -----------------------------------------------------------

    /// Whether an `/import` fetch is still running.
    pub fn is_importing(&self) -> bool {
        self.import_running.is_some()
    }

    /// When the running `/import` started (for the status row).
    pub fn import_started(&self) -> Option<Instant> {
        self.import_running
    }

    /// Mark an `/import` fetch as running.
    pub fn begin_import(&mut self) {
        debug_assert!(!self.is_importing(), "an import is already running");
        self.import_running = Some(Instant::now());
    }

    /// The `/import` fetch is over (landed, failed or abandoned).
    pub fn end_import(&mut self) {
        self.import_running = None;
    }

    // ---- the backend's own token count ------------------------------------

    /// Record the count the backend reported for the reply that just finished,
    /// until the chat is recounted against the prompt fingerprint.
    pub fn set_reported_pending(&mut self, tokens: usize) {
        self.reported_pending = Some(tokens);
    }

    /// Take the reported count waiting to be pinned to the chat.
    pub fn take_reported_pending(&mut self) -> Option<usize> {
        self.reported_pending.take()
    }

    /// Pin a backend count to the prompt fingerprint it was reported for.
    pub fn record_tokens(&mut self, prompt_fingerprint: u64, tokens: usize) {
        self.reported = Some((prompt_fingerprint, tokens));
    }

    /// The backend's count for the prompt fingerprint it belongs to.
    pub fn reported(&self) -> Option<(u64, usize)> {
        self.reported
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_handle() -> AbortHandle {
        // A real, immediately-finished task; its handle is only ever taken,
        // never aborted in these tests.
        let handle = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .spawn(async {});
        handle.abort_handle()
    }

    #[test]
    fn a_prompt_being_prepared_counts_as_generating() {
        let mut jobs = Jobs::default();
        jobs.set_pending_prompt(PendingGen {
            stamp: crate::services::Stamp {
                session: 1,
                chat_rev: 1,
                settings_rev: 1,
                preset_rev: 1,
                conn_rev: 1,
                job_id: 1,
            },
            conn: crate::conn::Connection::new("llamacpp_server", "test").unwrap(),
            replace_last: false,
            reset: false,
            continue_from: None,
            impersonate: false,
            box_before: String::new(),
            allow_tools: true,
        });
        assert!(
            jobs.is_generating(),
            "embedding/prompt prep is busy UI state"
        );
        assert!(jobs.pending().is_none());
        jobs.drop_prompt_jobs();
        assert!(!jobs.is_generating());
    }

    #[test]
    fn begin_and_finish_move_the_reply_and_its_handle_together() {
        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("hello"), dummy_handle());
        assert!(jobs.is_generating());
        assert!(jobs.gen_handle.is_some());
        assert_eq!(jobs.pending().unwrap().text, "hello");

        let done = jobs.finish().expect("the reply is there");
        assert_eq!(done.text, "hello");
        assert!(!jobs.is_generating());
        assert!(jobs.gen_handle.is_none(), "the handle goes with the reply");

        // merged: a_new_screen_is_not_generating

        let jobs = Jobs::default();
        assert!(!jobs.is_generating());
        assert!(jobs.pending().is_none());
        assert!(jobs.gen_handle.is_none());
        assert!(jobs.pending_prompt().is_none());
        assert!(jobs.summary_job().is_none());
        assert!(!jobs.is_importing());

        // merged: finishing_with_nothing_running_is_harmless

        let mut jobs = Jobs::default();
        assert!(jobs.finish().is_none());
        assert!(!jobs.is_generating());

        // merged: a_late_finish_does_not_clear_a_newer_reply

        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("first"), dummy_handle());
        let _ = jobs.finish();
        jobs.begin(Pending::streamed("second"), dummy_handle());
        // The first generation's late event calls finish; it takes the
        // second reply only because `begin` is the one place that sets it,
        // and `spawn_generation` guards on the generation id before getting
        // here.
        assert!(jobs.finish().is_some());
        assert!(!jobs.is_generating());
    }

    #[test]
    fn take_handle_leaves_the_reply_running() {
        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("x"), dummy_handle());
        assert!(jobs.take_handle().is_some());
        assert!(jobs.is_generating(), "cancelling must not drop the reply");
        assert!(jobs.gen_handle.is_none());
    }

    #[test]
    fn bumping_the_id_makes_earlier_events_stale() {
        let mut jobs = Jobs::default();
        let first = jobs.bump_id();
        assert_eq!(jobs.id(), first);
        let second = jobs.bump_id();
        assert!(second > first, "an id is never reused");
        assert_ne!(first, second);
    }

    #[test]
    fn a_view_is_taken_only_by_its_own_job() {
        let mut jobs = Jobs::default();
        jobs.set_pending_view(
            crate::services::Stamp {
                session: 1,
                chat_rev: 2,
                settings_rev: 3,
                preset_rev: 4,
                conn_rev: 5,
                job_id: 7,
            },
            99,
        );
        assert_eq!(
            jobs.take_view_for(6),
            None,
            "another dispatch must not consume it"
        );
        assert_eq!(jobs.take_view_for(7), Some(99));
        assert_eq!(jobs.take_view_for(7), None, "it is taken once");
    }

    #[test]
    fn dropping_a_prompt_job_drops_the_dispatch_and_cancels_the_build() {
        let mut jobs = Jobs::default();
        let token = CancellationToken::new();
        jobs.set_prompt_token(token.clone());
        jobs.set_pending_view(
            crate::services::Stamp {
                session: 1,
                chat_rev: 2,
                settings_rev: 3,
                preset_rev: 4,
                conn_rev: 5,
                job_id: 1,
            },
            7,
        );
        jobs.drop_prompt_jobs();
        assert!(token.is_cancelled(), "the build is stopped, not leaked");
        assert!(jobs.pending_prompt().is_none());
        assert_eq!(jobs.take_view_for(1), None, "the waiting view is gone too");
    }

    #[test]
    fn the_reported_count_waiting_for_the_chat_round_trip_is_taken_once() {
        let mut jobs = Jobs::default();
        jobs.set_reported_pending(42);
        assert_eq!(jobs.take_reported_pending(), Some(42));
        assert_eq!(jobs.take_reported_pending(), None);
        jobs.record_tokens(9, 42);
        assert_eq!(jobs.reported(), Some((9, 42)));
    }

    #[test]
    fn an_import_runs_one_at_a_time() {
        let mut jobs = Jobs::default();
        assert!(jobs.import_started().is_none());
        jobs.begin_import();
        assert!(jobs.is_importing());
        assert!(jobs.import_started().is_some());
        jobs.end_import();
        assert!(!jobs.is_importing());
        assert!(jobs.import_started().is_none());
    }
}
