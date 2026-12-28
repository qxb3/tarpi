//! Operations on the chat as a whole: the `/one-shot` lock, undo, new and
//! deleted chats, regenerate, branches and swipes.

use super::chat;
use super::chatstore;
use super::make_greeting;
use super::App;
use super::ChatState;

impl App {
    /// Is this chat `/one-shot`? Then say that `what` is off and return true.
    pub(super) fn one_shot_blocks(&mut self, what: &str) -> bool {
        if self.chat_session.chat.is_one_shot() {
            self.set_status(
                format!("this chat is one-shot: {} is turned off", what),
                false,
            );
            true
        } else {
            false
        }
    }

    /// In an `/one-shot` chat a reply that is being written can't be stopped
    /// (not with Esc, the Stop button, or by leaving the chat).
    pub(super) fn stop_blocked(&mut self) -> bool {
        if self.is_generating() && self.chat_session.chat.is_one_shot() {
            self.set_status(
                "one-shot chat: a reply that is being written can't be stopped \u{2014} wait for it to finish",
                false,
            );
            true
        } else {
            false
        }
    }

    /// `/one-shot`: lock this chat file as it is (no editing, undo, regenerate,
    /// swipes or branches). Asks for the command a second time to confirm.
    pub(super) async fn one_shot(&mut self) {
        if self.chat_session.chat.is_one_shot() {
            self.set_status("this chat is already one-shot", false);
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            self.set_status("finish what you are doing first, then /one-shot", false);
            return;
        }
        if !self.chat_session.one_shot_armed {
            self.chat_session.one_shot_armed = true;
            self.set_status(
                "this chat will lose editing, undo, regen, swipes and branches for good \u{2014} type /one-shot again to confirm",
                true,
            );
            return;
        }
        self.chat_session.one_shot_armed = false;
        self.chat_session.chat.set_one_shot();
        self.save().await;
        self.set_status("this chat is now one-shot", false);
    }

    /// `/undo [n]`: delete the last `n` messages (default 1). A branched chat
    /// always keeps its first message; otherwise `n` is capped at what exists.
    pub(super) async fn undo(&mut self, count: usize) {
        if self.one_shot_blocks("undo") {
            return;
        }
        if self.chat_session.editing.is_some() {
            return;
        }
        if self.is_generating() {
            let stop = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(format!("stop the generation first ({stop})"), false);
            return;
        }
        // Turn-local tool rows are display-only: drop them before counting
        // so undo acts on the saved conversation.
        self.chat_session.chat.remove_tool_traces();
        let branched = !self.chat_session.chat.messages().is_empty()
            && chat::branch_pos(&self.chat_session.chat.messages()[0]).is_some();
        let available = self
            .chat_session
            .chat
            .messages()
            .len()
            .saturating_sub(usize::from(branched));
        if available == 0 {
            if branched {
                self.set_status(
                    "this is the first message of a branched chat \u{2014} it can't be undone (switch branch instead)",
                    false,
                );
            }
            return;
        }
        let len = self.chat_session.chat.messages().len();
        let n = count.min(available);
        let min_keep = usize::from(branched);
        let keep = chat::tool_safe_keep(self.chat_session.chat.messages(), len - n)
            .max(min_keep)
            .min(len);
        let removed = len - keep;
        self.chat_session.chat.truncate_messages(keep);
        self.chat_session.scroll = 0;
        self.save().await;
        let msg = if removed == 1 {
            if count > 1 {
                "deleted the last message (that was all there was to undo)".to_string()
            } else {
                "deleted the last message".to_string()
            }
        } else if removed < count {
            format!(
                "deleted the last {} messages (that was all there was to undo)",
                removed
            )
        } else if removed > count {
            format!(
                "deleted the last {} messages (a tool call and its results stay together)",
                removed
            )
        } else {
            format!("deleted the last {} messages", removed)
        };
        self.set_status(msg, false);
    }

    pub(super) async fn new_chat(&mut self) {
        if self.is_generating() {
            let stop = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(format!("stop the generation first ({stop})"), false);
            return;
        }
        let ids: Vec<String> =
            match chatstore::list_async(&self.runtime.services, self.chat_session.chat.avatar())
                .await
            {
                Ok(list) => list.iter().map(|c| c.file_id.clone()).collect(),
                Err(_) => vec![self.chat_session.chat.file().to_string()],
            };
        let file = chat::next_chat_name(&self.chat_session.character.name, &ids);
        let mut state = ChatState::new_empty(
            self.chat_session.chat.avatar(),
            self.chat_session.chat.char_name(),
            &file,
        );
        if let Some(g) = make_greeting(
            &self.chat_session.character,
            self.runtime.config.user_name(),
            self.runtime.config.persona_text(),
        ) {
            state.push_message(g);
        }
        self.chat_session.chat = state;
        self.bind_chat_writer();
        self.chat_session.scroll = 0;
        self.save().await;
        self.set_status(
            format!("started new chat: {}", self.chat_session.chat.file()),
            false,
        );
    }

    /// `/newchat` (`/nc`): deletes the chat file right away and
    /// starts a fresh chat.
    pub(super) async fn delete_chat(&mut self) {
        if self.is_generating() {
            let stop = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(format!("stop the generation first ({stop})"), false);
            return;
        }
        let file = self.chat_session.chat.file().to_string();
        match chatstore::delete_async(
            &self.runtime.services,
            self.chat_session.chat.avatar(),
            &file,
        )
        .await
        {
            Ok(()) => {
                self.new_chat().await;
                let now = self.chat_session.chat.file().to_string();
                self.set_status(format!("deleted {}; started new chat {}", file, now), false);
            }
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }

    pub(super) async fn regenerate(&mut self, nudge: Option<String>) {
        if self.one_shot_blocks("regenerate") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            return;
        }
        let Some(last) = self.chat_session.chat.messages().last() else {
            return;
        };
        if chat::is_tool_result(last) || chat::has_tool_calls(last) {
            // The model stopped after a tool round (e.g. the round cap):
            // continue from the recorded calls/results instead of treating
            // the synthetic turn as a swipable reply.
            self.chat_session.next_nudge = nudge;
            self.start_generation_mode_typed(false, false, false, Some("regenerate"))
                .await;
        } else if chat::is_user(last) {
            self.chat_session.next_nudge = nudge;
            self.start_generation_as(false, "regenerate").await;
        } else if self.chat_session.chat.messages().len() < 2 && !chat::is_generated(last) {
            self.set_status(
                "nothing to regenerate yet \u{2014} send a message first (Ctrl+\u{2192} cycles greetings)",
                false,
            );
        } else {
            self.chat_session.next_nudge = nudge;
            self.start_generation_mode_typed(true, false, true, Some("regenerate"))
                .await;
        }
    }

    /// `/deletebranch` (`/db`): delete the branch that is showing and show
    /// the one before it.
    pub(super) async fn delete_branch(&mut self) {
        if self.one_shot_blocks("branching") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            self.set_status("finish what you are doing first, then /deletebranch", false);
            return;
        }
        let Some((cur, total)) = self
            .chat_session
            .chat
            .messages()
            .first()
            .and_then(chat::branch_pos)
        else {
            self.set_status(
                "there is no branch to delete: this chat has no summary branches",
                false,
            );
            return;
        };
        let was = cur + 1;
        let Some((now, left)) = self.chat_session.chat.delete_branch() else {
            return;
        };
        self.chat_session.scroll = 0;
        self.ui.reveal = Some(0);
        let msg = if left >= 2 {
            format!(
                "deleted branch {} of {}; now on summary branch {}/{}",
                was,
                total,
                now + 1,
                left
            )
        } else {
            format!(
                "deleted branch {} of {}; the chat has no more branches",
                was, total
            )
        };
        self.save().await;
        // The full-chat copy `/summarize` kept goes with the branch: the newest
        // one, or all that are left when no branch remains.
        let mut gone: Vec<String> = Vec::new();
        if let Ok(chats) =
            chatstore::list_async(&self.runtime.services, self.chat_session.chat.avatar()).await
        {
            let ids: Vec<String> = chats.iter().map(|c| c.file_id.clone()).collect();
            let mut backups = chat::backups_of(self.chat_session.chat.file(), &ids);
            if left >= 2 {
                backups = backups.into_iter().last().into_iter().collect();
            }
            for name in backups {
                if chatstore::delete_async(
                    &self.runtime.services,
                    self.chat_session.chat.avatar(),
                    &name,
                )
                .await
                .is_ok()
                {
                    gone.push(name);
                }
            }
        }
        let msg = if gone.is_empty() {
            msg
        } else {
            format!("{}; deleted {}", msg, gone.join(", "))
        };
        self.set_status(msg, false);
    }

    /// Show the previous (`dir` < 0) or next summary branch of a summarized
    /// chat, wrapping around: branch 1 is the whole conversation, the others
    /// are summaries. Each keeps its own messages.
    pub(super) async fn switch_branch(&mut self, dir: i32) {
        if self.one_shot_blocks("branching") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            return;
        }
        if !self.chat_session.chat.switch_branch(dir) {
            self.set_status("no summary branches yet: /summarize makes one", false);
            return;
        }
        self.chat_session.scroll = 0;
        self.ui.reveal = Some(0);
        if let Some((cur, total)) = self
            .chat_session
            .chat
            .messages()
            .first()
            .and_then(chat::branch_pos)
        {
            let what = if cur == 0 {
                "the conversation"
            } else {
                "a summary"
            };
            self.set_status(
                format!("summary branch {}/{}: {}", cur + 1, total, what),
                false,
            );
        }
        self.save().await;
    }

    /// `/swipe [nudge]`: write a new swipe of the last reply, keeping the
    /// ones it already has. Left / Right past the last swipe does the same
    /// without a nudge.
    pub(super) async fn swipe_command(&mut self, nudge: Option<String>) {
        if self.one_shot_blocks("swipes") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            return;
        }
        let Some(last) = self.chat_session.chat.messages().last() else {
            return;
        };
        if chat::is_tool_result(last) || chat::has_tool_calls(last) {
            self.set_status(
                "the last message is a tool turn, not a swipable reply",
                true,
            );
            return;
        }
        if chat::is_user(last)
            || (self.chat_session.chat.messages().len() < 2 && !chat::is_generated(last))
        {
            self.set_status(
                "nothing to swipe yet \u{2014} send a message first (Ctrl+\u{2192} cycles greetings)",
                false,
            );
            return;
        }
        if self.chat_session.chat.messages().len() == 1
            && self
                .chat_session
                .chat
                .messages()
                .first()
                .is_some_and(chat::is_summary_branch)
        {
            self.set_summary_no_swipes_status();
            return;
        }
        self.chat_session.next_nudge = nudge;
        self.start_generation_as(true, "swipe").await;
    }

    /// Explain that a summary branch's summary message cannot be swiped, and
    /// point at the keys that switch summary branches instead.
    fn set_summary_no_swipes_status(&mut self) {
        let prev = self
            .chat_session
            .keybinds
            .compact(crate::keybinds::Action::BranchPrev);
        let next = self
            .chat_session
            .keybinds
            .compact(crate::keybinds::Action::BranchNext);
        self.set_status(
            format!("the summary has no swipes \u{2014} {prev} / {next} switches summary branch"),
            false,
        );
    }

    /// Flip the swipes of message `idx`. The last message keeps the normal
    /// Left/Right behavior (including generating a new swipe at the end);
    /// earlier messages cycle through their saved swipes in place.
    pub(super) async fn swipe_message(&mut self, idx: usize, dir: i32) {
        let len = self.chat_session.chat.messages().len();
        if idx + 1 == len {
            self.swipe(dir).await;
            return;
        }
        if self.one_shot_blocks("swipes") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() || idx >= len {
            return;
        }
        let Some(m) = self.chat_session.chat.message_mut(idx) else {
            return;
        };
        if chat::is_user(m)
            || chat::is_system(m)
            || chat::is_tool_result(m)
            || chat::has_tool_calls(m)
        {
            return;
        }
        let (cur, total) = chat::swipe_pos(m).unwrap_or((0, 1));
        if total <= 1 {
            return;
        }
        let next = if dir < 0 {
            (cur + total - 1) % total
        } else {
            (cur + 1) % total
        };
        chat::set_swipe(m, next);
        self.save().await;
    }

    /// Left / Right (empty input box): browse swipes of the last reply (or, while the greeting is the only message, the alternate greetings); going past the
    /// last one generates a new swipe (like the web UI).
    pub(super) async fn swipe(&mut self, dir: i32) {
        if self.one_shot_blocks("swipes") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            return;
        }
        let len = self.chat_session.chat.messages().len();
        let Some(m) = self.chat_session.chat.last_message_mut() else {
            return;
        };
        if chat::is_user(m) || chat::is_tool_result(m) || chat::has_tool_calls(m) {
            return;
        }
        let (cur, total) = chat::swipe_pos(m).unwrap_or((0, 1));
        if len == 1 && total > 1 && !chat::is_generated(m) {
            // Only the greeting so far: browse the alternate greetings,
            // wrapping around at both ends.
            let next = if dir < 0 {
                (cur + total - 1) % total
            } else {
                (cur + 1) % total
            };
            chat::set_swipe(m, next);
            self.set_status(format!("greeting {}/{}", next + 1, total), false);
            self.save().await;
            return;
        }
        if dir < 0 {
            if cur > 0 {
                chat::set_swipe(m, cur - 1);
                self.save().await;
            } else if chat::is_summary_branch(m) {
                self.set_summary_no_swipes_status();
            }
        } else if cur + 1 < total {
            chat::set_swipe(m, cur + 1);
            self.save().await;
        } else if chat::is_summary_branch(m) {
            self.set_summary_no_swipes_status();
        } else if len >= 2 || chat::is_generated(m) {
            self.start_generation_as(true, "swipe").await;
        } else {
            self.set_status("no more greetings", false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use serde_json::json;

    fn summary_app() -> App {
        let messages = vec![
            chat::user_message("User", "Hello"),
            chat::assistant_message("Al", "Hi", "m", "t", "t"),
        ];
        let branched = chat::with_summary_branch(&messages, "Al", "THE SUMMARY", "m", "t", "t");
        let state = ChatState::from_parts(
            "Al.png",
            "Al",
            "Al01",
            chat::ChatMetadata::from(json!({})),
            branched,
        );
        App::for_test(
            json!({}),
            Character {
                name: "Al".into(),
                avatar: "Al.png".into(),
                ..Character::default()
            },
            state,
        )
    }

    #[tokio::test]
    async fn summary_message_is_not_swiped_into_a_generation() {
        let mut a = summary_app();
        a.swipe(1).await;
        assert_eq!(a.chat_session.chat.messages().len(), 1);
        assert_eq!(chat::mes(&a.chat_session.chat.messages()[0]), "THE SUMMARY");
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("summary has no swipes"), "{status}");

        let mut a = summary_app();
        a.swipe_command(None).await;
        assert_eq!(a.chat_session.chat.messages().len(), 1);
        assert_eq!(chat::mes(&a.chat_session.chat.messages()[0]), "THE SUMMARY");
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("summary has no swipes"), "{status}");
    }

    #[tokio::test]
    async fn undo_respects_the_branch_root_and_caps_the_count() {
        let mut a = summary_app();
        // The summary branch has one message; a branched chat protects its first.
        a.undo(5).await;
        assert_eq!(a.chat_session.chat.messages().len(), 1);
        assert!(chat::is_summary_branch(
            a.chat_session.chat.messages().first().unwrap()
        ));
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(
            status.contains("first message of a branched chat"),
            "{status}"
        );
    }

    #[tokio::test]
    async fn undo_preserves_previous_message_swipes() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-undo-swipes-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut old = chat::assistant_message("Al", "old", "m", "t", "t");
        chat::add_swipe(&mut old, "old 2", "m", "t", "t");
        chat::set_swipe(&mut old, 0);
        let state = ChatState::from_parts(
            "Al.png",
            "Al",
            "Al01",
            chat::ChatMetadata::from(json!({})),
            vec![
                old,
                chat::user_message("User", "next"),
                chat::assistant_message("Al", "newer", "m", "t", "t"),
            ],
        );
        let mut a = App::for_test(
            json!({}),
            Character {
                name: "Al".into(),
                avatar: "Al.png".into(),
                ..Character::default()
            },
            state,
        );
        a.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir.clone()));
        let path =
            crate::chatstore::path_for_in(&a.runtime.services.root(), "Al.png", "Al01").unwrap();
        a.runtime.chat_writer = a.runtime.services.writer_for(&path);
        // An older message can be flipped directly while newer ones exist.
        a.swipe_message(0, 1).await;
        assert_eq!(chat::mes(&a.chat_session.chat.messages()[0]), "old 2");
        assert_eq!(
            chat::swipe_pos(&a.chat_session.chat.messages()[0]),
            Some((1, 2))
        );
        // Undoing newer messages keeps the older reply and its swipes, on
        // disk too.
        a.undo(2).await;
        let last = a.chat_session.chat.messages().last().unwrap();
        assert_eq!(chat::mes(last), "old 2");
        assert_eq!(chat::swipe_pos(last), Some((1, 2)));
        let lines = crate::chatstore::load_async(&a.runtime.services, "Al.png", "Al01")
            .await
            .unwrap();
        let reloaded = ChatState::from_lines("Al.png", "Al", "Al01", lines);
        let reloaded_last = reloaded.messages().last().unwrap();
        assert_eq!(chat::mes(reloaded_last), "old 2");
        assert_eq!(chat::swipe_pos(reloaded_last), Some((1, 2)));
        // The undo-restored last reply still cycles through both swipes.
        a.swipe(-1).await;
        let last = a.chat_session.chat.messages().last().unwrap();
        assert_eq!(chat::mes(last), "old");
        assert_eq!(chat::swipe_pos(last), Some((0, 2)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
