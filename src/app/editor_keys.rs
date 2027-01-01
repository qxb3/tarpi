//! Keyboard handling for the chat input and editor when no modal is on top.

use super::{cmds, App, Comp, Effect, KeyCode, KeyEvent, KeyModifiers, Mode};
use crate::keybinds::Action;

impl App {
    pub(super) async fn on_editor_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.ui.layout.viewport_h.saturating_sub(2).max(1);
        let mode = self.chat_session.input.mode;

        // Ctrl+V: paste clipboard text, file paths or an image into the box
        // (the terminal's own paste still arrives as a bracketed Paste event).
        if self.is_key(Action::PasteClipboard, &k) {
            self.request_clipboard_paste();
            return;
        }

        // COMMAND mode (`:` command line): keys edit the command, Enter runs
        // it, Esc / Backspace on an empty line leaves.
        if mode == Mode::Command {
            let run = self.is_key(Action::Send, &k);
            if self.is_key(Action::QuitOrClear, &k) {
                if self.chat_session.input.command_is_empty() {
                    self.quit().await;
                } else {
                    self.chat_session.input.command_clear();
                }
            } else if self.is_key(Action::ClearLine, &k) {
                self.chat_session.input.command_clear();
            } else if self.is_key(Action::DeleteWord, &k) {
                self.chat_session.input.command_delete_word();
            } else if self.is_key(Action::Backspace, &k) {
                self.chat_session.input.command_backspace();
            } else if self.is_key(Action::Stop, &k) {
                self.chat_session.input.cancel_command();
            } else if run {
                match self.chat_session.input.run_command() {
                    Ok(msg) if msg.is_empty() => {}
                    Ok(msg) => self.set_status(msg, false),
                    Err(msg) => self.set_status(msg, true),
                }
                // `:w` = Ctrl+S.
                let _ = self.chat_session.input.take_quit_req();
                if self.chat_session.input.take_write_req() {
                    self.commit_edit_to_card().await;
                }
                if let Some(force) = self.chat_session.input.take_quit_only_req() {
                    if let Some(e) = self.chat_session.editing.as_ref() {
                        let dirty = self
                            .chat_session
                            .chat
                            .messages()
                            .get(e.idx)
                            .is_some_and(|m| crate::chat::mes(m) != self.chat_session.input.text);
                        if force || !dirty {
                            self.cancel_edit();
                        } else {
                            self.set_status(
                                "E37: No write since last change (add ! to override)",
                                true,
                            );
                        }
                    } else if force {
                        // No edit open: `:q!` throws the unsent draft away.
                        self.chat_session.input.clear();
                        self.scroll_to_bottom();
                    } else if !self.chat_session.input.is_empty() {
                        self.set_status(
                            "E37: No write since last change (add ! to override)",
                            true,
                        );
                    }
                }
            } else if let KeyCode::Char(c) = k.code {
                if !ctrl && !alt {
                    self.chat_session.input.command_push(c);
                }
            }
            return;
        }

        // Esc / Ctrl+C with a menu above the box open only hide the menu.
        if self.hide_menu_key(&k) {
            return;
        }
        // The path menu of `/import`: Tab opens it, then the menu keys fill
        // paths in. Before the spelling menu, which also uses completion.
        if self.path_key(&k) {
            return;
        }
        // The spelling menu above the box.
        if self.spell_key(&k) {
            return;
        }
        // Up / Down on a bare `/` walk through the commands run before.
        if self.history_key(&k) {
            return;
        }
        // The `/command` menu above the box.
        if self.completion_key(&k) {
            return;
        }
        self.chat_session.comp = Comp::default();

        // Ctrl+U / Ctrl+D in NORMAL / VISUAL mode: half a box up / down.
        if matches!(mode, Mode::Normal | Mode::Visual) {
            if self.is_key(Action::HalfPageUp, &k) {
                let half = (self.ui.layout.input_rows.1 / 2).max(1);
                self.chat_session
                    .input
                    .move_rows(-1, half, self.ui.layout.input_w);
                self.chat_session.input.clamp_normal();
                return;
            }
            if self.is_key(Action::HalfPageDown, &k) {
                let half = (self.ui.layout.input_rows.1 / 2).max(1);
                self.chat_session
                    .input
                    .move_rows(1, half, self.ui.layout.input_w);
                self.chat_session.input.clamp_normal();
                return;
            }
        }

        // The configured chat/editing actions.
        if self.is_key(Action::Newline, &k) {
            self.chat_session.hist.clear_pos();
            self.chat_session.input.insert_char('\n');
            self.scroll_to_bottom();
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::Send, &k) {
            if mode == Mode::Visual {
                return;
            }
            self.chat_session.hist.clear_pos();
            self.submit().await;
            return;
        }
        if self.is_key(Action::Stop, &k) {
            if mode == Mode::Visual {
                // First Esc only leaves VISUAL mode.
                self.chat_session.input.exit_visual();
            } else {
                self.chat_session.input.cancel_pending();
                if self.chat_session.editing.is_some() {
                    self.cancel_edit();
                } else if self.is_generating() && !self.stop_blocked() {
                    self.cancel_generation().await;
                }
            }
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::QuitOrClear, &k) {
            if self.chat_session.input.text.is_empty() {
                self.quit().await;
            } else {
                // Clear the draft like Ctrl+U (undoable) instead of
                // quitting tarpi; an empty box still quits.
                self.chat_session.hist.clear_pos();
                self.chat_session.input.clear_undoable();
                self.scroll_to_bottom();
            }
            return;
        }
        if self.is_key(Action::DeleteOrQuit, &k) {
            if self.chat_session.input.is_empty() {
                self.quit().await;
            } else {
                self.chat_session.hist.clear_pos();
                self.chat_session.input.delete();
                self.scroll_to_bottom();
            }
            return;
        }
        if self.is_key(Action::Continue, &k) {
            self.continue_message().await;
            return;
        }
        if self.is_key(Action::Regenerate, &k) {
            self.regenerate(None).await;
            return;
        }
        if self.is_key(Action::CycleReplyMode, &k) {
            if self.chat_session.editing.is_none() {
                self.cycle_reply_mode();
            }
            return;
        }
        if self.is_key(Action::EditLast, &k) {
            self.edit_last(false);
            return;
        }
        if self.is_key(Action::EditUser, &k) {
            self.edit_last(true);
            return;
        }
        if self.is_key(Action::SaveCard, &k) {
            self.commit_edit_to_card().await;
            return;
        }
        if self.is_key(Action::Help, &k) {
            self.ui.windows.set_show_help(true);
            return;
        }
        // Swipe / branch browsing only while the box is empty.
        if self.chat_session.input.is_empty() && self.chat_session.editing.is_none() {
            if self.is_key(Action::BranchPrev, &k) {
                self.switch_branch(-1).await;
                return;
            }
            if self.is_key(Action::BranchNext, &k) {
                self.switch_branch(1).await;
                return;
            }
            if self.is_key(Action::SwipePrev, &k) {
                self.swipe(-1).await;
                return;
            }
            if self.is_key(Action::SwipeNext, &k) {
                self.swipe(1).await;
                return;
            }
        }
        if self.is_key(Action::LineStart, &k) {
            self.chat_session.input.home();
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::LineEnd, &k) {
            self.chat_session.input.end();
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::WordLeft, &k) {
            self.chat_session.input.word_left(self.ui.layout.input_w);
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::WordRight, &k) {
            self.chat_session.input.word_right(self.ui.layout.input_w);
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::ClearLine, &k) {
            self.chat_session.hist.clear_pos();
            self.chat_session.input.clear_undoable();
            self.scroll_to_bottom();
            return;
        }
        if self.is_key(Action::DeleteWord, &k) {
            self.chat_session.hist.clear_pos();
            self.chat_session.input.delete_word_back();
            self.scroll_to_bottom();
            return;
        }
        if self.is_key(Action::CursorLeft, &k) {
            self.chat_session.input.left();
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::CursorRight, &k) {
            self.chat_session.input.right();
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::CursorUp, &k)
            && (self.chat_session.editing.is_some()
                || self.text_nav()
                || matches!(mode, Mode::Normal | Mode::Visual))
        {
            self.chat_session
                .input
                .move_vertical(-1, self.ui.layout.input_w);
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::CursorDown, &k)
            && (self.chat_session.editing.is_some()
                || self.text_nav()
                || matches!(mode, Mode::Normal | Mode::Visual))
        {
            self.chat_session
                .input
                .move_vertical(1, self.ui.layout.input_w);
            self.chat_session.input.clamp_normal();
            return;
        }
        if self.is_key(Action::Backspace, &k) {
            if self.chat_session.input.text.is_empty()
                && self.chat_session.editing.is_none()
            {
                if let Some(att) = self.chat_session.attachments.pop() {
                    self.set_status(
                        format!("removed {} {}", att.kind_label(), att.name()),
                        false,
                    );
                    return;
                }
            }
            self.chat_session.hist.clear_pos();
            self.chat_session.input.backspace();
            self.scroll_to_bottom();
            return;
        }
        if self.is_key(Action::Delete, &k) {
            self.chat_session.hist.clear_pos();
            self.chat_session.input.delete();
            self.scroll_to_bottom();
            return;
        }
        if self.is_key(Action::PageUp, &k) {
            self.chat_session.scroll = self.chat_session.scroll.saturating_add(page);
            return;
        }
        if self.is_key(Action::PageDown, &k) {
            self.chat_session.scroll = self.chat_session.scroll.saturating_sub(page);
            return;
        }

        // NORMAL / VISUAL mode (vim): letters are commands.
        if matches!(mode, Mode::Normal | Mode::Visual) && !ctrl && !alt {
            if let KeyCode::Char(c) = k.code {
                let before = self.chat_session.input.text.clone();
                self.chat_session
                    .input
                    .normal_key(c, self.ui.layout.input_w);
                // Editing (or dropping into INSERT) engages the composer: go
                // straight back to the newest message, like typing does in
                // INSERT mode.
                if self.chat_session.input.text != before
                    || self.chat_session.input.mode == Mode::Insert
                {
                    self.scroll_to_bottom();
                }
                if let Some(text) = self.chat_session.input.take_clipboard() {
                    self.runtime.effects.push(Effect::CopyClipboard(text));
                }
                return;
            }
        }

        if let KeyCode::Char(c) = k.code {
            if (!ctrl && !alt) || (ctrl && alt) {
                // The NORMAL-mode keys (default `qq`, typed quickly) leave
                // INSERT mode. Typing ends any history walk at once.
                self.chat_session.hist.clear_pos();
                self.chat_session.input.type_char(c);
                self.scroll_to_bottom();
            }
        }
        self.chat_session.input.clamp_normal();
    }

    /// Ctrl+T: when the box holds `/regen`, `/swipe` or `/next` (or a
    /// shorthand such as `/n`), replace the command with the next one in the
    /// cycle, keeping its nudge and placing the cursor over the same text.
    fn cycle_reply_mode(&mut self) {
        let cursor = self.chat_session.input.cursor;
        let Some((text, cursor)) = cmds::cycle_reply_mode(&self.chat_session.input.text, cursor)
        else {
            return;
        };
        self.chat_session.hist.clear_pos();
        self.chat_session.comp = Comp::default();
        self.set_input_text(&text);
        self.chat_session.input.cursor = cursor;
    }
}
