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

mod card;
mod chat;
mod editor;
mod help;
mod overlays;
mod preset;
mod prose;
mod text;
mod widgets;

pub use self::card::draw_card_modal;
pub use self::chat::draw_chat;
pub use self::editor::{index_at, layout_input, vertical_target};
pub use self::overlays::{draw_picker, place_spell_menu, SpellPlace};
pub use self::prose::{branch_zone, message_lines_colored, strip_markup, swipe_zone};
pub use self::text::{macro_ranges, term_cols, wrap_rows};
pub use self::widgets::{screen_panel, screen_title};

use self::overlays::{
    CommandMenu, GreetAskView, GreetEditView, HelpOverlay, ImageModalView, ImportAskView,
    LoreAskView, PickerView, PosEditView, PromptOverlay, SpellMenuView,
};
use self::widgets::Component;

use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{ActiveModal, App};

/// Draw one frame of the chat screen: the chat and its status row, the menus
/// that open above the input box, then whichever window is open on top of it.
pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    // Title + one message row + a 3-row input box + status row.
    if area.width < 10 || area.height < 6 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    let active = app.windows.active_modal();
    // Start-up (see `App::startup_pick`): the character window is the whole
    // screen; no title bar, chat or input box around it.
    if app.startup_pick && active == Some(ActiveModal::Picker) {
        let rect = ActiveModal::Picker.rect(area, area, true);
        if let Some((_, p)) = app.windows.picker_mut() {
            draw_picker(f, rect, p, true);
            return;
        }
    }

    let areas = draw_chat(f, app);
    // The `/command` menu and, after `/import `, the path menu.
    CommandMenu {
        app,
        input_area: areas.input_area,
        top: areas.menu_top,
    }
    .render(f, area);

    // ---- windows: one dispatch, same priority as key and mouse handling
    let modal = areas.modal;
    let overlay_open = active.is_some();
    match active {
        Some(ActiveModal::ShowHelp) => HelpOverlay { app, area: modal }.render(f, modal),
        Some(ActiveModal::ImportAsk) => {
            if let Some(a) = app.windows.import_ask_mut() {
                ImportAskView { ask: a }.render(f, modal);
            }
        }
        Some(ActiveModal::GreetAsk) => {
            if let Some(a) = app.windows.greet_ask_mut() {
                GreetAskView { ask: a }.render(f, modal);
            }
        }
        Some(ActiveModal::GreetEdit) => {
            if let Some(g) = app.windows.greet_edit_mut() {
                GreetEditView { edit: g }.render(f, modal);
            }
        }
        Some(ActiveModal::LoreAsk) => {
            if let Some(a) = app.windows.lore_ask_mut() {
                LoreAskView { ask: a }.render(f, modal);
            }
        }
        Some(ActiveModal::PromptView) => {
            if let Some(v) = app.windows.prompt_view_mut() {
                PromptOverlay { view: v }.render(f, modal);
            }
        }
        Some(ActiveModal::ImageModal) => {
            if let Some(m) = app.windows.image_modal_mut() {
                ImageModalView { m }.render(f, modal);
            }
        }
        Some(ActiveModal::CardModal) => {
            app.spell_names();
            app.spell_touch();
            let rested = app.spell_rested();
            // The `/config` window (YAML) is never spell checked.
            let no_spell = app.windows.config_edit();
            let (card, sp) = app.card_modal_and_spell_mut(no_spell);
            if let Some(m) = card {
                draw_card_modal(f, modal, m, sp, rested);
            }
        }
        Some(ActiveModal::PresetScreen) => {
            // Borrowed, not cloned per frame: the screen resolves its own
            // snapshot presets first (see draw_preset_screen).
            let fallback = app.preset.as_ref();
            let provider = app.api_provider();
            if let Some(screen) = app.windows.preset_screen_mut() {
                preset::draw_preset_screen(f, modal, screen, fallback, provider);
            }
        }
        Some(ActiveModal::PosEdit) => {
            if let Some(e) = app.windows.pos_edit_mut() {
                PosEditView { edit: e }.render(f, modal);
            }
        }
        Some(ActiveModal::Picker) => {
            let rect = ActiveModal::Picker.rect(modal, area, app.startup_pick);
            if let Some((_, p)) = app.windows.picker_mut() {
                PickerView {
                    picker: p,
                    full: app.startup_pick,
                }
                .render(f, rect);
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
    SpellMenuView {
        app,
        input_area: areas.input_area,
        top: areas.menu_top,
        input_cursor: areas.input_cursor,
    }
    .render(f, area);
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
            "name": "Tarpi",
            "first_mes": "*waves.* \"Hello there.\"",
            "avatar": "Tarpi.png"
        });
        let character = crate::character::Card::from_raw(&card, "Tarpi.png").into_character();
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        state.messages.push(chat::greeting_message(
            "Tarpi",
            &["*waves.* \"Hello there.\"".to_string()],
        ));
        App::for_test(settings, character, state)
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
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
    fn templates_are_drawn_in_the_primary_colour() {
        let _guard = THEME_LOCK.lock().unwrap();
        templates_are_drawn_in_the_primary_colour_for();
    }

    fn templates_are_drawn_in_the_primary_colour_for() {
        let t = theme::current();
        // In the editors (the composer and the card fields).
        let text: Vec<char> = "hi {{char}} ok".chars().collect();
        let line = super::editor::input_row(
            "hi {{char}} ok",
            0,
            &text,
            None,
            &[],
            false,
            &[],
            &[],
        );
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
        let lines = super::prose::style_text("{{random::\"a\"}} \"speech\"");
        let chars = &lines[0];
        let end = "{{random::\"a\"}}".chars().count();
        for (c, st) in &chars[..end] {
            assert_eq!(*st, t.macro_style(), "macro char {c}");
        }
        assert_eq!(chars[end + 1].1.fg, t.prose_color(false, true, false));
        // A `//` note still wins over a macro inside it.
        let note: Vec<char> = "{{char}}".chars().collect();
        let line = super::editor::input_row(
            "{{char}}",
            0,
            &note,
            None,
            &[],
            false,
            &[],
            &[(0, 8)],
        );
        assert_eq!(line.spans[0].style, t.muted_style());
        // The card window colours the macros of every field, focused or not.
        let mut app = sample_app();
        let mut ch = app.character.clone();
        ch.description = "about {{char}}".to_string();
        app.windows.set_card_modal(Some(crate::cardedit::CardModal::new(&ch, &app.input)));
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("{{char}}"))
            .expect("macro row");
        let x = row_text(y).find("{{char}}").unwrap() as u16;
        assert_eq!(buf[(x, y)].fg, t.macro_style().fg.unwrap());
        assert_eq!(buf[(x, y)].bg, buf[(x - 1, y)].bg);
        // And in a chat message, through the whole draw pass.
        let mut app = sample_app();
        app.chat.messages[0]["mes"] = serde_json::json!("roll {{roll:1d6}} now");
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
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
            assert!(
                !text.contains("Ask anything"),
                "{}: placeholder",
                kind_name
            );
            assert!(
                !text.contains("shift+enter"),
                "{}: key hints",
                kind_name
            );
            // The windows over the chat draw with the same theme, and none
            // of them panics at this size either.
            app.windows.set_show_help(true);
            assert!(screen(&mut app, 80, 24).contains("HELP"));
            app.windows.set_show_help(false);
            app.windows.set_picker(Some((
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
            app.windows.set_picker(None);
        }
    }

    /// The separator also applies around a reply that is still streaming,
    /// in both themes — but only *before* it (between the previous message
    /// and the streaming one, where it stays after the reply lands), never
    /// under it: no end separator shows while streaming, exactly as none
    /// shows under the last saved message.
    #[test]
    fn separator_applies_to_a_streaming_reply() {
        let _guard = THEME_LOCK.lock().unwrap();
        for expected in [3] {
            let mut app = sample_app();
            app.msg_sep = Some('\u{254c}');
            app.chat.messages.push(chat::user_message("User", "my question"));
            app.chat
                .messages
                .push(json!({"mes": "first reply", "is_user": false}).into());
            app.jobs.set_pending(crate::app::Pending::streamed("streaming words"));
            let lines = app.build_lines(40);
            let seps = lines
                .iter()
                .filter(|l| l.spans.iter().any(|s| s.content.contains('\u{254c}')))
                .count();
            let dump: Vec<String> = lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
                .collect();
            assert_eq!(seps, expected, "separator rows:\n{}", dump.join("\n"));
            let streaming_at = dump
                .iter()
                .position(|l| l.contains("streaming words"))
                .expect("streaming row");
            assert!(
                !dump[streaming_at + 1..].iter().any(|l| l.contains('\u{254c}')),
                "no separator under the streaming reply:\n{}",
                dump.join("\n")
            );
        }
    }

    /// The `/new-greeting` modal keeps its buttons inside the window:
    /// Cancel at the left edge, Save card at the right, on the panel's
    /// last inner row.
    #[test]
    fn new_greeting_buttons_sit_inside_the_window() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let ge = crate::greetedit::GreetEdit::new(&app.input);
        app.windows.set_greet_edit(Some(ge));
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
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
        let g = app.windows.greet_edit().unwrap();
        assert!(g.window.y <= cancel_row && cancel_row < g.window.y + g.window.height);
        assert_eq!(g.cancel_area.y, cancel_row);
        assert_eq!(g.cancel_area.x, g.window.x + 1, "cancel at the panel's left edge");
        assert_eq!(g.save_area.y, save_row);
        assert_eq!(
            g.save_area.x + g.save_area.width,
            g.window.x + g.window.width - 1,
            "save card at the panel's right edge"
        );
    }

    #[test]
    fn spell_menu_sits_at_the_chat_cursor() {
        let _guard = THEME_LOCK.lock().unwrap();
        let menu = || {
            crate::app::SpellMenu {
                range: (6, 9),
                word: "teh".to_string(),
                sugg: vec!["the".to_string(), "tech".to_string()],
                sel: 0,
            }
        };
        // Through the whole draw: the menu follows the cursor in the box,
        // instead of sitting at the box's left edge like the command menu.
        let mut app = sample_app();
        app.input.text = "hello teh world".to_string();
        app.input.cursor = 9;
        // One frame to settle: drawing notes the text/cursor key, and a
        // change would close the menu (as typing would).
        screen(&mut app, 80, 24);
        app.set_spell_menu(menu());
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("tech"), "suggestions drawn");
        let r = app.layout.spell_area;
        assert!(r.width > 0 && r.height > 0, "menu has a place");
        let cx = app.layout.input_text_area.x + 9;
        let cy = app.layout.input_text_area.y;
        assert_eq!(r.x, cx.min(80 - r.width), "left edge follows the cursor");
        assert!(r.x > app.layout.input_area.x + 2, "not pinned to the box's left edge");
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
            term.draw(|f| {
                SpellMenuView {
                    app: &mut app,
                    input_area,
                    top: 1,
                    input_cursor,
                }
                .render(f, area);
            })
            .unwrap();
            app.layout.spell_area
        };
        let r = view_draw(Some((76, 20)));
        assert_eq!(r.x + r.width, 80, "clamped onto the screen");
        assert!(r.x < 76 && r.y + r.height == 20, "above the cursor row");
        let r = view_draw(None);
        assert_eq!(r.x, 1, "fallback at the box's left edge");
        assert_eq!(r.y + r.height, 19, "fallback just above the box");
    }

    #[test]
    fn lines_below_indicator_records_its_place() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        for _ in 0..30 {
            app.chat.messages.push(chat::greeting_message(
                "Tarpi",
                &["a bundled line of prose to scroll through".to_string()],
            ));
        }
        app.scroll = 20;
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("20 lines below"), "indicator drawn");
        let r = app.layout.scroll_below_area;
        assert_eq!((r.x, r.y, r.height), (0, 23, 1), "on the status row, at the left");
        // "↓ 20 lines below" is 16 columns wide (the arrow is one column).
        assert_eq!(r.width, 16, "covers exactly the indicator text");
        // At the bottom there is nothing to click.
        let mut app = sample_app();
        screen(&mut app, 80, 24);
        assert_eq!(app.layout.scroll_below_area.width, 0, "no indicator, no click target");
    }

    #[test]
    fn impersonating_replaces_the_mode_tag_when_vim_is_on() {
        let _guard = THEME_LOCK.lock().unwrap();
        let impersonating = || {
            let mut p = crate::app::Pending::streamed("hi");
            p.impersonate = true;
            p
        };
        let mut app = sample_app();
        app.vim = true;
        app.jobs.set_pending(impersonating());
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("IMPERSONATING"), "tag shows impersonating");
        assert!(!text.contains("INSERT"), "the mode underneath is hidden");
        app.jobs.clear_pending();
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("INSERT"), "mode tag back once it lands");
        // With vim off there is no tag at all, impersonating or not.
        app.vim = false;
        app.jobs.set_pending(impersonating());
        let text = screen(&mut app, 80, 24);
        assert!(!text.contains("IMPERSONATING"), "no tag without vim");
    }

    #[test]
    fn no_cursor_while_impersonating() {
        let _guard = THEME_LOCK.lock().unwrap();
        let mut app = sample_app();
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let shown = term.backend_mut().get_cursor_position().unwrap();
        // Move the input cursor, then impersonate: the terminal cursor
        // must not follow it (the test backend keeps reporting the last
        // set position, so an unchanged position means none was set).
        app.input.text = "hello".to_string();
        app.input.cursor = 5;
        let mut p = crate::app::Pending::streamed("hi");
        p.impersonate = true;
        app.jobs.set_pending(p);
        term.draw(|f| draw(f, &mut app)).unwrap();
        assert_eq!(
            term.backend_mut().get_cursor_position().unwrap(),
            shown,
            "no cursor set while the impersonation owns the box"
        );
        app.jobs.clear_pending();
        term.draw(|f| draw(f, &mut app)).unwrap();
        assert_ne!(
            term.backend_mut().get_cursor_position().unwrap(),
            shown,
            "cursor follows the box again afterwards"
        );
    }
}
