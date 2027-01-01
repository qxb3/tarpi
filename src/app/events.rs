//! Terminal events: the entry point `on_event` and the keyboard handler
//! `on_key` (mouse and touch live in `mouse`).

use super::App;
use super::Event;
use super::KeyEvent;
use super::KeyEventKind;
use super::Mode;
use super::PasteRoute;
use super::Effect;

/// Pasted text for a one-line query input (search / help): line breaks become
/// spaces and other control characters are dropped.
fn pasted_query_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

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
                                g.follow = true;
                            }
                            return;
                        }
                        PasteRoute::SearchQuery => {
                            let text = pasted_query_text(&s);
                            if !text.is_empty() {
                                let user = self.runtime.config.user_name().to_string();
                                let name = self.chat_session.character.name.clone();
                                if let Some(search) = self.ui.windows.search_mut() {
                                    search.query.push_str(&text);
                                    search.refresh(&self.chat_session.chat, &user, &name);
                                }
                            }
                            return;
                        }
                        PasteRoute::HelpQuery => {
                            let text = pasted_query_text(&s);
                            for c in text.chars() {
                                self.ui.windows.help_push(c);
                            }
                            if !text.is_empty() {
                                self.ui.layout.help_scroll = 0;
                            }
                            return;
                        }
                        PasteRoute::Swallow => return,
                    }
                }
                if self.chat_session.pending_ask.is_some() {
                    self.on_ask_paste(&s);
                    return;
                }
                if self.impersonating() {
                    return;
                }
                self.begin_composer_paste();
                if self.chat_session.input.mode == Mode::Command {
                    self.chat_session.input.command_paste(&s);
                } else {
                    self.paste_into_composer(&s);
                }
                self.finish_composer_paste();
            }
            Event::Mouse(m) => self.on_mouse(m).await,
            _ => {}
        }
    }

    /// Reset the transient composer state before inserting pasted content.
    fn begin_composer_paste(&mut self) {
        self.ui.pointer.clear_input_scroll();
        self.chat_session.hist.clear_pos();
    }

    /// Close a stale `/import` path menu and follow the insertion.
    fn finish_composer_paste(&mut self) {
        if self.ui.path.is_open()
            && crate::pathcomp::typed_arg(&self.chat_session.input.text).is_none()
        {
            self.ui.path.set_open(false);
        }
        self.scroll_to_bottom();
    }

    /// Queue prepared attachments from a dragged/pasted file list.
    fn queue_pasted(&mut self, pasted: &crate::attach::Pasted) {
        let prep = crate::attachment::prepare_pasted(pasted);
        let mut images = 0usize;
        let mut files = 0usize;
        let mut errors = prep.errors;
        for att in prep.attachments {
            let is_image = att.is_image();
            match self.chat_session.attachments.push(att) {
                Ok(()) => {
                    if is_image {
                        images += 1;
                    } else {
                        files += 1;
                    }
                }
                Err(e) => {
                    if !errors.contains(&e) {
                        errors.push(e);
                    }
                }
            }
        }
        if !prep.remote_markdown.is_empty() {
            let md = prep.remote_markdown.join(" ");
            let sep = {
                let cur = &self.chat_session.input.text;
                if cur.is_empty() || cur.ends_with([' ', '\n']) {
                    ""
                } else {
                    " "
                }
            };
            self.chat_session
                .input
                .paste_text(&format!("{sep}{md}"));
        }
        let added = images + files;
        if added > 0 || !errors.is_empty() {
            let mut parts: Vec<String> = Vec::new();
            if added > 0 {
                let text = match (images, files) {
                    (1, 0) => "image attached to the draft".to_string(),
                    (n, 0) => format!("{n} images attached to the draft"),
                    (0, 1) => "file attached to the draft".to_string(),
                    (0, n) => format!("{n} files attached to the draft"),
                    (1, 1) => "image and file attached to the draft".to_string(),
                    (1, f) => format!("image and {f} files attached to the draft"),
                    (i, 1) => format!("{i} images and a file attached to the draft"),
                    (i, f) => format!("{i} images and {f} files attached to the draft"),
                };
                parts.push(text);
            }
            parts.extend(errors);
            self.set_status(parts.join("; "), added == 0);
        }
    }

    /// Insert dropped/pasted files or text into the composer: files and
    /// images are prepared and queued as attachments (shown above the box),
    /// while a path typed after a slash command is inserted as an argument.
    /// Ordinary text is pasted literally.
    fn paste_into_composer(&mut self, text: &str) {
        let command = {
            let t = self.chat_session.input.text.trim_start();
            t.starts_with('/') && !t.contains('\n')
        };
        if let Some(pasted) = crate::attach::classify(text) {
            if command {
                if let Some(draft) = pasted.argument_text() {
                    let cur = &self.chat_session.input.text;
                    let need_space =
                        !cur.is_empty() && !cur.chars().last().is_some_and(char::is_whitespace);
                    let draft = if need_space {
                        format!(" {draft}")
                    } else {
                        draft
                    };
                    self.chat_session.input.paste_text(&draft);
                }
            } else {
                self.queue_pasted(&pasted);
            }
            return;
        }
        self.chat_session.input.paste_text(text);
    }

    /// Drop the transient "reading the clipboard" status when its result is
    /// discarded (stale chat, modal opened, impersonating).
    fn clear_clipboard_reading_status(&mut self) {
        if self
            .ui
            .status
            .as_ref()
            .is_some_and(|s| !s.1 && s.0 == "reading the clipboard\u{2026}")
        {
            self.ui.status = None;
        }
    }

    /// Ctrl+V: ask the UI loop to read the system clipboard off-thread.
    pub(super) fn request_clipboard_paste(&mut self) {
        self.runtime
            .effects
            .push(Effect::ReadClipboard(self.current_stamp()));
        self.set_status("reading the clipboard\u{2026}", false);
    }

    /// A finished clipboard read: attach image bytes, or run text/file
    /// paths through the same paste handler as a terminal paste.
    pub(crate) fn apply_clipboard_paste(
        &mut self,
        stamp: crate::services::Stamp,
        res: Result<crate::clipboard::Paste, String>,
    ) {
        if !self.stamp_current(&stamp) {
            self.clear_clipboard_reading_status();
            return;
        }
        if self.ui.windows.active_modal().is_some()
            || self.chat_session.pending_ask.is_some()
            || self.impersonating()
        {
            self.clear_clipboard_reading_status();
            return;
        }
        match res {
            Ok(crate::clipboard::Paste::Image { mime: _, bytes }) => {
                match crate::attachment::prepare_image_bytes("clipboard", &bytes, "clipboard") {
                    Ok(att) => {
                        self.begin_composer_paste();
                        match self.chat_session.attachments.push(att) {
                            Ok(()) => self.set_status("image pasted from clipboard", false),
                            Err(e) => self.set_status(e, true),
                        }
                        self.finish_composer_paste();
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            Ok(crate::clipboard::Paste::Text(text)) => {
                let before = self
                    .ui
                    .status
                    .as_ref()
                    .map(|s| (s.0.clone(), s.1, s.2));
                self.begin_composer_paste();
                if self.chat_session.input.mode == Mode::Command {
                    self.chat_session.input.command_paste(&text);
                } else {
                    self.paste_into_composer(&text);
                }
                let unchanged = match (&self.ui.status, &before) {
                    (Some(a), Some(b)) => a.0 == b.0 && a.1 == b.1 && a.2 == b.2,
                    (None, None) => true,
                    _ => false,
                };
                if unchanged {
                    self.set_status("text pasted from clipboard", false);
                }
                self.finish_composer_paste();
            }
            Ok(crate::clipboard::Paste::Empty) => {
                self.set_status("clipboard is empty", false);
            }
            Err(e) => self.set_status(e, true),
        }
    }

    /// Up / Down move the cursor in a multi-line draft like in any text box
    /// (also in vim INSERT mode); a single-line draft uses Up / Down for
    /// history instead.
    pub(super) fn text_nav(&self) -> bool {
        self.ui.layout.input_rows.0 > 1
    }

    pub(super) async fn on_key(&mut self, k: KeyEvent) {
        // Typing or moving the cursor brings the box back to the cursor.
        self.ui.pointer.clear_input_scroll();
        // The path menu only lives while the box holds an `/import` path.
        if self.ui.path.is_open()
            && crate::pathcomp::typed_arg(&self.chat_session.input.text).is_none()
        {
            self.ui.path.set_open(false);
        }
        if let Some(modal) = self.ui.windows.active_modal() {
            self.on_modal_key(modal, k).await;
            return;
        }
        if self.chat_session.pending_ask.is_some() {
            self.on_ask_key(k).await;
            return;
        }
        // While an impersonation streams into the box, the box is the
        // model's: editing keys do nothing (the next chunk would
        // overwrite them anyway). Esc (stop, keeping the partial text)
        // and Ctrl+C (quit) still get through below.
        if self.impersonating() {
            if self.is_key(crate::keybinds::Action::QuitOrClear, &k) {
                self.quit().await;
                return;
            }
            if !self.is_key(crate::keybinds::Action::Stop, &k) {
                return;
            }
        }
        self.on_editor_key(k).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::{Outcome, Pending};
    use super::*;
    use crate::character::Character;
    use crate::chat;
    use crate::chat::ChatState;
    use crate::gen::GenEvent;
    use crate::services::Stamp;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::time::{Duration, Instant};

    fn app() -> App {
        let chat = ChatState::from_parts(
            "",
            "",
            "",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            Vec::new(),
        );
        App::for_test(serde_json::json!({}), Character::default(), chat)
    }

    #[tokio::test]
    async fn typing_goes_straight_to_the_bottom() {
        let mut a = app();
        a.chat_session.scroll = 40;
        a.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.input.text, "x");
        assert_eq!(
            a.chat_session.scroll, 0,
            "typing goes straight to the newest message"
        );
        // Backspace (editing without inserting) engages the composer too.
        a.chat_session.scroll = 40;
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.scroll, 0);
        // PageUp still scrolls up from there.
        a.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE))
            .await;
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
        assert_eq!(
            a.chat_session.scroll, 0,
            "clicking the indicator jumps to the bottom"
        );
    }

    #[tokio::test]
    async fn clicking_an_inline_image_opens_the_fullscreen_picture_viewer() {
        let mut a = app();
        // Decode a tiny unique picture into the shared image cache.
        let mut img = image::RgbImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let src = format!(
            "data:image/png;name=clicktest;base64,{}",
            crate::base64::encode(&png)
        );
        let _ = crate::inlineimg::resolve(&src);
        let loaded = crate::inlineimg::decode_bytes(src.clone(), &png).unwrap();
        crate::inlineimg::complete(&src, Ok(loaded));

        a.chat_session.input.text.clear();
        a.chat_session.input.cursor = 0;
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        a.ui.layout.image_hits = vec![crate::inlineimg::ImageHit {
            rect: ratatui::layout::Rect::new(4, 3, 10, 4),
            key: src,
            title: "bowl".to_string(),
        }];
        let mouse = |kind| crossterm::event::MouseEvent {
            kind,
            column: 6,
            row: 4,
            modifiers: KeyModifiers::NONE,
        };
        use crossterm::event::{MouseButton, MouseEventKind};
        a.on_mouse(mouse(MouseEventKind::Down(MouseButton::Left)))
            .await;
        a.on_mouse(mouse(MouseEventKind::Up(MouseButton::Left)))
            .await;
        let modal = a.ui.windows.image_modal().expect("image viewer opened");
        assert_eq!(modal.title, "bowl");
        // A click inside the viewer closes it again.
        a.on_mouse(mouse(MouseEventKind::Down(MouseButton::Left)))
            .await;
        assert!(a.ui.windows.image_modal().is_none());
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
        assert_eq!(
            a.chat_session.input.text, "hello world",
            "streamed straight into the box"
        );
        assert!(a.runtime.jobs.is_generating(), "still generating");
        // Typing and paste are disabled while it processes.
        a.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .await;
        assert_eq!(
            a.chat_session.input.text, "hello world",
            "typing ignored while impersonating"
        );
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.input.text, "hello world");
        a.on_event(crossterm::event::Event::Paste("!".to_string()))
            .await;
        assert_eq!(
            a.chat_session.input.text, "hello world",
            "paste ignored while impersonating"
        );
        // Esc still stops it, keeping the partial text in the box.
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .await;
        assert!(
            !a.runtime.jobs.is_generating(),
            "Esc stopped the impersonation"
        );
        assert_eq!(
            a.chat_session.input.text, "hello world",
            "partial impersonation kept"
        );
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
        assert_eq!(
            a.chat_session.input.text, "my draft",
            "failure restores the draft"
        );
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
            a.clean_continuation("Hello there.", "How are you?")
                .as_deref(),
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
            a.clean_continuation("the letter insi", "de was dated")
                .as_deref(),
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
            a.clean_continuation("born in", "2007, in the spring")
                .as_deref(),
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
        a.chat_session.chat.push_message(chat::assistant_message(
            "Tarpi",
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
        assert!(
            shown.contains("Her nails scrape"),
            "display joins at the word boundary: {shown:.100}"
        );
        // (The display's auto-closer is consumed as the italic delimiter
        // by styling, so it never appears as a literal span; the finish
        // assert below pins the saved text, closer included.)
        a.finish_generation(Outcome::Done).await;
        assert_eq!(
            chat::mes(a.chat_session.chat.messages().last().unwrap()),
            "*Her breath hitches. Her nails scrape his shoulder, leaving crescents in the fabric.",
            "spaced at the word boundary; no synthetic closer stored (display-only)"
        );
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_insert_mode() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .await;
        assert_eq!(a.chat_session.input.text, "ab\n");
        assert_eq!(a.chat_session.input.cursor, 3);
    }

    #[tokio::test]
    async fn plain_enter_never_adds_a_new_line() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .await;
        assert!(!a.chat_session.input.text.contains('\n'));

        // merged: ctrl_j_no_longer_adds_a_new_line

        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL))
            .await;
        assert_eq!(a.chat_session.input.text, "ab");
    }

    #[tokio::test]
    async fn ctrl_c_clears_a_non_empty_box_instead_of_quitting() {
        let mut a = app();
        a.chat_session.input.insert_str("a draft to keep");
        a.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .await;
        assert_eq!(a.chat_session.input.text, "");
        assert!(
            !a.runtime.should_quit,
            "Ctrl+C cleared the box instead of quitting"
        );
        // An empty box still quits on Ctrl+C.
        a.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .await;
        assert!(a.runtime.should_quit);
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_in_normal_mode() {
        let mut a = app();
        a.chat_session.input.insert_str("ab");
        a.chat_session.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .await;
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
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.input.cursor, 3);
    }

    #[tokio::test]
    async fn down_reaches_the_empty_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\n");
        a.chat_session.input.enter_normal();
        a.chat_session.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .await;
        assert_eq!(
            a.chat_session.input.cursor, 6,
            "the empty last line is reachable"
        );
    }

    #[tokio::test]
    async fn j_reaches_the_last_line_in_vim_normal_mode() {
        let mut a = app();
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\ncc");
        a.chat_session.input.enter_normal();
        a.chat_session.input.cursor = 3;
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.input.cursor, 6);
    }

    #[tokio::test]
    async fn arrow_up_down_move_lines_in_vim_insert_mode() {
        let mut a = app();
        a.chat_session.vim = true;
        a.chat_session.input.configure(true, vec!['q', 'q']);
        a.chat_session.input.insert_str("aa\nbb\ncc");
        a.chat_session.input.cursor = 0;
        a.ui.layout.input_rows.0 = 3;
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.cursor, 3);
        assert_eq!(a.chat_session.input.mode, Mode::Insert);
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(a.chat_session.input.cursor, 6);
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.cursor, 3);
        assert_eq!(a.chat_session.input.mode, Mode::Insert);
    }

    #[tokio::test]
    async fn arrow_up_down_keep_column_across_short_lines_with_or_without_vim() {
        for vim in [false, true] {
            let mut a = app();
            a.chat_session.vim = vim;
            a.chat_session.input.configure(vim, vec!['q', 'q']);
            a.chat_session.input.insert_str("abcdef\nx\nabcdef");
            a.chat_session.input.cursor = 5;
            a.ui.layout.input_rows.0 = 3;
            a.ui.layout.input_w = 40;
            a.on_key(key(KeyCode::Down)).await;
            a.on_key(key(KeyCode::Down)).await;
            assert_eq!(
                a.chat_session.input.cursor, 14,
                "vim={vim}: Down keeps column 5 on the long line after the short one"
            );
            a.on_key(key(KeyCode::Up)).await;
            a.on_key(key(KeyCode::Up)).await;
            assert_eq!(
                a.chat_session.input.cursor, 5,
                "vim={vim}: Up returns to column 5"
            );
        }
    }

    #[tokio::test]
    async fn shift_enter_adds_a_new_line_while_editing_a_message() {
        let mut a = app();
        a.chat_session
            .chat
            .push_message(serde_json::json!({"mes": "hello", "is_user": false}));
        a.begin_edit(0);
        assert!(a.chat_session.editing.is_some());
        assert_eq!(a.chat_session.input.mode, Mode::Insert);
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .await;
        assert!(
            a.chat_session.editing.is_some(),
            "Shift+Enter saved the edit"
        );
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
            imp: crate::app::types::ImpState::new(),
            tool_calls: Vec::new(),
        };
        for (text, tokens) in chunks {
            p.push_chunk(text, *tokens);
        }
        p
    }

    #[tokio::test]
    async fn a_finished_stream_drains_at_streaming_speed_before_the_reply_lands() {
        let mut a = app();
        a.runtime
            .config
            .apply_legacy_settings(&crate::settings::Settings::new(
                serde_json::json!({"power_user": {"streaming_speed": 9999}}),
            ));
        a.runtime
            .jobs
            .set_pending(pending_with(&[("hello ", 1), ("world", 1)]));
        let before = a.chat_session.chat.messages().len();
        // The stream is over, but two tokens are still undrawn: the reply
        // must not land whole yet.
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(
            a.runtime.jobs.is_generating(),
            "reply finished while tokens were still undrawn"
        );
        assert_eq!(a.chat_session.chat.messages().len(), before);
        // Ticks draw the rest out; only then does the reply complete.
        for _ in 0..100 {
            if !a.runtime.jobs.is_generating() {
                break;
            }
            a.on_tick().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !a.runtime.jobs.is_generating(),
            "drained reply never finished"
        );
        let last = a.chat_session.chat.messages().last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hello world");
    }

    #[tokio::test]
    async fn an_impersonation_lands_in_the_box_not_the_chat() {
        let mut a = app();
        let before = a.chat_session.chat.messages().len();
        let mut p = pending_with(&[("I was just thinking that too.", 1)]);
        p.impersonate = true;
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(!a.runtime.jobs.is_generating());
        assert_eq!(
            a.chat_session.chat.messages().len(),
            before,
            "chat file content unchanged"
        );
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
        a.on_gen_event((
            a.runtime.jobs.id(),
            GenEvent::Reason("because reasons".into()),
        ))
        .await;
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last = a.chat_session.chat.messages().last().expect("reply landed");
        assert_eq!(
            crate::chat::reasoning_of(last),
            Some("because reasons"),
            "no preset keeps provider reasoning"
        );

        // merged: reasoning_is_stored_under_the_none_preset

        // The built-in `none` preset must not veto provider-reported
        // reasoning: display is controlled by `/formatting` for all presets.
        let mut a = app();
        a.chat_session.preset = Some(crate::preset::none_preset());
        let mut p = pending_with(&[("the reply", 1)]);
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((
            a.runtime.jobs.id(),
            GenEvent::Reason("because reasons".into()),
        ))
        .await;
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last = a.chat_session.chat.messages().last().expect("reply landed");
        assert_eq!(
            crate::chat::reasoning_of(last),
            Some("because reasons"),
            "none preset keeps provider reasoning"
        );

        // merged: reasoning_is_stored_under_a_file_preset

        let mut a = app();
        let mut preset = crate::preset::Preset::default();
        preset.name = "T".into();
        a.chat_session.preset = Some(preset);
        let mut p = pending_with(&[("the reply", 1)]);
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((
            a.runtime.jobs.id(),
            GenEvent::Reason("because reasons".into()),
        ))
        .await;
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last = a.chat_session.chat.messages().last().expect("reply landed");
        assert_eq!(
            crate::chat::reasoning_of(last),
            Some("because reasons"),
            "file presets store provider reasoning too"
        );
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
        let tag = format!(
            "tarpi-preset-tilde-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let dir = home.join(&tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MyPreset.json"), b"{}").unwrap();
        let cleanup = CleanupRm(dir.clone());

        let mut a = app();
        let typed = format!("/import ~/{tag}");
        a.chat_session.input.text = typed.clone();
        a.chat_session.input.cursor = typed.chars().count();
        a.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .await;
        assert!(
            a.ui.path.is_open(),
            "Tab should open the path menu: {:?}",
            a.chat_session.input.text
        );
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
    async fn clicking_any_message_edits_it_directly() {
        let mut a = app();
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "first words"));
        a.chat_session.chat.push_message(chat::assistant_message(
            "Al",
            "second words",
            "m",
            "t",
            "t",
        ));
        a.build_lines(80);
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let row_of = |a: &App| {
            a.ui.layout
                .line_map
                .iter()
                .find(|(i, _, _)| *i == 1)
                .unwrap()
                .1 as u16
        };

        // A click on any message opens it for editing immediately.
        a.tap_message(5, row_of(&a)).await;
        assert!(a.chat_session.editing.is_some(), "click opens the edit");
        assert_eq!(a.chat_session.input.text, "second words");

        // Cancelling restores the draft; clicking again still works.
        a.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .await;
        assert!(a.chat_session.editing.is_none());
        a.tap_message(5, row_of(&a)).await;
        assert!(a.chat_session.editing.is_some());
        a.chat_session.input.insert_str("!");
        a.commit_edit().await;
        assert_eq!(
            chat::mes(&a.chat_session.chat.messages()[1]),
            "second words!"
        );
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
        let mut p = crate::preset::Preset::default();
        p.name = "T".into();
        a.chat_session.preset = Some(p);
        let mut m = chat::assistant_message("Al", "the reply", "m", "t", "t");
        chat::set_reasoning(&mut m, Some("because reasons are deep"));
        a.chat_session.chat.push_message(m);

        // Default (collapsed): header only, no thought text.
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("thinking"), "{text}");
        assert!(
            !text.contains("because reasons"),
            "collapsed hides the thoughts: {text}"
        );
        assert_eq!(a.ui.render.reasoning_ranges().len(), 1);

        // Clicking the header (tap_message) expands it.
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let header_row = a.ui.render.reasoning_at(0).unwrap().1 as u16;
        a.tap_message(3, header_row).await;
        let text = lines_text(&a.build_lines(80));
        assert!(
            text.contains("because reasons are deep"),
            "click expands: {text}"
        );

        // Formatting expanded: shown without any click.
        a.ui.render.clear_toggles();
        a.runtime
            .config
            .edit_power_user(|p| p.thinking_display = "expanded".to_string());
        let lines = a.build_lines(80);
        let text = lines_text(&lines);
        assert!(
            text.contains("because reasons are deep"),
            "expanded mode: {text}"
        );
        // One blank row separates the thoughts from the reply, and clicking
        // that row folds the block too.
        let (_, _s, e) = a.ui.render.reasoning_at(0).expect("reasoning range");
        let blank_row = lines[e - 1]
            .spans
            .iter()
            .map(|sp| sp.content.to_string())
            .collect::<String>();
        assert_eq!(blank_row, "", "blank row below thinking");
        assert!(lines[e]
            .spans
            .iter()
            .map(|sp| sp.content.to_string())
            .collect::<String>()
            .contains("the reply"));
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 80, 24);
        a.tap_message(3, (e - 1) as u16).await;
        let text = lines_text(&a.build_lines(80));
        assert!(
            !text.contains("because reasons are deep"),
            "clicking the blank row collapses thinking: {text}"
        );

        // Formatting hidden: nothing at all.
        a.runtime
            .config
            .edit_power_user(|p| p.thinking_display = "hidden".to_string());
        let text = lines_text(&a.build_lines(80));
        assert!(!text.contains("thinking"), "hidden mode: {text}");
        assert!(!text.contains("because reasons"), "hidden mode: {text}");
    }

    #[tokio::test]
    async fn thinking_sits_below_the_swipe_counter() {
        let mut a = app();
        let mut p = crate::preset::Preset::default();
        p.name = "T".into();
        a.chat_session.preset = Some(p);
        let mut m = chat::assistant_message("Al", "the reply body", "m", "t", "t");
        chat::add_swipe(&mut m, "another swipe", "m", "t", "t");
        chat::set_swipe(&mut m, 0);
        chat::set_reasoning(&mut m, Some("because reasons"));
        a.chat_session.chat.push_message(m);
        a.runtime
            .config
            .edit_power_user(|p| p.thinking_display = "expanded".to_string());
        let text = lines_text(&a.build_lines(80));
        let counter_at = text.find("\u{2039}1/2\u{203a}").expect("swipe counter");
        let thinking_at = text.find("thinking").expect("thinking header");
        let body_at = text.find("the reply body").expect("body");
        assert!(counter_at < thinking_at, "counter above thinking: {text}");
        assert!(thinking_at < body_at, "thinking above body: {text}");
    }

    #[tokio::test]
    async fn swipe_counter_and_button_only_show_on_the_last_reply() {
        let mut a = app();
        let mut old = chat::assistant_message("Al", "older reply", "m", "t", "t");
        chat::add_swipe(&mut old, "older alt", "m", "t", "t");
        chat::set_swipe(&mut old, 0);
        a.chat_session.chat.push_message(old);
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "next"));
        let mut newest = chat::assistant_message("Al", "newest", "m", "t", "t");
        chat::add_swipe(&mut newest, "newest alt", "m", "t", "t");
        chat::set_swipe(&mut newest, 0);
        a.chat_session.chat.push_message(newest);
        let text = lines_text(&a.build_lines(80));
        assert_eq!(
            text.matches("\u{2039}1/2\u{203a}").count(),
            1,
            "only the last reply shows the swipe counter: {text}"
        );
        let swipeable = a.swipe_bar_info().expect("last reply is swipeable");
        assert_eq!(swipeable, (0, 2, false));
    }

    #[tokio::test]
    async fn markup_modes_render_strip_and_raw_with_editing_raw() {
        use crate::markup::MarkupMode;
        let mut a = app();
        // Hermetic: `App::new` loads the real active preset/settings,
        // whose display scripts and formatting would leak in here.
        a.chat_session.preset = None;
        a.chat_session.regex_engine =
            std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        let raw = "**bold** <font color=\"#ff0000\">hi</font> there";
        a.chat_session
            .chat
            .push_message(chat::assistant_message("Al", raw, "m", "t", "t"));
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "## heading\n- an item"));

        // Render (default): Markdown and HTML become terminal styling.
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Render);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("bold"), "render keeps words: {text}");
        assert!(text.contains("hi"), "render keeps words: {text}");
        assert!(text.contains("heading"), "render heading text kept: {text}");
        assert!(text.contains("an item"), "render list item kept: {text}");
        assert!(!text.contains("<font"), "no HTML tags in render: {text}");
        assert!(!text.contains("##"), "no heading markers in render: {text}");
        assert!(!text.contains("**"), "no bold markers in render: {text}");
        // ...and the stored messages are untouched.
        assert_eq!(crate::chat::mes(&a.chat_session.chat.messages()[0]), raw);

        // Strip: old hide-markup behaviour, words stay.
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Strip);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("bold"), "words kept: {text}");
        assert!(text.contains("hi"), "words kept: {text}");
        assert!(!text.contains("<font"), "no HTML tags: {text}");
        assert!(text.contains("heading"), "heading text kept: {text}");
        assert!(text.contains("an item"), "list text kept: {text}");
        assert!(!text.contains("##"), "no heading markers: {text}");
        assert_eq!(crate::chat::mes(&a.chat_session.chat.messages()[0]), raw);

        // Raw: the markup is shown exactly as written.
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Raw);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("<font"), "raw HTML tag: {text}");
        assert!(text.contains("##"), "raw heading markers: {text}");
        assert!(text.contains("**bold**"), "raw bold markers: {text}");

        // Editing a message shows the raw markup again: in the input box
        // it was loaded into, and in the chat line behind it.
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Render);
        a.begin_edit(0);
        assert_eq!(
            a.chat_session.input.text, raw,
            "the editor holds the raw text"
        );
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("<font"), "raw while editing: {text}");
        // The other message is still rendered while this one is edited.
        assert!(!text.contains("##"), "others still rendered: {text}");

        // Markup blocks: render shows a preset panel, strip hides markup
        // blocks whole, raw shows the stored comment/panel source.
        a.cancel_edit();
        let tracked = "<!--\n**scene**:\n* region: Vale\n-->\nReal prose words.";
        let idx = a.chat_session.chat.messages().len();
        a.chat_session
            .chat
            .push_message(chat::assistant_message("Al", tracked, "m", "t", "t"));
        let mut script = crate::preset::RegexScript::default();
        script.id = "t".into();
        script.script_name = "tracker".into();
        script.find_regex = "/<!--[\\s\\S]*?-->/g".into();
        script.replace_string =
            "<details><summary>Scene</summary><div>SCENE SECRET</div></details>".into();
        script.placement = vec![2];
        script.markdown_only = true;
        let mut preset = crate::preset::Preset::default();
        preset.regex_scripts = vec![script];
        a.chat_session.regex_engine =
            std::sync::Arc::new(crate::regexscript::RegexEngine::from_preset(&preset));
        a.runtime
            .config
            .edit_power_user(|p| p.preset_display = "native".to_string());
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Render);
        let text = lines_text(&a.build_lines(80));
        assert!(
            text.contains("SCENE SECRET"),
            "preset panel renders when on: {text}"
        );
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Strip);
        let text = lines_text(&a.build_lines(80));
        assert!(!text.contains("SCENE SECRET"), "no rendered panel: {text}");
        assert!(
            !text.contains("Vale"),
            "tracker comment hidden whole: {text}"
        );
        assert!(
            !text.contains("scene"),
            "tracker comment hidden whole: {text}"
        );
        assert!(text.contains("Real prose words"), "prose kept: {text}");
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Raw);
        let text = lines_text(&a.build_lines(80));
        assert!(
            text.contains("Vale"),
            "raw shows the stored tracker: {text}"
        );
        assert!(
            text.contains("<!--"),
            "raw shows the stored comment: {text}"
        );
        assert_eq!(
            crate::chat::mes(&a.chat_session.chat.messages()[idx]),
            tracked
        );

        // Preset display raw shows the model's text as-is even in render mode.
        a.runtime
            .config
            .edit_power_user(|p| p.preset_display = "raw".to_string());
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Render);
        let text = lines_text(&a.build_lines(80));
        assert!(
            text.contains("<!--"),
            "preset display raw shows source: {text}"
        );
        assert!(
            text.contains("Vale"),
            "preset display raw shows source: {text}"
        );
    }

    #[tokio::test]
    async fn image_render_modes_switch_text_and_hide_in_chat() {
        use crate::markup::{ImageRenderMode, MarkupMode};
        let mut a = app();
        a.chat_session.preset = None;
        a.chat_session.regex_engine =
            std::sync::Arc::new(crate::regexscript::RegexEngine::default());
        let src = "data:image/png;base64,AAAA";
        let raw = format!("before ![cat]({src}) after");
        a.chat_session
            .chat
            .push_message(chat::assistant_message("Al", &raw, "m", "t", "t"));
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Render);

        a.runtime
            .config
            .edit_power_user(|p| p.image_render = ImageRenderMode::Text);
        let text = lines_text(&a.build_lines(80));
        assert!(text.contains("[Image]"), "text mode: {text}");
        assert!(!text.contains("cat"), "text mode hides alt: {text}");
        assert!(
            text.contains("before") && text.contains("after"),
            "text mode keeps surrounding words: {text}"
        );

        a.runtime
            .config
            .edit_power_user(|p| p.image_render = ImageRenderMode::Hide);
        let text = lines_text(&a.build_lines(80));
        assert!(!text.contains("[Image]"), "hide mode: {text}");
        assert!(!text.contains("cat"), "hide mode hides alt: {text}");
        assert!(text.contains("before") && text.contains("after"), "{text}");

        // HTML/Markdown mode wins over the image setting.
        a.runtime
            .config
            .edit_power_user(|p| p.markup_render = MarkupMode::Strip);
        let text = lines_text(&a.build_lines(80));
        assert!(
            !text.contains("[Image]"),
            "strip ignores image text mode: {text}"
        );
        assert!(
            text.contains("cat"),
            "strip keeps stripped alt text: {text}"
        );
    }

    #[tokio::test]
    async fn thinking_flips_while_streaming_and_sticks_after() {
        let mut a = app();
        let mut p = crate::preset::Preset::default();
        p.name = "T".into();
        a.chat_session.preset = Some(p);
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
        assert!(
            text.contains("streamed thoughts"),
            "expanded by click: {text}"
        );

        // Finishing transfers the flip to the saved message.
        let mut p = a.runtime.jobs.take_pending().unwrap();
        p.reveal(0, Instant::now());
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        let last_idx = a.chat_session.chat.messages().len() - 1;
        assert!(a.ui.render.is_toggled(last_idx), "flip transferred");
        let text = lines_text(&a.build_lines(80));
        assert!(
            text.contains("streamed thoughts"),
            "still expanded after landing: {text}"
        );
    }

    #[tokio::test]
    async fn system_is_disabled_while_a_preset_is_active() {
        let mut a = app();
        let mut p = crate::preset::Preset::default();
        p.name = "MiniVoyage".into();
        a.chat_session.preset = Some(p);
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .await;
        assert!(
            !a.runtime.open_system,
            "/system must not open under a preset"
        );
        let (msg, err) = a.status_line();
        assert!(
            err && msg.contains("MiniVoyage"),
            "refusal names the preset: {msg:?}"
        );

        a.chat_session.preset = None;
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .await;
        assert!(
            a.runtime.open_system,
            "/system opens again with no preset on"
        );
        a.runtime.open_system = false;

        // The built-in none preset does not disable it either: its empty
        // `main` block is what `/system` fills.
        a.chat_session.preset = Some(crate::preset::none_preset());
        a.chat_session.input.insert_str("/system");
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .await;
        assert!(
            a.runtime.open_system,
            "/system opens under the built-in none"
        );
    }

    #[tokio::test]
    async fn ctrl_t_cycles_reply_commands_in_the_composer() {
        let mut a = app();
        a.chat_session.input.insert_str("/n some nudge");
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        a.on_key(ctrl_t).await;
        assert_eq!(a.chat_session.input.text, "/regen some nudge");
        a.on_key(ctrl_t).await;
        assert_eq!(a.chat_session.input.text, "/swipe some nudge");
        a.on_key(ctrl_t).await;
        assert_eq!(a.chat_session.input.text, "/next some nudge");
        a.on_key(ctrl_t).await;
        assert_eq!(a.chat_session.input.text, "/regen some nudge");

        // Ordinary input, other commands, and messages that merely mention
        // one are left untouched.
        for text in ["hello", "/api", "/undo 2", "say /regen now"] {
            let mut a = app();
            a.chat_session.input.insert_str(text);
            a.on_key(ctrl_t).await;
            assert_eq!(a.chat_session.input.text, text, "{text:?}");
        }

        // While editing an existing message the same text is not a command.
        let mut a = app();
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "/n nudge"));
        let last = a.chat_session.chat.messages().len() - 1;
        a.begin_edit(last);
        a.on_key(ctrl_t).await;
        assert_eq!(a.chat_session.input.text, "/n nudge");
    }

    #[tokio::test]
    async fn a_finished_stream_with_nothing_queued_finishes_at_once() {
        let mut a = app();
        a.runtime
            .config
            .apply_legacy_settings(&crate::settings::Settings::new(
                serde_json::json!({"power_user": {"streaming_speed": 5}}),
            ));
        let mut p = pending_with(&[("hi", 1)]);
        p.reveal(0, Instant::now()); // shown, queue empty
        a.runtime.jobs.set_pending(p);
        a.on_gen_event((a.runtime.jobs.id(), GenEvent::Done)).await;
        assert!(
            !a.runtime.jobs.is_generating(),
            "nothing queued: no reason to wait"
        );
        let last = a.chat_session.chat.messages().last().expect("reply landed");
        assert_eq!(crate::chat::mes(last), "hi");
    }

    #[tokio::test]
    async fn shift_enter_keeps_an_edit_open_in_normal_mode() {
        let mut a = app();
        a.chat_session
            .chat
            .push_message(serde_json::json!({"mes": "hello", "is_user": false}));
        a.begin_edit(0);
        a.chat_session.input.enter_normal();
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .await;
        assert!(
            a.chat_session.editing.is_some(),
            "Shift+Enter saved the edit in NORMAL mode"
        );
        assert_eq!(a.chat_session.input.text, "hell\no");
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// An app whose history is in memory only (populated directly, no
    /// sending: that would reload the real API connection and generate).
    fn app_with_msg_hist() -> App {
        let mut a = app();
        a.chat_session
            .hist
            .replace(crate::history::History::at(None));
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
        assert_eq!(
            a.chat_session.input.text, "",
            "Down past the newest puts the draft back"
        );
        assert_eq!(
            a.chat_session.scroll, 0,
            "Up/Down walk the history, they do not scroll"
        );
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
    async fn deleting_with_ctrl_d_ends_the_history_walk() {
        let mut a = app_with_msg_hist();
        a.on_key(key(KeyCode::Up)).await;
        assert_eq!(a.chat_session.input.text, "second message");
        assert!(a.chat_session.hist.pos().is_some());
        a.chat_session.input.cursor = 0;
        a.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL))
            .await;
        assert_eq!(a.chat_session.input.text, "econd message");
        assert!(
            a.chat_session.hist.pos().is_none(),
            "editing the recalled entry ends the history walk"
        );
    }

    #[tokio::test]
    async fn up_down_do_not_scroll_without_a_history_walk() {
        let mut a = app_with_msg_hist();
        a.chat_session
            .hist
            .replace(crate::history::History::at(None));
        a.chat_session.scroll = 5;
        a.on_key(key(KeyCode::Up)).await;
        a.on_key(key(KeyCode::Down)).await;
        assert_eq!(
            a.chat_session.scroll, 5,
            "Up/Down no longer scroll the chat"
        );
    }

    #[tokio::test]
    async fn a_run_command_is_recorded_and_walked_back() {
        let mut a = app();
        a.chat_session
            .hist
            .replace(crate::history::History::at(None));
        a.chat_session.input.insert_str("/help");
        a.on_key(key(KeyCode::Enter)).await;
        assert_eq!(
            a.chat_session.hist.len(),
            1,
            "the run command was not recorded"
        );
        assert_eq!(
            a.chat_session.hist.get(0).map(|s| s.as_str()),
            Some("/help")
        );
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
        assert_eq!(
            a.chat_session.input.text, "/chats",
            "bare / + Up should recall the command"
        );
    }

    #[tokio::test]
    async fn the_command_walk_from_a_bare_slash_still_works() {
        let mut a = app();
        a.chat_session
            .hist
            .replace(crate::history::History::at(None));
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
        a.runtime
            .jobs
            .set_pending_prompt(crate::app::types::PendingGen {
                stamp: newer,
                conn: crate::conn::Connection::new("llamacpp_server", "t").unwrap(),
                replace_last: false,
                reset: false,
                continue_from: None,
                impersonate: false,
                box_before: String::new(),
                allow_tools: true,
            });
        let stale = Stamp {
            job_id: newer.job_id - 1,
            ..newer
        };
        let tp = crate::textgen::TgPrompt {
            prompt: String::new(),
            messages: Vec::new(),
            stop: Vec::new(),
            guard: Vec::new(),
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            extra_fields: Vec::new(),
            split: 0,
            view: 0,
            hidden: 0,
            warn: None,
            lore_state: crate::lorebook::LoreState::default(),
        };
        assert!(
            !a.apply_prompt_ready(&stale, &tp, Some("embedding down".into())),
            "stale job must not apply"
        );
        assert!(
            a.ui.status.is_none(),
            "stale job's embedding error is dropped"
        );
        assert!(
            a.runtime.jobs.pending_prompt().is_some(),
            "the newer dispatch is still pending"
        );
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
        assert!(std::sync::Arc::ptr_eq(
            &a.chat_session.regex_engine,
            &engine
        ));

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
    #[test]
    fn pointer_motion_only_redraws_when_a_button_hover_changes() {
        let mut a = app();
        a.ui.layout.send_btn = ratatui::layout::Rect::new(10, 20, 8, 1);
        let moved = |x, y| crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Moved,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(
            !a.on_hover_move(moved(1, 1)),
            "motion in empty space needs no frame"
        );
        assert!(
            a.on_hover_move(moved(12, 20)),
            "entering the button highlights it"
        );
        assert!(
            !a.on_hover_move(moved(14, 20)),
            "motion inside the same button needs no frame"
        );
        assert!(
            a.on_hover_move(moved(1, 1)),
            "leaving the button clears the highlight"
        );
        assert_eq!(a.ui.pointer.hover(), Some((1, 1)));
    }

    #[tokio::test]
    async fn a_model_tool_call_runs_locally_and_is_recorded_then_capped() {
        let mut a = app();
        let dir =
            std::env::temp_dir().join(format!("tarpi-tool-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        a.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir.clone()));
        a.runtime.backend.replace(None);
        a.chat_session.tools.max_rounds = 1;
        a.chat_session
            .chat
            .push_message(chat::user_message("Bob", "Roll 2d6+1 for me"));
        let mut p = pending_with(&[]);
        p.started = chat::now_iso();
        a.runtime.jobs.set_pending(p);
        let id = a.runtime.jobs.id();
        let call = crate::tools::ToolCall::new(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1"}"#,
        );
        a.on_gen_event((id, GenEvent::ToolCall(call))).await;
        a.on_gen_event((id, GenEvent::Done)).await;

        // The tool ran, but the follow-up could not start (no API
        // connection): the turn-local trace is removed instead of leaving a
        // dangling tool-call/result exchange in the chat.
        let msgs = a.chat_session.chat.messages();
        assert_eq!(msgs.len(), 1, "only the user message remains");
        assert!(chat::is_user(&msgs[0]));
        assert!(!chat::has_tool_calls(&msgs[0]) && !chat::is_tool_result(&msgs[0]));
        assert!(!a.chat_session.tool_turn_active);
        assert_eq!(
            a.chat_session.tool_rounds, 0,
            "a failed follow-up resets the counter"
        );
        let status = &a.ui.status.as_ref().expect("follow-up status").0;
        assert!(status.contains("no API connection"), "{status}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_tool_call_returned_after_the_round_cap_is_not_executed() {
        let mut a = app();
        a.chat_session.tools.max_rounds = 1;
        a.chat_session
            .chat
            .push_message(chat::user_message("Bob", "Roll for me"));
        // Simulate the final, tool-less follow-up request after one round.
        a.chat_session.tool_rounds = 1;
        let mut p = pending_with(&[("final answer", 0)]);
        p.started = chat::now_iso();
        a.runtime.jobs.set_pending(p);
        let id = a.runtime.jobs.id();
        let call = crate::tools::ToolCall::new(
            "call_extra",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d20"}"#,
        );
        a.on_gen_event((id, GenEvent::ToolCall(call))).await;
        a.on_gen_event((id, GenEvent::Done)).await;

        let msgs = a.chat_session.chat.messages();
        assert_eq!(msgs.len(), 2, "the stray tool call is ignored");
        assert!(!chat::is_generated(&msgs[1]) || !chat::has_tool_calls(&msgs[1]));
        assert_eq!(chat::mes(&msgs[1]), "final answer");
        assert!(!chat::is_tool_result(&msgs[1]));
        assert_eq!(a.chat_session.tool_rounds, 0);
    }
    #[tokio::test]
    async fn tapping_text_inputs_starts_the_phone_keyboard_handoff() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let down = |x, y| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };

        // The composer (existing behaviour, through the shared helper).
        let mut a = app();
        a.set_touch(true);
        a.chat_session.tap_open_keyboard = true;
        a.ui.layout.input_area = ratatui::layout::Rect::new(0, 0, 20, 4);
        a.ui.layout.input_text_area = ratatui::layout::Rect::new(1, 1, 18, 2);
        a.on_mouse(down(2, 1)).await;
        assert!(!a.mouse_reporting(), "mouse reporting off for the keyboard");
        assert!(a
            .runtime
            .effects
            .iter()
            .any(|e| matches!(e, crate::services::Effect::SetMouse(false))));
        assert!(a.ui.terminal.mouse_back_at().is_some());
        // Keyboard opening (terminal shrinks) restores tap reporting at once.
        a.on_resize(40);
        a.on_resize(24);
        assert!(a.ui.terminal.keyboard_up());
        assert!(a.mouse_reporting());
        assert!(a.ui.terminal.mouse_back_at().is_none());

        // The composer border lines also count as the input box.
        let mut border = app();
        border.set_touch(true);
        border.chat_session.tap_open_keyboard = true;
        border.ui.layout.input_area = ratatui::layout::Rect::new(0, 0, 20, 4);
        border.ui.layout.input_text_area = ratatui::layout::Rect::new(1, 1, 18, 2);
        border.on_mouse(down(0, 0)).await;
        assert!(
            !border.mouse_reporting(),
            "tapping the composer border opens the keyboard too"
        );
        assert_eq!(
            border.chat_session.input.cursor, 0,
            "border tap leaves the cursor alone"
        );

        // The setting turns the handoff off.
        let mut off = app();
        off.set_touch(true);
        off.chat_session.tap_open_keyboard = false;
        off.ui.layout.input_area = ratatui::layout::Rect::new(0, 0, 20, 4);
        off.ui.layout.input_text_area = ratatui::layout::Rect::new(1, 1, 18, 2);
        off.on_mouse(down(2, 1)).await;
        assert!(
            off.mouse_reporting(),
            "open_keyboard_on_tap: false leaves mouse reporting on"
        );

        // /search query line.
        let mut a = app();
        a.set_touch(true);
        a.chat_session.tap_open_keyboard = true;
        a.open_search("hello".to_string());
        if let Some(s) = a.ui.windows.search_mut() {
            s.query_area = ratatui::layout::Rect::new(0, 1, 60, 1);
        }
        a.on_mouse(down(2, 1)).await;
        assert!(!a.mouse_reporting(), "search query tap opens the keyboard");
        assert!(a.ui.windows.search().is_some(), "search stays open");

        // /help query line: a tap there hands off; a tap elsewhere closes.
        let mut a = app();
        a.set_touch(true);
        a.chat_session.tap_open_keyboard = true;
        a.ui.windows.set_show_help(true);
        a.ui.layout.help_query_area = ratatui::layout::Rect::new(0, 1, 60, 1);
        a.on_mouse(down(2, 1)).await;
        assert!(!a.mouse_reporting(), "help query tap opens the keyboard");
        assert!(a.ui.windows.show_help(), "help stays open on a query tap");
        let mut a = app();
        a.set_touch(true);
        a.ui.windows.set_show_help(true);
        a.ui.layout.help_query_area = ratatui::layout::Rect::new(0, 1, 60, 1);
        a.on_mouse(down(2, 10)).await;
        assert!(
            !a.ui.windows.show_help(),
            "a tap outside the query closes help"
        );

        // Tool `ask` custom-answer row.
        let mut a = app();
        a.set_touch(true);
        a.chat_session.tap_open_keyboard = true;
        let mut ask = crate::toolask::PendingAsk::new(
            crate::tools::ToolCall::new("c1", crate::tools::ASK, "{}"),
            crate::tools::AskRequest {
                title: "Pick".into(),
                question: "Which?".into(),
                choices: vec!["Left".into()],
                allow_custom: true,
            },
            Vec::new(),
        );
        ask.rows = vec![
            (ratatui::layout::Rect::new(0, 5, 30, 1), 0),
            (ratatui::layout::Rect::new(0, 6, 30, 1), 1),
        ];
        a.chat_session.pending_ask = Some(ask);
        a.on_mouse(down(2, 6)).await;
        assert!(!a.mouse_reporting(), "custom answer tap opens the keyboard");
        assert!(a
            .chat_session
            .pending_ask
            .as_ref()
            .is_some_and(|ask| ask.custom_active));
    }

    #[tokio::test]
    async fn pasting_into_the_greeting_editor_scrolls_to_the_cursor() {
        let mut a = app();
        let mut g = crate::greetedit::GreetEdit::new(&a.chat_session.input);
        g.follow = false;
        a.ui.windows.set_greet_edit(Some(g));
        a.on_event(crossterm::event::Event::Paste("hello\r\nworld".to_string()))
            .await;
        let g = a.ui.windows.greet_edit().expect("editor still open");
        assert_eq!(g.text(), "hello\nworld");
        assert!(g.follow, "paste brings the view back to the cursor");
    }

    #[tokio::test]
    async fn pasting_over_the_import_command_closes_the_path_menu() {
        let mut a = app();
        a.chat_session.input.insert_str("/import /tmp");
        a.chat_session.input.cursor = 0;
        a.ui.path.set_open(true);
        a.on_event(crossterm::event::Event::Paste("x".to_string()))
            .await;
        assert_eq!(a.chat_session.input.text, "x/import /tmp");
        assert!(!a.ui.path.is_open(), "stale path menu closed on paste");
    }

    #[tokio::test]
    async fn paste_goes_to_search_and_help_queries_and_not_behind_read_only_modals() {
        let mut a = app();
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "rainy day"));
        a.open_search(String::new());
        a.on_event(crossterm::event::Event::Paste("rain\nday".to_string()))
            .await;
        let search = a.ui.windows.search().expect("search still open");
        assert_eq!(search.query, "rain day");
        assert_eq!(search.hits.len(), 1);
        assert!(a.chat_session.input.text.is_empty());

        let mut a = app();
        a.ui.windows.set_show_help(true);
        a.ui.layout.help_scroll = 12;
        a.on_event(crossterm::event::Event::Paste("scrol\r\nling".to_string()))
            .await;
        assert_eq!(a.ui.windows.help_query(), "scrol ling");
        assert_eq!(a.ui.layout.help_scroll, 0);
        assert!(a.chat_session.input.text.is_empty());

        for modal in [
            crate::app::ActiveModal::PromptView,
            crate::app::ActiveModal::PosEdit,
            crate::app::ActiveModal::ImageModal,
        ] {
            assert_eq!(modal.paste_route(), crate::app::PasteRoute::Swallow);
        }
    }

    #[tokio::test]
    async fn dragging_image_files_attaches_them_and_keeps_other_paths() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-paste-files-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("my shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let other = dir.join("notes.txt");
        std::fs::write(&other, "hello").unwrap();
        let mut a = app();
        a.chat_session.scroll = 12;
        let pasted = format!(
            "'{}'\n{}",
            png.display(),
            other.display().to_string().replace(' ', "\\ ")
        );
        a.on_event(crossterm::event::Event::Paste(pasted)).await;
        assert_eq!(a.chat_session.input.text, "", "attachments are chips, not text");
        assert_eq!(a.chat_session.attachments.len(), 2);
        let names: Vec<&str> = a
            .chat_session
            .attachments
            .items()
            .iter()
            .map(|x| x.name())
            .collect();
        assert_eq!(names, vec!["my shot.png", "notes.txt"]);
        assert_eq!(a.chat_session.scroll, 0, "paste returns to the newest line");
        let status = a
            .ui
            .status
            .as_ref()
            .map(|s| s.0.clone())
            .unwrap_or_default();
        assert!(
            status.contains("image") && status.contains("file") && status.contains("attached"),
            "{status}"
        );

        // A single raw path with spaces (file-manager copy) also queues.
        let mut a = app();
        a.on_event(crossterm::event::Event::Paste(png.to_string_lossy().into_owned()))
            .await;
        assert_eq!(a.chat_session.attachments.len(), 1);
        assert_eq!(a.chat_session.attachments.items()[0].name(), "my shot.png");
        assert!(a.chat_session.input.text.is_empty());

        // A single image URL keeps the old markdown behaviour; a data URI is
        // prepared as a real image attachment.
        let mut a = app();
        a.on_event(crossterm::event::Event::Paste(
            "https://example.test/a.png?x=1".to_string(),
        ))
        .await;
        assert_eq!(
            a.chat_session.input.text,
            "![a.png](https://example.test/a.png?x=1)"
        );
        let mut a = app();
        a.on_event(crossterm::event::Event::Paste(
            "data:image/png;base64,iVBORw0KGgo=".to_string(),
        ))
        .await;
        assert!(a.chat_session.input.text.is_empty());
        assert_eq!(a.chat_session.attachments.len(), 1);
        assert_eq!(a.chat_session.attachments.items()[0].name(), "pasted.png");
        // Pasting a dropped image path after `/import ` keeps it as an
        // argument instead of inserting Markdown image syntax.
        let mut a = app();
        a.chat_session.input.insert_str("/import ");
        a.on_event(crossterm::event::Event::Paste(format!(
            "'{}'",
            png.display()
        )))
        .await;
        assert_eq!(
            a.chat_session.input.text,
            format!("/import '{}'", png.display()),
            "a path argument stays a path"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ctrl_v_reads_the_clipboard_and_applies_text_paths_or_images() {
        let mut a = app();
        a.on_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL))
            .await;
        assert_eq!(a.chat_session.input.text, "");
        assert!(
            matches!(a.runtime.effects.last(), Some(Effect::ReadClipboard(_))),
            "Ctrl+V queues a clipboard read: {:?}",
            a.runtime.effects
        );

        let stamp = a.current_stamp();
        let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
        a.apply_clipboard_paste(
            stamp,
            Ok(crate::clipboard::Paste::Image {
                mime: "image/png".into(),
                bytes: png,
            }),
        );
        assert!(a.chat_session.input.text.is_empty());
        assert_eq!(a.chat_session.attachments.len(), 1);
        assert_eq!(a.chat_session.attachments.items()[0].name(), "clipboard.png");
        assert!(a
            .ui
            .status
            .as_ref()
            .is_some_and(|s| !s.1 && s.0.contains("image pasted")));

        a.chat_session.input.clear();
        a.apply_clipboard_paste(stamp, Ok(crate::clipboard::Paste::Text("hi\nthere".into())));
        assert_eq!(a.chat_session.input.text, "hi\nthere");
        assert!(
            a.ui
                .status
                .as_ref()
                .is_some_and(|s| !s.1 && s.0.contains("text pasted")),
            "plain text paste must not leave the reading status up"
        );
        a.apply_clipboard_paste(stamp, Ok(crate::clipboard::Paste::Empty));
        assert!(a
            .ui
            .status
            .as_ref()
            .is_some_and(|s| !s.1 && s.0.contains("clipboard is empty")));

        // A stale result for another chat is ignored.
        let mut a = app();
        a.apply_clipboard_paste(
            crate::services::Stamp {
                session: stamp.session.wrapping_add(1_000_000),
                ..stamp
            },
            Ok(crate::clipboard::Paste::Text("old".into())),
        );
        assert_eq!(a.chat_session.input.text, "");
    }

    #[tokio::test]
    async fn pending_attachments_are_saved_and_sent_with_the_message() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-paste-send-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, "SECRET FILE BODY").unwrap();
        let mut a = app();
        // Never pick up the developer's real api.yaml through refresh_settings.
        a.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir.clone()));
        a.chat_session.input.insert_str("look at these");
        let pasted = format!("{}\n{}", png.display(), txt.display());
        a.on_event(crossterm::event::Event::Paste(pasted)).await;
        a.submit().await;
        assert!(a.chat_session.attachments.is_empty());
        assert!(a.chat_session.input.text.is_empty());
        let last = a.chat_session.chat.last_message().expect("user message");
        assert_eq!(chat::mes(last), "look at these");
        let saved = crate::attachment::message_attachments(last);
        assert_eq!(saved.len(), 2, "image and text file saved on the message");
        assert!(saved[0].is_image());
        assert_eq!(saved[1].name(), "notes.txt");

        // Exercise the chat-completion prompt shape without relying on a
        // connection loaded from the machine's config directory.
        let mut c = crate::conn::Connection::new("chat", "test").unwrap();
        c.url = "http://127.0.0.1:9".into();
        c.set("model", serde_json::json!("m"));
        a.set_connection(Some(c));
        let history_len = a.chat_session.chat.messages().len();
        let inputs = a.prompt_inputs(history_len, false, None, false, false);
        let tp = crate::textgen::build_prompt_owned(&inputs);
        assert!(tp.prompt.contains("SECRET FILE BODY"), "{}", tp.prompt);
        assert!(tp.prompt.contains("[image: shot.png]"), "{}", tp.prompt);
        let user = tp
            .messages
            .iter()
            .find(|m| m.role == "user")
            .expect("chat user message");
        assert_eq!(user.attachments.len(), 1);
        assert_eq!(user.attachments[0].mime, "image/png");
        assert!(user.content.contains("SECRET FILE BODY"), "{}", user.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn backspace_and_chip_click_remove_pending_attachments() {
        let mut a = app();
        for name in ["one", "two"] {
            let att = crate::attachment::prepare_image_bytes(
                name,
                b"\x89PNG\r\n\x1a\nrest",
                name,
            )
            .unwrap();
            a.chat_session.attachments.push(att).unwrap();
        }
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .await;
        assert_eq!(a.chat_session.attachments.len(), 1);
        assert_eq!(a.chat_session.attachments.items()[0].name(), "one.png");

        // Clicking the left chip removes that attachment.
        a.ui.layout.attachment_hits = vec![(
            ratatui::layout::Rect::new(2, 20, 12, 1),
            0,
        )];
        let ev = crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 3,
            row: 20,
            modifiers: KeyModifiers::NONE,
        };
        a.on_mouse(ev).await;
        assert!(a.chat_session.attachments.is_empty());
        assert!(a
            .ui
            .status
            .as_ref()
            .is_some_and(|s| s.0.contains("removed image one.png")));
    }

    #[tokio::test]
    async fn sending_only_attachments_creates_a_message() {
        let mut a = app();
        let att = crate::attachment::prepare_image_bytes(
            "clipboard",
            b"\x89PNG\r\n\x1a\nrest",
            "clipboard",
        )
        .unwrap();
        a.chat_session.attachments.push(att).unwrap();
        let before = a.chat_session.chat.messages().len();
        a.submit().await;
        assert_eq!(a.chat_session.chat.messages().len(), before + 1);
        assert!(a.chat_session.attachments.is_empty());
        let last = a.chat_session.chat.last_message().expect("user message");
        assert_eq!(chat::mes(last), "");
        let saved = crate::attachment::message_attachments(last);
        assert_eq!(saved.len(), 1);
        assert!(saved[0].is_image());
    }

    #[tokio::test]
    async fn ctrl_c_quits_during_impersonation() {
        let mut a = app();
        let mut p = pending_with(&[("partial", 1)]);
        p.impersonate = true;
        p.box_before = "draft".to_string();
        a.runtime.jobs.set_pending(p);
        a.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .await;
        assert!(
            a.runtime.should_quit,
            "Ctrl+C still quits while impersonating"
        );
        assert!(!a.runtime.jobs.is_generating());
    }
}
