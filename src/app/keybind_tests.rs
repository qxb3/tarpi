//! Every configurable keybind is overridden here to a different key and
//! exercised through the real `App::on_key` path.

use super::super::App;
use crate::app::Pending;
use crate::character::Character;
use crate::chat::{self, ChatState};
use crate::keybinds::{Key, KeyChord, Keybinds};
use crossterm::event::{KeyCode, KeyEvent};
use serde_json::json;

const KEYBINDS: &str = "\
keybinds:
  send: f2
  newline: f3
  stop: f4
  quit_or_clear: f5
  delete_or_quit: f6
  continue: f7
  regenerate: f8
  cycle_reply_mode: alt+t
  edit_last: f9
  edit_user: f10
  save_card: f11
  paste_clipboard: alt+v
  help: f12
  swipe_prev: ctrl+b
  swipe_next: ctrl+f
  branch_prev: ctrl+g
  branch_next: ctrl+t
  page_up: ctrl+y
  page_down: ctrl+n
  history_prev: ctrl+p
  history_next: ctrl+q
  complete: ctrl+l
  menu_next: ctrl+x
  menu_prev: ctrl+z
  line_start: ctrl+e
  line_end: ctrl+r
  word_left: ctrl+o
  word_right: ctrl+s
  cursor_left: pageup
  cursor_right: pagedown
  cursor_up: home
  cursor_down: end
  backspace: ctrl+v
  delete: ctrl+w
  clear_line: ctrl+a
  delete_word: ctrl+u
  half_page_up: ctrl+k
  half_page_down: ctrl+c
";

fn event(chord: &str) -> KeyEvent {
    let chord = KeyChord::parse(chord).unwrap_or_else(|e| panic!("{chord}: {e}"));
    let code = match chord.key {
        Key::Char(c) => KeyCode::Char(c),
        Key::Enter => KeyCode::Enter,
        Key::Esc => KeyCode::Esc,
        Key::Tab => KeyCode::Tab,
        Key::BackTab => KeyCode::BackTab,
        Key::Up => KeyCode::Up,
        Key::Down => KeyCode::Down,
        Key::Left => KeyCode::Left,
        Key::Right => KeyCode::Right,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::Backspace => KeyCode::Backspace,
        Key::Delete => KeyCode::Delete,
        Key::Insert => KeyCode::Insert,
        Key::F(n) => KeyCode::F(n),
    };
    KeyEvent::new(code, chord.mods)
}

async fn press(a: &mut App, chord: &str) {
    a.on_key(event(chord)).await;
}

fn character() -> Character {
    Character {
        name: "Tarpi".to_string(),
        avatar: "Tarpi.png".to_string(),
        first_mes: "Hello there.".to_string(),
        ..Character::default()
    }
}

fn messages() -> Vec<chat::Message> {
    let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
    state.push_message(chat::greeting_message(
        "Tarpi",
        &["Hello there.".to_string()],
    ));
    state.push_message(chat::user_message("User", "your message"));
    state.push_message(chat::assistant_message(
        "Tarpi",
        "the reply",
        "m",
        "t0",
        "t1",
    ));
    state.messages().to_vec()
}

fn app_with_messages(msgs: Vec<chat::Message>) -> App {
    let state = ChatState::from_parts(
        "Tarpi.png",
        "Tarpi",
        "Tarpi01",
        chat::ChatMetadata::from(json!({})),
        msgs,
    );
    let mut a = App::for_test(json!({}), character(), state);
    // Keep refresh_settings off any real user config directory.
    a.runtime
        .services
        .set_root(crate::config::StorageRoot::for_root(
            std::env::temp_dir().join("tarpi-keybind-tests-no-config"),
        ));
    let cfg = crate::config::parse_text(KEYBINDS).expect("test keybinds are valid");
    a.apply_config(&cfg);
    a.chat_session.input.set_autopair(false);
    a
}

fn app() -> App {
    app_with_messages(messages())
}

#[tokio::test]
async fn configured_chat_actions_take_effect() {
    // Help: F12 opens; F1 no longer does. Stop (F4) closes help.
    let mut a = app();
    press(&mut a, "f1").await;
    assert!(!a.ui.windows.show_help(), "F1 is no longer help");
    press(&mut a, "f12").await;
    assert!(a.ui.windows.show_help(), "F12 opens help");
    press(&mut a, "f4").await;
    assert!(!a.ui.windows.show_help(), "F4 closes help");

    // Send: Enter (old) does not send; F2 does.
    a.chat_session.input.insert_str("hello custom");
    let before = a.chat_session.chat.messages().len();
    press(&mut a, "enter").await;
    assert_eq!(
        a.chat_session.chat.messages().len(),
        before,
        "old Enter no longer sends"
    );
    assert_eq!(a.chat_session.input.text, "hello custom");
    press(&mut a, "f2").await;
    assert!(
        a.chat_session.input.text.is_empty(),
        "F2 sends and clears the box"
    );
    assert_eq!(a.chat_session.chat.messages().len(), before + 1);
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().last().unwrap()),
        "hello custom"
    );

    // Newline: F3 inserts a newline.
    a.chat_session.input.insert_str("line one");
    press(&mut a, "f3").await;
    assert_eq!(a.chat_session.input.text, "line one\n");
    a.chat_session.input.clear();

    // Quit or clear: F5 clears a non-empty box, then quits on empty.
    a.chat_session.input.insert_str("draft");
    press(&mut a, "f5").await;
    assert!(a.chat_session.input.text.is_empty());
    assert!(!a.runtime.should_quit);
    press(&mut a, "f5").await;
    assert!(a.runtime.should_quit, "F5 quits an empty box");

    // Delete or quit: F6 deletes at the cursor, then quits on empty.
    let mut a = app();
    a.chat_session.input.insert_str("abc");
    a.chat_session.input.cursor = 0;
    press(&mut a, "f6").await;
    assert_eq!(a.chat_session.input.text, "bc");
    a.chat_session.input.clear();
    press(&mut a, "f6").await;
    assert!(a.runtime.should_quit, "F6 quits an empty box");

    // Stop: F4 stops generation.
    let mut a = app();
    a.runtime
        .jobs
        .set_pending(Pending::streamed("partial reply"));
    assert!(a.runtime.jobs.is_generating());
    press(&mut a, "f4").await;
    assert!(!a.runtime.jobs.is_generating(), "F4 stops generation");

    // Continue / regenerate hit the no-connection guard under their new keys.
    let mut a = app();
    press(&mut a, "f7").await;
    let status =
        a.ui.status
            .as_ref()
            .map(|s| s.0.clone())
            .unwrap_or_default();
    assert!(
        status.contains("no API connection"),
        "F7 triggered continue: {status}"
    );
    let mut a = app();
    press(&mut a, "f8").await;
    let status =
        a.ui.status
            .as_ref()
            .map(|s| s.0.clone())
            .unwrap_or_default();
    assert!(
        status.contains("no API connection"),
        "F8 triggered regenerate: {status}"
    );

    // Cycle reply command: remapped to Alt+T, so the old Ctrl+T does nothing.
    let mut a = app();
    a.chat_session.input.insert_str("/n some nudge");
    press(&mut a, "ctrl+t").await;
    assert_eq!(
        a.chat_session.input.text, "/n some nudge",
        "Ctrl+T no longer cycles after remapping"
    );
    press(&mut a, "alt+t").await;
    assert_eq!(
        a.chat_session.input.text, "/regen some nudge",
        "Alt+T cycles the reply command"
    );
    press(&mut a, "alt+t").await;
    assert_eq!(a.chat_session.input.text, "/swipe some nudge");
    press(&mut a, "alt+t").await;
    assert_eq!(a.chat_session.input.text, "/next some nudge");

    // Edit last reply: F9 loads the last assistant message; F4 cancels it.
    let mut a = app();
    press(&mut a, "f9").await;
    assert!(a.chat_session.editing.is_some(), "F9 edits the last reply");
    assert_eq!(a.chat_session.input.text, "the reply");
    press(&mut a, "f4").await;
    assert!(a.chat_session.editing.is_none(), "F4 cancels the edit");

    // Edit your last message: F10 loads the last user message.
    let mut a = app();
    press(&mut a, "f10").await;
    assert!(
        a.chat_session.editing.is_some(),
        "F10 edits your last message"
    );
    assert_eq!(a.chat_session.input.text, "your message");

    // Save card: F11 runs the greeting-save action (its refusal names F11).
    let mut a = app();
    press(&mut a, "f11").await;
    let status =
        a.ui.status
            .as_ref()
            .map(|s| s.0.clone())
            .unwrap_or_default();
    assert!(
        status.contains("F11 saves to the card"),
        "F11 triggered save card: {status}"
    );
}

#[tokio::test]
async fn configured_navigation_and_menu_keys_take_effect() {
    // Swipes: Ctrl+F next, Ctrl+B previous.
    let mut a = app();
    chat::add_swipe(
        a.chat_session.chat.last_message_mut().unwrap(),
        "second reply",
        "m",
        "t2",
        "t3",
    );
    chat::set_swipe(a.chat_session.chat.last_message_mut().unwrap(), 0);
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().last().unwrap()),
        "the reply"
    );
    press(&mut a, "ctrl+f").await;
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().last().unwrap()),
        "second reply",
        "Ctrl+F shows the next swipe"
    );
    press(&mut a, "ctrl+b").await;
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().last().unwrap()),
        "the reply",
        "Ctrl+B shows the previous swipe"
    );

    // Branches: Ctrl+T next (summary), Ctrl+G previous (conversation).
    let branched = chat::with_summary_branch(&messages(), "Tarpi", "SUMMARY TEXT", "m", "t2", "t3");
    let mut a = app_with_messages(branched);
    assert!(chat::is_summary_branch(
        a.chat_session.chat.messages().first().unwrap()
    ));
    press(&mut a, "ctrl+t").await;
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().first().unwrap()),
        "Hello there.",
        "Ctrl+T switches to the conversation branch"
    );
    assert!(!chat::is_summary_branch(
        a.chat_session.chat.messages().first().unwrap()
    ));
    press(&mut a, "ctrl+g").await;
    assert_eq!(
        chat::mes(a.chat_session.chat.messages().first().unwrap()),
        "SUMMARY TEXT",
        "Ctrl+G switches back to the summary branch"
    );
    assert!(chat::is_summary_branch(
        a.chat_session.chat.messages().first().unwrap()
    ));

    // Page scroll: Ctrl+Y up, Ctrl+N down.
    let mut a = app();
    a.chat_session.scroll = 0;
    press(&mut a, "ctrl+y").await;
    assert!(a.chat_session.scroll > 0, "Ctrl+Y scrolls up");
    press(&mut a, "ctrl+n").await;
    assert_eq!(a.chat_session.scroll, 0, "Ctrl+N scrolls back down");

    // History: Ctrl+P older, Ctrl+Q newer.
    let mut a = app();
    a.chat_session.hist.add("/older");
    a.chat_session.hist.add("/newer");
    press(&mut a, "ctrl+p").await;
    assert_eq!(
        a.chat_session.input.text, "/newer",
        "Ctrl+P recalls the newest entry"
    );
    press(&mut a, "ctrl+p").await;
    assert_eq!(
        a.chat_session.input.text, "/older",
        "Ctrl+P goes further back"
    );
    press(&mut a, "ctrl+q").await;
    assert_eq!(a.chat_session.input.text, "/newer", "Ctrl+Q walks forward");
    press(&mut a, "ctrl+q").await;
    assert!(
        a.chat_session.input.text.is_empty(),
        "Ctrl+Q past the newest restores the draft"
    );

    // Completion menu: Ctrl+L completes; Ctrl+X next; Ctrl+Z previous.
    let mut a = app();
    a.chat_session.input.insert_str("/");
    a.chat_session.input.cursor = 1;
    press(&mut a, "ctrl+l").await;
    assert_eq!(
        a.chat_session.input.text, "/chats",
        "Ctrl+L advances the command menu"
    );
    press(&mut a, "ctrl+x").await;
    assert_eq!(
        a.chat_session.input.text, "/char",
        "Ctrl+X moves to the next entry"
    );
    press(&mut a, "ctrl+z").await;
    assert_eq!(
        a.chat_session.input.text, "/chats",
        "Ctrl+Z moves to the previous entry"
    );
}

#[tokio::test]
async fn configured_editing_keys_take_effect() {
    let mut a = app();
    let set = |a: &mut App, text: &str, cursor: usize| {
        a.chat_session.input.clear();
        a.chat_session.input.insert_str(text);
        a.chat_session.input.cursor = cursor;
    };

    // Line start / end.
    set(&mut a, "hello", 5);
    press(&mut a, "ctrl+e").await;
    assert_eq!(a.chat_session.input.cursor, 0, "Ctrl+E is line start");
    press(&mut a, "ctrl+r").await;
    assert_eq!(a.chat_session.input.cursor, 5, "Ctrl+R is line end");

    // Word left / right.
    set(&mut a, "one two three", 13);
    press(&mut a, "ctrl+o").await;
    assert_eq!(a.chat_session.input.cursor, 8, "Ctrl+O moves one word left");
    press(&mut a, "ctrl+s").await;
    assert_eq!(
        a.chat_session.input.cursor, 13,
        "Ctrl+S moves one word right"
    );

    // Cursor left / right.
    set(&mut a, "abc", 3);
    press(&mut a, "pageup").await;
    assert_eq!(a.chat_session.input.cursor, 2, "PageUp is cursor left");
    press(&mut a, "pagedown").await;
    assert_eq!(a.chat_session.input.cursor, 3, "PageDown is cursor right");

    // Cursor up / down (in NORMAL mode so a multi-line draft is navigable).
    set(&mut a, "aaa\nbbb", 7);
    a.chat_session.input.enter_normal();
    a.chat_session.input.cursor = 6;
    let start = a.chat_session.input.cursor;
    press(&mut a, "home").await;
    assert!(a.chat_session.input.cursor < start, "Home is cursor up");
    let up = a.chat_session.input.cursor;
    press(&mut a, "end").await;
    assert!(a.chat_session.input.cursor > up, "End is cursor down");
    a.chat_session.input.enter_insert();

    // Backspace / delete.
    set(&mut a, "abc", 3);
    press(&mut a, "ctrl+v").await;
    assert_eq!(a.chat_session.input.text, "ab", "Ctrl+V is backspace");
    // Clipboard paste uses its remapped key (Alt+V), not Ctrl+V.
    let before = a.runtime.effects.len();
    press(&mut a, "alt+v").await;
    assert!(
        matches!(
            a.runtime.effects.get(before),
            Some(crate::services::Effect::ReadClipboard(_))
        ),
        "Alt+V requests a clipboard read"
    );
    set(&mut a, "abc", 0);
    press(&mut a, "ctrl+w").await;
    assert_eq!(a.chat_session.input.text, "bc", "Ctrl+W is delete forward");

    // Clear line / delete word.
    set(&mut a, "one two", 7);
    press(&mut a, "ctrl+u").await;
    assert_eq!(
        a.chat_session.input.text, "one ",
        "Ctrl+U deletes the previous word"
    );
    press(&mut a, "ctrl+a").await;
    assert!(
        a.chat_session.input.text.is_empty(),
        "Ctrl+A clears the line"
    );

    // Half a box up / down in NORMAL mode.
    let lines: String = (0..12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    set(&mut a, &lines, lines.chars().count());
    a.chat_session.input.enter_normal();
    a.chat_session.input.cursor = a.chat_session.input.text.chars().count() - 1;
    a.chat_session.input.clamp_normal();
    a.ui.layout.input_rows = (80, 2);
    a.ui.layout.input_w = 80;
    let last_line = a.chat_session.input.cursor;
    press(&mut a, "ctrl+k").await;
    assert!(
        a.chat_session.input.cursor < last_line,
        "Ctrl+K moves half a box up"
    );
    let up = a.chat_session.input.cursor;
    press(&mut a, "ctrl+c").await;
    assert!(
        a.chat_session.input.cursor > up,
        "Ctrl+C moves half a box down"
    );
}

#[test]
fn keybind_config_accepts_every_action() {
    let cfg = crate::config::parse_text(KEYBINDS).unwrap();
    let kb = cfg.keybinds();
    assert_ne!(kb, Keybinds::default());
    for def in crate::keybinds::ACTIONS {
        assert!(
            !kb.chords(def.action).is_empty(),
            "{} should be bound",
            def.name
        );
    }
    // Every test override really differs from that action's defaults.
    let defaults = Keybinds::default();
    for def in crate::keybinds::ACTIONS {
        assert_ne!(
            kb.chords(def.action),
            defaults.chords(def.action),
            "{} should be overridden in the test config",
            def.name
        );
    }
    // The help reference uses the configured labels.
    let help = crate::ui::help::sections(&kb);
    let chat = &help[0];
    assert!(
        chat.entries.iter().any(|e| e.key == "F2"),
        "help shows F2 for Send"
    );
    assert!(
        chat.entries.iter().any(|e| e.key == "Ctrl+B / Ctrl+F"),
        "help shows remapped swipe keys"
    );
}

#[tokio::test]
async fn search_modal_uses_configured_keys() {
    // In the search modal, Stop closes and Send jumps to the hit.
    let mut a = app();
    a.open_search("message".to_string());
    assert!(a.ui.windows.search().is_some());
    press(&mut a, "f4").await;
    assert!(a.ui.windows.search().is_none(), "F4 closes search");
    let mut a = app();
    a.open_search("message".to_string());
    press(&mut a, "f2").await;
    assert!(
        a.ui.windows.search().is_none(),
        "F2 jumps and closes search"
    );
}
