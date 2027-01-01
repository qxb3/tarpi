//! Editing a message in the input box (click, Ctrl+P / Ctrl+O): start, cancel
//! and commit.

use super::chat;
use super::App;
use super::Editing;

impl App {
    /// Ctrl+P (`user` false) / Ctrl+O (`user` true): edit the very last
    /// reply of the character / the very last message of your own.
    pub(super) fn edit_last(&mut self, user: bool) {
        if self.one_shot_blocks("editing") {
            return;
        }
        let found = self.chat_session.chat.messages().iter().rposition(|m| {
            !chat::is_system(m)
                && !chat::is_tool_result(m)
                && !chat::has_tool_calls(m)
                && chat::is_user(m) == user
        });
        match found {
            Some(idx) => self.begin_edit(idx),
            None => self.set_status(
                if user {
                    "no message of yours to edit yet"
                } else {
                    "no reply from the character to edit yet"
                },
                false,
            ),
        }
    }

    /// Load message `idx` into the input box. The unsent draft is stashed and
    /// comes back when the edit is saved or cancelled.
    pub(super) fn begin_edit(&mut self, idx: usize) {
        if self.one_shot_blocks("editing") {
            return;
        }
        if self.is_generating() {
            self.set_status(
                format!(
                    "stop the generation first ({}) to edit a message",
                    self.chat_session
                        .keybinds
                        .label(crate::keybinds::Action::Stop)
                ),
                false,
            );
            return;
        }
        let Some(m) = self.chat_session.chat.messages().get(idx) else {
            return;
        };
        if chat::is_tool_result(m) || chat::has_tool_calls(m) {
            self.set_status(
                "tool calls and results are not editable chat messages",
                false,
            );
            return;
        }
        let text = chat::mes(m).to_string();
        let draft = match self.chat_session.editing.take() {
            Some(e) => e.draft,
            None => (
                self.chat_session.input.text.clone(),
                self.chat_session.input.cursor,
            ),
        };
        self.chat_session.input.clear();
        self.chat_session.input.reset_vim();
        self.chat_session.input.insert_str(&text);
        // Edits open in INSERT mode (qq leaves it for NORMAL mode) with the
        // cursor at the very end of the text.
        self.chat_session.input.enter_insert();
        self.chat_session.input.cursor = self.chat_session.input.len_chars();
        let slot = self.greeting_slot_of(idx);
        self.chat_session.editing = Some(Editing { idx, draft, slot });
        self.ui.reveal = Some(idx);
    }

    pub(super) fn restore_draft(&mut self, draft: &(String, usize)) {
        self.chat_session.input.clear();
        self.chat_session.input.insert_str(&draft.0);
        self.chat_session.input.cursor = draft.1.min(self.chat_session.input.len_chars());
        self.chat_session.input.enter_insert();
        self.chat_session.input.reset_vim();
    }

    pub(super) fn cancel_edit(&mut self) {
        if let Some(e) = self.chat_session.editing.take() {
            self.restore_draft(&e.draft);
            self.set_status("edit cancelled", false);
        }
    }

    pub(super) async fn commit_edit(&mut self) {
        let Some(e) = self.chat_session.editing.take() else {
            return;
        };
        let new_text = chat::tidy(&self.chat_session.input.text);
        let is_user = self
            .chat_session
            .chat
            .messages()
            .get(e.idx)
            .map(chat::is_user)
            .unwrap_or(false);
        let depth = self
            .chat_session
            .chat
            .messages()
            .iter()
            .skip(e.idx + 1)
            .filter(|m| !crate::chat::is_system(m))
            .count();
        let new_text = self.apply_stored_regex_at(&new_text, is_user, true, Some(depth));
        self.restore_draft(&e.draft);
        let pending = if self.chat_session.chat.messages().get(e.idx).is_some() {
            self.chat_session.attachments.take()
        } else {
            Vec::new()
        };
        let had_pending = !pending.is_empty();
        let changed = match self.chat_session.chat.message_mut(e.idx) {
            Some(m) => {
                let text_changed = chat::mes(m) != new_text;
                if text_changed {
                    chat::set_text(m, &new_text);
                }
                if had_pending {
                    crate::attachment::append_message_attachments(m, pending);
                }
                text_changed || had_pending
            }
            None => false,
        };
        if changed {
            self.save().await;
            self.set_status("message edited", false);
        } else {
            self.set_status("no changes", false);
        }
    }
}
