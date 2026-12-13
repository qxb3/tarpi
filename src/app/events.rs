//! Terminal events: the entry point `on_event` and the keyboard handler
//! `on_key` (mouse and touch live in `mouse`).

use super::*;

/// `<leader>y`: put `text` on the system clipboard; the status-line message
/// and whether it is an error.
pub fn copy_to_clipboard(text: &str) -> (String, bool) {
    let n = text.chars().count();
    match crate::clipboard::copy(text) {
        Ok(how) => (format!("yanked {} chars to the clipboard ({})", n, how), false),
        Err(e) => (e, true),
    }
}

impl App {
    pub async fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Paste(s) => {
                if let Some(c) = self.card_modal.as_mut() {
                    c.paste(&s);
                    c.follow = true;
                    return;
                }
                if let Some(g) = self.greet_edit.as_mut() {
                    let text = s.replace("\r\n", "\n").replace('\r', "\n");
                    g.edit.input.paste_text(&text);
                    return;
                }
                if self.picker.is_some()
                    || self.pos_edit.is_some()
                    || self.preset_screen.is_some()
                    || self.prompt_view.is_some()
                    || self.import_ask.is_some()
                    || self.lore_ask.is_some()
                    || self.greet_ask.is_some()
                {
                    return;
                }
                self.input_scroll = None;
                self.hist_pos = None;
                if self.input.mode == Mode::Command {
                    self.input.command_paste(&s);
                } else {
                    self.input.paste_text(&s);
                }
                self.scroll = 0;
            }
            Event::Mouse(m) => self.on_mouse(m).await,
            _ => {}
        }
    }

    /// Without vim mode, Up / Down move the cursor in a multi-line draft like
    /// in any text box; with one line they scroll the chat.
    pub(super) fn text_nav(&self) -> bool {
        !self.vim && self.input_rows.0 > 1
    }

    pub(super) async fn on_key(&mut self, k: KeyEvent) {
        // Typing or moving the cursor brings the box back to the cursor.
        self.input_scroll = None;
        // The path menu only lives while the box holds an `/import` path.
        if self.path_open && crate::pathcomp::typed_arg(&self.input.text).is_none() {
            self.path_open = false;
        }
        if let Some(a) = self.import_ask.as_mut() {
            let act = a.handle_key(k);
            self.import_ask_action(act);
            return;
        }
        if let Some(a) = self.lore_ask.as_mut() {
            let act = a.handle_key(k);
            self.lore_ask_action(act);
            return;
        }
        if let Some(a) = self.greet_ask.as_mut() {
            let act = a.handle_key(k);
            self.greet_ask_action(act).await;
            return;
        }
        if let Some(g) = self.greet_edit.as_mut() {
            let act = g.handle_key(k);
            self.greet_edit_action(act).await;
            return;
        }
        if self.image_modal.is_some() {
            // Any key closes the picture.
            self.image_modal = None;
            return;
        }
        if self.card_modal.is_some() {
            self.on_card_key(k).await;
            return;
        }
        if let Some(e) = self.pos_edit.as_mut() {
            let act = e.handle_key(k);
            self.pos_action(act).await;
            return;
        }
        if self.preset_screen.is_some() {
            self.preset_screen_key(k).await;
            return;
        }
        // `/preset` extra keys (blocks / variables / lint / import), taken
        // before the picker's own handling of those letters.
        let preset_extra: Option<char> = match self.picker.as_ref() {
            Some((kind, p))
                if *kind == PickKind::Presets
                    && p.confirm.is_none()
                    && !k.modifiers.contains(KeyModifiers::CONTROL)
                    && !k.modifiers.contains(KeyModifiers::ALT) =>
            {
                match k.code {
                    KeyCode::Char(ch) if matches!(ch, 'b' | 'v' | 'l' | 'i') => Some(ch),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(ch) = preset_extra {
            self.preset_picker_extra(ch).await;
            return;
        }
        if let Some((_, p)) = self.picker.as_mut() {
            let act = p.handle_key(k);
            self.picker_action(act).await;
            return;
        }
        if self.prompt_view.is_some() {
            self.prompt_key(k);
            return;
        }
        if self.show_help {
            // The help window scrolls; any other key closes it.
            let page = self.help_page.max(1);
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.help_scroll = self.help_scroll.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.help_scroll = self.help_scroll.saturating_add(1)
                }
                KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(page),
                KeyCode::PageDown | KeyCode::Char(' ') => {
                    self.help_scroll = self.help_scroll.saturating_add(page)
                }
                KeyCode::Home | KeyCode::Char('g') => self.help_scroll = 0,
                KeyCode::End | KeyCode::Char('G') => self.help_scroll = usize::MAX,
                _ => {
                    self.show_help = false;
                    self.help_scroll = 0;
                }
            }
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.viewport_h.saturating_sub(2).max(1);

        // COMMAND mode (`:` command line): keys edit the command, Enter runs
        // it, Esc / Backspace on an empty line leaves.
        if self.input.mode == Mode::Command {
            match k.code {
                KeyCode::Char('c') if ctrl => self.quit().await,
                KeyCode::Char('u') if ctrl => self.input.command_clear(),
                KeyCode::Char('w') if ctrl => self.input.command_delete_word(),
                KeyCode::Char(c) if !ctrl && !alt => self.input.command_push(c),
                KeyCode::Backspace => self.input.command_backspace(),
                KeyCode::Esc => self.input.cancel_command(),
                KeyCode::Enter => {
                    match self.input.run_command() {
                        Ok(msg) if msg.is_empty() => {}
                        Ok(msg) => self.set_status(msg, false),
                        Err(msg) => self.set_status(msg, true),
                    }
                    // `:w` = Ctrl+S.
                    let _ = self.input.take_quit_req();
                    if self.input.take_write_req() {
                        self.commit_edit_to_card().await;
                    }
                }
                _ => {}
            }
            return;
        }

        // Esc / Ctrl+C with a menu above the box open only hide the menu.
        if self.hide_menu_key(&k) {
            return;
        }
        // The path menu of `/import`: Tab opens it, then Tab / arrows / Enter
        // fill paths in. Before the spelling menu, which also uses Tab.
        if self.path_key(&k) {
            return;
        }
        // The spelling menu above the box (Tab opens it on a misspelled word).
        if self.spell_key(&k) {
            return;
        }
        // Up / Down on a bare `/` walk through the commands run before.
        if self.history_key(&k) {
            return;
        }
        // The `/command` menu above the box: Tab / arrows fill commands in.
        if self.completion_key(&k) {
            return;
        }
        self.comp = Comp::default();

        // Ctrl+U / Ctrl+D in NORMAL / VISUAL mode: half a box up / down.
        if ctrl
            && !alt
            && matches!(self.input.mode, Mode::Normal | Mode::Visual)
            && matches!(k.code, KeyCode::Char('u') | KeyCode::Char('d'))
        {
            let dir = if k.code == KeyCode::Char('u') { -1 } else { 1 };
            let half = (self.input_rows.1 / 2).max(1);
            self.input.move_rows(dir, half, self.input_w);
            return;
        }

        // NORMAL / VISUAL mode (vim): letters are commands. Enter sends in
        // NORMAL mode; Shift+Enter writes a new line at the cursor in both.
        if matches!(self.input.mode, Mode::Normal | Mode::Visual) && !ctrl && !alt {
            match k.code {
                KeyCode::Char(c) => {
                    self.input.normal_key(c, self.input_w);
                    if let Some(text) = self.input.take_clipboard() {
                        let (msg, err) = copy_to_clipboard(&text);
                        self.set_status(msg, err);
                    }
                    return;
                }
                KeyCode::Enter if k.modifiers.contains(KeyModifiers::SHIFT) => {
                    // Same as in INSERT mode: the new line never sends.
                    self.input.insert_char('\n');
                    self.scroll = 0;
                    self.input.clamp_normal();
                    return;
                }
                KeyCode::Enter if self.input.mode == Mode::Normal => {
                    self.submit().await;
                    return;
                }
                KeyCode::Enter => return,
                _ => {}
            }
        }

        match k.code {
            KeyCode::Char('c') if ctrl => self.quit().await,
            KeyCode::Char('d') if ctrl => {
                if self.input.is_empty() {
                    self.quit().await;
                } else {
                    self.input.delete();
                }
            }
            KeyCode::Char('p') if ctrl => self.edit_last(false),
            KeyCode::Char('o') if ctrl => self.edit_last(true),
            KeyCode::Char('s') if ctrl => self.commit_edit_to_card().await,
            KeyCode::Char('r') if ctrl => self.regenerate(None).await,
            KeyCode::Char('k') if ctrl => self.continue_message().await,
            KeyCode::Char('a') if ctrl => self.input.home(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('u') if ctrl => {
                self.hist_pos = None;
                self.input.clear_undoable()
            }
            KeyCode::Char('w') if ctrl => {
                self.hist_pos = None;
                self.input.delete_word_back()
            }
            // Plain Left / Right browse swipes while the box has no draft and no
            // message is being edited; otherwise they move the text cursor.
            KeyCode::Left if ctrl && !alt && self.input.is_empty() && self.editing.is_none() => {
                self.switch_branch(-1).await
            }
            KeyCode::Right if ctrl && !alt && self.input.is_empty() && self.editing.is_none() => {
                self.switch_branch(1).await
            }
            KeyCode::Left if !ctrl && !alt && self.input.is_empty() && self.editing.is_none() => {
                self.swipe(-1).await
            }
            KeyCode::Right if !ctrl && !alt && self.input.is_empty() && self.editing.is_none() => {
                self.swipe(1).await
            }
            KeyCode::Esc => {
                if self.input.mode == Mode::Visual {
                    // First Esc only leaves VISUAL mode.
                    self.input.exit_visual();
                } else {
                    self.input.cancel_pending();
                    if self.editing.is_some() {
                        self.cancel_edit();
                    } else if self.is_generating() && !self.stop_blocked() {
                        self.cancel_generation().await;
                    }
                }
            }
            KeyCode::F(1) => self.show_help = true,
            KeyCode::Enter => {
                // Enter sends (or saves an edit). Shift+Enter never does: it
                // writes a new line in every mode (NORMAL / VISUAL above).
                let shift = k.modifiers.contains(KeyModifiers::SHIFT);
                if shift && !ctrl && !alt {
                    self.hist_pos = None;
                    self.input.insert_char('\n');
                    self.scroll = 0;
                } else {
                    self.submit().await;
                }
            }
            KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
                // The NORMAL-mode keys (default `qq`, typed quickly) leave INSERT mode.
                // Typing ends any history walk at once (not lazily on the
                // next Up/Down), so no stale walk state lingers.
                self.hist_pos = None;
                self.input.type_char(c);
                self.scroll = 0;
            }
            KeyCode::Backspace => {
                self.hist_pos = None;
                self.input.backspace()
            }
            KeyCode::Delete => {
                self.hist_pos = None;
                self.input.delete()
            }
            KeyCode::Left if alt && !ctrl => self.input.word_left(self.input_w),
            KeyCode::Right if alt && !ctrl => self.input.word_right(self.input_w),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up
                if self.editing.is_some()
                    || self.text_nav()
                    || matches!(self.input.mode, Mode::Normal | Mode::Visual) =>
            {
                self.input.cursor =
                    ui::vertical_target(&self.input.text, self.input.cursor, self.input_w, -1);
                self.input.clamp_normal();
            }
            KeyCode::Down
                if self.editing.is_some()
                    || self.text_nav()
                    || matches!(self.input.mode, Mode::Normal | Mode::Visual) =>
            {
                self.input.cursor =
                    ui::vertical_target(&self.input.text, self.input.cursor, self.input_w, 1);
                self.input.clamp_normal();
            }
            // Up / Down no longer scroll the chat (PgUp / PgDn and the wheel
            // still do): in INSERT they walk the history (see `history_key`,
            // handled above), and otherwise they move the draft cursor, as
            // in the arms above.
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(page),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(page),
            _ => {}
        }
        self.input.clamp_normal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatState;
    use crate::character::Character;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn app() -> App {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let chat = ChatState {
            avatar: String::new(),
            char_name: String::new(),
            file: String::new(),
            header: serde_json::json!({}),
            messages: Vec::new(),
        };
        App::new(serde_json::json!({}), Character::default(), chat, tx, 4.0)
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_insert_mode() {
        let mut a = app();
        a.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert_eq!(a.input.text, "ab\n");
        assert_eq!(a.input.cursor, 3);
    }

    #[tokio::test]
    async fn plain_enter_never_adds_a_new_line() {
        let mut a = app();
        a.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(!a.input.text.contains('\n'));
    }

    #[tokio::test]
    async fn ctrl_j_no_longer_adds_a_new_line() {
        let mut a = app();
        a.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)).await;
        assert_eq!(a.input.text, "ab");
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_normal_mode() {
        let mut a = app();
        a.input.insert_str("ab");
        a.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert_eq!(a.input.text, "a\nb");
        assert_eq!(a.input.mode, Mode::Normal);
    }

    #[tokio::test]
    async fn down_moves_the_cursor_in_vim_normal_mode() {
        let mut a = app();
        a.input.configure(true, vec!['q', 'q']);
        a.input.insert_str("aa\nbb\ncc");
        a.input.enter_normal();
        a.input.cursor = 0;
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)).await;
        assert_eq!(a.input.cursor, 3);
    }

    #[tokio::test]
    async fn down_reaches_the_empty_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.input.configure(true, vec!['q', 'q']);
        a.input.insert_str("aa\nbb\n");
        a.input.enter_normal();
        a.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)).await;
        assert_eq!(a.input.cursor, 6, "the empty last line is reachable");
    }

    #[tokio::test]
    async fn j_reaches_the_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.input.configure(true, vec!['q', 'q']);
        a.input.insert_str("aa\nbb\ncc");
        a.input.enter_normal();
        a.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)).await;
        assert_eq!(a.input.cursor, 6);
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_while_editing_a_message() {
        let mut a = app();
        a.chat.messages.push(serde_json::json!({"mes": "hello", "is_user": false}));
        a.begin_edit(0);
        assert!(a.editing.is_some());
        assert_eq!(a.input.mode, Mode::Insert);
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert!(a.editing.is_some(), "Shift+Enter saved the edit");
        assert_eq!(a.input.text, "hello\n");
    }

    fn pending_with(chunks: &[(&str, usize)]) -> Pending {
        let mut p = Pending {
            text: String::new(),
            shown: 0,
            queue: std::collections::VecDeque::new(),
            credit: 0.0,
            shown_at: Instant::now(),
            replace_last: false,
            reset: false,
            started: String::new(),
            continue_from: None,
            summary: false,
            impersonate: false,
            reasoning: String::new(),
            end: None,
        };
        for (text, tokens) in chunks {
            p.push_chunk(text, *tokens);
        }
        p
    }

    #[tokio::test]
    async fn a_finished_stream_drains_at_streaming_speed_before_the_reply_lands() {
        let mut a = app();
        a.settings = serde_json::json!({"power_user": {"streaming_speed": 9999}});
        a.pending = Some(pending_with(&[("hello ", 1), ("world", 1)]));
        let before = a.chat.messages.len();
        // The stream is over, but two tokens are still undrawn: the reply
        // must not land whole yet.
        a.on_gen_event((a.gen_id, GenEvent::Done)).await;
        assert!(a.pending.is_some(), "reply finished while tokens were still undrawn");
        assert_eq!(a.chat.messages.len(), before);
        // Ticks draw the rest out; only then does the reply complete.
        for _ in 0..100 {
            if a.pending.is_none() {
                break;
            }
            a.on_tick().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(a.pending.is_none(), "drained reply never finished");
        let last = a.chat.messages.last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hello world");
    }

    #[tokio::test]
    async fn a_finished_stream_with_nothing_queued_finishes_at_once() {
        let mut a = app();
        a.settings = serde_json::json!({"power_user": {"streaming_speed": 5}});
        let mut p = pending_with(&[("hi", 1)]);
        p.reveal(0, Instant::now()); // shown, queue empty
        a.pending = Some(p);
        a.on_gen_event((a.gen_id, GenEvent::Done)).await;
        assert!(a.pending.is_none(), "nothing queued: no reason to wait");
        let last = a.chat.messages.last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hi");
    }

    #[tokio::test]
    async fn shift_enter_keeps_an_edit_open_in_normal_mode() {
        let mut a = app();
        a.chat.messages.push(serde_json::json!({"mes": "hello", "is_user": false}));
        a.begin_edit(0);
        a.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert!(a.editing.is_some(), "Shift+Enter saved the edit in NORMAL mode");
        assert_eq!(a.input.text, "hell\no");
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// An app whose history is in memory only (populated directly, no
    /// sending: that would reload the real API connection and generate).
    fn app_with_msg_hist() -> App {
        let mut a = app();
        a.hist = crate::history::History::at(None);
        a.hist.add("first message");
        a.hist.add("second message");
        a
    }

    #[tokio::test]
    async fn up_down_walk_the_sent_messages() {
        let mut a = app_with_msg_hist();
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "second message");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "first message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.input.text, "second message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.input.text, "", "Down past the newest puts the draft back");
        assert_eq!(a.scroll, 0, "Up/Down walk the history, they do not scroll");
    }

    #[tokio::test]
    async fn a_message_walk_restores_the_draft_it_replaced() {
        let mut a = app_with_msg_hist();
        a.input.insert_str("partial thought");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "second message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.input.text, "partial thought");
    }

    #[tokio::test]
    async fn a_multiline_draft_is_not_stolen_by_the_history() {
        let mut a = app_with_msg_hist();
        a.input.insert_str("one\ntwo");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "one\ntwo");
        assert!(a.hist_pos.is_none());
    }

    #[tokio::test]
    async fn up_down_do_not_scroll_without_a_history_walk() {
        let mut a = app_with_msg_hist();
        a.hist = crate::history::History::at(None);
        a.scroll = 5;
        a.on_key(key(KeyCode::Up)).await;
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.scroll, 5, "Up/Down no longer scroll the chat");
    }

    #[tokio::test]
    async fn a_run_command_is_recorded_and_walked_back() {
        let mut a = app();
        a.hist = crate::history::History::at(None);
        a.input.insert_str("/help");
        a.on_key(key(KeyCode::Enter)).await;
        assert_eq!(a.hist.len(), 1, "the run command was not recorded");
        assert_eq!(a.hist.get(0).map(|s| s.as_str()), Some("/help"));
        a.show_help = false;
        // Up on the empty box brings the command back...
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "/help");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.input.text, "");
        // ...and so does Up on a bare `/`.
        a.input.insert_str("/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "/help");
    }

    #[tokio::test]
    async fn commands_recallable_after_a_message_walk() {
        let mut a = app_with_msg_hist();
        a.hist.add("/chats");
        // Walk the history first (leaves hist_pos set): the command is the
        // newest entry overall, the messages before it.
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "/chats");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "second message");
        // Back to an empty box, type a slash like a user would, press Up.
        a.input.clear();
        a.on_key(key(KeyCode::Char('/'))).await;
        assert_eq!(a.input.text, "/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "/chats", "bare / + Up should recall the command");
    }

    #[tokio::test]
    async fn the_command_walk_from_a_bare_slash_still_works() {
        let mut a = app();
        a.hist = crate::history::History::at(None);
        a.hist.add("/chats");
        a.input.insert_str("/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.input.text, "/chats");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.input.text, "/");
    }
}
