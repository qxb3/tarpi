//! The drawing code, built from components.
//!
//! Each piece of a screen is a struct that implements [`widgets::Component`]
//! and draws itself into a rectangle: the title bar, the messages, the input
//! box, the status row, the menus, the windows. They share the primitives in
//! [`widgets`] (panels, buttons, menu rows) and take every colour, border and
//! small layout decision from [`crate::theme`], so the Default and Modern
//! themes are the same components with a different theme behind them.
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
pub use self::prose::{branch_zone, message_lines, message_lines_colored, swipe_zone};
pub use self::text::{macro_ranges, term_cols, wrap_rows};
pub use self::widgets::{screen_panel, screen_title};

use self::overlays::{
    CommandMenu, GreetAskView, GreetEditView, HelpOverlay, ImageModalView, ImportAskView,
    LoreAskView, PickerView, PosEditView, PromptOverlay, SpellMenuView,
};
use self::widgets::Component;

use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::App;

/// Draw one frame of the chat screen: the chat and its status row, the menus
/// that open above the input box, then whichever window is open on top of it.
pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    // Title + one message row + a 3-row input box + status row.
    if area.width < 10 || area.height < 6 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    // Start-up (see `App::startup_pick`): the character window is the whole
    // screen; no title bar, chat or input box around it.
    if app.startup_pick {
        if let Some((_, p)) = app.picker.as_mut() {
            draw_picker(f, area, p, true);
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

    // ---- windows (help, /char, /chars, /chats, /persona, /char-img)
    let modal = areas.modal;
    let mut overlay_open = true;
    if app.show_help {
        HelpOverlay { app, area: modal }.render(f, modal);
    } else if let Some(a) = app.import_ask.as_mut() {
        ImportAskView { ask: a }.render(f, modal);
    } else if let Some(a) = app.greet_ask.as_mut() {
        GreetAskView { ask: a }.render(f, modal);
    } else if let Some(g) = app.greet_edit.as_mut() {
        GreetEditView { edit: g }.render(f, modal);
    } else if let Some(a) = app.lore_ask.as_mut() {
        LoreAskView { ask: a }.render(f, modal);
    } else if let Some(v) = app.prompt_view.as_mut() {
        PromptOverlay { view: v }.render(f, modal);
    } else if let Some(m) = app.image_modal.as_mut() {
        ImageModalView { m }.render(f, modal);
    } else if app.card_modal.is_some() {
        app.spell_names();
        app.spell_touch();
        let rested = app.spell_rested();
        // The `/config` window (YAML) is never spell checked.
        let no_spell = app.config_edit;
        if let Some(m) = app.card_modal.as_mut() {
            let sp = if no_spell { None } else { app.spell.as_mut() };
            draw_card_modal(f, modal, m, sp, rested);
        }
    } else if app.preset_screen.is_some() && app.preset.is_some() {
        let provider = app.conn.as_ref().and_then(|c| c.provider());
        let screen = app.preset_screen.as_mut().unwrap();
        let preset = app.preset.as_ref().unwrap();
        preset::draw_preset_screen(f, modal, screen, preset, provider);
    } else if let Some(e) = app.pos_edit.as_mut() {
        PosEditView { edit: e }.render(f, modal);
    } else if let Some((_, p)) = app.picker.as_mut() {
        PickerView {
            picker: p,
            full: false,
        }
        .render(f, modal);
    } else {
        overlay_open = false;
    }

    // The cursor: the `:` command line takes it, then the input box.
    if !overlay_open {
        if let Some(pos) = areas.cmd_cursor {
            f.set_cursor_position(pos);
        } else if let Some(pos) = areas.input_cursor {
            f.set_cursor_position(pos);
        }
    }
    // The spelling menu goes over everything else.
    SpellMenuView {
        app,
        input_area: areas.input_area,
        top: areas.menu_top,
    }
    .render(f, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::character::Character;
    use crate::chat::{self, ChatState};
    use crate::theme::{self, Kind};
    use ratatui::backend::TestBackend;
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
        let character = Character::from_value(&card);
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        state.messages.push(chat::greeting_message(
            "Tarpi",
            &["*waves.* \"Hello there.\"".to_string()],
        ));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        App::new(settings, character, state, tx, 3.2)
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

    /// The Modern theme's windows are solid: the composer and the dialogs sit
    /// on `panel_bg`, not on the terminal's own background.
    #[test]
    fn modern_panels_are_filled() {
        use ratatui::style::Color;
        let _guard = THEME_LOCK.lock().unwrap();
        theme::set(Kind::Modern);
        let t = theme::current();
        assert_ne!(t.panel_bg, Color::Reset);
        let mut app = sample_app();
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let row = |needle: &str| {
            (0..buf.area.height).find(|&y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains(needle)
            })
        };
        // The borderless composer is still a filled panel, one column in: the
        // `┃` rail stands in that first column, on the terminal's own
        // background, touching the panel.
        let y = app.input_text_area.y;
        assert_eq!(buf[(0, y)].bg, Color::Reset);
        assert_eq!(buf[(0, y)].symbol(), "\u{2503}");
        assert_eq!(buf[(0, y)].fg, t.accent);
        for x in 1..80 {
            assert_eq!(buf[(x, y)].bg, t.panel_bg, "composer cell {x}");
        }
        // The mode tag is plain coloured text (no fill), and the send label
        // is plain bold text in the accent colour on the same footer row, at
        // the panel's right edge.
        let y = row("INSERT").expect("mode row");
        assert_eq!(buf[(3, y)].fg, t.success);
        assert_eq!(buf[(3, y)].bg, t.panel_bg);
        let sy = row("SEND").expect("send label");
        assert_eq!(sy, y, "send label shares the badge row");
        let sx = (0..80u16)
            .find(|&x| {
                (x..x + 4)
                    .map(|x| buf[(x, sy)].symbol())
                    .collect::<String>()
                    == "SEND"
            })
            .expect("send label column");
        assert_eq!(buf[(sx, sy)].fg, t.accent);
        assert!(buf[(sx, sy)].modifier.contains(ratatui::style::Modifier::BOLD));
        assert_eq!(buf[(sx, sy)].bg, t.panel_bg);
        // The rail runs the panel's height: a full `┃` down to the footer
        // row, then a heavy-up stub (`╹`, the top half of `┃`) on the
        // padding row under it, connecting to the rail above and ending
        // half a cell down with the panel instead of dangling past it.
        assert_eq!(buf[(0, y)].symbol(), "\u{2503}", "rail at the footer row");
        assert_eq!(buf[(0, y)].bg, Color::Reset, "rail bg at the footer row");
        assert_eq!(buf[(0, y + 1)].symbol(), "\u{2579}", "rail foot stub");
        assert_eq!(buf[(0, y + 1)].fg, t.accent, "rail foot fg");
        assert_eq!(buf[(0, y + 1)].bg, Color::Reset, "rail foot bg");
        // One row of padding sits under the badge row, but only half-height:
        // upper-half blocks in the panel colour on the terminal's own
        // background, running on unbroken from the badge row for half a
        // cell (no black gap), so the panel ends there.
        // Then the status row directly under the padding row, on the
        // terminal's own background (no empty row between them): it is the
        // session line now (no title bar above the chat).
        for x in 1..80 {
            assert_eq!(buf[(x, y + 1)].symbol(), "\u{2580}", "composer foot cell {x}");
            assert_eq!(buf[(x, y + 1)].fg, t.panel_bg, "composer foot fg {x}");
            assert_eq!(buf[(x, y + 1)].bg, Color::Reset, "composer foot bg {x}");
        }
        let status = y + 2;
        assert_eq!(buf[(0, status)].bg, Color::Reset);
        assert_eq!(buf[(0, status)].symbol(), "T", "session line has no rail");
        assert_eq!(row("Tarpi/Tarpi01"), Some(status), "session line under the composer");
        assert!(row("1 message").is_some(), "chat totals");
        assert!(!row("shift+enter").is_some(), "no key hints");
        // A dialog fills its whole panel, title and hint rows included.
        app.show_help = true;
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let y = (0..buf.area.height)
            .find(|&y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains("send (saves")
            })
            .expect("help row");
        for x in 25..55 {
            assert_eq!(buf[(x, y)].bg, t.panel_bg, "help cell {x}");
        }
        // Menus sit on `element_bg`, one shade lighter than a dialog, and the
        // chosen row is one quiet step lighter still, right across, with its
        // label in the accent colour.
        app.show_help = false;
        app.input.text = "/".to_string();
        app.input.cursor = 1;
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let y = (0..buf.area.height)
            .find(|&y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains("/help (/h)")
            })
            .expect("menu row");
        // Two columns in, so the menu lines up with the composer's text.
        assert_eq!(buf[(1, y)].bg, Color::Reset);
        assert_eq!(buf[(2, y)].bg, t.element_bg);
        assert_eq!(buf[(4, y)].bg, t.selected_bg);
        assert_eq!(buf[(79, y)].bg, Color::Reset);
        theme::set(Kind::Default);
    }

    #[test]
    fn templates_are_drawn_in_the_primary_colour() {
        let _guard = THEME_LOCK.lock().unwrap();
        for kind in [Kind::Default, Kind::Modern] {
            theme::set(kind);
            templates_are_drawn_in_the_primary_colour_for();
        }
        theme::set(Kind::Default);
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
        app.card_modal = Some(crate::cardedit::CardModal::new(&ch, &app.input));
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
    fn both_themes_draw_the_whole_chat() {
        let _guard = THEME_LOCK.lock().unwrap();
        for kind in [Kind::Default, Kind::Modern] {
            theme::set(kind);
            let kind_name = match kind {
                Kind::Default => "default",
                Kind::Modern => "modern",
            };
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
            // The empty box has no placeholder, and neither theme shows the
            // old key hints any more: the Modern theme's bottom row is its
            // session line.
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
            app.show_help = true;
            assert!(screen(&mut app, 80, 24).contains("HELP"));
            app.show_help = false;
            app.picker = Some((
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
            ));
            assert!(screen(&mut app, 80, 24).contains("Tarpi01"));
            app.picker = None;
        }
        theme::set(Kind::Default);
    }

    /// In the Modern theme your own messages sit in a shaded panel like the
    /// composer: a `┃` rail in its own column outside the panel (on the
    /// terminal's background, running the panel's full height), the panel
    /// colour across the rest of the width, a blank row above and below the
    /// text inside it, and two columns of padding at the sides inside it.
    /// The character's messages stay unshaded.
    #[test]
    fn modern_user_messages_are_panelled() {
        use ratatui::style::Color;
        let _guard = THEME_LOCK.lock().unwrap();
        theme::set(Kind::Modern);
        let t = theme::current();
        let mut app = sample_app();
        app.chat
            .messages
            .push(chat::user_message("User", "hello from me"));
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        // The messages area leaves the screen's last column alone; the
        // panel fills the rest of the width from column 1 (column 0 is the
        // rail's, on the terminal's own background like the composer's).
        let filled = |y: u16| (1..79u16).all(|x| buf[(x, y)].bg == t.panel_bg);
        let body = (0..buf.area.height)
            .find(|&y| row_text(y).contains("hello from me"))
            .expect("user message row");
        // The rail in its own column, two columns of padding inside the
        // panel, the text right after them.
        assert_eq!(buf[(0, body)].symbol(), "\u{2503}", "rail at the body row");
        assert_eq!(buf[(0, body)].fg, t.accent, "rail colour");
        assert_eq!(buf[(0, body)].bg, Color::Reset, "rail on terminal bg");
        assert_eq!(buf[(1, body)].symbol(), " ");
        assert_eq!(buf[(2, body)].symbol(), " ");
        assert_eq!(buf[(3, body)].symbol(), "h");
        // No name row: your messages carry no persona name. Directly above
        // the body is the blank panel row (rail included: the rail runs the
        // panel's full height, blank rows and all), and above that the
        // unshaded separator row with no rail.
        assert!(filled(body - 1), "blank row above, shaded");
        assert_eq!(buf[(0, body - 1)].symbol(), "\u{2503}", "rail at the blank row above");
        assert_eq!(row_text(body - 1).trim_matches('\u{2503}').trim(), "", "blank row above is blank");
        assert!(!row_text(body - 1).contains("User"), "no persona name: {}", row_text(body - 1));
        assert_eq!(buf[(0, body - 2)].symbol(), " ", "no rail on the separator above");
        assert_eq!(buf[(5, body - 2)].bg, Color::Reset, "separator above unshaded");
        // A blank panel row below the body (then the separator row, unshaded).
        assert!(filled(body + 1), "blank row below, shaded");
        assert_eq!(buf[(0, body + 1)].symbol(), "\u{2503}", "rail at the blank row below");
        assert_eq!(row_text(body + 1).trim_matches('\u{2503}').trim(), "", "blank row below is blank");
        assert_eq!(buf[(5, body + 2)].bg, Color::Reset, "separator row unshaded");
        // The character's greeting above is not shaded.
        let greet = (0..buf.area.height)
            .find(|&y| row_text(y).contains("Hello there"))
            .expect("greeting row");
        assert_eq!(buf[(5, greet)].bg, Color::Reset, "character message unshaded");
        theme::set(Kind::Default);
    }

    /// In the Modern theme the configured separator line appears only
    /// between two of the character's messages in a row; everywhere else
    /// (to and from your own messages) it stays a blank row.
    #[test]
    fn modern_separator_only_between_llm_messages() {
        let _guard = THEME_LOCK.lock().unwrap();
        theme::set(Kind::Modern);
        let mut app = sample_app();
        app.msg_sep = Some('\u{254c}');
        app.chat.messages.push(json!({"mes": "alpha reply", "is_user": false}));
        app.chat.messages.push(json!({"mes": "beta reply", "is_user": false}));
        app.chat.messages.push(chat::user_message("User", "my turn"));
        app.chat.messages.push(json!({"mes": "gamma reply", "is_user": false}));
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let find = |needle: &str| {
            (0..buf.area.height)
                .find(|&y| row_text(y).contains(needle))
                .unwrap_or_else(|| panic!("row with {needle:?}"))
        };
        let seps: Vec<u16> = (0..buf.area.height)
            .filter(|&y| row_text(y).contains('\u{254c}'))
            .collect();
        // Greeting -> alpha and alpha -> beta are LLM-to-LLM; beta -> mine
        // and mine -> gamma are not.
        assert_eq!(seps.len(), 2, "separator rows: {seps:?}");
        assert!(find("Hello there") < seps[0] && seps[0] < find("alpha reply"));
        assert!(find("alpha reply") < seps[1] && seps[1] < find("beta reply"));
        theme::set(Kind::Default);
    }

    /// The separator also applies around a reply that is still streaming,
    /// in both themes — but only *before* it (between the previous message
    /// and the streaming one, where it stays after the reply lands), never
    /// under it: no end separator shows while streaming, exactly as none
    /// shows under the last saved message.
    #[test]
    fn separator_applies_to_a_streaming_reply_in_both_themes() {
        let _guard = THEME_LOCK.lock().unwrap();
        for (kind, expected) in [(Kind::Modern, 1), (Kind::Default, 3)] {
            theme::set(kind);
            let mut app = sample_app();
            app.msg_sep = Some('\u{254c}');
            app.chat.messages.push(chat::user_message("User", "my question"));
            app.chat
                .messages
                .push(json!({"mes": "first reply", "is_user": false}));
            app.pending = Some(crate::app::Pending::streamed("streaming words"));
            let lines = app.build_lines(40);
            let seps = lines
                .iter()
                .filter(|l| l.spans.iter().any(|s| s.content.contains('\u{254c}')))
                .count();
            let dump: Vec<String> = lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
                .collect();
            assert_eq!(seps, expected, "separator rows in {:?}:\n{}", kind, dump.join("\n"));
            let streaming_at = dump
                .iter()
                .position(|l| l.contains("streaming words"))
                .expect("streaming row");
            assert!(
                !dump[streaming_at + 1..].iter().any(|l| l.contains('\u{254c}')),
                "no separator under the streaming reply in {:?}:\n{}",
                kind,
                dump.join("\n")
            );
        }
        theme::set(Kind::Default);
    }

    /// In the Modern composer footer, Card save and Save are separated by
    /// the status row's faint `·`, like the totals' separator.
    #[tokio::test]
    async fn modern_card_save_has_a_separator_before_save() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let _guard = THEME_LOCK.lock().unwrap();
        theme::set(Kind::Modern);
        let t = theme::current();
        let mut app = sample_app();
        // Edit the greeting (the only message): Card save appears.
        app.on_event(crossterm::event::Event::Key(KeyEvent::new(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
        )))
        .await;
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
            .find(|&y| row_text(y).contains("CARD SAVE"))
            .expect("card save row");
        assert!(
            row_text(y).contains("CARD SAVE \u{b7} SAVE"),
            "separator missing: {}",
            row_text(y)
        );
        let dot = (0..80u16)
            .find(|&x| buf[(x, y)].symbol() == "\u{b7}")
            .expect("separator cell");
        assert_eq!(buf[(dot, y)].fg, t.faint, "separator in the faint colour");
        theme::set(Kind::Default);
    }

    /// The `/new-greeting` modal keeps its buttons inside the window:
    /// Cancel at the left edge, Save card at the right, on the panel's
    /// last inner row.
    #[test]
    fn new_greeting_buttons_sit_inside_the_window() {
        let _guard = THEME_LOCK.lock().unwrap();
        theme::set(Kind::Modern);
        let mut app = sample_app();
        let ge = crate::greetedit::GreetEdit::new(&app.input);
        app.greet_edit = Some(ge);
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
        let g = app.greet_edit.as_ref().unwrap();
        assert!(g.window.y <= cancel_row && cancel_row < g.window.y + g.window.height);
        assert_eq!(g.cancel_area.y, cancel_row);
        assert_eq!(g.cancel_area.x, g.window.x + 2, "cancel at the panel's left edge");
        assert_eq!(g.save_area.y, save_row);
        assert_eq!(
            g.save_area.x + g.save_area.width,
            g.window.x + g.window.width - 2,
            "save card at the panel's right edge"
        );
        theme::set(Kind::Default);
    }
}
