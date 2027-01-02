//! The drawing code, built from components.
//!
//! Each piece of a screen is a struct that implements [`widgets::Component`]
//! and draws itself into a rectangle: the title bar, the messages, the input
//! box, the status row, the menus, the windows. They share the primitives in
//! [`widgets`] (panels, buttons, menu rows) and take every colour, border and
//! small layout decision from [`crate::theme`].
//!
//! | module | what it draws |
//! | --- | --- |
//! | `prose` | one message: the styled prose, the name header, the separator |
//! | `editor` | the input box's rows and the wrapping behind them |
//! | `chat` | the title bar, messages, input box and status row |
//! | `overlays` | the menus, help, `/prompt`, the pickers and the questions |
//! | `card` | the card form window (and the forms that use it) |
//! | `text`, `widgets`, `help` | the shared pieces |
//!
//! `draw` puts them in order for one frame. The parts that other modules call
//! (the plain-text menus use [`term_cols`], the card form uses
//! [`layout_input`], the mouse uses [`message_lines`] and the counter zones)
//! are re-exported below, so their paths did not change with the split.

mod ask;
mod card;
mod chat;
mod editor;
mod frame;
pub(crate) mod help;
mod overlays;
mod preset;
mod prose;
mod text;
mod widgets;

pub use self::card::draw_card_modal;
pub use self::chat::draw_chat;
pub use self::editor::{
    cursor_col, gutter_number_style, index_at, input_row_styled, layout_input, layout_input_nowrap,
    line_number_display, logical_line_of, max_line_cols, text_preview_rows, vertical_target_at,
};
pub use self::frame::*;
pub use self::overlays::{draw_picker, place_spell_menu, SpellPlace};
pub use self::preset::draw_preset_screen;
#[allow(unused_imports)]
pub use self::prose::{
    branch_zone, continuation_lines_with_image_mode, continuation_lines_with_images,
    message_lines_with_image_mode, message_lines_with_images, strip_markup, swipe_zone,
};
pub use self::text::{
    arrows, centered, char_width, cols_of, fit_cols, inline_preview, norm_text, scroll_indicator,
    term_cols, text_styles, wrap_rows,
};
pub use self::widgets::{
    is_hovered, modal_backdrop, render_line, render_status_line, screen_panel, Button, Component,
};

use self::overlays::{
    draw_greet_ask, draw_greet_edit, draw_image_modal, draw_import_ask, draw_lore_ask,
    draw_pos_edit, draw_prompt, draw_search, CommandMenu, HelpOverlay, SpellMenuView,
};

use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{ActiveModal, App, RenderState};

/// Draw one frame of the chat screen from an immutable view of the
/// application. All measurements and view adjustments go into the returned
/// [`FrameLayout`]; the caller applies them with `App::apply_frame`.
pub fn draw(f: &mut Frame, app: &App, render: &mut RenderState) -> FrameLayout {
    let area = f.area();
    let mut frame = FrameLayout {
        layout: app.ui.layout.clone(),
        scroll: app.chat_session.scroll,
        reveal_consumed: false,
        modal: ModalRender::None,
        ask: AskBoxRender::default(),
    };
    frame.layout.title_slots.clear();
    // Title + one message row + a 3-row input box + status row.
    if area.width < 10 || area.height < 6 {
        f.render_widget(Paragraph::new("too small"), area);
        return frame;
    }
    let active = app.ui.windows.active_modal();
    let hover = app.hover_pos();
    // Start-up (see `App::startup_pick`): the character window is the whole
    // screen; no title bar, chat or input box around it.
    if app.ui.startup_pick && active == Some(ActiveModal::Picker) {
        let rect = ActiveModal::Picker.rect(area, area, true);
        if let Some((_, p)) = app.ui.windows.picker() {
            frame.modal = ModalRender::Picker(draw_picker(f, rect, p, true, hover));
            return frame;
        }
    }

    let areas = draw_chat(f, app, render, &mut frame);
    // The inline `ask` prompt owns the composer; completion and spelling
    // menus stay out of its way until it is answered.
    if app.chat_session.pending_ask.is_none() {
        // The `/command` menu and, after `/import `, the path menu.
        CommandMenu {
            app,
            layout: &mut frame.layout,
            input_area: areas.input_area,
            top: areas.menu_top,
        }
        .render(f, area);
    } else {
        frame.layout.comp_area = ratatui::layout::Rect::default();
        frame.layout.spell_area = ratatui::layout::Rect::default();
        frame.layout.comp_rows.clear();
        frame.layout.path_rows.clear();
        frame.layout.spell_rows.clear();
    }

    // ---- windows: one dispatch, same priority as key and mouse handling
    let modal = areas.modal;
    let overlay_open = active.is_some();
    // A modal clears the whole screen behind it to the terminal's default
    // background, so every modal (boxed or full-screen) shares the same
    // background and nothing behind it shows through.
    if overlay_open {
        modal_backdrop(f, area);
        frame.layout.inline_images.clear();
        frame.layout.image_hits.clear();
    }
    match active {
        Some(ActiveModal::ShowHelp) => {
            // Recent commands come from the input history (newest first).
            let mut recent: Vec<String> = Vec::new();
            for i in (0..app.chat_session.hist.len()).rev() {
                if let Some(entry) = app.chat_session.hist.get(i) {
                    if let Some(rest) = entry.trim().strip_prefix('/') {
                        let name = rest.split_whitespace().next().unwrap_or("");
                        if !name.is_empty() && !recent.iter().any(|r| r == name) {
                            recent.push(name.to_string());
                        }
                    }
                }
                if recent.len() >= 5 {
                    break;
                }
            }
            let query = app.ui.windows.help_query().to_string();
            HelpOverlay {
                area: modal,
                layout: &mut frame.layout,
                query: &query,
                recent: &recent,
                keybinds: app.keybinds(),
            }
            .render(f, modal)
        }
        Some(ActiveModal::ImportAsk) => {
            if let Some(a) = app.ui.windows.import_ask() {
                frame.modal = ModalRender::ImportAsk(draw_import_ask(f, modal, a, hover));
            }
        }
        Some(ActiveModal::GreetAsk) => {
            if let Some(a) = app.ui.windows.greet_ask() {
                frame.modal = ModalRender::GreetAsk(draw_greet_ask(f, modal, a, hover));
            }
        }
        Some(ActiveModal::GreetEdit) => {
            if let Some(g) = app.ui.windows.greet_edit() {
                frame.modal = ModalRender::GreetEdit(draw_greet_edit(f, modal, g, hover));
            }
        }
        Some(ActiveModal::LoreAsk) => {
            if let Some(a) = app.ui.windows.lore_ask() {
                frame.modal = ModalRender::LoreAsk(draw_lore_ask(f, modal, a, hover));
            }
        }
        Some(ActiveModal::ChatSearch) => {
            if let Some(s) = app.ui.windows.search() {
                frame.modal = ModalRender::Search(draw_search(f, modal, s, hover));
            }
        }
        Some(ActiveModal::PromptView) => {
            if let Some(v) = app.ui.windows.prompt_view() {
                frame.modal = ModalRender::Prompt(draw_prompt(f, modal, v));
            }
        }
        Some(ActiveModal::ImageModal) => {
            if let Some(m) = app.ui.windows.image_modal() {
                // The picture viewer uses the whole terminal (full screen).
                frame.modal = ModalRender::Image(draw_image_modal(f, area, m));
            }
        }
        Some(ActiveModal::CardModal) => {
            // The `/config` window (YAML) is never spell checked.
            let no_spell = app.ui.windows.config_edit();
            let sp = if no_spell {
                None
            } else {
                app.ui.spell.checker()
            };
            let rested = app.spell_rested();
            if let Some(m) = app.ui.windows.card_modal() {
                frame.modal = ModalRender::Card(draw_card_modal(f, modal, m, sp, rested, hover));
            }
        }
        Some(ActiveModal::PosEdit) => {
            if let Some(e) = app.ui.windows.pos_edit() {
                frame.modal = ModalRender::PosEdit(draw_pos_edit(f, modal, e, hover));
            }
        }
        Some(ActiveModal::Picker) => {
            let rect = ActiveModal::Picker.rect(modal, area, app.ui.startup_pick);
            if let Some((_, p)) = app.ui.windows.picker() {
                frame.modal =
                    ModalRender::Picker(draw_picker(f, rect, p, app.ui.startup_pick, hover));
            }
        }
        None => {}
    }

    // The cursor: the `:` command line takes it, then the input box —
    // except while an impersonation streams into the box: the model
    // owns it then, and no cursor blinks in the incoming text.
    if !overlay_open {
        if let Some(pos) = areas.cmd_cursor {
            f.set_cursor_position(pos);
        } else if let Some(pos) = areas.input_cursor {
            if !app.impersonating() {
                f.set_cursor_position(pos);
            }
        }
    }
    // The spelling menu goes over everything else.
    let card_cursor = match &frame.modal {
        ModalRender::Card(c) => c.cursor_xy,
        _ => None,
    };
    if app.chat_session.pending_ask.is_none() {
        SpellMenuView {
            app,
            layout: &mut frame.layout,
            input_area: areas.input_area,
            top: areas.menu_top,
            input_cursor: areas.input_cursor,
            card_cursor,
        }
        .render(f, area);
    }
    // Terminal graphics live above text cells, so an inline picture under the
    // command/spelling menu would paint over it. Trim pictures (and their
    // click targets) to the rows the menus do not cover.
    let obstacles = [frame.layout.comp_area, frame.layout.spell_area];
    if obstacles.iter().any(|r| r.width > 0 && r.height > 0) {
        frame.layout.inline_images = crate::inlineimg::clip_placements(
            std::mem::take(&mut frame.layout.inline_images),
            &obstacles,
        );
        frame.layout.image_hits =
            crate::inlineimg::clip_hits(std::mem::take(&mut frame.layout.image_hits), &obstacles);
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::chat::{self, ChatState};
    use crate::theme::{self};
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::Terminal;
    use serde_json::json;
    use std::sync::Mutex;

    /// The live theme is a global; the drawing tests take turns setting it.
    static THEME_LOCK: Mutex<()> = Mutex::new(());

    fn sample_app() -> App {
        let settings = json!({
            "main_api": "textgenerationwebui",
            "power_user": {"persona_description": ""}
        });
        let card = json!({
            "spec": "chara_card_v2",
            "spec_version": "2.0",
            "name": "Tarpi",
            "first_mes": "*waves.* \"Hello there.\"",
            "avatar": "Tarpi.png",
            "data": {
                "name": "Tarpi",
                "first_mes": "*waves.* \"Hello there.\""
            }
        });
        let character = crate::character::Card::from_raw(&card, "Tarpi.png").into_character();
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        state.push_message(chat::greeting_message(
            "Tarpi",
            &["*waves.* \"Hello there.\"".to_string()],
        ));
        App::for_test(settings, character, state)
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn composer_shows_a_prepared_attachment_strip_with_chips() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let img = crate::attachment::prepare_image_bytes(
            "shot",
            b"\x89PNG\r\n\x1a\nrest",
            "shot",
        )
        .unwrap();
        let file = crate::attachment::StoredAttachment::File {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            text: "hello".into(),
            encoding: crate::attachment::FileEncoding::Text,
        };
        app.chat_session.attachments.push(img).unwrap();
        app.chat_session.attachments.push(file).unwrap();
        let text = screen(&mut app, 100, 30);
        assert!(text.contains("[image] shot.png"), "{text}");
        assert!(text.contains("[file] notes.txt"), "{text}");
        assert_eq!(app.ui.layout.attachment_area.height, 1);
        assert_eq!(app.ui.layout.attachment_hits.len(), 2);
        assert_eq!(
            app.ui.layout.input_text_area.y,
            app.ui.layout.attachment_area.y + 2,
            "chips sit on the row above the box border, text inside it"
        );
        assert!(
            app.ui.layout.input_area.height
                >= app.ui.layout.input_text_area.height + 3,
            "composer grew for the chips row"
        );
    }

    #[test]
    fn inline_chat_pictures_have_click_targets() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut img = image::RgbImage::new(4, 2);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([(x * 60) as u8, 120, 200]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let src = format!(
            "data:image/png;name=uihit;base64,{}",
            crate::base64::encode(&png)
        );
        let _ = crate::inlineimg::resolve(&src);
        let loaded = crate::inlineimg::decode_bytes(src.clone(), &png).unwrap();
        crate::inlineimg::complete(&src, Ok(loaded));
        let mut app = sample_app();
        app.chat_session.chat.message_mut(0).unwrap()["mes"] =
            serde_json::json!(format!("look\n\n![bowl]({src})"));
        // One draw queues/loads in tests; the next lays the picture out.
        let _ = screen(&mut app, 80, 30);
        let _ = screen(&mut app, 80, 30);
        let hit = app
            .ui
            .layout
            .image_hits
            .iter()
            .find(|h| h.title == "bowl")
            .expect("picture click target");
        assert!(hit.rect.width > 0 && hit.rect.height > 0);
        assert!(app
            .ui
            .layout
            .msg_area
            .contains(ratatui::layout::Position::new(hit.rect.x, hit.rect.y)));
    }

    #[test]
    fn chat_pictures_stay_under_command_and_spelling_menus() {
        let _guard = THEME_LOCK.lock().unwrap();
        // Force the graphics path so the layout emits terminal placements.
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("TARPI_IMAGE", v),
                    None => std::env::remove_var("TARPI_IMAGE"),
                }
            }
        }
        let _env = EnvGuard(std::env::var_os("TARPI_IMAGE"));
        std::env::set_var("TARPI_IMAGE", "kitty");

        let mut img = image::RgbImage::new(24, 24);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([(x * 10) as u8, 140, 220]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let src = format!(
            "data:image/png;name=menucover;base64,{}",
            crate::base64::encode(&png)
        );
        let _ = crate::inlineimg::resolve(&src);
        let loaded = crate::inlineimg::decode_bytes(src.clone(), &png).unwrap();
        crate::inlineimg::complete(&src, Ok(loaded));

        let mut app = sample_app();
        let body = format!(
            "{}\n\n![bowl]({src})",
            vec!["a line of chat prose"; 24].join("\n")
        );
        app.chat_session.chat.message_mut(0).unwrap()["mes"] = serde_json::json!(body);
        let _ = screen(&mut app, 80, 24);
        let _ = screen(&mut app, 80, 24);
        assert!(
            !app.ui.layout.inline_images.is_empty(),
            "graphics picture placement exists"
        );

        let overlaps = |a: ratatui::layout::Rect, b: ratatui::layout::Rect| {
            a.width > 0
                && a.height > 0
                && b.width > 0
                && b.height > 0
                && a.x < b.x + b.width
                && b.x < a.x + a.width
                && a.y < b.y + b.height
                && b.y < a.y + a.height
        };

        // The command menu opens over the bottom of the transcript.
        app.chat_session.input.text = "/".to_string();
        app.chat_session.input.cursor = 1;
        let _ = screen(&mut app, 80, 24);
        let comp = app.ui.layout.comp_area;
        assert!(comp.width > 0 && comp.height > 0, "command menu is open");
        assert!(
            app.ui
                .layout
                .inline_images
                .iter()
                .all(|p| !overlaps(p.rect, comp)),
            "no picture placement paints over the command menu: {:?}",
            app.ui.layout.inline_images
        );
        assert!(
            app.ui
                .layout
                .image_hits
                .iter()
                .all(|h| !overlaps(h.rect, comp)),
            "click targets stay out of the command menu"
        );

        // The spelling menu opens above the composer too.
        app.chat_session.input.text = "hello teh world".to_string();
        app.chat_session.input.cursor = 9;
        let _ = screen(&mut app, 80, 24);
        app.set_spell_menu(crate::app::SpellMenu {
            range: (6, 9),
            word: "teh".to_string(),
            sugg: vec!["the".to_string(), "tech".to_string()],
            sel: 0,
        });
        let _ = screen(&mut app, 80, 24);
        let spell = app.ui.layout.spell_area;
        assert!(spell.width > 0 && spell.height > 0, "spelling menu is open");
        assert!(
            app.ui
                .layout
                .inline_images
                .iter()
                .all(|p| !overlaps(p.rect, spell)),
            "no picture placement paints over the spelling menu: {:?}",
            app.ui.layout.inline_images
        );
        assert!(
            app.ui
                .layout
                .image_hits
                .iter()
                .all(|h| !overlaps(h.rect, spell)),
            "click targets stay out of the spelling menu"
        );
    }

    #[test]
    fn templates_are_drawn_in_the_primary_colour() {
        let _guard = THEME_LOCK.lock().unwrap();
        templates_are_drawn_in_the_primary_colour_for();
    }

    fn templates_are_drawn_in_the_primary_colour_for() {
        let t = theme::current();
        // In the editors (the composer and the card fields).
        let text: Vec<char> = "hi {{char}} ok".chars().collect();
        let line = super::editor::input_row("hi {{char}} ok", 0, &text, None, &[], false, &[], &[]);
        let span = line
            .spans
            .iter()
            .find(|s| s.content == "{{char}}")
            .expect("macro span");
        assert_eq!(span.style, t.macro_style());
        // A foreground colour only, no background of its own.
        assert!(span.style.bg.is_none());
        // In the prose of a message: the macro is one token, so a quote in it
        // does not start speech colouring.
        let lines = crate::markup::render(
            "{{random::\"a\"}} \"speech\"",
            crate::markup::MarkupMode::Render,
        );
        let chars = &lines[0];
        let end = "{{random::\"a\"}}".chars().count();
        for (c, st) in &chars[..end] {
            assert_eq!(*st, t.macro_style(), "macro char {c}");
        }
        assert_eq!(chars[end + 1].1.fg, t.prose_color(false, true, false));
        // A `//` note still wins over a macro inside it.
        let note: Vec<char> = "{{char}}".chars().collect();
        let line = super::editor::input_row("{{char}}", 0, &note, None, &[], false, &[], &[(0, 8)]);
        assert_eq!(line.spans[0].style, t.muted_style());
        // The chat composer colours prose and macros too.
        let line = super::editor::input_row(
            "*soft* \"talk\" {{char}}",
            0,
            &"*soft* \"talk\" {{char}}".chars().collect::<Vec<_>>(),
            None,
            &[],
            false,
            &[],
            &[],
        );
        let style_of = |needle: &str| {
            line.spans
                .iter()
                .find(|s| s.content == needle)
                .map(|s| s.style)
                .unwrap_or_else(|| panic!("missing span {needle:?}: {:?}", line.spans))
        };
        assert_eq!(style_of("*soft*").fg, t.prose_color(true, false, false));
        assert_eq!(style_of("\"talk\"").fg, t.prose_color(false, true, false));
        assert_eq!(style_of("{{char}}"), t.macro_style());
        // The card window colours prose and macros of every field, focused or not.
        let mut app = sample_app();
        let mut ch = app.chat_session.character.clone();
        ch.description = "about *soft* \"talk\" {{char}}".to_string();
        app.ui
            .windows
            .set_card_modal(Some(crate::cardedit::CardModal::new(
                &ch,
                &app.chat_session.input,
            )));
        let backend = TestBackend::new(100, 30);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("{{char}}"))
            .expect("macro row");
        let row = row_text(y);
        let soft = row.find("soft").unwrap() as u16;
        assert_eq!(Some(buf[(soft, y)].fg), t.prose_color(true, false, false));
        let talk = row.find("talk").unwrap() as u16;
        assert_eq!(Some(buf[(talk, y)].fg), t.prose_color(false, true, false));
        let x = row.find("{{char}}").unwrap() as u16;
        assert_eq!(buf[(x, y)].fg, t.macro_style().fg.unwrap());
        assert_eq!(buf[(x, y)].bg, buf[(x - 1, y)].bg);
        // And in a chat message, through the whole draw pass.
        let mut app = sample_app();
        app.chat_session.chat.message_mut(0).unwrap()["mes"] =
            serde_json::json!("roll {{roll:1d6}} now");
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("{{roll:1d6}}"))
            .expect("message macro row");
        let x = row_text(y).find("{{roll").unwrap() as u16;
        assert_eq!(buf[(x, y)].fg, t.macro_style().fg.unwrap());
        assert_eq!(buf[(x, y)].bg, buf[(x - 1, y)].bg);
    }

    #[test]
    fn draws_the_whole_chat() {
        let _guard = THEME_LOCK.lock().unwrap();
        {
            let kind_name = "default";
            let mut app = sample_app();
            for (w, h) in [(80, 24), (44, 16), (30, 10), (11, 7)] {
                let text = screen(&mut app, w, h);
                // Every size shows the greeting's body, and none panics on
                // the way. (No name is shown on messages any more, so the
                // character's name is not guaranteed at small sizes.)
                assert!(text.contains("Hello"), "greeting missing in {}", kind_name);
            }
            let text = screen(&mut app, 80, 24);
            assert!(
                text.contains("Tarpi/Tarpi01"),
                "{}: no chat name",
                kind_name
            );
            assert!(text.contains("Hello there"), "{}: no message", kind_name);
            // The empty box has no placeholder and shows no key hints.
            assert!(!text.contains("Ask anything"), "{}: placeholder", kind_name);
            assert!(!text.contains("shift+enter"), "{}: key hints", kind_name);
            // The windows over the chat draw with the same theme, and none
            // of them panics at this size either.
            app.ui.windows.set_show_help(true);
            assert!(screen(&mut app, 80, 24).contains("Help"));
            app.ui.windows.set_show_help(false);
            app.ui.windows.set_picker(Some((
                crate::app::PickKind::Chats,
                crate::picker::Picker::new(
                    "chats",
                    vec![crate::picker::Item {
                        key: "Tarpi01".to_string(),
                        label: "Tarpi01".to_string(),
                        detail: "1 message".to_string(),
                        current: true,
                        deletable: true,
                        editable: false,
                    }],
                ),
            )));
            assert!(screen(&mut app, 80, 24).contains("Tarpi01"));
            app.ui.windows.set_picker(None);
        }
    }

    /// The quiet transcript never draws the configured separator glyph;
    /// blank rows space saved messages and a streaming reply alike.
    #[test]
    fn quiet_transcript_ignores_the_configured_separator() {
        let _guard = THEME_LOCK.lock().unwrap();
        {
            let mut app = sample_app();
            app.chat_session.msg_sep = Some('\u{254c}');
            app.chat_session
                .chat
                .push_message(chat::user_message("User", "my question"));
            app.chat_session
                .chat
                .push_message(json!({"mes": "first reply", "is_user": false}));
            app.runtime
                .jobs
                .set_pending(crate::app::Pending::streamed("streaming words"));
            let lines = app.build_lines(40);
            let dump: Vec<String> = lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
                .collect();
            assert!(
                !dump.iter().any(|l| l.contains('\u{254c}')),
                "separator glyph drawn:\n{}",
                dump.join("\n")
            );
            let streaming_at = dump
                .iter()
                .position(|l| l.contains("streaming words"))
                .expect("streaming row");
            assert!(
                dump.iter().filter(|l| l.is_empty()).count() >= 2,
                "blank rows space the messages:\n{}",
                dump.join("\n")
            );
            assert!(streaming_at > 0);
        }
    }

    /// The `/new-greeting` modal keeps its buttons inside the window:
    /// Cancel at the left edge, Save card at the right, on the panel's
    /// last inner row.
    #[test]
    fn new_greeting_buttons_sit_inside_the_window() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let mut ge = crate::greetedit::GreetEdit::new(&app.chat_session.input);
        ge.edit.input.text = "hi\nyo".to_string();
        app.ui.windows.set_greet_edit(Some(ge));
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let cancel_row = (0..buf.area.height)
            .find(|&y| row_text(y).contains("Cancel"))
            .expect("cancel button row");
        let save_row = (0..buf.area.height)
            .find(|&y| row_text(y).contains("Save card"))
            .expect("save button row");
        assert_eq!(cancel_row, save_row, "both buttons share a row");
        let g = app.ui.windows.greet_edit().unwrap();
        // Full-screen like `/config`: the window is the whole frame, the
        // header row carries the title and both buttons sit at the right
        // end of the footer (last) row.
        assert_eq!(g.window, ratatui::layout::Rect::new(0, 0, 80, 24));
        assert_eq!(cancel_row, 23, "buttons on the footer row");
        assert_eq!(g.cancel_area.y, cancel_row);
        assert_eq!(g.save_area.y, save_row);
        assert_eq!(
            g.save_area.x + g.save_area.width,
            g.window.x + g.window.width,
            "save card at the screen's right edge"
        );
        assert_eq!(
            g.cancel_area.x + g.cancel_area.width + 1,
            g.save_area.x,
            "cancel immediately left of save card"
        );
        // No modal border anywhere; the header carries the title and the
        // first text row sits under it with its gutter number.
        assert!(
            row_text(0).contains("New greeting"),
            "header: {}",
            row_text(0)
        );
        assert!(
            (0..24).all(|y| !row_text(y).contains('\u{2502}')),
            "no border"
        );
        let hi_row = row_text(2);
        assert!(hi_row.contains("hi"), "first greeting line: {hi_row:?}");
        assert!(hi_row.contains("1 hi"), "gutter number: {hi_row:?}");
    }

    #[test]
    fn command_menu_groups_are_separated_by_a_blank_row() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        app.chat_session.input.text = "/".to_string();
        app.chat_session.input.cursor = 1;
        let text = screen(&mut app, 80, 24);
        let rows: Vec<&str> = text.lines().collect();
        let find = |needle: &str| {
            rows.iter()
                .position(|r| r.contains(needle))
                .unwrap_or_else(|| panic!("no row containing {needle:?} in:\n{text}"))
        };
        let help_y = find("/help");
        let chars_y = find("CHARACTERS");
        assert!(chars_y > help_y + 1, "groups in order: {text}");
        assert!(
            !rows[chars_y - 1].chars().any(|c| c.is_alphanumeric()),
            "a blank row separates HELP from CHARACTERS: {:?}",
            rows[chars_y - 1]
        );
        assert!(rows[help_y].contains("/help"), "{}", rows[help_y]);
        assert!(
            !text.contains("PLUGINS"),
            "no plugin group without plugin commands: {text}"
        );
    }

    #[test]
    fn spell_menu_sits_at_the_chat_cursor() {
        let _guard = THEME_LOCK.lock().unwrap();
        let menu = || crate::app::SpellMenu {
            range: (6, 9),
            word: "teh".to_string(),
            sugg: vec!["the".to_string(), "tech".to_string()],
            sel: 0,
        };
        // Through the whole draw: the menu follows the cursor in the box,
        // instead of sitting at the box's left edge like the command menu.
        let mut app = sample_app();
        app.chat_session.input.text = "hello teh world".to_string();
        app.chat_session.input.cursor = 9;
        // One frame to settle: drawing notes the text/cursor key, and a
        // change would close the menu (as typing would).
        screen(&mut app, 80, 24);
        app.set_spell_menu(menu());
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("tech"), "suggestions drawn");
        let r = app.ui.layout.spell_area;
        assert!(r.width > 0 && r.height > 0, "menu has a place");
        let cx = app.ui.layout.input_text_area.x + 9;
        let cy = app.ui.layout.input_text_area.y;
        assert_eq!(r.x, cx.min(80 - r.width), "left edge follows the cursor");
        assert!(
            r.x > app.ui.layout.input_area.x + 2,
            "not pinned to the box's left edge"
        );
        assert!(
            r.y + r.height == cy || r.y == cy + 1,
            "menu hugs the cursor's row (above it, this low on screen)"
        );

        // Directly at the view: a cursor at the right edge clamps the menu
        // onto the screen, and no cursor on screen falls back to above the
        // box.
        use ratatui::layout::Rect;
        let view_draw = |input_cursor| {
            let mut app = sample_app();
            app.set_spell_menu(menu());
            let backend = TestBackend::new(80, 24);
            let mut term = Terminal::new(backend).unwrap();
            let area = Rect::new(0, 0, 80, 24);
            let input_area = Rect::new(1, 19, 60, 4);
            let mut layout = app.ui.layout.clone();
            term.draw(|f| {
                SpellMenuView {
                    app: &app,
                    layout: &mut layout,
                    input_area,
                    top: 1,
                    input_cursor,
                    card_cursor: None,
                }
                .render(f, area);
            })
            .unwrap();
            app.ui.layout = layout;
            app.ui.layout.spell_area
        };
        let r = view_draw(Some((76, 20)));
        assert_eq!(r.x + r.width, 80, "clamped onto the screen");
        assert!(r.x < 76 && r.y + r.height == 20, "above the cursor row");
        let r = view_draw(None);
        assert_eq!(r.x, 1, "fallback at the box's left edge");
        assert_eq!(r.y + r.height, 19, "fallback just above the box");
    }

    #[test]
    fn spell_menu_hides_over_windows_without_a_cursor_anchor() {
        let _guard = THEME_LOCK.lock().unwrap();
        let menu = || crate::app::SpellMenu {
            range: (6, 9),
            word: "teh".to_string(),
            sugg: vec!["the".to_string()],
            sel: 0,
        };
        let mut app = sample_app();
        app.chat_session.input.text = "hello teh world".to_string();
        app.chat_session.input.cursor = 9;
        screen(&mut app, 80, 24);
        app.set_spell_menu(menu());
        screen(&mut app, 80, 24);
        assert!(
            app.ui.layout.spell_area.width > 0,
            "spell menu shows in the chat"
        );
        // A window with no spelling cursor of its own must not draw the
        // chat's spelling menu over itself.
        app.ui
            .windows
            .set_greet_edit(Some(crate::greetedit::GreetEdit::new(
                &app.chat_session.input,
            )));
        screen(&mut app, 80, 24);
        assert_eq!(
            app.ui.layout.spell_area.width, 0,
            "spell menu hidden over the greeting editor"
        );
        app.ui.windows.set_greet_edit(None);

        // The same holds for the yes/no asks.
        app.set_spell_menu(menu());
        app.ui
            .windows
            .set_greet_ask(Some(crate::greetask::GreetAsk::new("the greeting".into())));
        screen(&mut app, 80, 24);
        assert_eq!(
            app.ui.layout.spell_area.width, 0,
            "spell menu hidden over a greeting ask"
        );
    }

    /// Search opens over the chat, shows matching messages with the term
    /// highlighted, and Enter jumps to the selected message.
    #[test]
    fn search_window_shows_matches_and_jumps_to_the_message() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        app.chat_session.chat.push_message(chat::user_message(
            "User",
            "the rainy season starts tomorrow",
        ));
        let hits = crate::search::find_in_chat(
            &app.chat_session.chat,
            app.runtime.config.user_name(),
            &app.chat_session.character.name,
            "rain",
        );
        let mut search = crate::search::ChatSearch::new("rain".to_string());
        search.hits = hits;
        app.ui.windows.set_search(Some(search));
        let text = screen(&mut app, 80, 24);
        assert!(
            text.contains("1 match"),
            "header shows result count:\n{text}"
        );
        assert!(
            text.contains("#2"),
            "result shows the message number:\n{text}"
        );
        assert!(
            text.contains("rainy season"),
            "result shows context:\n{text}"
        );
        assert!(
            text.contains("Enter jump"),
            "footer shows the jump hint:\n{text}"
        );
        let row = app.ui.windows.search().unwrap().rows;
        assert!(row.width > 0 && row.height > 0, "result list measured");
    }

    /// Every modal keeps the terminal's default background behind and inside
    /// its window: no tinted backdrop wash around boxed dialogs.
    #[test]
    fn modals_use_the_terminal_default_background() {
        let _guard = THEME_LOCK.lock().unwrap();
        let check = |setup: &dyn Fn(&mut App)| {
            let mut app = sample_app();
            let mut theme = app.ui.theme;
            theme.surface = ratatui::style::Color::Rgb(17, 34, 51);
            app.ui.theme = theme;
            setup(&mut app);
            let backend = TestBackend::new(80, 24);
            let mut term = Terminal::new(backend).unwrap();
            term.draw(|f| {
                app.draw_frame(f);
            })
            .unwrap();
            let buf = term.backend().buffer();
            assert!(
                buf.content.iter().all(|c| c.bg != theme.surface),
                "modal should not paint a tinted backdrop"
            );
            assert!(
                buf.content
                    .iter()
                    .any(|c| c.bg == ratatui::style::Color::Reset),
                "modal cells keep the terminal default background"
            );
        };
        check(&|app| app.ui.windows.set_show_help(true));
        check(&|app| {
            let picker = crate::picker::Picker::new(
                "chats",
                vec![crate::picker::Item {
                    key: "one".into(),
                    label: "one".into(),
                    detail: String::new(),
                    current: true,
                    deletable: false,
                    editable: false,
                }],
            );
            app.ui
                .windows
                .set_picker(Some((crate::app::PickKind::Chats, picker)));
        });
        check(&|app| {
            app.ui
                .windows
                .set_greet_ask(Some(crate::greetask::GreetAsk::new("the greeting".into())));
        });
    }

    #[test]
    fn image_loading_keeps_the_viewport_still() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        // Enough transcript for a scroll window above the image message.
        for i in 0..8 {
            app.chat_session.chat.push_message(chat::assistant_message(
                "Tarpi",
                &format!("old line {i}\nsecond line\nthird line"),
                "m",
                "t",
                "t",
            ));
        }
        let mut img = image::RgbImage::new(4, 8);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([(x * 50) as u8, (y * 25) as u8, 180]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let src = format!(
            "data:image/png;name=scrolltest;base64,{}",
            crate::base64::encode(&png)
        );
        let msg = format!("before image\n\n![pic]({src})\n\nafter image");
        app.chat_session
            .chat
            .push_message(chat::assistant_message("Tarpi", &msg, "m", "t", "t"));

        let mut render = RenderState::default();
        let draw_once = |app: &mut App, render: &mut RenderState| {
            let backend = TestBackend::new(80, 24);
            let mut term = Terminal::new(backend).unwrap();
            let mut frame = FrameLayout::default();
            let theme = app.ui.theme;
            term.draw(|f| {
                frame = crate::theme::scoped(theme, || draw(f, app, render));
            })
            .unwrap();
            app.apply_frame(&frame);
        };
        // First frame: the image is still loading, shown as a one-line label.
        draw_once(&mut app, &mut render);
        let start_before = app.ui.layout.view_start;
        assert_eq!(app.chat_session.scroll, 0, "starts at the bottom");

        // Finish the image load (as the background loader would), making the
        // image occupy many more rows.
        let req = crate::inlineimg::take_requests()
            .into_iter()
            .find(|r| r.key == src)
            .expect("image request queued");
        let loaded = crate::inlineimg::load_request_sync(req).unwrap();
        crate::inlineimg::complete(&src, Ok(loaded));

        draw_once(&mut app, &mut render);
        assert_eq!(
            app.ui.layout.view_start, start_before,
            "rendering the image must not scroll the chat"
        );
    }

    #[test]
    fn lines_below_indicator_records_its_place() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        for _ in 0..30 {
            app.chat_session.chat.push_message(chat::greeting_message(
                "Tarpi",
                &["a bundled line of prose to scroll through".to_string()],
            ));
        }
        app.chat_session.scroll = 20;
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("20 lines below"), "indicator drawn");
        let r = app.ui.layout.scroll_below_area;
        assert_eq!(
            (r.x, r.y, r.height),
            (0, 23, 1),
            "on the status row, at the left"
        );
        // "↓ 20 lines below" is 16 columns wide (the arrow is one column).
        assert_eq!(r.width, 16, "covers exactly the indicator text");
        // At the bottom there is nothing to click.
        let mut app = sample_app();
        screen(&mut app, 80, 24);
        assert_eq!(
            app.ui.layout.scroll_below_area.width, 0,
            "no indicator, no click target"
        );
    }

    #[test]
    fn impersonating_replaces_the_mode_tag_when_vim_is_on() {
        let _guard = THEME_LOCK.lock().unwrap();
        let impersonating = || {
            let mut p = crate::app::Pending::streamed("hi");
            p.set_impersonation("");
            p
        };
        let mut app = sample_app();
        app.chat_session.vim = true;
        app.runtime.jobs.set_pending(impersonating());
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("IMPERSONATING"), "tag shows impersonating");
        assert!(!text.contains("INSERT"), "the mode underneath is hidden");
        app.runtime.jobs.clear_pending();
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("INSERT"), "mode tag back once it lands");
        // With vim off there is no tag at all, impersonating or not.
        app.chat_session.vim = false;
        app.runtime.jobs.set_pending(impersonating());
        let text = screen(&mut app, 80, 24);
        assert!(!text.contains("IMPERSONATING"), "no tag without vim");
    }

    #[test]
    fn no_cursor_while_impersonating() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        let shown = term.backend_mut().get_cursor_position().unwrap();
        // Move the input cursor, then impersonate: the terminal cursor
        // must not follow it (the test backend keeps reporting the last
        // set position, so an unchanged position means none was set).
        app.chat_session.input.text = "hello".to_string();
        app.chat_session.input.cursor = 5;
        let mut p = crate::app::Pending::streamed("hi");
        p.set_impersonation("");
        app.runtime.jobs.set_pending(p);
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        assert_eq!(
            term.backend_mut().get_cursor_position().unwrap(),
            shown,
            "no cursor set while the impersonation owns the box"
        );
        app.runtime.jobs.clear_pending();
        term.draw(|f| {
            app.draw_frame(f);
        })
        .unwrap();
        assert_ne!(
            term.backend_mut().get_cursor_position().unwrap(),
            shown,
            "cursor follows the box again afterwards"
        );
    }

    #[test]
    fn headless_draw_is_pure_and_order_independent() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        app.chat_session.input.text = "hello".to_string();
        app.chat_session.input.cursor = 5;
        app.chat_session.scroll = 1;
        let ch = app.chat_session.character.clone();
        app.ui
            .windows
            .set_card_modal(Some(crate::cardedit::CardModal::new(
                &ch,
                &app.chat_session.input,
            )));
        let (text_w, view_h, hits_len, modal_scroll, cursor_xy, modal_input) = {
            let m = app.ui.windows.card_modal().unwrap();
            (
                m.text_w,
                m.view_h,
                m.hits.len(),
                m.scroll,
                m.cursor_xy,
                m.input.text.clone(),
            )
        };
        let messages = app
            .chat_session
            .chat
            .messages()
            .iter()
            .map(|m| chat::mes(m).to_string())
            .collect::<Vec<_>>();
        let layout_before = app.ui.layout.clone();

        // Draw the same immutable app twice into two fresh render states:
        // the output is identical and the app is untouched.
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        let mut r1 = crate::app::RenderState::default();
        let mut frame1 = FrameLayout::default();
        term.draw(|f| {
            frame1 = draw(f, &app, &mut r1);
        })
        .unwrap();
        let buf1 = term.backend().buffer().clone();
        let mut r2 = crate::app::RenderState::default();
        let mut frame2 = FrameLayout::default();
        term.draw(|f| {
            frame2 = draw(f, &app, &mut r2);
        })
        .unwrap();
        let buf2 = term.backend().buffer().clone();
        assert_eq!(buf1, buf2, "the second draw sees the same frame");
        assert_eq!(frame1.layout.msg_area, frame2.layout.msg_area);
        assert_eq!(
            app.ui.layout.msg_area, layout_before.msg_area,
            "draw did not write layout"
        );
        assert_eq!(app.chat_session.scroll, 1, "draw did not move scroll");
        let messages_after = app
            .chat_session
            .chat
            .messages()
            .iter()
            .map(|m| chat::mes(m).to_string())
            .collect::<Vec<_>>();
        assert_eq!(messages_after, messages, "draw did not edit the chat");
        {
            let m = app.ui.windows.card_modal().unwrap();
            assert_eq!(
                (m.text_w, m.view_h, m.hits.len(), m.scroll, m.cursor_xy),
                (text_w, view_h, hits_len, modal_scroll, cursor_xy)
            );
            assert_eq!(m.input.text, modal_input);
        }
        // CardModalView returned its measurements in the frame instead.
        match &frame1.modal {
            ModalRender::Card(c) => {
                assert!(c.text_w > 0);
                assert!(!c.hits.is_empty());
            }
            _ => panic!("expected a card render result"),
        }

        // Applying the frame is the explicit step that updates measured state
        // for input handlers.
        app.apply_frame(&frame1);
        assert_eq!(app.ui.layout.msg_area, frame1.layout.msg_area);
        assert!(
            !app.ui.layout.msg_area.is_empty(),
            "headless render measured the screen"
        );
        let m = app.ui.windows.card_modal().unwrap();
        assert!(m.text_w > 0);
        assert!(!m.hits.is_empty());
    }
    #[test]
    fn send_keeps_the_enter_glyph_at_every_terminal_width() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        for width in [10, 20, 44, 59, 60, 80, 99, 100, 120] {
            let text = screen(&mut app, width, 24);
            assert!(
                text.contains('\u{21b5}'),
                "enter glyph missing from Send at width {width}: {text}"
            );
        }
    }

    #[test]
    fn startup_character_screen_is_borderless_with_the_mark_above_the_list() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let item = |key: &str, label: &str| crate::picker::Item {
            key: key.to_string(),
            label: label.to_string(),
            detail: String::new(),
            current: false,
            deletable: true,
            editable: false,
        };
        let mut p = crate::picker::Picker::new(
            "choose a character",
            vec![item("Tarpi.png", "Tarpi"), item("Guest.png", "Guest")],
        );
        p.footer = vec!["First time here? Press Enter on Tarpi to start chatting.".to_string()];
        app.ui.startup_pick = true;
        app.ui
            .windows
            .set_picker(Some((crate::app::PickKind::Characters, p)));
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("█▀▀▀ █▀▀█"), "mark shown: {text}");
        assert!(text.contains("Tarpi"), "list shown: {text}");
        assert!(text.contains("Guest"), "list shown: {text}");
        assert!(text.contains("First time here?"), "guide shown: {text}");
        for border in ['┌', '┐', '└', '┘', '│', '─'] {
            assert!(!text.contains(border), "border {border} not drawn: {text}");
        }
        assert!(
            !text.contains("choose a character"),
            "no border title: {text}"
        );
        let rows: Vec<&str> = text.lines().collect();
        let mark_y = rows
            .iter()
            .position(|r| r.contains("█▀▀▀ █▀▀█"))
            .expect("mark row");
        let list_y = rows
            .iter()
            .position(|r| r.contains("Tarpi"))
            .expect("list row");
        assert_eq!(
            list_y,
            mark_y + 3 + 2,
            "two blank rows between mark and list"
        );
        assert!(rows[mark_y + 3].trim().is_empty(), "space under the mark");
        assert!(rows[mark_y + 4].trim().is_empty(), "space under the mark");
    }

    #[test]
    fn help_is_searchable_with_recent_commands_first() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        app.chat_session.hist.add("/api");
        app.ui.windows.set_show_help(true);
        let text = screen(&mut app, 100, 30);
        assert!(text.contains("Help"), "help title: {text}");
        assert!(text.contains("Recent"), "recent section: {text}");
        assert!(text.contains("type to search"), "search prompt shown");
        assert!(text.contains("Ctrl+K"), "reference entries shown");
        // Typing filters the reference to matching rows, keeping the query.
        for c in "spell".chars() {
            app.ui.windows.help_push(c);
        }
        let filtered = screen(&mut app, 100, 30);
        assert!(filtered.contains("spell"), "query visible: {filtered}");
        assert!(
            filtered.contains("suggestions"),
            "matching entry shown: {filtered}"
        );
        assert!(
            !filtered.contains("Ctrl+K"),
            "non-matching entry hidden: {filtered}"
        );
        // Clearing the query restores the full reference.
        app.ui.windows.help_clear();
        let full = screen(&mut app, 100, 30);
        assert!(full.contains("Ctrl+K"), "full reference back: {full}");
        app.ui.windows.set_show_help(false);
    }

    /// Message lines are cached between frames and rebuilt when the message's
    /// text changes, so redrawing a long chat does not re-parse its Markup.
    #[test]
    fn saved_message_lines_are_cached_until_the_text_changes() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        app.chat_session
            .chat
            .push_message(chat::user_message("User", "old *styled* words"));
        let _ = screen(&mut app, 80, 24);
        let cached = app.ui.render.cached_message_count();
        assert!(cached >= 2, "saved messages cached: {cached}");
        // A repeat frame reuses the cached lines without adding new entries.
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("old *styled* words") || text.contains("old styled words"));
        assert_eq!(app.ui.render.cached_message_count(), cached);
        // Editing the message changes the key and shows the new text.
        app.chat_session.chat.message_mut(1).unwrap()["mes"] =
            serde_json::json!("updated *markup* words");
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("updated"), "new text drawn: {text}");
        assert!(!text.contains("old styled"), "old cached text gone: {text}");
        assert!(app.ui.render.cached_message_count() > cached);
    }
}
