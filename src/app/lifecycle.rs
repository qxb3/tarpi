//! The heartbeat and the life of the chat screen: the periodic tick,
//! terminal resizes (the phone keyboard), mouse reporting, leaving, quitting
//! and saving.

use super::App;
use super::Duration;
use super::Exit;
use super::Instant;
use super::SnapshotData;

impl App {
    /// Go straight back to the newest message (the "↓ n lines below"
    /// click, or typing in the box while scrolled up).
    pub fn scroll_to_bottom(&mut self) {
        self.chat_session.scroll = 0;
    }

    pub async fn on_tick(&mut self) {
        // A throttled stream keeps being drawn between chunks.
        let tps = self.streaming_speed();
        if let Some(p) = self.runtime.jobs.pending_mut().filter(|p| !p.summary) {
            p.reveal(tps, Instant::now());
        }
        // An impersonation streams into the input box, not the chat:
        // keep the box showing whatever has been revealed by now.
        self.sync_impersonate_box();
        if let Some(panic) = self.runtime.backend.tick(self.is_generating()) {
            self.note_job_failed(panic);
        }
        if self.runtime.metrics.recount_due(Duration::from_millis(400)) {
            self.update_stats();
        }
        // No resize came after the tap (the keyboard was already open): give
        // the messages their taps back anyway.
        if let Some(t) = self.ui.terminal.mouse_back_at() {
            if Instant::now() >= t {
                self.ui.terminal.set_mouse_back_at(None);
                self.set_mouse(true);
            }
        }
        self.promote_import_ask();
        self.promote_lore_ask();
        if let Some((_, _, when)) = &self.ui.status {
            if when.elapsed() >= Duration::from_secs(10) {
                self.ui.status = None;
            }
        }
        // The stream ended while the display throttle still had chunks to
        // show (see `end_generation`): now that the queue has drained at
        // the set speed, complete the reply with the parked outcome.
        if self.runtime.jobs.drained_outcome_ready() {
            if let Some(outcome) = self.runtime.jobs.take_drained_outcome() {
                self.finish_generation(outcome).await;
            }
        }
    }

    /// The terminal changed size. On a phone that is the keyboard opening or
    /// closing: remember which, and as soon as it is open turn taps on
    /// messages back on.
    pub fn on_resize(&mut self, rows: u16) {
        self.ui.terminal.on_resize(rows);
        if self.ui.terminal.touch()
            && self.ui.terminal.keyboard_up()
            && self.ui.terminal.take_mouse_back_at().is_some()
            && !self.ui.terminal.mouse()
        {
            self.set_mouse(true);
        }
    }

    /// Phone keyboard handoff: with mouse reporting on a tap is captured by
    /// tarpi instead of reaching the terminal. Turn reporting off for a moment
    /// so a tap on a text input brings up the on-screen keyboard; the next
    /// keyboard resize (`on_resize`) or the 3 s tick puts mouse reporting back.
    pub(crate) fn open_keyboard_on_tap(&mut self) {
        if self.ui.terminal.touch()
            && self.chat_session.tap_open_keyboard
            && self.ui.terminal.mouse()
            && !self.ui.terminal.keyboard_up()
        {
            self.set_mouse(false);
            self.ui
                .terminal
                .set_mouse_back_at(Some(Instant::now() + Duration::from_secs(3)));
        }
    }

    /// Turn the terminal's mouse reporting on or off.
    pub(super) fn set_mouse(&mut self, on: bool) {
        self.ui.terminal.set_mouse(on);
        if !on {
            self.ui.pointer.set_hover(None);
        }
        // Terminal side effect: queued, executed by the loop owner.
        self.runtime
            .effects
            .push(crate::services::Effect::SetMouse(on));
    }

    /// Wire the token actor's failure edge into the UI inbox.
    pub(crate) fn attach_token_inbox(
        &mut self,
        tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    ) {
        self.runtime.metrics.attach_inbox(tx);
    }

    /// Show a status message produced outside the usual handlers
    /// (clipboard job results, async completions).
    pub fn show_status(&mut self, msg: String, is_error: bool) {
        self.set_status(msg, is_error);
    }

    /// Close the chat screen and go back to a menu (see `main`).
    pub(super) async fn leave(&mut self, to: Exit) {
        if self.stop_blocked() {
            return;
        }
        self.runtime.exit_to = Some(to);
        self.quit().await;
    }

    pub(super) async fn quit(&mut self) {
        if self.stop_blocked() {
            return;
        }
        if self.is_generating() {
            self.cancel_generation().await;
        }
        // A download that is still going has nowhere to land: forget
        // it here (the session drain at teardown cancels/aborts the
        // fetch job, and its late report finds no loop attached).
        self.runtime.jobs.end_import();
        // Flush-before-exit: the newest snapshot reaches disk (or
        // the loss is reported) before the screen goes away.
        self.flush_chat_with(Duration::from_secs(10)).await;
        self.runtime.should_quit = true;
    }

    /// A background job failed (panicked or reported through the inbox):
    /// surface it on the status row instead of losing it (contract P3).
    pub fn note_job_failed(&mut self, msg: String) {
        self.runtime.services.stats.inc_job_failures(1);
        self.set_status(msg, true);
    }

    /// Point the chat writer at the current chat file (after an
    /// in-place chat replacement such as `/new`).
    pub(crate) fn bind_chat_writer(&mut self) {
        self.runtime.chat_writer = self.runtime.services.writer_for(
            &crate::chatstore::path_for(
                self.chat_session.chat.avatar(),
                self.chat_session.chat.file(),
            )
            .unwrap_or_else(|_| std::path::PathBuf::from(&self.chat_session.chat.file())),
        );
        self.runtime.revisions.clear_dirty_chat();
        self.ui.render.reset_chat();
    }

    /// Mark the chat dirty and publish a snapshot to its writer actor
    ///: the fs work happens in the writer, off the UI task, and a
    /// burst of marks coalesces to the newest snapshot. The snapshot
    /// itself is serialized here from borrowed values (`lines_text`):
    /// no deep clone of every message's JSON on the UI thread.
    pub(crate) fn mark_dirty(&mut self) {
        let rev = self.runtime.revisions.bump_chat();
        let text = self.chat_session.chat.lines_text();
        self.runtime
            .chat_writer
            .publish(rev, SnapshotData::ChatText(std::sync::Arc::new(text)));
    }

    /// Flush the newest published chat snapshot (contract #8): await its
    /// ack with a deadline; a refusal (hand edit / changed elsewhere)
    /// surfaces on the status row exactly where the sync save put it.
    pub async fn flush_chat(&mut self) {
        self.flush_chat_with(Duration::from_secs(2)).await;
    }

    /// Flush with an explicit deadline (quit paths pass a longer one):
    /// a *failed* write is an error; a *pending* one is not data loss —
    /// the snapshot stays in the mailbox and the next flush retries it.
    pub async fn flush_chat_with(&mut self, timeout: Duration) {
        let dirty = self.runtime.revisions.dirty_chat();
        if dirty == 0 {
            return;
        }
        match self.runtime.chat_writer.flush(dirty, timeout).await {
            Ok(()) => self.runtime.revisions.clear_dirty_chat(),
            Err(crate::services::FlushError::Failed(e)) => {
                self.set_status(format!("could not save chat: {e}"), true);
            }
            Err(crate::services::FlushError::Pending) => {
                self.set_status(
                    "chat save still in progress (will finish writing)".to_string(),
                    false,
                );
            }
        }
    }

    pub async fn save(&mut self) {
        self.mark_dirty();
        self.flush_chat().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;

    fn test_app() -> App {
        let chat = ChatState::from_parts(
            "",
            "",
            "",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            Vec::new(),
        );
        App::for_test(serde_json::json!({}), Character::default(), chat)
    }

    #[test]
    fn a_non_keyboard_resize_keeps_the_mouse_handoff_pending() {
        let mut a = test_app();
        a.set_touch(true);
        a.set_max_rows(40);
        a.open_keyboard_on_tap();
        assert!(!a.ui.terminal.mouse());
        assert!(a.ui.terminal.mouse_back_at().is_some());

        // A resize that still looks like the full terminal is not the keyboard.
        a.on_resize(38);
        assert!(!a.ui.terminal.mouse());
        assert!(
            a.ui.terminal.mouse_back_at().is_some(),
            "the handoff is still waiting for the keyboard"
        );

        // The keyboard opening resizes much shorter: taps come back at once.
        a.on_resize(24);
        assert!(a.ui.terminal.keyboard_up());
        assert!(a.ui.terminal.mouse());
        assert!(a.ui.terminal.mouse_back_at().is_none());
    }

    #[tokio::test]
    async fn a_successful_flush_clears_the_dirty_chat_revision() {
        let mut a = test_app();
        a.mark_dirty();
        assert!(a.runtime.revisions.dirty_chat() > 0);
        a.flush_chat_with(std::time::Duration::from_secs(2)).await;
        assert_eq!(a.runtime.revisions.dirty_chat(), 0);
    }

    #[test]
    fn set_mouse_queues_an_effect_instead_of_touching_the_terminal() {
        let mut a = test_app();
        a.set_mouse(true);
        assert!(a.ui.terminal.mouse());
        assert_eq!(
            a.runtime.effects,
            vec![crate::services::Effect::SetMouse(true)]
        );
        a.set_mouse(false);
        assert!(!a.ui.terminal.mouse());
        assert_eq!(a.runtime.effects.len(), 2);
        assert_eq!(
            a.runtime.effects[1],
            crate::services::Effect::SetMouse(false)
        );
    }
}
