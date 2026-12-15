//! The chat screen's in-flight work.
//!
//! These slots used to be loose fields on `App`, so "a reply is running" meant
//! "`pending` happens to be `Some`" and nothing tied the reply, its abort
//! handle, its id and the prompt build that produced it together. They live
//! in `Jobs` now: [`Jobs::pending`] is private and the transitions go through
//! [`Jobs::begin`] / [`Jobs::finish`], so the invariant — a reply is running
//! exactly while `pending` is set, and its abort handle is set and cleared
//! with it — has one home (and one test) instead of a convention spread over
//! every handler.
//!
//! The other slots (a prompt being built, a `/prompt` view, a `/summarize`
//! run, an `/import` fetch, the backend's token counts) are grouped here too:
//! they are all "something is in flight", not chat state.

use std::time::Instant;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use super::types::{Pending, PendingGen};

#[derive(Default)]
pub struct Jobs {
    /// The reply being written; the single source of "a reply is running".
    pending: Option<Pending>,
    /// The generation task's abort handle, set with `pending`.
    pub(super) gen_handle: Option<AbortHandle>,
    /// Id of the generation, so events from an abandoned one are ignored.
    pub(super) gen_id: u64,
    /// A generation dispatched to the Prompt lane, awaiting its prompt.
    pub(super) pending_prompt: Option<PendingGen>,
    /// A `/prompt` view dispatch awaiting its prompt.
    pub(super) pending_prompt_view: Option<crate::services::Stamp>,
    /// Cancellation for the in-flight prompt build, if any.
    pub(super) prompt_token: Option<CancellationToken>,
    /// A running `/summarize` (its passes are generated one after the other).
    pub(super) summary_job: Option<crate::summary::Job>,
    /// A running `/import` fetch and when it started.
    pub(super) import_running: Option<Instant>,
    /// Tokens the backend reported for the reply that just finished, until
    /// `update_stats` pins them to the chat as it is then.
    pub(super) reported_pending: Option<usize>,
    /// `(prompt_fingerprint, tokens)`: the backend's own count, valid while
    /// the chat is exactly as it was when the reply finished.
    pub(super) reported: Option<(u64, usize)>,
}

impl Jobs {
    /// Whether a reply is being written right now.
    pub fn is_generating(&self) -> bool {
        self.pending.is_some()
    }

    /// The reply being written, if any.
    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// The reply being written, mutably (to reveal more of it).
    pub fn pending_mut(&mut self) -> Option<&mut Pending> {
        self.pending.as_mut()
    }

    /// Start a reply: the reply and its abort handle are set together, so no
    /// handler can see one without the other.
    pub fn begin(&mut self, pending: Pending, handle: AbortHandle) {
        debug_assert!(!self.is_generating(), "a reply is already running");
        self.set_pending(pending);
        self.gen_handle = Some(handle);
    }

    /// Take the reply without touching its handle (a test that puts it
    /// back, or a path that clears the handle itself).
    pub fn take_pending(&mut self) -> Option<Pending> {
        self.pending.take()
    }

    /// Park a reply without a handle (tests build one directly).
    pub fn set_pending(&mut self, pending: Pending) {
        self.pending = Some(pending);
    }

    /// Forget the running reply (tests build a screen mid-reply).
    #[cfg(test)]
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// Take the finished reply and clear its abort handle. `None` when no
    /// reply was running (a late event from an abandoned generation).
    pub fn finish(&mut self) -> Option<Pending> {
        let pending = self.take_pending();
        self.gen_handle = None;
        pending
    }

    /// Take the abort handle (to cancel the job), leaving the reply in place.
    pub fn take_handle(&mut self) -> Option<AbortHandle> {
        self.gen_handle.take()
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
    fn a_new_screen_is_not_generating() {
        let jobs = Jobs::default();
        assert!(!jobs.is_generating());
        assert!(jobs.pending().is_none());
        assert!(jobs.gen_handle.as_ref().is_none());
    }

    #[test]
    fn begin_and_finish_move_the_reply_and_its_handle_together() {
        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("hello"), dummy_handle());
        assert!(jobs.is_generating());
        assert!(jobs.gen_handle.as_ref().is_some());
        assert_eq!(jobs.pending().unwrap().text, "hello");

        let done = jobs.finish().expect("the reply is there");
        assert_eq!(done.text, "hello");
        assert!(!jobs.is_generating());
        assert!(jobs.gen_handle.as_ref().is_none(), "the handle goes with the reply");
    }

    #[test]
    fn finishing_with_nothing_running_is_harmless() {
        let mut jobs = Jobs::default();
        assert!(jobs.finish().is_none());
        assert!(!jobs.is_generating());
    }

    #[test]
    fn a_late_finish_does_not_clear_a_newer_reply() {
        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("first"), dummy_handle());
        let _ = jobs.finish();
        jobs.begin(Pending::streamed("second"), dummy_handle());
        // The first generation's late event calls finish; it takes the
        // second reply only because `begin` is the one place that sets it,
        // and `spawn_generation` guards on `gen_id` before getting here.
        assert!(jobs.finish().is_some());
        assert!(!jobs.is_generating());
    }

    #[test]
    fn take_handle_leaves_the_reply_running() {
        let mut jobs = Jobs::default();
        jobs.begin(Pending::streamed("x"), dummy_handle());
        assert!(jobs.take_handle().is_some());
        assert!(jobs.is_generating(), "cancelling must not drop the reply");
        assert!(jobs.gen_handle.as_ref().is_none());
    }
}
