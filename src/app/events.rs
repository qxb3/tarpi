//! Terminal events: the entry point `on_event` and the keyboard handler
//! `on_key` (mouse and touch live in `mouse`).

use super::App;
use super::ActiveModal;
use super::Comp;
use super::Effect;
use super::Event;
use super::KeyCode;
use super::KeyEvent;
use super::KeyEventKind;
use super::KeyModifiers;
use super::Mode;
use super::PasteRoute;
use super::PresetScreenKind;
use super::ui;

impl App {
    pub async fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Paste(s) => {
                if let Some(modal) = self.ui.windows.active_modal() {
                    match modal.paste_route() {
                        PasteRoute::CardModal => {
                            if let Some(c) = self.ui.windows.card_modal_mut() {
                                c.paste(&s);
                                c.follow = true;
                            }
                            return;
                        }
                        PasteRoute::GreetEdit => {
                            if let Some(g) = self.ui.windows.greet_edit_mut() {
                                let text = s.replace("\r\n", "\n").replace('\r', "\n");
                                g.edit.input.paste_text(&text);
                            }
                            return;
                        }
                        PasteRoute::Swallow => return,
                        PasteRoute::Input => {}
                    }
                }
                if self.impersonating() {
                    return;
                }
                self.ui.pointer.clear_input_scroll();
                self.chat_session.hist.clear_pos();
                if self.chat_session.input.mode == Mode::Command {
                    self.chat_session.input.command_paste(&s);
                } else {
                    self.chat_session.input.paste_text(&s);
                }
                self.scroll_to_bottom();
            }
            Event::Mouse(m) => self.on_mouse(m).await,
            _ => {}
        }
    }

    /// Without vim mode, Up / Down move the cursor in a multi-line draft like
    /// in any text box; with one line they scroll the chat.
    pub(super) fn text_nav(&self) -> bool {
        !self.chat_session.vim && self.ui.layout.input_rows.0 > 1
    }

    /// Key handling for the window on top (selected once by
    /// [`Windows::active_modal`]).
    async fn on_modal_key(&mut self, modal: ActiveModal, k: KeyEvent) {
        match modal {
            ActiveModal::ImportAsk => {
                if let Some(a) = self.ui.windows.import_ask_mut() {
                    let act = a.handle_key(k);
                    self.import_ask_action(act);
                }
            }
            ActiveModal::LoreAsk => {
                if let Some(a) = self.ui.windows.lore_ask_mut() {
                    let act = a.handle_key(k);
                    self.lore_ask_action(act);
                }
            }
            ActiveModal::GreetAsk => {
                if let Some(a) = self.ui.windows.greet_ask_mut() {
                    let act = a.handle_key(k);
                    self.greet_ask_action(act).await;
                }
            }
            ActiveModal::GreetEdit => {
                if let Some(g) = self.ui.windows.greet_edit_mut() {
                    let act = g.handle_key(k);
                    self.greet_edit_action(act).await;
                }
            }
            ActiveModal::ImageModal => {
                // Any key closes the picture.
                self.ui.windows.set_image_modal(None);
            }
            ActiveModal::CardModal => {
                // The tabbed preset edit: Tab / Shift+Tab switch pages from
                // the form page too (like `/prompt`), in every mode and on
                // every row — except where Tab is spoken for: a spelling
                // menu, a `:` command line, or the block form on top. The
                // page numbers (1–4) switch here only in NORMAL mode, never
                // while typing (INSERT gets the digits as text).
                let on_form_tab = self.ui.windows.preset_block_edit().is_none()
                    && self
                        .ui.windows
                        .preset_screen()
                        .is_some_and(|s| s.kind == PresetScreenKind::Form);
                if on_form_tab && !self.ui.spell.has_menu() {
                    let command_mode = self
                        .ui.windows
                        .card_modal()
                        .map_or(true, |c| c.input.mode == Mode::Command);
                    let normal_mode = self
                        .ui.windows
                        .card_modal()
                        .is_some_and(|c| c.input.mode == Mode::Normal);
                    let go: Option<usize> = match k.code {
                        KeyCode::Tab if !command_mode => Some(1),
                        KeyCode::BackTab if !command_mode => Some(3),
                        KeyCode::Char(c @ '1'..='4') if normal_mode => {
                            Some(c as usize - '1' as usize)
                        }
                        _ => None,
                    };
                    if let Some(idx) = go {
                        if !k.modifiers.contains(KeyModifiers::CONTROL)
                            && !k.modifiers.contains(KeyModifiers::ALT)
                        {
                            // From the form page (index 0): Tab goes to the
                            // next page, BackTab wraps to the last.
                            self.switch_preset_tab(idx).await;
                            return;
                        }
                    }
                }
                self.on_card_key(k).await;
            }
            ActiveModal::PosEdit => {
                if let Some(e) = self.ui.windows.pos_edit_mut() {
                    let act = e.handle_key(k);
                    self.pos_action(act).await;
                }
            }
            ActiveModal::PresetScreen => {
                self.preset_screen_key(k).await;
            }
            ActiveModal::Picker => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    let act = p.handle_key(k);
                    self.picker_action(act).await;
                }
            }
            ActiveModal::PromptView => {
                self.prompt_key(k);
            }
            ActiveModal::ShowHelp => {
                // The help window scrolls; any other key closes it.
                let page = self.ui.layout.help_page.max(1);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(1)
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(1)
                    }
                    KeyCode::PageUp => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(page)
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(page)
                    }
                    KeyCode::Home | KeyCode::Char('g') => self.ui.layout.help_scroll = 0,
                    KeyCode::End | KeyCode::Char('G') => self.ui.layout.help_scroll = usize::MAX,
                    _ => {
                        self.ui.windows.set_show_help(false);
                        self.ui.layout.help_scroll = 0;
                    }
                }
            }
        }
    }

    pub(super) async fn on_key(&mut self, k: KeyEvent) {
        // Typing or moving the cursor brings the box back to the cursor.
        self.ui.pointer.clear_input_scroll();
        // The path menu only lives while the box holds an `/import` path.
        if self.ui.path.is_open() && crate::pathcomp::typed_arg(&self.chat_session.input.text).is_none() {
            self.ui.path.set_open(false);
        }
        if let Some(modal) = self.ui.windows.active_modal() {
            self.on_modal_key(modal, k).await;
            return;
        }
        // While an impersonation streams into the box, the box is the
        // model's: editing keys do nothing (the next chunk would
        // overwrite them anyway). Esc (stop, keeping the partial text)
        // and Ctrl+C (quit) still get through below.
        if self.impersonating()
            && k.code != KeyCode::Esc
            && !(k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c'))
        {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.ui.layout.viewport_h.saturating_sub(2).max(1);

        // COMMAND mode (`:` command line): keys edit the command, Enter runs
        // it, Esc / Backspace on an empty line leaves.
        if self.chat_session.input.mode == Mode::Command {
            match k.code {
                KeyCode::Char('c') if ctrl => self.quit().await,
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
            KeyCode::Char('c') if ctrl => self.quit().await,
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

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::types::{Outcome, Pending};
    use crate::chat;
    use crate::gen::GenEvent;
    use crate::services::Stamp;
    use std::time::{Duration, Instant};
    use crate::chat::ChatState;
    use crate::character::Character;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn app() -> App {
        let chat = ChatState {
            avatar: String::new(),
            char_name: String::new(),
            file: String::new(),
            header: crate::chat::ChatMetadata::from(serde_json::json!({})),
            messages: Vec::new(),
        };
        App::for_test(serde_json::json!({}), Character::default(), chat)
    }

    #[tokio::test]
    async fn typing_goes_straight_to_the_bottom() {
        let mut a = app();
        a.chat_session.scroll = 40;
        a.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.text, "x");
        assert_eq!(a.chat_session.scroll, 0, "typing goes straight to the newest message");
        // Backspace (editing without inserting) engages the composer too.
        a.chat_session.scroll = 40;
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.scroll, 0);
        // PageUp still scrolls up from there.
        a.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)).await;
        assert!(a.chat_session.scroll > 0, "PageUp still scrolls up");
    }

    #[tokio::test]
    async fn clicking_lines_below_goes_straight_to_the_bottom() {
        let mut a = app();
        a.chat_session.scroll = 25;
        a.ui.layout.scroll_below_area = ratatui::layout::Rect::new(0, 23, 18, 1);
        let ev = crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 2,
            row: 23,
            modifiers: KeyModifiers::NONE,
        };
        a.on_mouse(ev).await;
        assert_eq!(a.chat_session.scroll, 0, "clicking the indicator jumps to the bottom");
    }

    #[tokio::test]
    async fn impersonation_streams_into_the_box_and_typing_is_disabled() {
        let mut a = app();
        a.chat_session.input.insert_str("my draft");
        let mut p = pending_with(&[("hello ", 1)]);
        p.impersonate = true;
        p.box_before = "my draft".to_string();
        a.runtime.jobs.set_pending(p);
        // A chunk arrives: the revealed text lands in the box live.
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Chunk("world".to_string(), 1)))
            .await;
        assert_eq!(a.chat_session.input.text, "hello world", "streamed straight into the box");
        assert!(a.runtime.jobs.is_generating(), "still generating");
        // Typing and paste are disabled while it processes.
        a.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.text, "hello world", "typing ignored while impersonating");
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.text, "hello world");
        a.on_event(crossterm::event::Event::Paste("!".to_string())).await;
        assert_eq!(a.chat_session.input.text, "hello world", "paste ignored while impersonating");
        // Esc still stops it, keeping the partial text in the box.
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).await;
        assert!(!a.runtime.jobs.is_generating(), "Esc stopped the impersonation");
        assert_eq!(a.chat_session.input.text, "hello world", "partial impersonation kept");
    }

    #[tokio::test]
    async fn a_failed_impersonation_puts_the_draft_back() {
        let mut a = app();
        a.chat_session.input.insert_str("my draft");
        let mut p = pending_with(&[("partial", 1)]);
        p.impersonate = true;
        p.box_before = "my draft".to_string();
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Error("boom".to_string())))
            .await;
        assert!(!a.runtime.jobs.is_generating());
        assert_eq!(a.chat_session.input.text, "my draft", "failure restores the draft");
    }

    #[test]
    fn a_repeated_original_is_not_duplicated_by_continue() {
        let a = app();
        // The model echoed the original, then continued: strip the echo.
        assert_eq!(
            a.clean_continuation("Hello there.", "Hello there. How are you?")
                .as_deref(),
            Some("Hello there. How are you?")
        );
        // Echo only: nothing added.
        assert_eq!(a.clean_continuation("Hello there.", "Hello there."), None);
        // A plain continuation joins as before.
        assert_eq!(
            a.clean_continuation("Hello there.", "How are you?").as_deref(),
            Some("Hello there. How are you?")
        );
        // Cut at a word boundary: a space, not welded words (`myHer`).
        assert_eq!(
            a.clean_continuation("How soft my", "Her forehead drops heavily against his")
                .as_deref(),
            Some("How soft my Her forehead drops heavily against his")
        );
        // Cut mid-word: no space.
        assert_eq!(
            a.clean_continuation("the letter insi", "de was dated").as_deref(),
            Some("the letter inside was dated")
        );
        assert_eq!(
            a.clean_continuation("the cat", "s are asleep").as_deref(),
            Some("the cats are asleep")
        );
        // Continuation opening with a quote (or a number) after a whole
        // word: spaced, not welded (`shifts"-I'll`).
        assert_eq!(
            a.clean_continuation("*A gasp as he shifts", "\"-I'll take you anywhere.")
                .as_deref(),
            Some("*A gasp as he shifts \"-I'll take you anywhere.")
        );
        assert_eq!(
            a.clean_continuation("born in", "2007, in the spring").as_deref(),
            Some("born in 2007, in the spring")
        );
        // The reported weld: a following word after a complete word.
        assert_eq!(
            a.clean_continuation(
                "*Her breath hitches. Her",
                "nails scrape his shoulder, leaving crescents in the fabric."
            )
            .as_deref(),
            Some("*Her breath hitches. Her nails scrape his shoulder, leaving crescents in the fabric.")
        );
        // The model restarts from the original (opener restated):
        // the echo is dropped at the join, not duplicated.
        assert_eq!(
            a.clean_continuation(
                "*Her hands slide from his",
                "*Her hands slide from his shoulders down his arms,"
            )
            .as_deref(),
            Some("*Her hands slide from his shoulders down his arms,")
        );
    }

    #[tokio::test]
    async fn a_continuation_joins_at_a_word_boundary_and_auto_closes() {
        let mut a = app();
        a.chat_session.chat.messages.push(chat::assistant_message(
            "Sofia",
            "*Her breath hitches. Her*",
            "m",
            "t0",
            "t1",
        ));
        let mut p = pending_with(&[(
            "nails scrape his shoulder, leaving crescents in the fabric.",
            1,
        )]);
        p.continue_from = Some("*Her breath hitches. Her".to_string());
        p.shown = p.text.len();
        a.runtime.jobs.set_pending(p);
        // While generating, the displayed continuation is spaced and
        // auto-closed the same way.
        let lines = a.build_lines(80);
        let shown: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect();
        assert!(shown.contains("Her nails scrape"), "display joins at the word boundary: {shown:.100}");
        // (The display's auto-closer is consumed as the italic delimiter
        // by styling, so it never appears as a literal span; the finish
        // assert below pins the saved text, closer included.)
        a.finish_generation(Outcome::Done).await;
        assert_eq!(
            chat::mes(a.chat_session.chat.messages.last().unwrap()),
            "*Her breath hitches. Her nails scrape his shoulder, leaving crescents in the fabric.",
            "spaced at the word boundary; no synthetic closer stored (display-only)"
        );
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_insert_mode() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert_eq!(a.chat_session.input.text, "ab\n");
        assert_eq!(a.chat_session.input.cursor, 3);
    }

    #[tokio::test]
    async fn plain_enter_never_adds_a_new_line() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(!a.chat_session.input.text.contains('\n'));
    }

    #[tokio::test]
    async fn ctrl_j_no_longer_adds_a_new_line() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)).await;
        assert_eq!(a.chat_session.input.text, "ab");
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_normal_mode() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.chat_session.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert_eq!(a.chat_session.input.text, "a\nb");
        assert_eq!(a.chat_session.input.mode, Mode::Normal);
    }

    #[tokio::test]
    async fn down_moves_the_cursor_in_vim_normal_mode() {
        let mut a = app();
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\ncc");
        a.chat_session.input.enter_normal();
        a.chat_session.input.cursor = 0;
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.cursor, 3);
    }

    #[tokio::test]
    async fn down_reaches_the_empty_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\n");
        a.chat_session.input.enter_normal();
        a.chat_session.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.cursor, 6, "the empty last line is reachable");
    }

    #[tokio::test]
    async fn j_reaches_the_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\ncc");
        a.chat_session.input.enter_normal();
        a.chat_session.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)).await;
        assert_eq!(a.chat_session.input.cursor, 6);
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_while_editing_a_message() {
        let mut a = app();
        a.chat_session.chat.messages.push(serde_json::json!({"mes": "hello", "is_user": false}).into());
        a.begin_edit(0);
        assert!(a.chat_session.editing.is_some());
        assert_eq!(a.chat_session.input.mode, Mode::Insert);
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert!(a.chat_session.editing.is_some(), "Shift+Enter saved the edit");
        assert_eq!(a.chat_session.input.text, "hello\n");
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
            box_before: String::new(),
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
        a.runtime.config.apply_legacy_settings(&crate::settings::Settings::new(serde_json::json!({"power_user": {"streaming_speed": 9999}})));
        a.runtime.jobs.set_pending(pending_with(&[("hello ", 1), ("world", 1)]));
        let before = a.chat_session.chat.messages.len();
        // The stream is over, but two tokens are still undrawn: the reply
        // must not land whole yet.
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(a.runtime.jobs.is_generating(), "reply finished while tokens were still undrawn");
        assert_eq!(a.chat_session.chat.messages.len(), before);
        // Ticks draw the rest out; only then does the reply complete.
        for _ in 0..100 {
            if !a.runtime.jobs.is_generating() {
                break;
            }
            a.on_tick().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!a.runtime.jobs.is_generating(), "drained reply never finished");
        let last = a.chat_session.chat.messages.last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hello world");
    }

    #[tokio::test]
    async fn an_impersonation_lands_in_the_box_not_the_chat() {
        let mut a = app();
        let before = a.chat_session.chat.messages.len();
        let mut p = pending_with(&[("I was just thinking that too.", 1)]);
        p.impersonate = true;
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(!a.runtime.jobs.is_generating());
        assert_eq!(a.chat_session.chat.messages.len(), before, "chat file content unchanged");
        assert_eq!(a.chat_session.input.text, "I was just thinking that too.");
    }

    #[tokio::test]
    async fn reasoning_is_stored_without_a_preset() {
        // Provider-reported reasoning must not vanish just because no RP
        // preset is active: the renderer decides whether to show it.
        let mut a = app();
        assert!(a.chat_session.preset.is_none(), "no preset active");
        let mut p = pending_with(&[("the reply", 1)]);
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Reason("because reasons".into())))
            .await;
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last = a.chat_session.chat.messages.last().expect("reply landed");
        assert_eq!(
            crate::chat::reasoning_of(last),
            Some("because reasons"),
            "no preset keeps provider reasoning"
        );
    }

    #[tokio::test]
    async fn reasoning_is_stored_under_the_none_preset() {
        // The built-in `none` preset is the classic prompt: it must
        // not veto provider-reported reasoning the way a file preset
        // with show_thoughts=false does.
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::none_preset());
        let mut p = pending_with(&[("the reply", 1)]);
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Reason("because reasons".into())))
            .await;
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last = a.chat_session.chat.messages.last().expect("reply landed");
        assert_eq!(
            crate::chat::reasoning_of(last),
            Some("because reasons"),
            "none preset keeps provider reasoning"
        );
    }

    #[tokio::test]
    async fn reasoning_is_stored_only_when_the_preset_shows_thoughts() {
        for show in [true, false] {
            let mut a = app();
            let mut preset = crate::preset::Preset::default();
            preset.name = "T".into();
            preset.show_thoughts = show;
            a.chat_session.preset = Some(preset);
            let mut p = pending_with(&[("the reply", 1)]);
            p.reveal(0, Instant::now());
            a.runtime.jobs.set_pending(p);
            a.on_gen_event((a.runtime.jobs.id(), GenEvent::Reason("because reasons".into())))
                .await;
            a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
            let last = a.chat_session.chat.messages.last().expect("reply landed");
            let stored = crate::chat::reasoning_of(last).map(str::to_string);
            if show {
                assert_eq!(stored.as_deref(), Some("because reasons"));
            } else {
                assert_eq!(stored, None, "thoughts hidden by the preset must not be stored");
            }
        }
    }

    #[tokio::test]
    async fn tab_opens_the_path_menu_for_import() {
        // A scratch folder with one preset file; Tab after
        // `/import <path>` opens the menu and fills the entry in.
        let dir = std::env::temp_dir().join(format!("tarpi-presetpath-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MyPreset.json"), b"{}").unwrap();
        let cleanup = CleanupRm(dir.clone());

        let mut a = app();
        let typed = format!("/import {}/My", dir.display());
        a.chat_session.input.text = typed.clone();
        a.chat_session.input.cursor = typed.chars().count();
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        assert!(a.path_key(&tab), "Tab should open the path menu");
        assert!(a.ui.path.is_open());
        assert_eq!(
            a.chat_session.input.text,
            format!("/import {}/MyPreset.json", dir.display())
        );
        let (list, _sel, picked) = a.path_completion().expect("menu is showing");
        assert!(picked);
        assert_eq!(list[0].name, "MyPreset.json");

        drop(cleanup);
    }

    #[tokio::test]
    async fn tab_through_on_key_opens_the_import_path_menu() {
        // The full key pipeline (not just `path_key`): typing the command
        // and a `~/` path, then Tab, opens the menu and fills the folder.
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let tag = format!("tarpi-preset-tilde-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let dir = home.join(&tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MyPreset.json"), b"{}").unwrap();
        let cleanup = CleanupRm(dir.clone());

        let mut a = app();
        let typed = format!("/import ~/{tag}");
        a.chat_session.input.text = typed.clone();
        a.chat_session.input.cursor = typed.chars().count();
        a.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)).await;
        assert!(a.ui.path.is_open(), "Tab should open the path menu: {:?}", a.chat_session.input.text);
        assert_eq!(a.chat_session.input.text, format!("/import ~/{tag}/"));
        drop(cleanup);
    }

    struct CleanupRm(std::path::PathBuf);
    impl Drop for CleanupRm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn edit_mode_latches_clicks_until_the_edit_ends() {
        let mut a = app();
        a.chat_session.chat.messages.push(chat::user_message("Boo", "first words"));
        a.chat_session.chat.messages.push(chat::assistant_message("Al", "second words", "m", "t", "t"));
        a.build_lines(80);
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let row_of = |a: &App| a.ui.layout.line_map.iter().find(|(i, _, _)| *i == 1).unwrap().1 as u16;

        // A click without edit mode does not open an edit.
        a.tap_message(5, row_of(&a)).await;
        assert!(a.chat_session.editing.is_none(), "click alone must not edit");
        assert!(!a.chat_session.edit_mode);

        // Ctrl+E turns edit mode on; now the click edits.
        a.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .await;
        assert!(a.chat_session.edit_mode);
        a.tap_message(5, row_of(&a)).await;
        assert!(a.chat_session.editing.is_some(), "click in edit mode opens the edit");
        assert_eq!(a.chat_session.input.text, "second words");

        // Cancelling the edit turns edit mode off again.
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).await;
        assert!(a.chat_session.editing.is_none());
        assert!(!a.chat_session.edit_mode, "cancel turns edit mode off");

        // /edit turns it on again; saving turns it off.
        a.chat_session.input.text = "/edit".to_string();
        a.chat_session.input.cursor = 5;
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(a.chat_session.edit_mode, "/edit enters edit mode");
        a.tap_message(5, row_of(&a)).await;
        assert!(a.chat_session.editing.is_some());
        a.chat_session.input.insert_str("!");
        a.commit_edit().await;
        assert!(!a.chat_session.edit_mode, "saving turns edit mode off");
        assert_eq!(chat::mes(&a.chat_session.chat.messages[1]), "second words!");
    }

    fn lines_text(lines: &[ratatui::text::Line]) -> String {
        lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn thinking_block_collapses_expands_and_hides_by_formatting() {
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::Preset {
            name: "T".into(),
            show_thoughts: true,
            ..Default::default()
        });
        let mut m = chat::assistant_message("Al", "the reply", "m", "t", "t");
        chat::set_reasoning(&mut m, Some("because reasons are deep"));
        a.chat_session.chat.messages.push(m);

        // Default (collapsed): header only, no thought text.
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("thinking"), "{text}");
        assert!(!text.contains("because reasons"), "collapsed hides the thoughts: {text}");
        assert_eq!(a.ui.render.reasoning_ranges().len(), 1);

        // Clicking the header (tap_message) expands it.
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let header_row = a.ui.render.reasoning_at(0).unwrap().1 as u16;
        a.tap_message(3, header_row).await;
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("because reasons are deep"), "click expands: {text}");

        // Formatting expanded: shown without any click.
        a.ui.render.clear_toggles();
        a.runtime.config.edit_power_user(|p| p.thinking_display = "expanded".to_string());
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("because reasons are deep"), "expanded mode: {text}");

        // Formatting hidden: nothing at all.
        a.runtime.config.edit_power_user(|p| p.thinking_display = "hidden".to_string());
        let text = lines_text(&a.build_lines(80));
        assert!(!text.contains("thinking"), "hidden mode: {text}");
        assert!(!text.contains("because reasons"), "hidden mode: {text}");
    }

    #[tokio::test]
    async fn thinking_sits_below_the_swipe_counter() {
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::Preset {
            name: "T".into(),
            show_thoughts: true,
            ..Default::default()
        });
        let mut m = chat::assistant_message("Al", "the reply body", "m", "t", "t");
        chat::add_swipe(&mut m, "another swipe", "m", "t", "t");
        chat::set_swipe(&mut m, 0);
        chat::set_reasoning(&mut m, Some("because reasons"));
        a.chat_session.chat.messages.push(m);
        a.runtime.config.edit_power_user(|p| p.thinking_display = "expanded".to_string());
        let text = lines_text(&a.build_lines(80));
        let counter_at = text.find("\u{2039}1/2\u{203a}").expect("swipe counter");
        let thinking_at = text.find("thinking").expect("thinking header");
        let body_at = text.find("the reply body").expect("body");
        assert!(counter_at < thinking_at, "counter above thinking: {text}");
        assert!(thinking_at < body_at, "thinking above body: {text}");
    }

    #[tokio::test]
    async fn hide_markup_strips_for_reading_but_editing_stays_raw() {
        let mut a = app();
        // Hermetic: `App::new` loads the real active preset/settings,
        // whose display scripts and formatting would leak in here.
        a.chat_session.preset = None;
        a.chat_session.regex_engine = std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        let raw = "**bold** <font color=\"#ff0000\">hi</font> there";
        a.chat_session.chat
            .messages
            .push(chat::assistant_message("Al", raw, "m", "t", "t"));
        a.chat_session.chat
            .messages
            .push(chat::user_message("User", "## heading\n- an item"));

        // Off: markup is shown as written. (The prose's own `**bold**`
        // styling already consumes those markers either way; the HTML tag
        // and the heading markers are the tells here. Set explicitly:
        // `App::new` loads the real formatting.yaml, which may say true.)
        a.runtime.config.edit_power_user(|p| p.hide_markup = false);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("<font"), "raw by default: {text}");
        assert!(text.contains("##"), "raw by default: {text}");

        // On: the chat shows plain words only, on both sides...
        a.runtime.config.edit_power_user(|p| p.hide_markup = true);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("bold"), "words kept: {text}");
        assert!(text.contains("hi"), "words kept: {text}");
        assert!(!text.contains("<font"), "no HTML tags: {text}");
        assert!(text.contains("heading"), "heading text kept: {text}");
        assert!(text.contains("an item"), "list text kept: {text}");
        assert!(!text.contains("##"), "no heading markers: {text}");
        // ...and the stored messages are untouched.
        assert_eq!(crate::chat::mes(&a.chat_session.chat.messages[0]), raw);

        // Editing a message shows the raw markup again: in the input box
        // it was loaded into, and in the chat line behind it.
        a.begin_edit(0);
        assert_eq!(a.chat_session.input.text, raw, "the editor holds the raw text");
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("<font"), "raw while editing: {text}");
        // The other message is still stripped while this one is edited.
        assert!(!text.contains("##"), "others still stripped: {text}");

        // Markup blocks are hidden whole, not stripped to text — and
        // `hide_markup` wins over preset display rendering, which would
        // otherwise turn a tracker comment into a visible panel.
        a.cancel_edit();
        let tracked = "<!--\n**scene**:\n* region: Vale\n-->\nReal prose words.";
        let idx = a.chat_session.chat.messages.len();
        a.chat_session.chat
            .messages
            .push(chat::assistant_message("Al", tracked, "m", "t", "t"));
        let preset = crate::preset::Preset {
            regex_scripts: vec![crate::preset::RegexScript {
                id: "t".into(),
                script_name: "tracker".into(),
                find_regex: "/<!--[\\s\\S]*?-->/g".into(),
                replace_string:
                    "<details><summary>Scene</summary><div>SCENE SECRET</div></details>"
                        .into(),
                trim_strings: Vec::new(),
                placement: vec![2],
                disabled: false,
                markdown_only: true,
                prompt_only: false,
                min_depth: None,
                max_depth: None,
                extra: serde_json::Map::new(),
            }],
            ..Default::default()
        };
        a.chat_session.regex_engine = std::sync::Arc::new(crate::regexscript::RegexEngine::from_preset(&preset));
        a.runtime.config.edit_power_user(|p| p.preset_display = "native".to_string());
        a.runtime.config.edit_power_user(|p| p.hide_markup = false);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("SCENE SECRET"), "preset panel renders when on: {text}");
        a.runtime.config.edit_power_user(|p| p.hide_markup = true);
        let text = lines_text(&a.build_lines(80));
        assert!(!text.contains("SCENE SECRET"), "no rendered panel: {text}");
        assert!(!text.contains("Vale"), "tracker comment hidden whole: {text}");
        assert!(!text.contains("scene"), "tracker comment hidden whole: {text}");
        assert!(text.contains("Real prose words"), "prose kept: {text}");
        assert_eq!(crate::chat::mes(&a.chat_session.chat.messages[idx]), tracked);
    }

    #[tokio::test]
    async fn thinking_flips_while_streaming_and_sticks_after() {
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::Preset {
            name: "T".into(),
            show_thoughts: true,
            ..Default::default()
        });
        let mut p = pending_with(&[("the streamed reply", 1)]);
        p.reasoning = "streamed thoughts".to_string();
        a.runtime.jobs.set_pending(p);
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);

        // Collapsed by default while streaming: header only.
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("thinking"), "{text}");
        assert!(!text.contains("streamed thoughts"), "collapsed: {text}");
        let (s, _e) = a.ui.render.pending_range().expect("pending range recorded");

        // Click the header mid-stream: expands.
        a.tap_message(3, s as u16).await;
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("streamed thoughts"), "expanded by click: {text}");

        // Finishing transfers the flip to the saved message.
        let mut p = a.runtime.jobs.take_pending().unwrap();
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last_idx = a.chat_session.chat.messages.len() - 1;
        assert!(a.ui.render.is_toggled(last_idx), "flip transferred");
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("streamed thoughts"), "still expanded after landing: {text}");
    }

    #[tokio::test]
    async fn system_is_disabled_while_a_preset_is_active() {
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::Preset {
            name: "MiniVoyage".into(),
            ..Default::default()
        });
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(a.ui.windows.picker().is_none(), "/system must not open under a preset");
        let (msg, err) = a.status_line();
        assert!(err && msg.contains("MiniVoyage"), "refusal names the preset: {msg:?}");

        a.chat_session.preset = None;
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(a.ui.windows.picker().is_some(), "/system opens again with no preset on");
        a.ui.windows.set_picker(None);

        // The built-in none preset does not disable it either: its empty
        // `main` block is what `/system` fills.
        a.chat_session.preset = Some(crate::preset::none_preset());
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).await;
        assert!(a.ui.windows.picker().is_some(), "/system opens under the built-in none");
    }

    #[tokio::test]
    async fn a_finished_stream_with_nothing_queued_finishes_at_once() {
        let mut a = app();
        a.runtime.config.apply_legacy_settings(&crate::settings::Settings::new(serde_json::json!({"power_user": {"streaming_speed": 5}})));
        let mut p = pending_with(&[("hi", 1)]);
        p.reveal(0, Instant::now()); // shown, queue empty
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(!a.runtime.jobs.is_generating(), "nothing queued: no reason to wait");
        let last = a.chat_session.chat.messages.last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hi");
    }

    #[tokio::test]
    async fn shift_enter_keeps_an_edit_open_in_normal_mode() {
        let mut a = app();
        a.chat_session.chat.messages.push(serde_json::json!({"mes": "hello", "is_user": false}).into());
        a.begin_edit(0);
        a.chat_session.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)).await;
        assert!(a.chat_session.editing.is_some(), "Shift+Enter saved the edit in NORMAL mode");
        assert_eq!(a.chat_session.input.text, "hell\no");
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// An app whose history is in memory only (populated directly, no
    /// sending: that would reload the real API connection and generate).
    fn app_with_msg_hist() -> App {
        let mut a = app();
        a.chat_session.hist.replace(crate::history::History::at(None));
        a.chat_session.hist.add("first message");
        a.chat_session.hist.add("second message");
        a
    }

    #[tokio::test]
    async fn up_down_walk_the_sent_messages() {
        let mut a = app_with_msg_hist();
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "second message");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "first message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.text, "second message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.text, "", "Down past the newest puts the draft back");
        assert_eq!(a.chat_session.scroll, 0, "Up/Down walk the history, they do not scroll");
    }

    #[tokio::test]
    async fn a_message_walk_restores_the_draft_it_replaced() {
        let mut a = app_with_msg_hist();
        a.chat_session.input.insert_str("partial thought");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "second message");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.text, "partial thought");
    }

    #[tokio::test]
    async fn a_multiline_draft_is_not_stolen_by_the_history() {
        let mut a = app_with_msg_hist();
        a.chat_session.input.insert_str("one\ntwo");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "one\ntwo");
        assert!(a.chat_session.hist.pos().is_none());
    }

    #[tokio::test]
    async fn up_down_do_not_scroll_without_a_history_walk() {
        let mut a = app_with_msg_hist();
        a.chat_session.hist.replace(crate::history::History::at(None));
        a.chat_session.scroll = 5;
        a.on_key(key(KeyCode::Up)).await;
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.scroll, 5, "Up/Down no longer scroll the chat");
    }

    #[tokio::test]
    async fn a_run_command_is_recorded_and_walked_back() {
        let mut a = app();
        a.chat_session.hist.replace(crate::history::History::at(None));
        a.chat_session.input.insert_str("/help");
        a.on_key(key(KeyCode::Enter)).await;
        assert_eq!(a.chat_session.hist.len(), 1, "the run command was not recorded");
        assert_eq!(a.chat_session.hist.get(0).map(|s| s.as_str()), Some("/help"));
        a.ui.windows.set_show_help(false);
        // Up on the empty box brings the command back...
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "/help");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.text, "");
        // ...and so does Up on a bare `/`.
        a.chat_session.input.insert_str("/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "/help");
    }

    #[tokio::test]
    async fn commands_recallable_after_a_message_walk() {
        let mut a = app_with_msg_hist();
        a.chat_session.hist.add("/chats");
        // Walk the history first (leaves hist_pos set): the command is the
        // newest entry overall, the messages before it.
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "/chats");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "second message");
        // Back to an empty box, type a slash like a user would, press Up.
        a.chat_session.input.clear();
        a.on_key(key(KeyCode::Char('/'))).await;
        assert_eq!(a.chat_session.input.text, "/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "/chats", "bare / + Up should recall the command");
    }

    #[tokio::test]
    async fn the_command_walk_from_a_bare_slash_still_works() {
        let mut a = app();
        a.chat_session.hist.replace(crate::history::History::at(None));
        a.chat_session.hist.add("/chats");
        a.chat_session.input.insert_str("/");
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "/chats");
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.text, "/");
    }

    #[test]
    fn superseded_prompt_build_is_dropped_by_job_id() {
        // a PromptReady for an older dispatch must not consume
        // (or start) the newer pending generation.
        let mut a = app();
        let newer = a.stamp();
        a.runtime.jobs.set_pending_prompt(crate::app::types::PendingGen {
            stamp: newer,
            conn: crate::conn::Connection::new("llamacpp", "t").unwrap(),
            replace_last: false,
            reset: false,
            continue_from: None,
            impersonate: false,
            box_before: String::new(),
        });
        let stale = Stamp { job_id: newer.job_id - 1, ..newer };
        let tp = crate::textgen::TgPrompt {
            prompt: String::new(),
            messages: Vec::new(),
            stop: Vec::new(),
            guard: Vec::new(),
            split: 0,
            view: 0,
            hidden: 0,
            warn: None,
        };
        assert!(!a.apply_prompt_ready(&stale, &tp), "stale job must not apply");
        assert!(a.runtime.jobs.pending_prompt().is_some(), "the newer dispatch is still pending");
    }

    #[test]
    fn regex_swap_applies_only_when_the_stamp_is_current() {
        // a background-built engine swaps in iff it was
        // built for the current preset revision. Chat/settings movement
        // since dispatch must NOT reject it (the startup-send case:
        // sending a message before the deferred compile lands bumps
        // chat_rev, and rejecting there would deadlock prompt jobs
        // waiting on the readiness watch).
        let mut a = app();
        let stamp = a.stamp();
        let engine = std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        assert!(a.apply_regex_ready(&stamp, engine.clone()));
        assert!(std::sync::Arc::ptr_eq(&a.chat_session.regex_engine, &engine));

        let raced = a.stamp();
        a.runtime.revisions.bump_chat();
        a.runtime.revisions.bump_settings();
        let other = std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        assert!(
            a.apply_regex_ready(&raced, other.clone()),
            "chat/settings movement does not reject an engine build"
        );

        let stale = a.stamp();
        a.runtime.revisions.bump_preset(); // the preset moved: the build is for a dead revision
        let third = std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        assert!(!a.apply_regex_ready(&stale, third));
        assert!(std::sync::Arc::ptr_eq(&a.chat_session.regex_engine, &other));
    }
}
