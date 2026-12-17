//! Keyboard handling for the chat input and editor when no modal is on top.

use super::{App, Comp, Effect, KeyCode, KeyEvent, KeyModifiers, Mode, ui};

impl App {
    pub(super) async fn on_editor_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.ui.layout.viewport_h.saturating_sub(2).max(1);

        // COMMAND mode (`:` command line): keys edit the command, Enter runs
        // it, Esc / Backspace on an empty line leaves.
        if self.chat_session.input.mode == Mode::Command {
            match k.code {
                KeyCode::Char('c') if ctrl => {
                    if self.chat_session.input.command_is_empty() {
                        self.quit().await;
                    } else {
                        self.chat_session.input.command_clear();
                    }
                }
                KeyCode::Char('u') if ctrl => self.chat_session.input.command_clear(),
                KeyCode::Char('w') if ctrl => self.chat_session.input.command_delete_word(),
                KeyCode::Char(c) if !ctrl && !alt => self.chat_session.input.command_push(c),
                KeyCode::Backspace => self.chat_session.input.command_backspace(),
                KeyCode::Esc => self.chat_session.input.cancel_command(),
                KeyCode::Enter => {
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
        self.chat_session.comp = Comp::default();

        // Ctrl+U / Ctrl+D in NORMAL / VISUAL mode: half a box up / down.
        if ctrl
            && !alt
            && matches!(self.chat_session.input.mode, Mode::Normal | Mode::Visual)
            && matches!(k.code, KeyCode::Char('u') | KeyCode::Char('d'))
        {
            let dir = if k.code == KeyCode::Char('u') { -1 } else { 1 };
            let half = (self.ui.layout.input_rows.1 / 2).max(1);
            self.chat_session.input.move_rows(dir, half, self.ui.layout.input_w);
            return;
        }

        // NORMAL / VISUAL mode (vim): letters are commands. Enter sends in
        // NORMAL mode; Shift+Enter writes a new line at the cursor in both.
        if matches!(self.chat_session.input.mode, Mode::Normal | Mode::Visual) && !ctrl && !alt {
            match k.code {
                KeyCode::Char(c) => {
                    let before = self.chat_session.input.text.clone();
                    self.chat_session.input.normal_key(c, self.ui.layout.input_w);
                    // Editing (or dropping into INSERT) engages the
                    // composer: go straight back to the newest message,
                    // like typing does in INSERT mode.
                    if self.chat_session.input.text != before || self.chat_session.input.mode == Mode::Insert {
                        self.scroll_to_bottom();
                    }
                    if let Some(text) = self.chat_session.input.take_clipboard() {
                        self.runtime.effects.push(Effect::CopyClipboard(text));
                    }
                    return;
                }
                KeyCode::Enter if k.modifiers.contains(KeyModifiers::SHIFT) => {
                    // Same as in INSERT mode: the new line never sends.
                    self.chat_session.input.insert_char('\n');
                    self.scroll_to_bottom();
                    self.chat_session.input.clamp_normal();
                    return;
                }
                KeyCode::Enter if self.chat_session.input.mode == Mode::Normal => {
                    self.submit().await;
                    return;
                }
                KeyCode::Enter => return,
                _ => {}
            }
        }

        match k.code {
            KeyCode::Char('c') if ctrl => {
                if self.chat_session.input.text.is_empty() {
                    self.quit().await;
                } else {
                    // Clear the draft like Ctrl+U (undoable) instead of
                    // quitting tarpi; an empty box still quits.
                    self.chat_session.hist.clear_pos();
                    self.chat_session.input.clear_undoable();
                    self.scroll_to_bottom();
                }
            }
            KeyCode::Char('d') if ctrl => {
                if self.chat_session.input.is_empty() {
                    self.quit().await;
                } else {
                    self.chat_session.input.delete();
                    self.scroll_to_bottom();
                }
            }
            KeyCode::Char('p') if ctrl => self.edit_last(false),
            KeyCode::Char('o') if ctrl => self.edit_last(true),
            KeyCode::Char('s') if ctrl => self.commit_edit_to_card().await,
            KeyCode::Char('r') if ctrl => self.regenerate(None).await,
            KeyCode::Char('k') if ctrl => self.continue_message().await,
            KeyCode::Char('a') if ctrl => self.chat_session.input.home(),
            // Ctrl+E: edit mode (click-to-edit latch) — except while a
            // message is being edited, where it keeps meaning line-end.
            // In NORMAL mode control keys reach this arm too, so the same
            // toggle works with vim modes on or off.
            KeyCode::Char('e') if ctrl => {
                if self.chat_session.editing.is_some() {
                    self.chat_session.input.end()
                } else {
                    self.toggle_edit_mode()
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.chat_session.hist.clear_pos();
                self.chat_session.input.clear_undoable();
                self.scroll_to_bottom();
            }
            KeyCode::Char('w') if ctrl => {
                self.chat_session.hist.clear_pos();
                self.chat_session.input.delete_word_back();
                self.scroll_to_bottom();
            }
            // Plain Left / Right browse swipes while the box has no draft and no
            // message is being edited; otherwise they move the text cursor.
            KeyCode::Left if ctrl && !alt && self.chat_session.input.is_empty() && self.chat_session.editing.is_none() => {
                self.switch_branch(-1).await
            }
            KeyCode::Right if ctrl && !alt && self.chat_session.input.is_empty() && self.chat_session.editing.is_none() => {
                self.switch_branch(1).await
            }
            KeyCode::Left if !ctrl && !alt && self.chat_session.input.is_empty() && self.chat_session.editing.is_none() => {
                self.swipe(-1).await
            }
            KeyCode::Right if !ctrl && !alt && self.chat_session.input.is_empty() && self.chat_session.editing.is_none() => {
                self.swipe(1).await
            }
            KeyCode::Esc => {
                if self.chat_session.input.mode == Mode::Visual {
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
            }
            KeyCode::F(1) => self.ui.windows.set_show_help(true),
            KeyCode::Enter => {
                // Enter sends (or saves an edit). Shift+Enter never does: it
                // writes a new line in every mode (NORMAL / VISUAL above).
                let shift = k.modifiers.contains(KeyModifiers::SHIFT);
                if shift && !ctrl && !alt {
                    self.chat_session.hist.clear_pos();
                    self.chat_session.input.insert_char('\n');
                    self.scroll_to_bottom();
                } else {
                    self.submit().await;
                }
            }
            KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
                // The NORMAL-mode keys (default `qq`, typed quickly) leave INSERT mode.
                // Typing ends any history walk at once (not lazily on the
                // next Up/Down), so no stale walk state lingers.
                self.chat_session.hist.clear_pos();
                self.chat_session.input.type_char(c);
                self.scroll_to_bottom();
            }
            KeyCode::Backspace => {
                self.chat_session.hist.clear_pos();
                self.chat_session.input.backspace();
                self.scroll_to_bottom();
            }
            KeyCode::Delete => {
                self.chat_session.hist.clear_pos();
                self.chat_session.input.delete();
                self.scroll_to_bottom();
            }
            KeyCode::Left if alt && !ctrl => self.chat_session.input.word_left(self.ui.layout.input_w),
            KeyCode::Right if alt && !ctrl => self.chat_session.input.word_right(self.ui.layout.input_w),
            KeyCode::Left => self.chat_session.input.left(),
            KeyCode::Right => self.chat_session.input.right(),
            KeyCode::Home => self.chat_session.input.home(),
            KeyCode::End => self.chat_session.input.end(),
            KeyCode::Up
                if self.chat_session.editing.is_some()
                    || self.text_nav()
                    || matches!(self.chat_session.input.mode, Mode::Normal | Mode::Visual) =>
            {
                self.chat_session.input.cursor =
                    ui::vertical_target(&self.chat_session.input.text, self.chat_session.input.cursor, self.ui.layout.input_w, -1);
                self.chat_session.input.clamp_normal();
            }
            KeyCode::Down
                if self.chat_session.editing.is_some()
                    || self.text_nav()
                    || matches!(self.chat_session.input.mode, Mode::Normal | Mode::Visual) =>
            {
                self.chat_session.input.cursor =
                    ui::vertical_target(&self.chat_session.input.text, self.chat_session.input.cursor, self.ui.layout.input_w, 1);
                self.chat_session.input.clamp_normal();
            }
            // Up / Down no longer scroll the chat (PgUp / PgDn and the wheel
            // still do): in INSERT they walk the history (see `history_key`,
            // handled above), and otherwise they move the draft cursor, as
            // in the arms above.
            KeyCode::PageUp => self.chat_session.scroll = self.chat_session.scroll.saturating_add(page),
            KeyCode::PageDown => self.chat_session.scroll = self.chat_session.scroll.saturating_sub(page),
            _ => {}
        }
        self.chat_session.input.clamp_normal();
    }
}
