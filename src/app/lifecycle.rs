//! The heartbeat and the life of the chat screen: the periodic tick,
//! terminal resizes (the phone keyboard), mouse reporting, leaving, quitting
//! and saving.

use super::*;

impl App {
    /// Go straight back to the newest message (the "↓ n lines below"
    /// click, or typing in the box while scrolled up).
    pub fn scroll_to_bottom(&mut self) {
        self.scroll = 0;
    }

    pub async fn on_tick(&mut self) {
        // A throttled stream keeps being drawn between chunks.
        let tps = self.streaming_speed();
        if let Some(p) = self.pending.as_mut().filter(|p| !p.summary) {
            p.reveal(tps, Instant::now());
        }
        // An impersonation streams into the input box, not the chat:
        // keep the box showing whatever has been revealed by now.
        self.sync_impersonate_box();
        if let Some(panic) = self.health.tick(self.conn.as_ref(), self.is_generating()) {
            self.note_job_failed(panic);
        }
        if self.stats_at.map_or(true, |t| t.elapsed() >= Duration::from_millis(400)) {
            self.update_stats();
        }
        // No resize came after the tap (the keyboard was already open): give
        // the messages their taps back anyway.
        if let Some(t) = self.mouse_back_at {
            if Instant::now() >= t {
                self.mouse_back_at = None;
                self.set_mouse(true);
            }
        }
        self.promote_import_ask();
        self.promote_lore_ask();
        if let Some((_, _, when)) = &self.status {
            if when.elapsed() >= Duration::from_secs(10) {
                self.status = None;
            }
        }
        // The stream ended while the display throttle still had chunks to
        // show (see `end_generation`): now that the queue has drained at
        // the set speed, complete the reply with the parked outcome.
        let drained = self
            .pending
            .as_ref()
            .is_some_and(|p| p.end.is_some() && p.queue.is_empty());
        if drained {
            let outcome = self.pending.as_mut().and_then(|p| p.end.take());
            if let Some(outcome) = outcome {
                self.finish_generation(outcome).await;
            }
        }
    }

    /// The terminal changed size. On a phone that is the keyboard opening or
    /// closing: remember which, and as soon as it is open turn taps on
    /// messages back on.
    pub fn on_resize(&mut self, rows: u16) {
        self.max_rows = self.max_rows.max(rows);
        self.kbd_up = self.max_rows > 0 && (rows as u32) * 10 < (self.max_rows as u32) * 8;
        if self.touch && !self.mouse && self.mouse_back_at.take().is_some() {
            self.set_mouse(true);
        }
    }

    /// Turn the terminal's mouse reporting on or off.
    pub(super) fn set_mouse(&mut self, on: bool) {
        self.mouse = on;
        // Terminal side effect: queued, executed by the loop owner.
        self.effects.push(crate::services::Effect::SetMouse(on));
    }

    /// Wire the token actor's failure edge into the UI inbox.
    pub(crate) fn attach_token_inbox(
        &mut self,
        tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    ) {
        self.tokens.attach_inbox(tx);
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
        self.exit_to = Some(to);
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
        self.import_running = None;
        // Flush-before-exit: the newest snapshot reaches disk (or
        // the loss is reported) before the screen goes away.
        self.flush_chat_with(Duration::from_secs(10)).await;
        self.should_quit = true;
    }

    /// A background job failed (panicked or reported through the inbox):
    /// surface it on the status row instead of losing it (contract P3).
    pub fn note_job_failed(&mut self, msg: String) {
        self.services.stats.inc_job_failures(1);
        self.set_status(msg, true);
    }

    /// Point the chat writer at the current chat file (after an
    /// in-place chat replacement such as `/new`).
    pub(crate) fn bind_chat_writer(&mut self) {
        self.chat_writer = self.services.writer_for(
            &crate::chatstore::path_for(&self.chat.avatar, &self.chat.file)
                .unwrap_or_else(|_| std::path::PathBuf::from(&self.chat.file)),
        );
        self.dirty_rev = 0;
    }

    /// Mark the chat dirty and publish a snapshot to its writer actor
    ///: serialization + fs now happen in the writer, off the UI
    /// task; a burst of marks coalesces to the newest snapshot.
    pub(crate) fn mark_dirty(&mut self) {
        self.chat_rev += 1;
        let rev = self.chat_rev;
        self.dirty_rev = rev;
        let lines = self.chat.lines();
        self.chat_writer
            .publish(rev, SnapshotData::ChatLines(std::sync::Arc::new(lines)));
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
        if self.dirty_rev == 0 {
            return;
        }
        match self.chat_writer.flush(self.dirty_rev, timeout).await {
            Ok(()) => {}
            Err(crate::services::FlushError::Failed(e)) => {
                self.set_status(format!("could not save chat: {e}"), true);
            }
            Err(crate::services::FlushError::Pending) => {
                self.set_status("chat save still in progress (will finish writing)".to_string(), false);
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
    use crate::chat::ChatState;
    use crate::character::Character;

    fn test_app() -> App {
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let chat = ChatState {
            avatar: String::new(),
            char_name: String::new(),
            file: String::new(),
            header: serde_json::json!({}),
            messages: Vec::new(),
        };
        App::new(
            serde_json::json!({}),
            Character::default(),
            chat,
            tx,
            std::sync::Arc::new(crate::services::Services::new().unwrap()),
            4.0,
        )
    }

    #[test]
    fn set_mouse_queues_an_effect_instead_of_touching_the_terminal() {
        let mut a = test_app();
        a.set_mouse(true);
        assert!(a.mouse);
        assert_eq!(a.effects, vec![crate::services::Effect::SetMouse(true)]);
        a.set_mouse(false);
        assert!(!a.mouse);
        assert_eq!(a.effects.len(), 2);
        assert_eq!(a.effects[1], crate::services::Effect::SetMouse(false));
    }
}
