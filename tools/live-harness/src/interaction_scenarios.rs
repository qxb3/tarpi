//! Live scenarios for small, concrete UI interactions: dragging a slider,
//! stepping choices, toggling switches, typing digits, clicking rows/cells,
//! and proving each change in the UI *and* in the files or prompt it drives.
//!
//! Each scenario lives in the core (`--suite core` / `--component interactions`)
//! matrix and owns its own `Sess`, so they run on the shared parallel pool.

use crate::ctx::check;
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{launch_chat, launch_chat_simple, wait_for_state, wait_until};
use crate::sess::Sess;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

fn send(s: &Sess, text: &str, settle: f64) {
    let ms = (settle * 1000.0).max(10.0) as u64;
    s.send_settle(text, Duration::from_millis(ms));
}

fn type_line(s: &Sess, text: &str) {
    send(s, text, 0.02);
    send(s, "\r", 0.04);
}

fn line_containing(s: &Sess, needle: &str) -> Option<String> {
    s.text()
        .lines()
        .find(|l| l.contains(needle))
        .map(|l| l.trim_end().to_string())
}

fn selected_line(s: &Sess) -> Option<String> {
    s.reversed_rows()
        .into_iter()
        .map(|(_, text)| text.trim().to_string())
        .find(|text| !text.is_empty())
}

fn has_selected(s: &Sess, label: &str) -> bool {
    s.reversed_rows()
        .iter()
        .any(|(_, text)| text.contains(label))
}

/// Walk a full-screen list with Up/Down until the selected row mentions
/// `label`; waits for each frame so fast keys cannot overshoot the row, and
/// stops when the selection no longer changes (list boundary).
fn select_label(s: &Sess, label: &str, down: bool) -> bool {
    for _ in 0..80 {
        let before = selected_line(s);
        if has_selected(s, label) {
            return true;
        }
        s.key(if down { "Down" } else { "Up" });
        let moved = wait_until(Duration::from_millis(400), || selected_line(s) != before);
        if !moved {
            return has_selected(s, label);
        }
    }
    has_selected(s, label)
}

fn wait_row(s: &Sess, label: &str, needle: &str) -> bool {
    wait_until(Duration::from_secs(5), || {
        s.text()
            .lines()
            .any(|l| l.contains(label) && l.contains(needle))
    })
}

fn wait_file(cfg: &Path, name: &str, needle: &str) -> bool {
    wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join(name))
            .map(|t| t.contains(needle))
            .unwrap_or(false)
    })
}

fn read_file(cfg: &Path, name: &str) -> String {
    std::fs::read_to_string(cfg.join(name)).unwrap_or_default()
}

fn screen_row(s: &Sess, needle: &str) -> Option<u16> {
    s.text()
        .lines()
        .position(|l| l.contains(needle))
        .map(|i| i as u16 + 1)
}

/// Character (display-column) offset of `needle` in `line`, for terminal
/// cells: `str::find` returns bytes and box-drawing borders are multi-byte.
fn char_col(line: &str, needle: &str) -> Option<usize> {
    line.find(needle).map(|byte| line[..byte].chars().count())
}

pub fn sc_api_controls() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactapi",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api opens"),
        "/api opens the manager",
    );
    check(
        select_label(&s, "Temperature", true),
        "Temperature row selected with Down",
    );

    // Drag the slider with the mouse: it must move the value in the UI, not
    // just draw a knob. On the 100-column layout the track cells are 60..99.
    let row = screen_row(&s, "Temperature").expect("Temperature row visible");
    check(
        line_containing(&s, "Temperature")
            .unwrap_or_default()
            .contains("0.80"),
        "temperature starts at its default 0.80",
    );
    s.drag(60, row, 80);
    check(
        wait_row(&s, "Temperature", "2.56"),
        "mouse drag updates the slider value to 2.56",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("unsaved")),
        "slider change marks the API screen unsaved",
    );
    s.capture("api-slider-dragged");

    // Direct click at the right end of the track jumps to the maximum.
    s.click(99, row);
    check(
        wait_row(&s, "Temperature", "5.00"),
        "clicking the end of the slider track sets the maximum 5.00",
    );

    // Keyboard stepping: Home = min, Right = one step, Left back, End = max.
    s.key("Home");
    check(
        wait_row(&s, "Temperature", "0.00"),
        "Home jumps the slider to 0.00",
    );
    s.key("Right");
    check(
        wait_row(&s, "Temperature", "0.01"),
        "Right steps the slider to 0.01",
    );
    s.key("Left");
    check(
        wait_row(&s, "Temperature", "0.00"),
        "Left steps the slider back to 0.00",
    );
    s.key("End");
    check(
        wait_row(&s, "Temperature", "5.00"),
        "End jumps the slider to 5.00",
    );
    s.key("Left");
    check(
        wait_row(&s, "Temperature", "4.99"),
        "Left steps back from the maximum",
    );

    // Enter opens the exact-value editor; Ctrl+U clears, typed number commits.
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "slider edit modal"),
        "Enter on a slider opens its exact-value editor modal",
    );
    s.key("Ctrl+U");
    send(&s, "1.37", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Temperature", "1.37"),
        "typed 1.37 is shown on the slider",
    );
    send(&s, "s", 0.2);
    check(
        wait_file(&cfg, "api.yaml", "temperature: 1.37"),
        "temperature 1.37 persisted to api.yaml",
    );

    // Reset the selected row with r: UI returns to default and saved file
    // drops the overridden key.
    s.key("r");
    check(
        wait_row(&s, "Temperature", "0.80"),
        "r resets Temperature to its 0.80 default",
    );
    send(&s, "s", 0.2);
    check(
        wait_until(Duration::from_secs(5), || {
            !read_file(&cfg, "api.yaml").contains("temperature:")
        }),
        "reset removes the overridden temperature from api.yaml",
    );

    // Toggle a boolean via mouse click, then Enter, then save off.
    check(
        select_label(&s, "Stream reply", false),
        "Stream reply row selected with Up",
    );
    check(
        wait_row(&s, "Stream reply", "[x]"),
        "stream toggle starts [x]",
    );
    let toggle_row = screen_row(&s, "Stream reply").expect("Stream reply row visible");
    s.click(40, toggle_row);
    check(
        wait_row(&s, "Stream reply", "[ ]"),
        "clicking the toggle row switches it to [ ]",
    );
    s.key("Enter");
    check(
        wait_row(&s, "Stream reply", "[x]"),
        "Enter on a toggle row switches it back to [x]",
    );
    s.click(40, toggle_row);
    check(
        wait_row(&s, "Stream reply", "[ ]"),
        "click toggles stream off again",
    );
    send(&s, "s", 0.2);
    check(
        wait_file(&cfg, "api.yaml", "stream: false"),
        "stream: false persisted to api.yaml",
    );
    s.capture("api-toggle-and-saved");

    // Editing a text connection row (Address): Enter, clear, type, commit.
    check(
        select_label(&s, "Address", false),
        "Address row selected with Up",
    );
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "address editor modal"),
        "Enter on Address opens its text editor modal",
    );
    s.key("Ctrl+U");
    send(&s, "http://127.0.0.1:9999", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Address", "127.0.0.1:9999"),
        "typed Address is shown in the API screen",
    );
    send(&s, "s", 0.2);
    check(
        wait_file(&cfg, "api.yaml", "127.0.0.1:9999"),
        "edited Address persisted to api.yaml",
    );

    // Applying a built-in preset changes several controls at once.
    s.key("p");
    check(
        s.wait_for_any(&["Creative", "Presets"], "api presets picker")
            .is_some(),
        "p opens the API sampler-preset picker",
    );
    s.key("Down");
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("preset '")),
        "applying a preset reports which preset changed the controls",
    );
    s.key("q");
    check(
        s.wait_for_any(&["Save changes?", "discard"], "unsaved quit ask")
            .is_some(),
        "q with unsaved API changes asks first",
    );
    s.key("n");
    check(
        s.wait_for("SEND", "back after api"),
        "discarding changes returns to chat",
    );
    check(
        s.alive(),
        "tarpi still alive after API interaction scenario",
    );
    s.stop();
}

pub fn sc_formatting_controls() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactfmt",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/formatting");
    check(
        s.wait_for("Story string", "formatting opens"),
        "/formatting opens",
    );
    check(has_selected(&s, "Story string"), "first row selected");

    // Choice row: Right / Left step through values and update the header.
    s.key("Down");
    check(
        has_selected(&s, "Story string position"),
        "Down selects Story string position",
    );
    check(
        line_containing(&s, "Story string position").is_some_and(|l| l.contains("prompt")),
        "Story string position starts at prompt",
    );
    s.key("Right");
    check(
        wait_row(&s, "Story string position", "chat"),
        "Right changes Story string position to chat",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("unsaved")),
        "changing a formatting field marks the screen unsaved",
    );
    s.key("Left");
    check(
        wait_row(&s, "Story string position", "prompt"),
        "Left changes Story string position back to prompt",
    );
    s.capture("formatting-choice-changed");

    // Undo (u) takes back the last change.
    s.key("Right");
    check(
        wait_row(&s, "Story string position", "chat"),
        "Right changes to chat again",
    );
    s.key("u");
    check(
        wait_row(&s, "Story string position", "prompt"),
        "u undoes the choice change",
    );

    // Text value editor (NORMAL vim mode -> x deletes, i inserts, Enter accepts).
    s.key("Down");
    check(
        has_selected(&s, "Story string depth"),
        "Down selects Story string depth",
    );
    check(
        line_containing(&s, "Story string depth").is_some_and(|l| l.contains(" 1")),
        "Story string depth starts at 1",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "depth editor")
            .is_some(),
        "Enter opens the depth text editor",
    );
    s.key("x");
    s.key("i");
    send(&s, "7", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Story string depth", "7"),
        "typed depth 7 is shown in the formatting row",
    );

    // Choice row again: role; test stepping and wrapping.
    s.key("Down");
    check(
        has_selected(&s, "Story string role"),
        "Down selects Story string role",
    );
    s.key("Right");
    check(
        wait_row(&s, "Story string role", "user"),
        "Right steps role to user",
    );
    s.key("Left");
    check(
        wait_row(&s, "Story string role", "system"),
        "Left steps role back to system",
    );

    // Toggle via Space and via double mouse click, leaving it back at default.
    s.key("Down");
    check(
        has_selected(&s, "Always add the name"),
        "Down selects Always add the name",
    );
    check(
        line_containing(&s, "Always add the name").is_some_and(|l| l.contains("[x] on")),
        "Always add the name starts on",
    );
    s.key("Space");
    check(
        wait_row(&s, "Always add the name", "[ ] off"),
        "Space toggles Always add the name off",
    );
    s.key("Space");
    check(
        wait_row(&s, "Always add the name", "[x] on"),
        "Space toggles Always add the name back on",
    );

    // Mouse: first click selects a row, second click toggles it.
    let stop_row = screen_row(&s, "Stop on separators").expect("Stop on separators visible");
    s.click(20, stop_row);
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Stop on separators")
        }),
        "clicking a formatting row selects it",
    );
    check(
        line_containing(&s, "Stop on separators").is_some_and(|l| l.contains("[ ] off")),
        "Stop on separators starts off",
    );
    s.click(20, stop_row);
    check(
        wait_row(&s, "Stop on separators", "[x] on"),
        "clicking the selected toggle row switches it on",
    );
    s.click(20, stop_row);
    check(
        wait_row(&s, "Stop on separators", "[ ] off"),
        "clicking the selected toggle row switches it off again",
    );

    // Choice row: Example messages; leave it on "always include" for saving.
    check(
        select_label(&s, "Example messages", false),
        "Example messages row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Example messages", "always include"),
        "Right changes Example messages to always include",
    );

    // Section jumps with Tab visit each section's first field.
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Instruct mode")),
        "Tab jumps to the Instruct section's first field",
    );
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Trim unfinished")
        }),
        "Tab jumps to the Reply section's first field",
    );
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Preset display")
        }),
        "Tab jumps to the Display section's first field",
    );

    // Display selectors / streaming speed.
    s.key("Right");
    check(
        wait_row(&s, "Preset display", "raw"),
        "Preset display steps to raw",
    );
    s.key("Down");
    check(
        has_selected(&s, "Thinking blocks"),
        "Down selects Thinking blocks",
    );
    check(
        line_containing(&s, "Thinking blocks").is_some_and(|l| l.contains("collapsed")),
        "Thinking blocks starts collapsed",
    );
    s.key("Right");
    check(
        wait_row(&s, "Thinking blocks", "expanded"),
        "Right changes Thinking blocks to expanded",
    );
    s.key("Down");
    check(
        has_selected(&s, "HTML/Markdown rendering"),
        "Down selects HTML/Markdown rendering",
    );
    s.key("Right");
    check(
        wait_row(&s, "HTML/Markdown rendering", "strip"),
        "Right steps HTML/Markdown rendering to strip",
    );
    s.key("Right");
    check(
        wait_row(&s, "HTML/Markdown rendering", "raw"),
        "Right steps HTML/Markdown rendering to raw",
    );
    s.key("Down");
    check(
        has_selected(&s, "Image rendering"),
        "Down selects Image rendering",
    );
    check(
        line_containing(&s, "Image rendering").is_some_and(|l| l.contains("render")),
        "Image rendering starts at render",
    );
    s.key("Right");
    check(
        wait_row(&s, "Image rendering", "text"),
        "Right steps Image rendering to text",
    );
    s.key("Down");
    check(
        has_selected(&s, "Streaming speed"),
        "Down selects Streaming speed",
    );
    check(
        line_containing(&s, "Streaming speed").is_some_and(|l| l.contains("0 tok/s")),
        "Streaming speed starts at 0 tok/s",
    );
    s.key("Right");
    check(
        wait_row(&s, "Streaming speed", "1 tok/s"),
        "Right steps Streaming speed to 1 tok/s",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "speed editor")
            .is_some(),
        "Enter opens the streaming speed editor",
    );
    s.key("x");
    s.key("i");
    send(&s, "12", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Streaming speed", "12 tok/s"),
        "typed streaming speed 12 is shown",
    );
    s.capture("formatting-display-edited");

    // Save and verify the file contains exactly the changed values.
    send(&s, "s", 0.2);
    check(
        wait_until(Duration::from_secs(5), || {
            cfg.join("formatting.yaml").exists()
        }),
        "s writes formatting.yaml",
    );
    let saved = wait_until(Duration::from_secs(5), || {
        let t = read_file(&cfg, "formatting.yaml");
        t.contains("thinking_display: expanded")
            && t.contains("markup_render: raw")
            && t.contains("image_render: text")
            && t.contains("preset_display: raw")
            && t.contains("always include")
            && t.contains("streaming_speed: '12'")
    });
    check(
        saved,
        "formatting.yaml has the edited selector, toggle, text and speed",
    );

    // Reset row to default (r) and reset all (R) restore values in the UI.
    s.key("r");
    check(
        wait_row(&s, "Streaming speed", "0 tok/s"),
        "r resets Streaming speed to its 0 tok/s default",
    );
    s.key("R");
    check(
        s.wait_for_any(&["Reset every setting", "Reset"], "reset all confirm")
            .is_some(),
        "R asks before resetting every formatting setting",
    );
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Reset every setting")
        }),
        "reset-all confirm closes back to formatting manager",
    );
    // Leaving with unsaved changes asks first; discard returns to chat.
    s.key("q");
    check(
        s.wait_for_any(&["Save changes?", "discard"], "quit confirm")
            .is_some(),
        "q with unsaved formatting changes asks first",
    );
    s.key("n");
    check(
        s.wait_for("SEND", "back"),
        "discarding formatting changes returns to chat",
    );
    s.stop();
}

pub fn sc_note_memory_pickers() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactnote",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/note");
    check(
        s.wait_for("Position", "note form opens"),
        "/note opens the Author's Note form",
    );
    check(
        has_selected(&s, "Author's note"),
        "note text row selected first",
    );

    // Clicking a pick row selects it; Right/Left step its choices.
    let pos_row = screen_row(&s, "Position").expect("Position row visible");
    s.click(18, pos_row);
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Position")),
        "clicking a form row focuses it",
    );
    check(
        line_containing(&s, "Position").is_some_and(|l| l.contains("In the chat")),
        "Position starts at In the chat",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "After the card"),
        "Right steps Position to After the card",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "Before the card"),
        "Right steps Position to Before the card",
    );
    s.key("Left");
    check(
        wait_row(&s, "Position", "After the card"),
        "Left steps Position back to After the card",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "Before the card"),
        "Right steps Position back to Before the card",
    );

    // Number row: arrows step, typed digits enter an exact value, Backspace
    // edits it; Down moves to the next row.
    s.key("Down");
    check(has_selected(&s, "Depth"), "Down selects Depth");
    check(
        line_containing(&s, "Depth").is_some_and(|l| l.contains("4 messages")),
        "Depth starts at 4 messages",
    );
    s.key("Right");
    check(
        wait_row(&s, "Depth", "5 messages"),
        "Right steps Depth to 5 messages",
    );
    send(&s, "1", 0.05);
    send(&s, "2", 0.05);
    check(
        wait_row(&s, "Depth", "12 messages"),
        "typing digits 1 then 2 sets Depth to 12",
    );
    s.key("Backspace");
    check(
        wait_row(&s, "Depth", "last message"),
        "Backspace edits Depth to 1",
    );
    send(&s, "2", 0.05);
    check(
        wait_row(&s, "Depth", "12 messages"),
        "typing 2 appends to Depth (12)",
    );

    // Role is another word picker.
    s.key("Down");
    check(has_selected(&s, "Role"), "Down selects Role");
    check(
        line_containing(&s, "Role").is_some_and(|l| l.contains("system")),
        "Role starts at system",
    );
    s.key("Right");
    check(wait_row(&s, "Role", "user"), "Right steps Role to user");
    s.key("Right");
    check(
        wait_row(&s, "Role", "assistant"),
        "Right steps Role to assistant",
    );
    s.key("Left");
    check(wait_row(&s, "Role", "user"), "Left steps Role back to user");

    // Interval number row.
    s.key("Down");
    check(has_selected(&s, "Interval"), "Down selects Interval");
    check(
        line_containing(&s, "Interval").is_some_and(|l| l.contains("every message of yours")),
        "Interval starts at every message of yours",
    );
    s.key("Enter");
    check(
        wait_row(&s, "Interval", "every 2 messages of yours"),
        "Enter steps Interval to every 2 messages of yours",
    );
    s.key("Left");
    check(
        wait_row(&s, "Interval", "every message of yours"),
        "Left steps Interval back to every message of yours",
    );
    s.key("Right");
    check(
        wait_row(&s, "Interval", "every 2 messages of yours"),
        "Right steps Interval to every 2 messages of yours",
    );
    s.capture("note-pick-rows-edited");

    // Save in the screen, close it, and check the chat metadata was written.
    send(&s, "s", 0.1);
    check(
        s.wait_for("author's note saved", "note save status"),
        "s reports the note saved",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "note closes to chat"),
        "Esc leaves the note screen back to chat",
    );
    let meta = fixture::header(&cfg, "Tarpi", "Tarpi01")
        .get("chat_metadata")
        .cloned()
        .unwrap_or(Value::Null);
    check(
        meta.get("note_position").and_then(|v| v.as_i64()) == Some(2),
        "note_position 2 (before) saved in chat metadata",
    );
    check(
        meta.get("note_depth").and_then(|v| v.as_i64()) == Some(12),
        "note_depth 12 saved in chat metadata",
    );
    check(
        meta.get("note_role").and_then(|v| v.as_i64()) == Some(1),
        "note_role 1 (user) saved in chat metadata",
    );
    check(
        meta.get("note_interval").and_then(|v| v.as_i64()) == Some(2),
        "note_interval 2 saved in chat metadata",
    );

    // Vector memory form: toggling, numeric rows and role picker, saved to
    // vector-memory.yaml.
    type_line(&s, "/memory");
    check(
        s.wait_for("Results", "memory form opens"),
        "/memory opens the vector memory form",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Memory")),
        "Memory row selected first",
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("Memory") && l.contains("Off")),
        "Memory starts Off",
    );
    s.key("Right");
    check(wait_row(&s, "Memory", "On"), "Right switches Memory On");

    s.key("Down");
    check(has_selected(&s, "Results"), "Down selects Results");
    check(
        line_containing(&s, "Results").is_some_and(|l| l.contains('3')),
        "Results starts at 3",
    );
    s.key("Right");
    check(wait_row(&s, "Results", "4"), "Right steps Results to 4");
    send(&s, "7", 0.05);
    check(wait_row(&s, "Results", "7"), "typing 7 sets Results to 7");

    s.key("Down");
    check(has_selected(&s, "Skip"), "Down selects Skip");
    check(
        line_containing(&s, "Skip").is_some_and(|l| l.contains("12")),
        "Skip starts at 12",
    );
    s.key("Right");
    check(wait_row(&s, "Skip", "13"), "Right steps Skip to 13");

    s.key("Down");
    check(has_selected(&s, "Match"), "Down selects Match");
    check(
        line_containing(&s, "Match").is_some_and(|l| l.contains("15%")),
        "Match starts at 15%",
    );
    s.key("Right");
    check(wait_row(&s, "Match", "16%"), "Right steps Match to 16%");

    s.key("Down");
    check(has_selected(&s, "Depth"), "Down selects memory Depth");
    check(
        line_containing(&s, "Depth").is_some_and(|l| l.contains("4 messages")),
        "memory Depth starts at 4 messages",
    );
    s.key("Right");
    check(
        wait_row(&s, "Depth", "5 messages"),
        "Right steps memory Depth to 5",
    );

    s.key("Down");
    check(has_selected(&s, "Role"), "Down selects memory Role");
    s.key("Right");
    check(wait_row(&s, "Role", "user"), "memory Role steps to user");
    s.capture("memory-pick-rows-edited");

    send(&s, "s", 0.1);
    check(
        s.wait_for("vector memory saved", "memory save status"),
        "s reports vector memory saved",
    );
    let yaml = read_file(&cfg, "vector-memory.yaml");
    check(
        yaml.contains("enabled: true"),
        "vector-memory.yaml enabled: true",
    );
    check(yaml.contains("results: 7"), "vector-memory.yaml results: 7");
    check(yaml.contains("recent: 13"), "vector-memory.yaml recent: 13");
    check(
        yaml.contains("min_score: 16"),
        "vector-memory.yaml min_score: 16",
    );
    check(yaml.contains("depth: 5"), "vector-memory.yaml depth: 5");
    check(yaml.contains("role: user"), "vector-memory.yaml role: user");
    s.key("Esc");
    check(
        s.wait_for("SEND", "memory closes to chat"),
        "Esc leaves /memory back to chat",
    );
    s.stop();
}

fn seed_lorebook(cfg: &Path) {
    let book = json!({
        "name": "Stall Lore",
        "description": "Notes about the back-alley noodle stall and its regulars.",
        "entries": [{
            "comment": "Broth stirring", "enabled": true, "keys": ["noodle"],
            "content": "LOREFACT-42: the broth is stirred counterclockwise.",
            "insertion_order": 10, "position": "before_char",
            "extensions": {"position": 0, "depth": 4, "role": 0},
        }],
        "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
    });
    std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
    std::fs::write(
        cfg.join("lorebooks/stall.json"),
        serde_json::to_string(&book).unwrap(),
    )
    .unwrap();
}

pub fn sc_persona_card_forms() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactforms",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("persona/zed.yaml"),
                "name: Zed\ntitle: The Tester\ndescription: \"Zed is a professional tester.\"\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // /persona: picker -> p opens the position editor for Zed.
    type_line(&s, "/persona");
    check(s.wait_for("Zed", "persona picker"), "/persona lists Zed");
    s.key("Down");
    s.key("p");
    check(
        s.wait_for("position of", "position editor"),
        "p opens the position editor",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Position")),
        "position editor starts on Position",
    );
    check(
        line_containing(&s, "Position").is_some_and(|l| l.contains("In the prompt")),
        "Position starts at In the prompt",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "After the character"),
        "Right steps Position to After the character",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "Top of the Author's Note"),
        "Right steps Position to Top of the Author's Note",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "Bottom of the Author's Note"),
        "Right steps Position to Bottom of the Author's Note",
    );
    s.key("Right");
    check(
        wait_row(&s, "Position", "In the chat, at a depth"),
        "Right steps Position into the chat at a depth",
    );
    // Depth and Role rows appear at the chat position.
    s.key("Down");
    check(has_selected(&s, "Depth"), "Down selects Depth row");
    check(
        selected_line(&s).is_some_and(|l| l.contains("Depth") && l.contains('2')),
        "Depth starts at 2",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Depth") && l.contains('3'))
        }),
        "Right steps Depth to 3",
    );
    send(&s, "7", 0.05);
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Depth") && l.contains('7'))
        }),
        "typing 7 sets Depth to 7",
    );
    s.key("Down");
    check(has_selected(&s, "Role"), "Down selects Role row");
    check(
        selected_line(&s).is_some_and(|l| l.contains("system")),
        "Role starts at system",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Role") && l.contains("user"))
        }),
        "Right steps Role to user",
    );
    s.capture("persona-position-editor-edited");
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("7 messages from the end") || !s.text().contains("position of")
        }),
        "Enter saves the position editor",
    );
    let zed = wait_until(Duration::from_secs(5), || {
        let y = read_file(&cfg, "persona/zed.yaml");
        y.contains("position: 4") && y.contains("depth: 7") && y.contains("role: 1")
    });
    check(zed, "persona zed.yaml stores position 4, depth 7, role 1");
    s.key("Esc");
    check(
        s.wait_for("SEND", "back after persona"),
        "Esc leaves the persona picker back to chat",
    );

    // /char: edit the Description field and save to the card.
    type_line(&s, "/char");
    check(
        s.wait_for("Description", "card form"),
        "/char opens the character card form",
    );
    check(has_selected(&s, "Name"), "card form starts on Name");
    s.key("Down");
    check(has_selected(&s, "Description"), "Down selects Description");
    s.key("Enter");
    check(
        s.wait_for_any(&["Ctrl+S accept", "Enter accept"], "description editor")
            .is_some(),
        "Enter opens the Description editor",
    );
    s.key("i");
    send(&s, "CARDEDIT-XYZ ", 0.05);
    s.key("Ctrl+S");
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("saved to the character card")
        }),
        "Ctrl+S saves the edited Description",
    );
    let card = wait_until(Duration::from_secs(5), || {
        read_file(&cfg, "characters/Tarpi.json").contains("CARDEDIT-XYZ")
    });
    check(
        card,
        "edited Description persisted to the character card file",
    );

    // Character's note sub-form: text + depth + role pick rows, saved to card.
    check(
        select_label(&s, "Character's note", true),
        "Character's note row selected",
    );
    s.key("Enter");
    check(
        s.wait_for("Depth", "character note form"),
        "Enter opens the Character's note form",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Character's note")
        }),
        "Character's note text row selected first",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Ctrl+S accept", "Enter accept"], "note prompt editor")
            .is_some(),
        "Enter opens the note prompt editor",
    );
    s.key("i");
    send(&s, "CARDNOTE-ABC", 0.05);
    s.key("Ctrl+S");
    check(
        wait_until(Duration::from_secs(5), || {
            has_selected(&s, "Character's note") && s.text().contains("Character's note")
        }),
        "accepting the note prompt returns to the note form",
    );
    s.key("Down");
    check(has_selected(&s, "Depth"), "Down selects note Depth");
    check(
        selected_line(&s).is_some_and(|l| l.contains("Depth") && l.contains('4')),
        "note Depth starts at 4",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Depth") && l.contains('5'))
        }),
        "Right steps note Depth to 5",
    );
    s.key("Down");
    check(has_selected(&s, "Role"), "Down selects note Role");
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Role") && l.contains("user"))
        }),
        "Right steps note Role to user",
    );
    s.capture("card-note-form-edited");
    s.key("Ctrl+S");
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("saved to the character card")
        }),
        "Ctrl+S saves the Character's note fields",
    );
    let note_saved = wait_until(Duration::from_secs(5), || {
        let t = read_file(&cfg, "characters/Tarpi.json");
        t.contains("CARDNOTE-ABC")
            && serde_json::from_str::<Value>(&t)
                .ok()
                .and_then(|v| v.pointer("/data/extensions/depth_prompt").cloned())
                .is_some_and(|dp| {
                    dp.get("depth").and_then(|v| v.as_u64()) == Some(5)
                        && dp.get("role").and_then(|v| v.as_str()) == Some("user")
                })
    });
    check(
        note_saved,
        "Character's note prompt, depth 5 and role user persisted to the card",
    );
    s.stop();
}

pub fn sc_lore_controls() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactlore",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_lorebook(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/lore");
    check(
        s.wait_for("Stall Lore", "lore list"),
        "/lore lists the seeded book",
    );
    s.key("Enter");
    check(
        s.wait_for("Scan depth", "book screen"),
        "Enter opens the lorebook's settings",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Name")),
        "book screen starts on the Name row",
    );

    // Book toggle "On for every chat" via Right/Left.
    check(
        select_label(&s, "On for every chat", true),
        "On for every chat row selected",
    );
    check(
        line_containing(&s, "On for every chat").is_some_and(|l| l.contains("[x] on")),
        "On for every chat starts on",
    );
    s.key("Right");
    check(
        wait_row(&s, "On for every chat", "[ ] off"),
        "Right switches On for every chat off",
    );
    // With every-chat off, "On for" accepts this chat's character.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("On for") && !l.contains("every chat"))
        }),
        "Down selects the On for row",
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("(none)")),
        "On for starts with (none)",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Tarpi"))
        }),
        "Right adds this chat's character to the On for list",
    );
    // Left takes the character back out; Right adds it again.
    s.key("Left");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("(none)"))
        }),
        "Left takes the character back out of On for",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Tarpi"))
        }),
        "Right adds the character back",
    );

    // Scan depth: arrows step, Enter edits the exact number.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Scan depth")),
        "Down selects Scan depth",
    );
    check(
        line_containing(&s, "Scan depth").is_some_and(|l| l.contains("4 latest messages")),
        "Scan depth starts at 4",
    );
    s.key("Right");
    check(
        wait_row(&s, "Scan depth", "5 latest messages"),
        "Right steps Scan depth to 5",
    );
    s.key("Left");
    check(
        wait_row(&s, "Scan depth", "4 latest messages"),
        "Left steps Scan depth back to 4",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "scan depth editor")
            .is_some(),
        "Enter opens the scan depth editor",
    );
    s.key("x");
    s.key("i");
    send(&s, "9", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Scan depth", "9 latest messages"),
        "typed Scan depth 9 is shown",
    );

    // Token budget: arrows add/subtract 100, Enter types an exact value.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Token budget")),
        "Down selects Token budget",
    );
    check(
        line_containing(&s, "Token budget").is_some_and(|l| l.contains("default share")),
        "Token budget starts at default share",
    );
    s.key("Right");
    check(
        wait_row(&s, "Token budget", "100 tokens"),
        "Right adds 100 tokens to Token budget",
    );
    s.key("Left");
    check(
        wait_row(&s, "Token budget", "default share"),
        "Left returns Token budget to the default share",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "token budget editor")
            .is_some(),
        "Enter opens the token budget editor",
    );
    s.key("x");
    s.key("i");
    send(&s, "500", 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Token budget", "500 tokens"),
        "typed Token budget 500 is shown",
    );
    s.capture("lore-book-controls-edited");

    // Entry row in the book list: Space toggles enabled; Enter opens it.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Broth stirring"))
        }),
        "Down selects the entry row",
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("[x]")),
        "entry starts enabled [x]",
    );
    s.key("Space");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("[ ]"))
        }),
        "Space switches the entry off [ ]",
    );
    s.key("Space");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("[x]"))
        }),
        "Space switches the entry back on [x]",
    );
    s.key("Enter");
    check(
        s.wait_for("Enabled", "entry screen"),
        "Enter opens the lore entry",
    );

    // Entry toggles and pick rows.
    s.key("Down");
    check(has_selected(&s, "Enabled"), "Down selects Enabled");
    check(
        selected_line(&s).is_some_and(|l| l.contains("[x] on")),
        "entry Enabled starts on",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Enabled") && l.contains("[ ] off"))
        }),
        "Right switches entry Enabled off",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Enabled") && l.contains("[x] on"))
        }),
        "Right switches entry Enabled back on",
    );
    // Move through Keys, Secondary, Logic to Always on / Case / Position.
    check(
        select_label(&s, "Always on", true),
        "Always on row selected",
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("[ ] off")),
        "Always on starts off",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Always on") && l.contains("[x] on"))
        }),
        "Right switches Always on on",
    );
    s.key("Left");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Always on") && l.contains("[ ] off"))
        }),
        "Left switches Always on back off",
    );
    check(
        select_label(&s, "Case sensitive", true),
        "Case sensitive row selected",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Case sensitive") && l.contains("[x] on"))
        }),
        "Right switches Case sensitive on",
    );
    s.key("Left");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Case sensitive") && l.contains("[ ] off"))
        }),
        "Left switches Case sensitive back off",
    );
    check(select_label(&s, "Position", true), "Position row selected");
    check(
        selected_line(&s).is_some_and(|l| l.contains("before the character")),
        "entry Position starts before the character",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("after the character"))
        }),
        "Right moves entry Position to after the character",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("in the chat"))
        }),
        "Right moves entry Position into the chat (depth mode)",
    );
    // Depth row appears at the chat position; Role is next.
    s.key("Down");
    check(has_selected(&s, "Depth"), "Down selects entry Depth");
    check(
        line_containing(&s, "Depth").is_some_and(|l| l.contains("4 messages from the end")),
        "entry Depth starts at 4 messages from the end",
    );
    s.key("Right");
    check(
        wait_row(&s, "Depth", "5 messages from the end"),
        "Right steps entry Depth to 5",
    );
    s.key("Down");
    check(has_selected(&s, "Role"), "Down selects entry Role");
    s.key("Right");
    check(
        wait_row(&s, "Role", "user"),
        "Right steps entry Role to user",
    );
    // Order: arrows move by 10.
    check(select_label(&s, "Order", true), "Order row selected");
    check(
        selected_line(&s).is_some_and(|l| l.contains("10")),
        "entry Order starts at 10",
    );
    s.key("Right");
    check(wait_row(&s, "Order", "20"), "Right steps entry Order to 20");
    s.key("Left");
    check(
        wait_row(&s, "Order", "10"),
        "Left steps entry Order back to 10",
    );
    s.capture("lore-entry-controls-edited");

    // Save and verify the file behind the UI.
    send(&s, "s", 0.2);
    check(
        s.wait_for_any(&["saved: chats use it", "saved"], "lore saved")
            .is_some(),
        "s reports the lorebook saved",
    );
    let data: Value =
        serde_json::from_str(&read_file(&cfg, "lorebooks/stall.json")).unwrap_or(Value::Null);
    let tarpi = data
        .pointer("/extensions/tarpi")
        .cloned()
        .unwrap_or(Value::Null);
    check(
        tarpi.get("active").and_then(|v| v.as_bool()) == Some(false),
        "book active false saved",
    );
    check(
        tarpi
            .get("characters")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|x| x.as_str().unwrap_or("").contains("Tarpi"))),
        "book On for character Tarpi saved",
    );
    check(
        data.get("scan_depth").and_then(|v| v.as_i64()) == Some(9),
        "scan_depth 9 saved",
    );
    check(
        data.get("token_budget").and_then(|v| v.as_i64()) == Some(500),
        "token_budget 500 saved",
    );
    let entry = data
        .get("entries")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    check(
        entry.get("enabled").and_then(|v| v.as_bool()) == Some(true),
        "entry enabled saved",
    );
    check(
        entry.get("constant").and_then(|v| v.as_bool()) == Some(false),
        "entry Always on false saved",
    );
    check(
        entry.get("case_sensitive").and_then(|v| v.as_bool()) == Some(false),
        "entry Case sensitive false saved",
    );
    check(
        entry
            .pointer("/extensions/position")
            .and_then(|v| v.as_i64())
            == Some(4),
        "entry Position depth (4) saved",
    );
    check(
        entry.pointer("/extensions/depth").and_then(|v| v.as_i64()) == Some(5),
        "entry Depth 5 saved",
    );
    check(
        entry.pointer("/extensions/role").and_then(|v| v.as_i64()) == Some(1),
        "entry Role user (1) saved",
    );
    check(
        entry.get("insertion_order").and_then(|v| v.as_i64()) == Some(10),
        "entry Order 10 saved",
    );
    s.key("q");
    s.key("q");
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat after lore"),
        "leaving /lore returns to chat",
    );
    s.stop();
}

fn seed_chat_with_image(cfg: &Path, png_path: &Path) {
    let png = crate::scenarios::png_with_card(&fixture::card_json());
    std::fs::write(png_path, png).unwrap();
    let chat = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<String> = std::fs::read_to_string(&chat)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect();
    if let Some(msg_line) = lines.get_mut(1) {
        let mut msg: Value = serde_json::from_str(msg_line).unwrap();
        msg["mes"] = json!(format!(
            "Hello image\n\n![tiny](file://{})",
            png_path.display()
        ));
        *msg_line = msg.to_string();
    }
    std::fs::write(&chat, format!("{}\n", lines.join("\n"))).unwrap();
}

pub fn sc_chat_mouse_keys() {
    let mock = MockServer::start("llamacpp", 10);
    let tag = "interactchat";
    let png_path = fixture::root()
        .join("target/live-harness")
        .join(format!("full-{tag}-tiny.png"));
    let (s, cfg) = launch_chat(
        tag,
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_chat_with_image(cfg, &png_path)),
        (100, 30),
        1,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(
        s.wait_for("Hello image", "chat opens"),
        "chat opens with the seeded message",
    );
    check(
        wait_until(Duration::from_secs(10), || s.text().contains('\u{2580}')),
        "inline Markdown image renders as half-block cells",
    );
    s.capture("chat-inline-image-blocks");

    // Clicking the inline picture opens the full-screen viewer.
    let mut image_hit = None;
    for (i, line) in s.text().lines().enumerate() {
        if let Some(col) = line.chars().position(|c| c == '\u{2580}') {
            image_hit = Some((col as u16 + 1, i as u16 + 1));
            break;
        }
    }
    let (col, row) = image_hit.expect("image row visible");
    s.click(col, row);
    check(
        s.wait_for("any key closes", "full screen image viewer"),
        "clicking the inline image opens the full-screen picture viewer",
    );
    check(
        s.text().contains("tiny"),
        "picture viewer shows the image's alt title",
    );
    s.capture("chat-image-fullscreen-blocks");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("any key closes") && s.text().contains("Hello image")
        }),
        "Esc closes the picture viewer back to the chat",
    );

    // Clicking any message opens it for editing immediately (no edit mode).
    let msg_row = screen_row(&s, "Hello image").expect("message row visible");
    s.click(12, msg_row);
    check(
        s.wait_for_any_timeout(&["Save", "saving"], Duration::from_secs(5), "edit composer")
            .is_some(),
        "clicking the message opens it in the composer for editing",
    );
    s.send_settle("!", Duration::from_millis(40));
    s.send_settle("\r", Duration::from_millis(80));
    check(
        wait_until(Duration::from_secs(5), || {
            crate::fixture::chat_msgs(&cfg, "Tarpi", "Tarpi01")
                .into_iter()
                .find(|m| m.get("mes").is_some())
                .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .map(|t| t.ends_with('!'))
                .unwrap_or(false)
        }),
        "edited message is saved back to the chat file",
    );

    // Click inside the composer moves the text cursor; typing inserts there.
    s.send_settle("abcd", Duration::from_millis(60));
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("abcd")),
        "typed draft appears in the composer",
    );
    let input_line = s
        .text()
        .lines()
        .position(|l| l.contains("abcd"))
        .expect("draft row visible");
    let line = s.text().lines().nth(input_line).unwrap().to_string();
    let c_col = line.chars().position(|c| c == 'c').unwrap() as u16;
    s.click(c_col + 1, input_line as u16 + 1);
    s.send_settle("X", Duration::from_millis(60));
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("abXcd")),
        "clicking before c and typing inserts X between b and c (abXcd)",
    );

    // Ctrl+C clears a non-empty draft instead of quitting; tarpi stays alive.
    s.key("Ctrl+C");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("abXcd") && s.alive()
        }),
        "Ctrl+C clears the draft and keeps tarpi alive",
    );
    s.capture("chat-after-ctrl-c-clear");

    // With the box empty, Ctrl+C quits cleanly.
    s.key("Ctrl+C");
    let rc = s.wait_exit(Duration::from_secs(5));
    check(rc == Some(0), "Ctrl+C on an empty box quits cleanly");
    s.stop();
}

/// The fixture gives every assistant message a generated marker; a greeting
/// has none, so `/new-greeting` can open on the first message.
fn plain_fixture_greeting(cfg: &Path) {
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    if let Some(first) = lines.get_mut(1) {
        first["extra"] = json!({});
        first["swipes"] = json!([first["mes"].clone()]);
        first["swipe_id"] = json!(0);
        first["swipe_info"] = json!([{"extra": {}}]);
    }
    std::fs::write(
        &p,
        format!(
            "{}\n",
            lines
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
}

/// Use the search window on the current chat, then check that buttons light
/// up under the pointer (a live mouse-move event, not just a click).
pub fn sc_search_and_button_hover() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "interactsearchhover",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| plain_fixture_greeting(cfg)),
        (100, 30),
        60,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(s.wait_for("SEND", "chat opens"), "chat opens for search");

    // `/search <query>`: matching messages with context, selection moves.
    type_line(&s, "/search config file");
    check(
        s.wait_for("4 matches", "search results"),
        "/search lists the matching messages in this chat",
    );
    let text = s.text();
    check(
        text.contains("#13") && text.contains("#25") && text.contains("config file"),
        "results show the message numbers and matching context",
    );
    check(
        text.contains("Enter jump") && text.contains("Esc close"),
        "search window shows its key hints",
    );
    s.capture("chat-search-results");
    let result_row = s.text().lines().position(|l| l.contains("#25"));
    let result_line = s
        .text()
        .lines()
        .nth(result_row.unwrap_or(0))
        .unwrap_or_default()
        .to_string();
    let result_col = char_col(&result_line, "#25").expect("second result label");
    s.mouse_move(
        (result_col + 1) as u16,
        (result_row.unwrap_or(0) + 1) as u16,
    );
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "#")
        }),
        "hovering a search result row highlights it",
    );
    s.capture("chat-search-row-hover");
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s)
                .map(|l| l.contains("#25"))
                .unwrap_or(false)
        }),
        "Down moves the search selection to the next result",
    );
    s.capture("chat-search-second-selected");
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("Enter jump")
                && s.text().contains("forget to eat")
                && s.text().contains("config file")
        }),
        "Enter closes /search and jumps the chat to the chosen message",
    );
    s.capture("chat-search-jumped");

    // `/search` with no text opens ready to type; typing filters live, Esc closes.
    type_line(&s, "/search");
    check(
        s.wait_for("type to search this chat", "empty search"),
        "/search with no query waits for typing",
    );
    s.send_settle("forget", Duration::from_millis(60));
    check(
        s.wait_for("4 matches", "live search"),
        "typing in the search window filters live",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("type to search") && s.text().contains("Send")
        }),
        "Esc closes the search window back to the chat",
    );

    // Button hover: the greeting editor has Cancel and Save card buttons.
    type_line(&s, "/new-greeting");
    check(
        s.wait_for("Save card", "greeting editor"),
        "/new-greeting opens its editor with buttons",
    );
    let btn_row = s
        .text()
        .lines()
        .position(|l| l.contains("Cancel") && l.contains("Save card"));
    let btn_line = s
        .text()
        .lines()
        .nth(btn_row.unwrap_or(0))
        .unwrap_or_default()
        .to_string();
    let cancel_col = char_col(&btn_line, "Cancel").expect("Cancel button label");
    let save_col = char_col(&btn_line, "Save card").expect("Save card button label");
    s.mouse_move((cancel_col + 1) as u16, (btn_row.unwrap_or(0) + 1) as u16);
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "C")
        }),
        "hovering the Cancel button highlights it",
    );
    s.capture("dialog-button-hover-cancel");
    s.mouse_move((save_col + 1) as u16, (btn_row.unwrap_or(0) + 1) as u16);
    check(
        wait_until(Duration::from_secs(3), || {
            let hov = hovered_cells(&s);
            hov.iter().any(|c| c == "S") && !hov.iter().any(|c| c == "C")
        }),
        "moving the pointer to Save card moves the button highlight",
    );
    s.capture("dialog-button-hover-save");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Send") && !s.text().contains("Save card")
        }),
        "Esc closes the greeting editor",
    );

    // The composer's Send action is a button too.
    let mut send_at = None;
    for (i, line) in s.text().lines().enumerate() {
        if let Some(col) = char_col(line, "Send") {
            send_at = Some((col as u16 + 1, i as u16 + 1));
        }
    }
    let (col, row) = send_at.expect("composer Send action visible");
    s.mouse_move(col, row);
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "S")
        }),
        "hovering the composer Send action highlights it",
    );
    s.capture("composer-send-hover");
    s.mouse_move(1, 1);
    check(
        wait_until(Duration::from_secs(3), || {
            !hovered_cells(&s).iter().any(|c| c == "S")
        }),
        "moving away clears the button highlight",
    );

    // The "↓ n lines below" scroll indicator is a hoverable button too.
    s.wheel(false, 10, 5, 6);
    check(
        s.wait_for("lines below", "scrolled up indicator"),
        "scrolling up shows the lines-below indicator",
    );
    let mut below_at = None;
    for (i, line) in s.text().lines().enumerate() {
        if let Some(col) = char_col(line, "\u{2193}") {
            below_at = Some((col as u16 + 1, i as u16 + 1));
        }
    }
    let (col, row) = below_at.expect("lines-below indicator visible");
    s.mouse_move(col, row);
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "\u{2193}")
        }),
        "hovering the lines-below indicator highlights it",
    );
    s.capture("lines-below-hover");
    s.mouse_move(1, 1);
    check(
        wait_until(Duration::from_secs(3), || {
            !hovered_cells(&s).iter().any(|c| c == "\u{2193}")
        }),
        "moving away clears the lines-below highlight",
    );

    // Picker rows are clickable elements too.
    type_line(&s, "/chars");
    check(
        s.wait_for("characters", "chars picker"),
        "/chars opens its picker",
    );
    let picker_row = s.text().lines().position(|l| l.contains("Tarpi"));
    let picker_line = s
        .text()
        .lines()
        .nth(picker_row.unwrap_or(0))
        .unwrap_or_default()
        .to_string();
    let picker_col = char_col(&picker_line, "Tarpi").expect("picker row label");
    s.mouse_move(
        (picker_col + 1) as u16,
        (picker_row.unwrap_or(0) + 1) as u16,
    );
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "T")
        }),
        "hovering a picker row highlights it",
    );
    s.capture("picker-row-hover");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "Esc closes the picker",
    );

    // Manager rows use the same interactive-row component.
    type_line(&s, "/api");
    check(
        s.wait_for("Name", "api manager"),
        "/api opens with its setting rows",
    );
    let api_row = s.text().lines().position(|l| l.contains("Name"));
    let api_line = s
        .text()
        .lines()
        .nth(api_row.unwrap_or(0))
        .unwrap_or_default()
        .to_string();
    let api_col = char_col(&api_line, "Name").expect("api row label");
    s.mouse_move((api_col + 1) as u16, (api_row.unwrap_or(0) + 1) as u16);
    check(
        wait_until(Duration::from_secs(3), || {
            hovered_cells(&s).iter().any(|c| c == "N")
        }),
        "hovering an API manager row highlights it",
    );
    s.capture("api-row-hover");
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "q closes the API manager",
    );

    // The `/` command menu selects its row with the same highlighted row, no
    // cursor glyph.
    s.send_settle("/", Duration::from_millis(60));
    check(
        s.wait_for("/help", "command menu"),
        "/ opens the command menu",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.reversed_rows()
                .iter()
                .any(|(_, text)| text.contains("/help"))
        }),
        "command menu highlights its selected row",
    );
    check(
        !s.text()
            .lines()
            .any(|l| l.trim_start().starts_with('\u{203a}')),
        "command menu has no cursor glyph",
    );
    s.capture("command-menu-selected-row");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || !s.text().contains("/help")),
        "Esc closes the command menu",
    );
    s.stop();
}

/// `/models` is a full-screen picker for the active connection; a pick is
/// saved to `api.yaml` at once, shown in `/api` and used by the next reply.
pub fn sc_models_command() {
    let mock = MockServer::start("chat", 10);
    mock.set_models(&["mock-model", "model-a", "model-b", "other"]);
    let (s, cfg) = launch_chat(
        "modelscmd",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // Opening /models shows the full-screen picker directly (not /api).
    type_line(&s, "/models");
    check(
        s.wait_for("Pick a model", "models screen"),
        "/models opens the model picker without opening /api",
    );
    check(
        s.wait_for("model-b", "models loaded"),
        "/models loads the active connection's models",
    );
    check(
        !s.text().contains("Connections"),
        "/models is its own full-screen picker, not the API manager",
    );
    check(
        s.text().contains("Filter:"),
        "the full-screen picker has a filter line",
    );
    check(
        s.text().contains("* mock-model"),
        "the model in use is marked with a star",
    );
    s.capture("models-picker");

    // Ctrl+R refetches the list from the server.
    mock.set_models(&[
        "mock-model",
        "model-a",
        "model-b",
        "other",
        "refreshed-model",
    ]);
    s.key("Ctrl+R");
    check(
        s.wait_for("refreshed-model", "models reloaded"),
        "Ctrl+R refetches the model list",
    );

    // Esc cancels without writing api.yaml.
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "Esc returns from /models to the chat",
    );
    check(
        read_file(&cfg, "api.yaml").contains("model: mock-model"),
        "cancelling /models leaves api.yaml unchanged",
    );

    // Filter and pick: saved immediately, without /api or `s`.
    type_line(&s, "/models");
    check(
        s.wait_for("Pick a model", "models screen again"),
        "/models opens again",
    );
    check(
        s.wait_for("model-b", "models loaded again"),
        "models load again",
    );
    send(&s, "b", 0.2);
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text();
            t.contains("model-b") && !t.contains("model-a")
        }),
        "typing filters the model list",
    );
    s.capture("models-picker-filtered");
    s.key("Enter");
    check(
        s.wait_for("model set to model-b", "models picked"),
        "Enter picks the model and returns to the chat",
    );
    check(
        wait_file(&cfg, "api.yaml", "model: model-b"),
        "/models saves the picked model to api.yaml at once",
    );
    check(
        !read_file(&cfg, "api.yaml").contains("model: mock-model"),
        "the old model is replaced in api.yaml",
    );

    // The Model setting in /api shows the /models choice.
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api opens"),
        "/api opens the manager",
    );
    check(
        select_label(&s, "Model", true),
        "Model row selected in /api",
    );
    check(
        wait_row(&s, "Model", "model-b"),
        "the Model setting in /api shows the model picked in /models",
    );
    s.capture("models-api-model");
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "q returns to the chat",
    );

    // The next reply uses the model chosen in /models.
    mock.set_scripted(vec!["reply from the new model".into()]);
    type_line(&s, "After /models");
    check(
        s.wait_for("reply from the new model", "reply after models"),
        "the next reply arrives",
    );
    let body = mock.last_body();
    check(
        body.get("model").and_then(|v| v.as_str()) == Some("model-b"),
        "the next reply sends the model chosen in /models",
    );
    s.stop();
}

/// `/models` (unlike the Model row inside `/api`) asks for the reasoning
/// level in a modal when the picked model declares levels: the default row
/// plus each declared level, Esc accepting the default. The choice is
/// saved with the model and sent on the next reply.
pub fn sc_models_reasoning_modal() {
    let mock = MockServer::start("chat", 10);
    mock.set_model_list(vec![
        json!({"id": "mock-model", "context_length": 4096}),
        json!({"id": "thinker", "context_length": 4096,
               "reasoning_efforts": ["low", "medium", "high"]}),
        json!({"id": "plain", "context_length": 4096}),
    ]);
    let (s, cfg) = launch_chat(
        "modelsreasoning",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    type_line(&s, "/models");
    check(
        s.wait_for("thinker", "models loaded"),
        "/models loads a model that declares reasoning levels",
    );
    send(&s, "think", 0.2);
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Reasoning effort")
                && t.contains("thinker")
                && t.contains("default")
                && t.contains("low")
                && t.contains("medium")
                && t.contains("high")
        }),
        "picking a reasoning model in /models opens the level modal",
    );
    s.capture("models-reasoning-modal");
    check(
        !s.text().contains("Pick a model"),
        "the modal replaces the picker (no picker behind it)",
    );
    // The connection is not saved yet: the modal holds the pick open.
    check(
        read_file(&cfg, "api.yaml").contains("model: mock-model"),
        "nothing is saved while the reasoning modal is open",
    );

    // Default -> low -> medium, then Enter saves model and level together.
    s.key("Down");
    s.key("Down");
    s.key("Enter");
    check(
        s.wait_for("model set to thinker", "reasoning pick saved"),
        "Enter in the modal finishes the pick",
    );
    check(
        s.wait_for("reasoning effort medium", "effort in status"),
        "the status reports the chosen reasoning level",
    );
    check(
        wait_file(&cfg, "api.yaml", "model: thinker"),
        "the picked model is saved at once",
    );
    check(
        wait_file(&cfg, "api.yaml", "reasoning_effort: medium"),
        "the chosen reasoning level is saved with it",
    );

    // The next reply sends the level.
    mock.set_scripted(vec!["reply with reasoning".into()]);
    type_line(&s, "After reasoning modal");
    check(
        s.wait_for("reply with reasoning", "reply after modal"),
        "the next reply arrives",
    );
    let body = mock.last_body();
    check(
        body.get("reasoning_effort").and_then(|v| v.as_str()) == Some("medium"),
        "the next reply sends the reasoning level chosen in /models",
    );

    // Repicking the current model reopens the modal; Esc accepts default.
    type_line(&s, "/models");
    check(
        s.wait_for("Pick a model", "models reopened"),
        "/models reopens on the current model",
    );
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Reasoning effort")
        }),
        "repicking the current reasoning model reopens the modal",
    );
    s.key("Esc");
    check(
        s.wait_for("reasoning effort default", "default in status"),
        "Esc in the modal accepts the default level",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            !read_file(&cfg, "api.yaml").contains("reasoning_effort: medium")
        }),
        "the default choice unsets the stored level",
    );
    s.stop();
}

/// Saving in `/api` writes `api.yaml` directly; picking a model in `/models`
/// right afterwards must still save and actually switch the next reply's model
/// (the shared writer actor must not treat the `/api` save as a stale conflict).
pub fn sc_models_after_api_save() {
    let mock = MockServer::start("chat", 10);
    mock.set_models(&["mock-model", "model-a", "model-b", "other"]);
    let (s, cfg) = launch_chat(
        "modelsafterapi",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // `/api` saves api.yaml directly, behind the async writer actor.
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api opens"),
        "/api opens before /models",
    );
    s.key("s");
    check(s.wait_for("saved:", "api saved"), "/api saved api.yaml");
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "q returns from /api to the chat",
    );

    // Now pick a different model in /models.
    type_line(&s, "/models");
    check(
        s.wait_for("Pick a model", "models screen"),
        "/models opens after an /api save",
    );
    check(
        s.wait_for("model-b", "models loaded"),
        "/models loads the active connection's models",
    );
    send(&s, "b", 0.2);
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text();
            t.contains("model-b") && !t.contains("model-a")
        }),
        "typing filters the model list",
    );
    s.key("Enter");
    check(
        s.wait_for("model set to model-b", "models picked"),
        "Enter picks the model after an /api save",
    );
    check(
        wait_file(&cfg, "api.yaml", "model: model-b"),
        "/models saves the picked model to api.yaml at once",
    );

    mock.set_scripted(vec!["reply from the model after api save".into()]);
    type_line(&s, "After /api save then /models");
    check(
        s.wait_for("reply from the model after api save", "reply"),
        "the next reply arrives after /models picks",
    );
    let body = mock.last_body();
    check(
        body.get("model").and_then(|v| v.as_str()) == Some("model-b"),
        "the next reply sends the model chosen in /models after /api saved",
    );
    s.stop();
}

/// A newly added connection must fetch its own `/v1/models`, even while the
/// active connection's list is already cached in the same `/api` screen.
pub fn sc_api_models_per_connection() {
    let active = MockServer::start("chat", 10);
    active.set_models(&["active-only-model"]);
    let added = MockServer::start("chat", 10);
    added.set_model_list(vec![
        json!({
            "id": "new-server-model",
            "context_length": 524288,
            "max_completion_tokens": 65536
        }),
        json!({
            "id": "new-server-other",
            "context_length": 524288,
            "max_completion_tokens": 65536
        }),
    ]);
    let (s, cfg) = launch_chat(
        "interactapimodels",
        Some(&active),
        "chat",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api opens"),
        "/api opens the manager",
    );

    // Load and cache the active connection's model list first.
    check(select_label(&s, "Model", true), "active Model row selected");
    s.key("Enter");
    check(
        s.wait_for("active-only-model", "active model list"),
        "active connection loads its own model list",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Pick a model")
        }),
        "model picker closes",
    );

    // Add a second connection of the same kind (Chat completions).
    s.key("n");
    check(
        s.wait_for("New connection: kind", "kind picker"),
        "new connection kind picker opens",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s)
                .map(|l| l.contains("Generic chat completion"))
                .unwrap_or(false)
        }),
        "Generic chat completion kind selected",
    );
    s.key("Enter");
    check(
        s.wait_for("new connection: set its address", "new connection selected"),
        "new connection is selected",
    );

    // Point it at the second mock server.
    check(
        select_label(&s, "Address", true),
        "new connection Address row selected",
    );
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "address editor modal"),
        "address editor modal opens",
    );
    s.key("Ctrl+U");
    send(&s, &format!("http://127.0.0.1:{}", added.port()), 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Address", &format!("127.0.0.1:{}", added.port())),
        "new connection address is its own server",
    );

    // Its model picker must show the new server's models, fetched from it.
    check(
        select_label(&s, "Model", true),
        "new connection Model row selected",
    );
    s.key("Enter");
    check(
        s.wait_for("Pick a model", "new model picker"),
        "model picker opens",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            added.paths().iter().any(|p| p == "/v1/models")
        }),
        "new connection fetches its own /v1/models",
    );
    check(
        s.wait_for("new-server-model", "new server model list"),
        "new connection shows its own server's models",
    );
    check(
        !s.text().contains("active-only-model"),
        "active connection's models are not reused for the new connection",
    );

    send(&s, "other", 0.2);
    check(
        s.wait_for("new-server-other", "filtered new model"),
        "filter finds the new server's model",
    );
    s.key("Enter");
    check(
        s.wait_for("model set to new-server-other", "new model picked"),
        "model from the new server is picked",
    );
    // The model's fetched limits raise the Context size and Max reply tokens
    // slider ceilings beyond their defaults.
    check(
        select_label(&s, "Context size", false),
        "Context size row selected",
    );
    s.key("End");
    check(
        wait_row(&s, "Context size", "524288"),
        "End on Context size reaches the fetched model's context ceiling",
    );
    check(
        select_label(&s, "Max reply tokens", false),
        "Max reply tokens row selected",
    );
    s.key("End");
    check(
        wait_row(&s, "Max reply tokens", "65536"),
        "End on Max reply tokens reaches the fetched model's output ceiling",
    );
    s.key("s");
    check(
        wait_file(&cfg, "api.yaml", "model: new-server-other"),
        "picked model for the new connection is saved",
    );
    check(
        wait_file(&cfg, "api.yaml", "max_context: 524288"),
        "context ceiling value is saved",
    );
    check(
        wait_file(&cfg, "api.yaml", "max_tokens: 65536"),
        "reply ceiling value is saved",
    );
    let yaml = read_file(&cfg, "api.yaml");
    check(
        yaml.contains(&format!("http://127.0.0.1:{}", added.port())),
        "new connection's own address is saved",
    );
    check(
        yaml.contains("model: mock-model"),
        "active connection's saved model is untouched",
    );
    s.key("q");
    s.stop();
}

const KEYBINDS_YAML: &str = r#"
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
"#;

fn input_box_text(scr: &str) -> String {
    let lines: Vec<&str> = scr.lines().collect();
    for i in 0..lines.len() {
        if lines[i].contains("INSERT") && i > 0 {
            let mut rows: Vec<String> = Vec::new();
            let mut j = i as i64 - 1;
            while j >= 0 {
                let l = lines[j as usize];
                if !l.contains('│') || l.contains('╌') {
                    break;
                }
                rows.push(l.trim().trim_matches('│').trim().to_string());
                j -= 1;
            }
            rows.reverse();
            return rows.join(" ");
        }
    }
    String::new()
}

fn click_screen_row(s: &Sess, substr: &str, col: u16) -> bool {
    for (row_i, line) in s.text().lines().enumerate() {
        if line.contains(substr) {
            let y = row_i as u16 + 1;
            send(s, &format!("\x1b[<0;{col};{y}M"), 0.25);
            send(s, &format!("\x1b[<0;{col};{y}m"), 0.5);
            return true;
        }
    }
    false
}

fn chat_last(cfg: &Path, user: Option<bool>) -> String {
    fixture::chat_msgs(cfg, "Tarpi", "Tarpi01")
        .into_iter()
        .rev()
        .find(|m| {
            m.get("mes").is_some()
                && user.is_none_or(|u| {
                    m.get("is_user").and_then(|v| v.as_bool()).unwrap_or(false) == u
                })
        })
        .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default()
}

fn seed_swipe_branch_chat(cfg: &Path) {
    // Seed a second swipe on the last reply and a summary branch on message 0.
    let path = fixture::chat_path(cfg, "Tarpi", "Tarpi01");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut vals: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    if vals.len() >= 2 {
        // Make the first message a real card greeting (not a generated reply).
        vals[1]["extra"] = json!({});
        let mut summary = vals[1].clone();
        summary["mes"] = json!("UNIQUE SUMMARY BRANCH");
        vals[1]["tarpi_branch"] = json!({
            "active": 0,
            "branches": [Value::Null, {"first": summary, "tail": []}]
        });
    }
    if let Some(last) = vals.last_mut() {
        let orig = last
            .get("mes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        last["swipes"] = json!([orig, "UNIQUE SECOND SWIPE"]);
        let mut info = last
            .get("swipe_info")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(first) = info.first().cloned() {
            info.push(first);
        }
        last["swipe_info"] = json!(info);
    }
    let out = vals
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(path, out).unwrap();
}

fn seed_keybind_fixture(cfg: &Path) {
    // All 37 actions are remapped to keys that differ from their defaults.
    let mut conf = std::fs::read_to_string(cfg.join("config.yaml")).unwrap_or_default();
    conf.push_str(KEYBINDS_YAML);
    std::fs::write(cfg.join("config.yaml"), conf).unwrap();
    seed_swipe_branch_chat(cfg);
}

/// Overrides every configurable keybind and proves each one drives its action.
pub fn sc_keybinds_all() {
    let mock = MockServer::start("chat", 10);
    mock.set_scripted(vec![
        "KB reply one.".into(),
        "HALTME-PARTIAL-REPLY-NEVER-FINISHED".into(),
        " ANOTHER-END".into(),
        "Regenerated answer.".into(),
    ]);
    let (s, cfg) = launch_chat(
        "keybindsall",
        Some(&mock),
        "chat",
        Some(&|cfg: &Path| seed_keybind_fixture(cfg)),
        (100, 30),
        32,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SEND") || s.text().contains("INSERT")
        }),
        "chat ready",
    );

    // help / stop
    s.key("F12");
    check(
        s.wait_for("Help", "help via F12"),
        "F12 (help) opens the help reference",
    );
    check(
        s.wait_for("F2", "help shows remapped keys"),
        "help shows the configured Send key",
    );
    s.key("F4");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Search  ")
        }),
        "F4 closes help",
    );

    // swipe_next / swipe_prev
    s.key("Ctrl+F");
    check(
        s.wait_for("UNIQUE SECOND SWIPE", "swipe next"),
        "Ctrl+F (swipe_next) shows the next swipe",
    );
    s.key("Ctrl+B");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down") && !s.text().contains("UNIQUE SECOND SWIPE")
        }),
        "Ctrl+B (swipe_prev) returns to the first swipe",
    );

    // branch_next / branch_prev
    s.key("Ctrl+T");
    check(
        s.wait_for("UNIQUE SUMMARY BRANCH", "branch next"),
        "Ctrl+T (branch_next) shows the summary branch",
    );
    s.key("Ctrl+G");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down")
                && !s.text().contains("UNIQUE SUMMARY BRANCH")
        }),
        "Ctrl+G (branch_prev) returns to the conversation",
    );

    // page_up / page_down and save_card on the greeting
    for _ in 0..20 {
        s.key("Ctrl+Y");
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She ladles broth")
        }),
        "Ctrl+Y (page_up) scrolls to the top",
    );
    check(
        click_screen_row(&s, "She ladles broth", 40),
        "clicked the greeting message",
    );
    check(
        s.wait_for("Card save", "greeting edit"),
        "greeting opened for editing",
    );
    send(&s, " SAVED", 0.05);
    s.key("F11");
    check(
        s.wait_for("saved to the character card", "card saved via F11"),
        "F11 (save_card) saves the edited greeting to the card",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("characters/Tarpi.json"))
                .map(|t| t.contains("SAVED"))
                .unwrap_or(false)
        }),
        "card file contains the saved greeting",
    );
    for _ in 0..20 {
        s.key("Ctrl+N");
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down")
        }),
        "Ctrl+N (page_down) scrolls back to the bottom",
    );

    // send: old Enter no longer sends; F2 does
    let before = fixture::chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    send(&s, "KB_SEND", 0.06);
    s.key("Enter");
    std::thread::sleep(Duration::from_millis(180));
    check(
        fixture::chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == before
            && s.text().contains("KB_SEND"),
        "old Enter no longer sends",
    );
    s.key("F2");
    check(
        s.wait_for("KB reply one.", "reply via F2"),
        "F2 (send) sends and gets the reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, Some(true)) == "KB_SEND"
        }),
        "F2 send persisted the user message",
    );

    // newline / clear_line
    send(&s, "NLONE", 0.04);
    s.key("F3");
    send(&s, "NLTWO", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = input_box_text(&s.text());
            t.contains("NLONE") && t.contains("NLTWO")
        }),
        "F3 (newline) inserts a newline in the draft",
    );
    s.key("Ctrl+A");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !input_box_text(&s.text()).contains("NLONE")
        }),
        "Ctrl+A (clear_line) clears the draft",
    );

    // history_prev / history_next
    s.key("Ctrl+P");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("KB_SEND")
        }),
        "Ctrl+P (history_prev) recalls the last message",
    );
    s.key("Ctrl+Q");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Ctrl+Q (history_next) returns to the empty draft",
    );

    // stop while a held stream is in flight
    mock.set_hold(true);
    send(&s, "KB_HALT", 0.04);
    s.key("F2");
    check(
        s.wait_for("HALTM", "held stream begins"),
        "held reply starts streaming",
    );
    s.key("F4");
    check(
        s.wait_for("stopped (partial reply kept)", "stop via F4"),
        "F4 (stop) stops the generation and keeps the partial reply",
    );
    mock.set_hold(false);
    mock.release();
    check(
        wait_until(Duration::from_secs(5), || {
            let last = chat_last(&cfg, None);
            last.starts_with("HALTM") && !last.contains("NEVER-FINISHED")
        }),
        "stopped reply saved only the partial text",
    );

    // continue
    s.key("F7");
    check(
        s.wait_for("ANOTHER-END", "continue via F7"),
        "F7 (continue) continues the last reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None).contains("ANOTHER-END")
        }),
        "continued reply persisted",
    );

    // regenerate
    s.key("F8");
    check(
        s.wait_for("Regenerated answer.", "regenerate via F8"),
        "F8 (regenerate) replaces the reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None) == "Regenerated answer."
        }),
        "regenerated reply persisted",
    );

    // cycle_reply_mode (Alt+T): Ctrl+T is branch_next here, so only Alt+T cycles
    send(&s, "/n some nudge", 0.06);
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            input_box_text(&s.text()).contains("/n some nudge")
        }),
        "Ctrl+T no longer cycles after cycle_reply_mode is remapped",
    );
    s.key("Alt+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/regen some nudge")
        }),
        "Alt+T (cycle_reply_mode) cycles /n to /regen keeping the nudge",
    );
    s.key("Alt+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/swipe some nudge")
        }),
        "Alt+T cycles /regen to /swipe keeping the nudge",
    );
    s.key("Alt+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/next some nudge")
        }),
        "Alt+T cycles /swipe to /next keeping the nudge",
    );
    s.key("Alt+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/regen some nudge")
        }),
        "Alt+T cycles /next back to /regen keeping the nudge",
    );
    s.key("F5");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "F5 (quit_or_clear) clears the cycled command draft",
    );

    // edit_last
    s.key("F9");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Regenerated answer.")
        }),
        "F9 (edit_last) loads the last reply into the box",
    );
    send(&s, " EDITED", 0.05);
    s.key("F2");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None).contains("EDITED")
        }),
        "F9 edit saved back to the reply",
    );

    // edit_user
    s.key("F10");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("KB_HALT")
        }),
        "F10 (edit_user) loads your last message",
    );
    send(&s, " EDITED_USER", 0.05);
    s.key("F2");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, Some(true)).contains("EDITED_USER")
        }),
        "F10 edit saved back to the user message",
    );

    // complete / menu_next / menu_prev
    send(&s, "/", 0.08);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/")
        }),
        "slash opens the command menu",
    );
    s.key("Ctrl+L");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/chats")
        }),
        "Ctrl+L (complete) completes the command",
    );
    s.key("Ctrl+X");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/char")
        }),
        "Ctrl+X (menu_next) picks the next command",
    );
    s.key("Ctrl+Z");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/chats")
        }),
        "Ctrl+Z (menu_prev) picks the previous command",
    );
    s.key("Ctrl+A");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Ctrl+A clears the command draft",
    );

    // cursor_left / cursor_right / backspace / delete
    send(&s, "abc def", 0.06);
    s.key("PageUp");
    send(&s, "X", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abc deXf")
        }),
        "PageUp (cursor_left) moves the cursor left",
    );
    s.key("PageDown");
    send(&s, "Y", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abc deXfY")
        }),
        "PageDown (cursor_right) moves the cursor right",
    );
    s.key("Ctrl+V");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abc deXf")
        }),
        "Ctrl+V (backspace) deletes before the cursor",
    );
    s.key("PageUp");
    s.key("Ctrl+W");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abc deX")
        }),
        "Ctrl+W (delete) deletes at the cursor",
    );
    s.key("Ctrl+A");

    // delete_word
    send(&s, "one two three", 0.06);
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = input_box_text(&s.text());
            t.contains("one two") && !t.contains("three")
        }),
        "Ctrl+U (delete_word) deletes the previous word",
    );
    s.key("Ctrl+A");

    // word_left / word_right / line_start / line_end
    send(&s, "word1 word2", 0.06);
    s.key("Ctrl+O");
    send(&s, "X", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("word1 Xword2")
        }),
        "Ctrl+O (word_left) moves one word left",
    );
    s.key("Ctrl+S");
    send(&s, "Z", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("word1 Xword2Z")
        }),
        "Ctrl+S (word_right) moves one word right",
    );
    s.key("Ctrl+E");
    send(&s, "A", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Aword1 Xword2Z")
        }),
        "Ctrl+E (line_start) moves to the line start",
    );
    s.key("Ctrl+R");
    send(&s, "B", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Aword1 Xword2ZB")
        }),
        "Ctrl+R (line_end) moves to the line end",
    );
    s.key("Ctrl+A");

    // cursor_up / cursor_down in a multi-line draft (while editing a message)
    s.key("F9");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Regenerated answer.")
        }),
        "F9 opens the last reply for the cursor test",
    );
    s.key("Ctrl+A");
    send(&s, "lineA", 0.04);
    s.key("F3");
    send(&s, "lineB", 0.04);
    s.key("Home");
    send(&s, "UP", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("lineAUP")
        }),
        "Home (cursor_up) moves the cursor up a line",
    );
    s.key("End");
    send(&s, "DN", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("lineBDN")
        }),
        "End (cursor_down) moves the cursor down a line",
    );
    s.key("F4");
    check(
        wait_for_state(&s, Duration::from_secs(5), || !s.text().contains("Save")),
        "F4 cancels the cursor-test edit",
    );

    // half_page_up / half_page_down in NORMAL mode
    let lines: String = (0..12)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    s.paste(&lines);
    send(&s, "qq", 0.25);
    check(
        s.wait_for("NORMAL", "normal mode"),
        "qq enters NORMAL mode for half-page bindings",
    );
    s.key("Ctrl+K");
    send(&s, "i", 0.05);
    send(&s, "HALFUP", 0.05);
    check(
        s.wait_for("HALFUP", "half page up marker"),
        "Ctrl+K (half_page_up) moves the cursor up",
    );
    let up_row = s
        .text()
        .lines()
        .find(|l| l.contains("HALFUP"))
        .unwrap_or("")
        .to_string();
    check(
        !up_row.contains("L11"),
        "half_page_up did not stay on the last line",
    );
    s.key("Ctrl+A");

    s.paste(&lines);
    send(&s, "qq", 0.25);
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("NORMAL")),
        "NORMAL mode again",
    );
    send(&s, "gg", 0.2);
    s.key("Ctrl+C");
    send(&s, "i", 0.05);
    send(&s, "HALFDOWN", 0.05);
    check(
        s.wait_for("HALFDOWN", "half page down marker"),
        "Ctrl+C (half_page_down) moves the cursor down",
    );
    let down_row = s
        .text()
        .lines()
        .find(|l| l.contains("HALFDOWN"))
        .unwrap_or("")
        .to_string();
    check(
        !down_row.contains("L0"),
        "half_page_down did not stay on the first line",
    );
    s.key("Ctrl+A");

    // delete_or_quit deletes at cursor when non-empty; quit_or_clear clears then quits.
    send(&s, "DELF6", 0.05);
    s.key("Ctrl+E");
    s.key("F6");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("ELF6")
        }),
        "F6 (delete_or_quit) deletes at the cursor",
    );
    s.key("Ctrl+A");
    send(&s, "QUITDRAFT", 0.05);
    s.key("F5");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "F5 (quit_or_clear) clears a non-empty draft",
    );
    check(s.alive(), "tarpi stays alive after clearing with F5");
    s.key("F5");
    check(
        s.wait_exit(Duration::from_secs(5)).is_some(),
        "F5 quits when the box is empty",
    );
    s.stop();
}

/// Exercises the shipped default keymap (no `keybinds:` override):
/// every action and both defaults for the actions that share a key in
/// different modes (`Ctrl+U`, `Ctrl+D`), plus the default-only actions.
pub fn sc_default_keybinds() {
    let mock = MockServer::start("chat", 10);
    mock.set_scripted(vec![
        "KB reply one.".into(),
        "HALTME-PARTIAL-REPLY-NEVER-FINISHED".into(),
        " ANOTHER-END".into(),
        "Regenerated answer.".into(),
    ]);
    let (s, cfg) = launch_chat(
        "defaultkeybinds",
        Some(&mock),
        "chat",
        Some(&|cfg: &Path| seed_swipe_branch_chat(cfg)),
        (100, 30),
        32,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SEND") || s.text().contains("INSERT")
        }),
        "chat ready with the shipped default keymap",
    );

    // help (F1) / stop (Esc)
    s.key("F1");
    check(
        s.wait_for("Help", "help via F1"),
        "F1 (help) opens the help reference",
    );
    check(
        s.wait_for("Shift+Enter", "help shows default keys"),
        "help shows the default Shift+Enter key",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Search  ")
        }),
        "Esc (stop) closes help",
    );

    // swipe_next (Right) / swipe_prev (Left) with an empty box
    s.key("Right");
    check(
        s.wait_for("UNIQUE SECOND SWIPE", "swipe next"),
        "Right (swipe_next) shows the next swipe",
    );
    s.key("Left");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down") && !s.text().contains("UNIQUE SECOND SWIPE")
        }),
        "Left (swipe_prev) returns to the first swipe",
    );

    // branch_next (Ctrl+Right) / branch_prev (Ctrl+Left)
    s.key("Ctrl+Right");
    check(
        s.wait_for("UNIQUE SUMMARY BRANCH", "branch next"),
        "Ctrl+Right (branch_next) shows the summary branch",
    );
    s.key("Ctrl+Left");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down")
                && !s.text().contains("UNIQUE SUMMARY BRANCH")
        }),
        "Ctrl+Left (branch_prev) returns to the conversation",
    );

    // page_up (PageUp), page_down (PageDown), save_card (Ctrl+S)
    for _ in 0..20 {
        s.key("PageUp");
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She ladles broth")
        }),
        "PageUp (page_up) scrolls to the top",
    );
    check(
        click_screen_row(&s, "She ladles broth", 40),
        "clicked the greeting message",
    );
    check(
        s.wait_for("Card save", "greeting edit"),
        "greeting opened for editing",
    );
    send(&s, " SAVED", 0.05);
    s.key("Ctrl+S");
    check(
        s.wait_for("saved to the character card", "card saved via Ctrl+S"),
        "Ctrl+S (save_card) saves the edited greeting to the card",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("characters/Tarpi.json"))
                .map(|t| t.contains("SAVED"))
                .unwrap_or(false)
        }),
        "card file contains the saved greeting",
    );
    for _ in 0..20 {
        s.key("PageDown");
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("She sets the bowl down")
        }),
        "PageDown (page_down) scrolls back to the bottom",
    );

    // send (Enter)
    send(&s, "KB_SEND", 0.06);
    s.key("Enter");
    check(
        s.wait_for("KB reply one.", "reply via Enter"),
        "Enter (send) sends and gets the reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, Some(true)) == "KB_SEND"
        }),
        "Enter send persisted the user message",
    );

    // newline (Shift+Enter) / clear_line (Ctrl+U in INSERT)
    send(&s, "NLONE", 0.04);
    s.key("Shift+Enter");
    send(&s, "NLTWO", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = input_box_text(&s.text());
            t.contains("NLONE") && t.contains("NLTWO")
        }),
        "Shift+Enter (newline) inserts a newline in the draft",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !input_box_text(&s.text()).contains("NLONE")
        }),
        "Ctrl+U (clear_line) clears the draft in INSERT mode",
    );

    // history_prev (Up) / history_next (Down)
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("KB_SEND")
        }),
        "Up (history_prev) recalls the last message",
    );
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Down (history_next) returns to the empty draft",
    );

    // stop (Esc) while a held stream is in flight
    mock.set_hold(true);
    send(&s, "KB_HALT", 0.04);
    s.key("Enter");
    check(
        s.wait_for("HALTM", "held stream begins"),
        "held reply starts streaming",
    );
    s.key("Esc");
    check(
        s.wait_for("stopped (partial reply kept)", "stop via Esc"),
        "Esc (stop) stops the generation and keeps the partial reply",
    );
    mock.set_hold(false);
    mock.release();
    check(
        wait_until(Duration::from_secs(5), || {
            let last = chat_last(&cfg, None);
            last.starts_with("HALTM") && !last.contains("NEVER-FINISHED")
        }),
        "stopped reply saved only the partial text",
    );

    // continue (Ctrl+K)
    s.key("Ctrl+K");
    check(
        s.wait_for("ANOTHER-END", "continue via Ctrl+K"),
        "Ctrl+K (continue) continues the last reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None).contains("ANOTHER-END")
        }),
        "continued reply persisted",
    );

    // regenerate (Ctrl+R)
    s.key("Ctrl+R");
    check(
        s.wait_for("Regenerated answer.", "regenerate via Ctrl+R"),
        "Ctrl+R (regenerate) replaces the reply",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None) == "Regenerated answer."
        }),
        "regenerated reply persisted",
    );

    // cycle_reply_mode (Ctrl+T): /n -> /regen -> /swipe -> /next -> /regen,
    // keeping the nudge as written
    send(&s, "/n some nudge", 0.06);
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/regen some nudge")
        }),
        "Ctrl+T (cycle_reply_mode) cycles /n to /regen keeping the nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/swipe some nudge")
        }),
        "Ctrl+T cycles /regen to /swipe keeping the nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/next some nudge")
        }),
        "Ctrl+T cycles /swipe to /next keeping the nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/regen some nudge")
        }),
        "Ctrl+T cycles /next back to /regen keeping the nudge",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Ctrl+U clears the cycled command draft",
    );

    // non-command drafts are left alone by cycle_reply_mode
    send(&s, "plain draft", 0.06);
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("plain draft")
        }),
        "Ctrl+T leaves a non-command draft untouched",
    );
    s.key("Ctrl+U");

    // edit_last (Ctrl+P) and edit_user (Ctrl+O)
    s.key("Ctrl+P");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Regenerated answer.")
        }),
        "Ctrl+P (edit_last) loads the last reply into the box",
    );
    send(&s, " EDITED", 0.05);
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, None).contains("EDITED")
        }),
        "Ctrl+P edit saved back to the reply with Enter",
    );
    s.key("Ctrl+O");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("KB_HALT")
        }),
        "Ctrl+O (edit_user) loads your last message",
    );
    send(&s, " EDITED_USER", 0.05);
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_last(&cfg, Some(true)).contains("EDITED_USER")
        }),
        "Ctrl+O edit saved back to the user message",
    );

    // complete (Tab) / menu_next (Down) / menu_prev (Up, BackTab)
    send(&s, "/", 0.08);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/")
        }),
        "slash opens the command menu",
    );
    s.key("Tab");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/chats")
        }),
        "Tab (complete) completes the command",
    );
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = input_box_text(&s.text());
            t.contains("/char") && !t.contains("/chats")
        }),
        "Down (menu_next) picks the next command",
    );
    s.key("BackTab");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("/chats")
        }),
        "BackTab (menu_prev) picks the previous command",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Ctrl+U clears the command draft",
    );

    // cursor_left (Left), cursor_right (Right), backspace, delete (Delete)
    send(&s, "abcdef", 0.06);
    s.key("Left");
    send(&s, "X", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abcdeXf")
        }),
        "Left (cursor_left) moves the cursor left",
    );
    s.key("Right");
    send(&s, "Y", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abcdeXfY")
        }),
        "Right (cursor_right) moves the cursor right",
    );
    s.key("Backspace");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abcdeXf")
        }),
        "Backspace deletes before the cursor",
    );
    s.key("Left");
    s.key("Delete");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("abcdeX")
        }),
        "Delete deletes at the cursor",
    );
    s.key("Ctrl+U");

    // delete_word (Ctrl+W)
    send(&s, "one two three", 0.06);
    s.key("Ctrl+W");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = input_box_text(&s.text());
            t.contains("one two") && !t.contains("three")
        }),
        "Ctrl+W (delete_word) deletes the previous word",
    );
    s.key("Ctrl+U");

    // word_left (Alt+Left), word_right (Alt+Right), line_start (Home/Ctrl+A),
    // line_end (End/Ctrl+E)
    send(&s, "word1 word2", 0.06);
    s.key("Alt+Left");
    send(&s, "X", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("word1 Xword2")
        }),
        "Alt+Left (word_left) moves one word left",
    );
    s.key("Alt+Right");
    send(&s, "Z", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("word1 Xword2Z")
        }),
        "Alt+Right (word_right) moves one word right",
    );
    s.key("Home");
    send(&s, "A", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Aword1 Xword2Z")
        }),
        "Home (line_start) moves to the line start",
    );
    s.key("Ctrl+E");
    send(&s, "B", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Aword1 Xword2ZB")
        }),
        "Ctrl+E (line_end) moves to the line end",
    );
    s.key("Ctrl+A");
    send(&s, "C", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("CAword1 Xword2ZB")
        }),
        "Ctrl+A (line_start) also moves to the line start",
    );
    s.key("End");
    send(&s, "D", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("CAword1 Xword2ZBD")
        }),
        "End (line_end) also moves to the line end",
    );
    s.key("Ctrl+U");

    // cursor_up (Up) / cursor_down (Down) in a multi-line draft while editing
    s.key("Ctrl+P");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("Regenerated answer.")
        }),
        "Ctrl+P reopens the last reply for the cursor test",
    );
    s.key("Ctrl+U");
    send(&s, "lineA", 0.04);
    s.key("Shift+Enter");
    send(&s, "lineB", 0.04);
    s.key("Up");
    send(&s, "UP", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("lineAUP")
        }),
        "Up (cursor_up) moves the cursor up a line",
    );
    s.key("Down");
    send(&s, "DN", 0.04);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("lineBDN")
        }),
        "Down (cursor_down) moves the cursor down a line",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("Card save")
        }),
        "Esc cancels the cursor-test edit",
    );
    s.key("Ctrl+U");

    // half_page_up (Ctrl+U) / half_page_down (Ctrl+D) in NORMAL mode
    let lines: String = (0..12)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    s.paste(&lines);
    send(&s, "qq", 0.25);
    check(
        s.wait_for("NORMAL", "normal mode"),
        "qq enters NORMAL mode for half-page bindings",
    );
    s.key("Ctrl+U");
    send(&s, "i", 0.05);
    send(&s, "HALFUP", 0.05);
    check(
        s.wait_for("HALFUP", "half page up marker"),
        "Ctrl+U (half_page_up in NORMAL) moves the cursor up",
    );
    let up_row = s
        .text()
        .lines()
        .find(|l| l.contains("HALFUP"))
        .unwrap_or("")
        .to_string();
    check(
        !up_row.contains("L11"),
        "half_page_up did not stay on the last line",
    );
    s.key("Ctrl+U");

    s.paste(&lines);
    send(&s, "qq", 0.25);
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("NORMAL")),
        "NORMAL mode again",
    );
    send(&s, "gg", 0.2);
    s.key("Ctrl+D");
    send(&s, "i", 0.05);
    send(&s, "HALFDOWN", 0.05);
    check(
        s.wait_for("HALFDOWN", "half page down marker"),
        "Ctrl+D (half_page_down in NORMAL) moves the cursor down",
    );
    let down_row = s
        .text()
        .lines()
        .find(|l| l.contains("HALFDOWN"))
        .unwrap_or("")
        .to_string();
    check(
        !down_row.contains("L0"),
        "half_page_down did not stay on the first line",
    );
    s.key("Ctrl+U");

    // delete_or_quit (Ctrl+D in INSERT deletes at cursor, quits when empty)
    send(&s, "DELTXT", 0.05);
    s.key("Ctrl+A");
    s.key("Ctrl+D");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).contains("ELTXT")
        }),
        "Ctrl+D (delete_or_quit) deletes at the cursor when the box is non-empty",
    );
    s.key("Ctrl+U");

    // quit_or_clear (Ctrl+C clears a non-empty draft, quits when empty)
    send(&s, "QUITDRAFT", 0.05);
    s.key("Ctrl+C");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            input_box_text(&s.text()).is_empty()
        }),
        "Ctrl+C (quit_or_clear) clears a non-empty draft",
    );
    check(s.alive(), "tarpi stays alive after clearing with Ctrl+C");
    s.key("Ctrl+C");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Ctrl+C quits cleanly when the box is empty",
    );
    s.stop();
}

/// `/config` flags conflicting keybinds in its header and refuses to save them.
pub fn sc_keybind_conflict_config() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("keybindconflict", Some(&mock), "llamacpp");
    let before = std::fs::read_to_string(cfg.join("config.yaml")).unwrap_or_default();
    type_line(&s, "/config");
    check(
        s.wait_for("YAML valid", "config valid"),
        "/config starts with the YAML valid indicator",
    );
    s.send_settle("G", Duration::from_millis(60));
    s.send_settle("o", Duration::from_millis(60));
    s.paste("keybinds:\n  stop: ctrl+c\n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("keybind conflict")
                && t.contains("`Ctrl+C`")
                && t.contains("`stop`")
                && t.contains("`quit_or_clear`")
        }),
        "conflicting keybinds replace 'YAML valid' with the key and both actions",
    );
    check(
        !s.text().contains("Both actions can fire"),
        "the verbose conflict detail is not repeated in the footer",
    );
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("not saved")
                && t.contains("keybind conflict")
                && !t.contains("Both actions can fire")
        }),
        "saving a keybind conflict is refused without the verbose footer detail",
    );
    check(
        s.text().contains("quit_or_clear") && s.text().contains("stop"),
        "the header still names both actions",
    );
    let after = std::fs::read_to_string(cfg.join("config.yaml")).unwrap_or_default();
    check(
        after == before,
        "conflicting config was not written to disk",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(2), || s.text().contains("NORMAL")),
        "config editor returns to NORMAL after Esc",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            s.text().contains("unsaved changes")
        }),
        "discarding the conflict edit asks first",
    );
    s.key("Esc");
    check(
        s.wait_for("Send", "back to chat"),
        "discarding returns to chat",
    );
    s.stop();
}

/// Non-blank cells currently drawn with reverse video (a hovered button).
fn hovered_cells(s: &Sess) -> Vec<String> {
    s.styled_cells()
        .into_iter()
        .filter(|(_, style)| {
            style
                .split('|')
                .nth(2)
                .is_some_and(|flags| flags.contains('r'))
        })
        .map(|(text, _)| text)
        .collect()
}

/// On a small terminal the `/api` Connections list used to disappear
/// entirely. Open `/api` wide, shrink the terminal, and the connections
/// must remain as a stacked bar (still keyboard-switchable), with the
/// settings below it.
pub fn sc_api_small_terminal() {
    let mock = MockServer::start("chat", 10);
    let (s, cfg) = launch_chat(
        "apismall",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let url = format!("http://127.0.0.1:{}", mock.port());
    let conn = |name: &str, model: &str| {
        format!(
            "  - name: {name}\n    kind: chat\n    url: {url}\n    api_key: 'k'\n    params:\n      model: {model}\n"
        )
    };
    std::fs::write(
        cfg.join("api.yaml"),
        format!(
            "schema: 3\nactive: local\nconnections:\n{}{}{}{}",
            conn("local", "m-one"),
            conn("cloud", "m-two"),
            conn("third", "m-three"),
            ""
        ),
    )
    .unwrap();
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api wide"),
        "/api opens wide with the connections list",
    );
    check(
        s.wait_for("third", "wide list"),
        "all connections listed wide",
    );
    s.resize(44, 16);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Connections")
                && t.contains("local")
                && t.contains("cloud")
                && t.contains("third")
                && t.contains("+ new")
                && t.contains("Address")
        }),
        "shrinking to 44x16 keeps Connections (stacked) and the settings",
    );
    s.capture("api-stacked-44x16");
    // The stacked bar is keyboard-operable: Tab focuses it, Down switches
    // (the header then names the new connection; the Model row itself is
    // below the fold at this height).
    s.key("Tab");
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().lines().next().is_some_and(|l| l.contains("cloud"))
        }),
        "Tab+Down on the stacked bar switches connection",
    );
    // At 30 columns the bar wraps to a second row (+ new alone): arrows
    // navigate the grid — Down wraps/falls back along the row, Right and
    // Left step through it with wraparound.
    s.resize(30, 16);
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Connections") && t.contains("third") && t.contains("+ new")
        }),
        "30 columns still shows the stacked connections grid",
    );
    s.capture("api-stacked-30x16");
    let header_has = |needle: &str| {
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().lines().next().is_some_and(|l| l.contains(needle))
        })
    };
    s.key("Down");
    check(
        header_has("third"),
        "Down on the wrapped grid moves to the next segment",
    );
    s.key("Right");
    check(
        header_has("local"),
        "Right wraps from the last connection to the first",
    );
    s.key("Left");
    check(
        header_has("third"),
        "Left wraps from the first connection back to the last",
    );
    s.resize(100, 30);
    check(
        s.wait_for("Connections", "wide again"),
        "growing back restores the two-column list",
    );
    send(&s, "q", 0.25);
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "q returns to the chat",
    );
    s.stop();
}

/// Dragging in the chat input box selects text: with vim modes on the
/// drag enters VISUAL mode (the mode tag under the box), releasing copies
/// the selection, and a vim operator (`d`) then acts on exactly the
/// dragged word. A plain click afterwards moves only the cursor.
pub fn sc_mouse_text_selection() {
    let mock = MockServer::start("chat", 10);
    let (s, _cfg) = launch_chat_simple("mousesel", Some(&mock), "chat");
    send(&s, "hello brave world", 0.3);
    check(
        s.wait_for("hello brave world", "draft typed"),
        "the draft is in the input box",
    );
    let (y, h_col) = {
        let mut found = (0u16, 0u16);
        for (i, line) in s.text().lines().enumerate() {
            if line.contains("hello brave world") {
                found = (
                    (i + 1) as u16,
                    (char_col(line, "hello").unwrap_or(0) + 1) as u16,
                );
                break;
            }
        }
        found
    };
    check(y > 0 && h_col > 0, "the draft row and column were found");
    // Drag over "brave" (starts 6 cells after "hello ").
    s.drag(h_col + 6, y, h_col + 10);
    check(
        s.wait_for("VISUAL", "visual mode"),
        "dragging in the input box enters VISUAL mode",
    );
    s.capture("mouse-drag-visual");
    // Pressing somewhere new clears the released selection...
    s.click(h_col, y);
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("VISUAL") && s.text().contains("hello brave world")
        }),
        "pressing elsewhere clears the mouse selection",
    );
    // ...and dragging again selects afresh.
    s.drag(h_col + 6, y, h_col + 10);
    check(
        s.wait_for("VISUAL", "visual mode again"),
        "dragging again re-enters VISUAL mode",
    );
    send(&s, "d", 0.2);
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text();
            t.contains("hello  world") && !t.contains("brave")
        }),
        "d deletes exactly the dragged selection",
    );
    // A plain click is still just a click: no VISUAL mode, text untouched.
    s.click(h_col + 12, y);
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("VISUAL") && s.text().contains("hello  world")
        }),
        "a plain click after selecting does not re-enter VISUAL mode",
    );
    s.stop();
}

pub fn sc_embedding_controls() {
    crate::embedding_scenarios::sc_embedding_connections_ui();
}

pub fn sc_api_connection_crud() {
    let mock = MockServer::start("chat", 10);
    let other = MockServer::start("chat", 10);
    let (s, cfg) = launch_chat(
        "interactapicrud",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/api");
    check(
        s.wait_for("Connections", "api opens"),
        "/api opens the connection manager",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Name"))
            && line_containing(&s, "Name").is_some_and(|l| l.contains("mock")),
        "the configured connection is selected on its Name row",
    );
    // Add a second generic chat connection.
    s.key("n");
    check(
        s.wait_for("New connection: kind", "kind picker"),
        "n opens the kind picker",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s)
                .map(|l| l.contains("Generic chat completion"))
                .unwrap_or(false)
        }),
        "Down selects Generic chat completion in the kind picker",
    );
    s.key("Enter");
    check(
        s.wait_for("new connection: set its address", "new connection created"),
        "choosing a kind adds and selects the new connection",
    );
    // Rename it.
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Name")),
        "the new connection starts on its Name row",
    );
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "name editor"),
        "Enter opens the new connection's Name editor",
    );
    s.key("Ctrl+U");
    send(&s, "second", 0.05);
    s.key("Enter");
    check(wait_row(&s, "Name", "second"), "typed name second is shown");
    // Point it at the other mock server.
    check(select_label(&s, "Address", true), "Address row selected");
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "address editor"),
        "Enter opens the Address editor",
    );
    s.key("Ctrl+U");
    send(&s, &format!("http://127.0.0.1:{}", other.port()), 0.05);
    s.key("Enter");
    check(
        wait_row(&s, "Address", &format!("127.0.0.1:{}", other.port())),
        "typed address is shown",
    );
    send(&s, "s", 0.15);
    check(
        wait_until(Duration::from_secs(5), || {
            let y = read_file(&cfg, "api.yaml");
            y.contains("name: second")
                && y.contains("name: mock")
                && y.contains(&format!("127.0.0.1:{}", other.port()))
        }),
        "both connections are saved to api.yaml",
    );
    // Make the new connection active.
    s.key("a");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("will be used")
        }),
        "a marks the selected connection as the one for chats",
    );
    send(&s, "s", 0.15);
    check(
        wait_until(Duration::from_secs(5), || {
            read_file(&cfg, "api.yaml").contains("active: second")
        }),
        "the active flag is saved",
    );
    // Delete confirmation can be cancelled, then confirmed.
    s.key("d");
    check(
        s.wait_for("Delete 'second'?", "delete confirm"),
        "d asks before deleting the selected connection",
    );
    s.key("n");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Delete 'second'?")
        }),
        "n cancels deletion",
    );
    check(
        read_file(&cfg, "api.yaml").contains("name: second"),
        "cancelled deletion keeps the connection on disk",
    );
    s.key("d");
    check(
        s.wait_for("Delete 'second'?", "delete confirm again"),
        "d asks again",
    );
    s.key("y");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Delete 'second'?") && s.text().contains("mock")
        }),
        "y deletes the connection from the list",
    );
    send(&s, "s", 0.15);
    check(
        wait_until(Duration::from_secs(5), || {
            let y = read_file(&cfg, "api.yaml");
            !y.contains("name: second") && y.contains("name: mock")
        }),
        "deleting the active connection is saved and falls back",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            read_file(&cfg, "api.yaml").contains("active: mock")
                || !read_file(&cfg, "api.yaml").contains("active: second")
        }),
        "active no longer names the deleted connection",
    );
    s.key("q");
    check(s.wait_for("SEND", "back to chat"), "q returns to chat");
    s.stop();
}

pub fn sc_api_presets_reset() {
    let mock = MockServer::start("chat", 10);
    let (s, cfg) = launch_chat(
        "interactapipreset",
        Some(&mock),
        "chat",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/api");
    check(s.wait_for("Connections", "api opens"), "/api opens");
    check(
        select_label(&s, "Temperature", true),
        "Temperature row is selected",
    );
    check(
        wait_row(&s, "Temperature", "0.80"),
        "Temperature starts at 0.80",
    );
    s.key("p");
    check(
        s.wait_for("Presets (sampler settings)", "preset picker"),
        "p opens the sampler-preset picker",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.contains("Normal") && t.contains("Creative") && t.contains("Crazy")
        }),
        "the picker lists Normal, Creative and Crazy",
    );
    // Key 2 highlights Creative, Enter applies it.
    send(&s, "2", 0.05);
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("preset 'Creative' applied")
        }),
        "key 2 + Enter applies Creative",
    );
    check(
        wait_row(&s, "Temperature", "1.15"),
        "Creative sets Temperature to 1.15",
    );
    check(wait_row(&s, "Top P", "0.98"), "Creative sets Top P to 0.98");
    send(&s, "s", 0.15);
    check(
        wait_file(&cfg, "api.yaml", "temperature: 1.15"),
        "Creative temperature is saved to api.yaml",
    );
    check(
        wait_file(&cfg, "api.yaml", "top_p: 0.98"),
        "Creative top_p is saved to api.yaml",
    );
    // Crazy: key 3 and Enter.
    s.key("p");
    check(
        s.wait_for("Presets (sampler settings)", "preset picker again"),
        "p opens the picker again",
    );
    send(&s, "3", 0.05);
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("preset 'Crazy' applied")
        }),
        "key 3 + Enter applies Crazy",
    );
    check(
        wait_row(&s, "Temperature", "1.80"),
        "Crazy sets Temperature to 1.80",
    );
    send(&s, "s", 0.15);
    check(
        wait_file(&cfg, "api.yaml", "temperature: 1.8"),
        "Crazy temperature is saved",
    );
    // Reset all: cancel first, then confirm.
    s.key("R");
    check(
        s.wait_for_any(&["Reset every setting", "Reset"], "reset confirm")
            .is_some(),
        "R asks before resetting all settings",
    );
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Reset every setting")
        }),
        "n cancels reset-all",
    );
    check(
        wait_row(&s, "Temperature", "1.80"),
        "cancelled reset leaves Crazy's values",
    );
    s.key("R");
    check(
        s.wait_for_any(&["Reset every setting", "Reset"], "reset confirm again")
            .is_some(),
        "R opens the confirm again",
    );
    s.key("y");
    check(
        wait_row(&s, "Temperature", "0.80"),
        "confirming resets Temperature to 0.80",
    );
    send(&s, "s", 0.15);
    check(
        wait_until(Duration::from_secs(5), || {
            let y = read_file(&cfg, "api.yaml");
            !y.contains("temperature:") && !y.contains("top_p:")
        }),
        "saving after reset removes sampler overrides from api.yaml",
    );
    // Normal sets the balanced min_p and top_p values.
    s.key("p");
    s.wait_for("Presets (sampler settings)", "preset picker third");
    send(&s, "1", 0.05);
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("preset 'Normal' applied")
        }),
        "key 1 + Enter applies Normal",
    );
    check(
        wait_row(&s, "Temperature", "0.80"),
        "Normal sets Temperature to the 0.80 default",
    );
    check(wait_row(&s, "Min P", "0.05"), "Normal sets Min P to 0.05");
    send(&s, "s", 0.15);
    check(
        wait_file(&cfg, "api.yaml", "min_p: 0.05"),
        "Normal min_p is saved",
    );
    s.key("q");
    check(s.wait_for("SEND", "back to chat"), "q returns to chat");
    s.stop();
}

pub fn sc_formatting_presets_tabs_undo() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactfmtpreset",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/formatting");
    check(
        s.wait_for("Story string", "formatting opens"),
        "/formatting opens",
    );
    check(
        has_selected(&s, "Story string"),
        "Story string starts selected",
    );
    // Context template presets.
    s.key("p");
    check(
        s.wait_for("Context template presets", "context preset picker"),
        "p opens the Context template preset picker",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.contains("Default")
                && t.contains("Short")
                && t.contains("Labeled")
                && t.contains("Pygmalion")
        }),
        "context presets are listed",
    );
    s.key("Down");
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Short") && s.text().contains("unsaved")
        }),
        "applying Short marks the screen unsaved",
    );
    s.key("u");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Short") || !s.text().contains("unsaved")
        }),
        "u undoes the context preset",
    );
    // Tab to Instruct, apply ChatML.
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Instruct mode")),
        "Tab selects the Instruct section's first field",
    );
    s.key("p");
    check(
        s.wait_for("Instruct template presets", "instruct preset picker"),
        "p opens the Instruct template preset picker",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("ChatML")),
        "ChatML is offered in the instruct presets",
    );
    s.key("Down");
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("preset 'ChatML' applied")
        }),
        "ChatML preset is applied",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            line_containing(&s, "Instruct mode").is_some_and(|l| l.contains("[x] on"))
        }),
        "ChatML turns Instruct mode on",
    );
    // Undo the preset, then reapply and save.
    send(&s, "u", 0.1);
    check(
        wait_until(Duration::from_secs(3), || {
            line_containing(&s, "Instruct mode").is_some_and(|l| l.contains("[ ] off"))
        }),
        "u restores Instruct mode off",
    );
    s.key("p");
    check(
        s.wait_for("Instruct template presets", "instruct preset picker again"),
        "p reopens the instruct preset picker",
    );
    s.key("Down");
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            line_containing(&s, "Instruct mode").is_some_and(|l| l.contains("[x] on"))
        }),
        "reapplying ChatML turns Instruct mode on again",
    );
    // Tab through Reply to Display and back with Shift+Tab.
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Trim unfinished")
        }),
        "Tab jumps to the Reply section's first field",
    );
    s.key("p");
    check(
        s.wait_for("this part has no presets", "reply presets note"),
        "the Reply section reports that it has no presets",
    );
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Preset display")
        }),
        "Tab jumps to the Display section's first field",
    );
    s.key("BackTab");
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Trim unfinished")
        }),
        "Shift+Tab returns to the Reply section",
    );
    // Save and check both the Context undo and the Instruct preset.
    send(&s, "s", 0.15);
    check(
        wait_file(&cfg, "formatting.yaml", "<|im_start|>user"),
        "saving writes the ChatML sequences to formatting.yaml",
    );
    let yaml = read_file(&cfg, "formatting.yaml");
    check(
        yaml.contains("enabled: true")
            && yaml.contains("<|im_start|>assistant")
            && yaml.contains("<|im_end|>"),
        "saved instruct template has ChatML prefixes and stops",
    );
    check(
        !yaml.contains("Short") && yaml.contains("story_string"),
        "the context template was left at its undone default, not saved as Short",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat"),
        "q closes formatting after saving",
    );
    s.stop();
}

pub fn sc_persona_crud_flow() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactpersonacrud",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/persona");
    check(
        s.wait_for("+ new persona", "persona picker"),
        "/persona opens the persona picker",
    );
    check(
        s.wait_for("User", "seed persona"),
        "the default User persona is listed",
    );
    s.key("Home");
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S save", "new persona form"),
        "Enter on + new persona opens the persona form",
    );
    check(has_selected(&s, "Name"), "the form starts on Name");
    // Name (single-line field opens an INSERT text window when empty).
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "name editor"),
        "Enter opens the Name text window",
    );
    send(&s, "Nova", 0.05);
    s.key("Enter");
    check(wait_row(&s, "Name", "Nova"), "typed persona name appears");
    // Title.
    s.key("Down");
    check(has_selected(&s, "Title"), "Down selects Title");
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "title editor"),
        "Enter opens Title",
    );
    send(&s, "Explorer", 0.05);
    s.key("Enter");
    check(wait_row(&s, "Title", "Explorer"), "typed title appears");
    // Description (multi-line editor: i enters INSERT, Ctrl+S accepts).
    s.key("Down");
    check(has_selected(&s, "Description"), "Down selects Description");
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "description editor"),
        "Enter opens the Description editor",
    );
    send(&s, "i", 0.05);
    send(&s, "Nova explores ruins.", 0.05);
    s.key("Ctrl+S");
    check(
        wait_row(&s, "Description", "Nova explores ruins."),
        "typed Description appears in the form",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("created persona Nova")
        }),
        "accepting the last field creates the persona",
    );
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved persona Nova")
        }),
        "Ctrl+S saves the same persona",
    );
    let saved = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("persona/nova.yaml"))
            .map(|t| {
                t.contains("name: Nova")
                    && t.contains("title: Explorer")
                    && t.contains("Nova explores ruins.")
            })
            .unwrap_or(false)
    });
    check(saved, "persona/nova.yaml stores all three fields");
    // Saving again updates the created persona instead of duplicating it.
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved persona Nova")
        }),
        "a second Ctrl+S saves the same persona",
    );
    let count = std::fs::read_dir(cfg.join("persona"))
        .map(|d| {
            d.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "yaml"))
                .count()
        })
        .unwrap_or(0);
    check(count == 2, "no duplicate persona file is created");
    // Leave the form back to the picker; the new persona is selected.
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("+ new persona") && s.text().contains("Nova (Explorer)")
        }),
        "leaving the form returns to the picker with Nova listed",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            has_selected(&s, "Nova (Explorer)")
        }),
        "the newly saved persona is selected in the list",
    );
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("persona/active"))
                .map(|t| t.trim() == "nova")
                .unwrap_or(false)
        }),
        "selecting Nova makes it the active persona",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("now chatting as Nova (Explorer)")
        }),
        "the status line reports the active persona",
    );
    // The active persona cannot be deleted.
    type_line(&s, "/persona");
    check(
        s.wait_for("+ new persona", "persona picker again"),
        "/persona reopens with Nova current",
    );
    s.key("d");
    check(
        s.wait_for("Delete 'Nova (Explorer)'", "delete ask"),
        "d asks before deleting the active persona",
    );
    s.key("y");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("in use")),
        "deleting the active persona is refused with a note",
    );
    check(
        cfg.join("persona/nova.yaml").exists(),
        "refused deletion keeps nova.yaml",
    );
    // Switch back to User, then delete Nova.
    s.key("Down");
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("persona/active"))
                .map(|t| t.trim() == "user")
                .unwrap_or(false)
        }),
        "selecting User switches the active persona back",
    );
    type_line(&s, "/persona");
    s.wait_for("+ new persona", "persona picker third");
    s.key("Up");
    s.key("d");
    s.wait_for("Delete 'Nova (Explorer)'", "delete ask again");
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            !cfg.join("persona/nova.yaml").exists()
        }),
        "deleting an unused persona removes its file",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("deleted the persona")
        }),
        "the picker reports the deletion",
    );
    check(
        !s.text().contains("Nova (Explorer)"),
        "the deleted persona disappears from the picker",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back to chat"),
        "Esc closes the persona picker",
    );
    s.stop();
}

pub fn sc_system_prompt_crud_flow() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Pirate reply.".into()]);
    let (s, cfg) = launch_chat(
        "interactsyscrud",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/system");
    check(
        s.wait_for("+ new system prompt", "system picker"),
        "/system opens the system prompt picker",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("System prompts") && s.text().contains("Esc close")
        }),
        "the picker shows its title and close hint",
    );
    s.key("Home");
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S save", "new system form"),
        "Enter on + new opens the system prompt form",
    );
    check(has_selected(&s, "Name"), "the form starts on Name");
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "name editor"),
        "Enter opens the Name window",
    );
    send(&s, "Pirate", 0.05);
    s.key("Enter");
    check(wait_row(&s, "Name", "Pirate"), "typed prompt name appears");
    s.key("Down");
    check(
        has_selected(&s, "System prompt"),
        "Down selects System prompt",
    );
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "content editor"),
        "Enter opens the System prompt editor",
    );
    send(&s, "i", 0.05);
    send(&s, "Talk like a pirate.", 0.05);
    s.key("Ctrl+S");
    check(
        wait_row(&s, "System prompt", "Talk like a pirate."),
        "typed system prompt appears in the form",
    );
    s.key("Down");
    check(
        has_selected(&s, "Post-history instructions"),
        "Down selects Post-history instructions",
    );
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "post history editor"),
        "Enter opens the Post-history instructions editor",
    );
    send(&s, "i", 0.05);
    send(&s, "Arr, answer directly.", 0.05);
    s.key("Ctrl+S");
    check(
        wait_row(&s, "Post-history instructions", "Arr, answer directly."),
        "typed post-history text appears in the form",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved system prompt Pirate")
        }),
        "accepting the post-history editor saves the system prompt",
    );
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved system prompt Pirate")
        }),
        "Ctrl+S saves the same system prompt",
    );
    let saved = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("system-prompt.jsonl"))
            .map(|t| {
                t.contains("\"name\":\"Pirate\"")
                    && t.contains("Talk like a pirate.")
                    && t.contains("Arr, answer directly.")
            })
            .unwrap_or(false)
    });
    check(saved, "system-prompt.jsonl stores the new prompt");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("+ new system prompt") && s.text().contains("Pirate")
        }),
        "leaving the form returns to the picker with Pirate listed",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Pirate")),
        "the new prompt is selected in the picker",
    );
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            let line = read_file(&cfg, "system-prompt.jsonl");
            line.lines()
                .any(|l| l.contains("\"name\":\"Pirate\"") && l.contains("\"active\":true"))
        }),
        "selecting Pirate makes it active on disk",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("system prompt: Pirate")
        }),
        "the status line reports Pirate active",
    );
    type_line(&s, "ahoy");
    check(
        s.wait_for("Pirate reply.", "reply with system prompt"),
        "a reply arrives with the new system prompt",
    );
    let bodies = mock.gen_bodies("/completion");
    let p = bodies
        .last()
        .map(|b| b.get("prompt").and_then(|v| v.as_str()).unwrap_or(""))
        .unwrap_or("");
    check(
        p.contains("Talk like a pirate.") && p.contains("Arr, answer directly."),
        "both system and post-history text reach the wire prompt",
    );
    // Create a second prompt and switch to it, then delete Pirate.
    type_line(&s, "/system");
    s.wait_for("+ new system prompt", "system picker again");
    s.key("Home");
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S save", "second system form"),
        "the second system prompt form opens",
    );
    s.key("Enter");
    s.wait_for("Enter accept", "second name editor");
    send(&s, "Plain", 0.05);
    s.key("Enter");
    s.key("Down");
    s.key("Enter");
    s.wait_for("Ctrl+S accept", "second content editor");
    send(&s, "i", 0.05);
    send(&s, "Be plain.", 0.05);
    s.key("Ctrl+S");
    check(
        wait_row(&s, "System prompt", "Be plain."),
        "second prompt content appears in the form",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("created system prompt Plain")
        }),
        "a second system prompt is created",
    );
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved system prompt Plain")
        }),
        "the second system prompt saves",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Plain") && s.text().contains("Pirate")
        }),
        "both system prompts are listed",
    );
    check(
        wait_until(Duration::from_secs(3), || has_selected(&s, "Plain")),
        "the new Plain prompt is selected",
    );
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = read_file(&cfg, "system-prompt.jsonl");
            t.lines()
                .any(|l| l.contains("\"name\":\"Plain\"") && l.contains("\"active\":true"))
                && t.lines()
                    .any(|l| l.contains("\"name\":\"Pirate\"") && !l.contains("\"active\":true"))
        }),
        "switching to Plain moves the active flag",
    );
    type_line(&s, "/system");
    s.wait_for("+ new system prompt", "system picker third");
    // Current Plain; Up selects Pirate.
    s.key("Up");
    s.key("d");
    check(
        s.wait_for("Delete 'Pirate'", "delete pirate ask"),
        "d asks before deleting Pirate",
    );
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            !read_file(&cfg, "system-prompt.jsonl").contains("Pirate")
        }),
        "deleting the inactive Pirate prompt updates the file",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("deleted the system prompt")
        }),
        "the picker reports the deletion",
    );
    // The active Plain prompt still cannot be deleted.
    s.key("d");
    check(
        s.wait_for("Delete 'Plain'", "delete plain ask"),
        "d asks before deleting the active Plain prompt",
    );
    s.key("y");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("in use")),
        "the active Plain prompt cannot be deleted",
    );
    check(
        read_file(&cfg, "system-prompt.jsonl").contains("Plain"),
        "refused deletion keeps Plain",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back to chat"),
        "Esc closes the system picker",
    );
    s.stop();
}

pub fn sc_lore_advanced_fields() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactloreadv",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let book = json!({
                "name": "Advanced Edit",
                "entries": [{
                    "comment": "Old Entry", "enabled": true, "keys": ["alpha"],
                    "content": "OLD CONTENT", "insertion_order": 10,
                    "position": "before_char",
                    "extensions": {"position": 0, "depth": 4, "role": 0,
                                   "probability": 25, "groupWeight": 100,
                                   "vectorized": false}
                }],
                "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}}
            });
            std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
            std::fs::write(
                cfg.join("lorebooks/advanced-edit.json"),
                serde_json::to_string(&book).unwrap(),
            )
            .unwrap();
        }),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/lore");
    check(
        s.wait_for("Advanced Edit", "lore list"),
        "/lore lists the fixture book",
    );
    s.key("Enter");
    check(
        s.wait_for("Scan depth", "book screen"),
        "Enter opens the book",
    );
    check(
        select_label(&s, "Old Entry", true),
        "the seeded entry row is selected",
    );
    s.key("Enter");
    check(
        s.wait_for("Secondary logic", "entry screen"),
        "Enter opens the entry screen",
    );
    let replace = |label: &str, text: &str, expected: &str, label_name: &str| {
        check(
            select_label(&s, label, true),
            &format!("{label_name} row selected"),
        );
        s.key("Enter");
        check(
            s.wait_for_any(&["Enter accept", "Ctrl+S accept"], label_name)
                .is_some(),
            &format!("{label_name} editor opens"),
        );
        send(&s, "0d$", 0.08);
        send(&s, "i", 0.05);
        send(&s, text, 0.08);
        s.key("Enter");
        check(
            wait_row(&s, label, expected),
            &format!("{label_name} accepts {expected}"),
        );
    };
    replace("Keys", "\"Smith, John\", dragon", "dragon", "Keys");
    replace("Secondary keys", "crown, throne", "crown", "Secondary keys");
    // Secondary logic cycles from off to needs any one.
    check(
        select_label(&s, "Secondary logic", true),
        "logic row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Secondary logic", "needs any"),
        "Right turns Secondary logic on to needs any one",
    );
    s.key("Right");
    check(
        wait_row(&s, "Secondary logic", "needs every"),
        "Right steps Secondary logic to needs every one",
    );
    // Probability and timing numbers.
    check(
        select_label(&s, "Probability %", true),
        "probability row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Probability %", "26"),
        "Right steps probability to 26",
    );
    check(
        select_label(&s, "Use probability", true),
        "use probability row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Use probability", "[x] on"),
        "Right switches Use probability on",
    );
    check(select_label(&s, "Sticky", true), "Sticky row selected");
    s.key("Right");
    check(wait_row(&s, "Sticky", "1"), "Right steps Sticky to 1");
    check(select_label(&s, "Cooldown", true), "Cooldown row selected");
    s.key("Right");
    check(wait_row(&s, "Cooldown", "1"), "Right steps Cooldown to 1");
    check(select_label(&s, "Delay", true), "Delay row selected");
    s.key("Right");
    check(wait_row(&s, "Delay", "1"), "Right steps Delay to 1");
    // Inclusion group and weighting.
    replace("Inclusion groups", "pack", "pack", "Inclusion groups");
    check(
        select_label(&s, "Group override", true),
        "group override row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Group override", "[x] on"),
        "Right turns Group override on",
    );
    check(
        select_label(&s, "Group weight", true),
        "group weight row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Group weight", "101"),
        "Right steps Group weight to 101",
    );
    check(
        select_label(&s, "Group scoring", true),
        "group scoring row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Group scoring", "[x] on"),
        "Right turns Group scoring on",
    );
    // Recursion toggles, triggers, character filter and budget options.
    check(
        select_label(&s, "Exclude recursion", true),
        "exclude recursion row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Exclude recursion", "[x] on"),
        "Right turns Exclude recursion on",
    );
    replace("Triggers", "normal, continue", "normal", "Triggers");
    // Character filter rejects invalid JSON in the editor, then accepts valid JSON.
    check(
        select_label(&s, "Character filter", true),
        "character filter row selected",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "filter editor")
            .is_some(),
        "Enter opens the Character filter editor",
    );
    send(&s, "i", 0.05);
    send(&s, "not-json", 0.08);
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("invalid JSON")
        }),
        "invalid Character filter JSON is refused in the editor",
    );
    s.key("Esc");
    send(&s, "0d$", 0.08);
    send(&s, "i", 0.05);
    send(&s, "{\"names\":[\"Tarpi\"]}", 0.08);
    s.key("Enter");
    check(
        wait_row(&s, "Character filter", "Tarpi"),
        "valid Character filter JSON is accepted",
    );
    check(
        select_label(&s, "Ignore budget", true),
        "ignore budget row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Ignore budget", "[x] on"),
        "Right turns Ignore budget on",
    );
    check(
        select_label(&s, "Vectorized", true),
        "vectorized row selected",
    );
    s.key("Right");
    check(
        wait_row(&s, "Vectorized", "[x] on"),
        "Right turns Vectorized on",
    );
    s.key("s");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("saved: chats use it")
        }),
        "s saves the edited lorebook",
    );
    let data: Value = serde_json::from_str(&read_file(&cfg, "lorebooks/advanced-edit.json"))
        .unwrap_or(Value::Null);
    let e = data
        .get("entries")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    check(
        e.get("keys").and_then(|v| v.as_array()).is_some_and(|a| {
            a.len() == 2 && a[0].as_str() == Some("Smith, John") && a[1].as_str() == Some("dragon")
        }),
        "quoted comma key and second key are saved as separate keys",
    );
    check(
        e.get("secondary_keys")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.len() == 2),
        "Secondary keys are saved as a two-item list",
    );
    check(
        e.get("selective").and_then(|v| v.as_bool()) == Some(true)
            && e.pointer("/extensions/selectiveLogic")
                .and_then(|v| v.as_i64())
                == Some(3),
        "Secondary logic is saved as selective every-one",
    );
    check(
        e.pointer("/extensions/probability")
            .and_then(|v| v.as_i64())
            == Some(26)
            && e.pointer("/extensions/useProbability")
                .and_then(|v| v.as_bool())
                == Some(true),
        "Probability 26 and Use probability are saved",
    );
    check(
        e.pointer("/extensions/sticky").and_then(|v| v.as_i64()) == Some(1)
            && e.pointer("/extensions/cooldown").and_then(|v| v.as_i64()) == Some(1)
            && e.pointer("/extensions/delay").and_then(|v| v.as_i64()) == Some(1),
        "Sticky, Cooldown and Delay are saved",
    );
    check(
        e.pointer("/extensions/group").and_then(|v| v.as_str()) == Some("pack"),
        "Inclusion group pack is saved",
    );
    check(
        e.pointer("/extensions/groupOverride")
            .and_then(|v| v.as_bool())
            == Some(true)
            && e.pointer("/extensions/groupWeight")
                .and_then(|v| v.as_i64())
                == Some(101)
            && e.pointer("/extensions/useGroupScoring")
                .and_then(|v| v.as_bool())
                == Some(true),
        "group override, weight 101 and scoring are saved",
    );
    check(
        e.pointer("/extensions/triggers")
            .and_then(|v| v.as_array())
            .is_some_and(|a| {
                a.len() == 2 && a[0].as_str() == Some("normal") && a[1].as_str() == Some("continue")
            }),
        "Triggers normal and continue are saved",
    );
    check(
        e.pointer("/extensions/characterFilter")
            .and_then(|v| v.get("names"))
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("Tarpi"))),
        "Character filter JSON is saved",
    );
    check(
        e.pointer("/extensions/excludeRecursion")
            .and_then(|v| v.as_bool())
            == Some(true)
            && e.pointer("/extensions/ignoreBudget")
                .and_then(|v| v.as_bool())
                == Some(true)
            && e.pointer("/extensions/vectorized")
                .and_then(|v| v.as_bool())
                == Some(true),
        "recursion exclusion, ignore budget and vectorized are saved",
    );
    s.key("q");
    s.key("q");
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat"),
        "leaving /lore returns to chat",
    );
    s.stop();
}

pub fn sc_lore_book_management() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "interactlorebooks",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let book = json!({
                "name": "Stall Lore",
                "entries": [{
                    "comment": "Broth", "enabled": true, "keys": ["noodle"],
                    "content": "BROTH-LORE", "insertion_order": 10
                }],
                "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}}
            });
            std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
            std::fs::write(
                cfg.join("lorebooks/stall.json"),
                serde_json::to_string(&book).unwrap(),
            )
            .unwrap();
            let mut card = fixture::card_json();
            card["name"] = json!("Guest");
            card["data"]["name"] = json!("Guest");
            card["data"]["first_mes"] = json!("Guest waves.");
            card["data"]["character_book"] = json!({
                "name": "Guest Lore",
                "entries": [{
                    "keys": ["guest"], "content": "GUEST-LORE-CONTENT",
                    "enabled": true, "insertion_order": 10
                }]
            });
            std::fs::write(
                cfg.join("characters/Guest.json"),
                serde_json::to_string(&card).unwrap(),
            )
            .unwrap();
        }),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/lore");
    check(
        s.wait_for("Stall Lore", "lore list"),
        "/lore lists the seeded book",
    );
    // New book form opens in INSERT; Enter creates it and opens the book.
    s.key("n");
    check(
        s.wait_for("New lorebook: name", "new book window"),
        "n opens the new lorebook name window",
    );
    send(&s, "Fresh Book", 0.08);
    s.key("Enter");
    let find_fresh = || -> Option<std::path::PathBuf> {
        std::fs::read_dir(cfg.join("lorebooks"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .as_deref()
                    == Some("Fresh Book")
            })
    };
    check(
        wait_until(Duration::from_secs(5), || find_fresh().is_some()),
        "the new lorebook file is written",
    );
    let fresh_path = find_fresh();
    check(
        s.wait_for("Fresh Book", "fresh book screen"),
        "the new book opens after creation",
    );
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Stall Lore")
        }),
        "q returns to the lorebook list",
    );
    // Select Fresh Book in the list (if not already).
    check(
        select_label(&s, "Fresh Book", false),
        "Fresh Book selected in list",
    );
    s.key("Space");
    check(
        wait_until(Duration::from_secs(5), || {
            fresh_path.as_ref().is_some_and(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| {
                        v.pointer("/extensions/tarpi/enabled")
                            .and_then(|b| b.as_bool())
                    })
                    == Some(false)
            })
        }),
        "Space switches the book off on disk",
    );
    s.key("Space");
    check(
        wait_until(Duration::from_secs(5), || {
            fresh_path.as_ref().is_some_and(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| {
                        v.pointer("/extensions/tarpi/enabled")
                            .and_then(|b| b.as_bool())
                    })
                    == Some(true)
            })
        }),
        "Space switches the book back on",
    );
    let _ = &fresh_path;
    // Duplicate book D.
    s.key("D");
    check(
        s.wait_for("Fresh Book copy", "copy listed"),
        "D creates Fresh Book copy",
    );
    let find_copy = || -> Option<std::path::PathBuf> {
        std::fs::read_dir(cfg.join("lorebooks"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .as_deref()
                    == Some("Fresh Book copy")
            })
    };
    check(
        wait_until(Duration::from_secs(5), || find_copy().is_some()),
        "the duplicated lorebook file exists",
    );
    let copy = find_copy();
    if let Some(p) = &copy {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap_or_default())
            .unwrap_or(Value::Null);
        check(
            v.pointer("/extensions/tarpi/active")
                .and_then(|b| b.as_bool())
                == Some(false)
                && v.get("entries").and_then(|e| e.as_array()).is_some(),
            "the duplicate starts inactive and keeps the entries",
        );
    }
    // Delete cancel then confirm.
    s.key("d");
    check(
        s.wait_for("Delete 'Fresh Book copy'", "delete confirm"),
        "d asks before deleting the copied book",
    );
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Delete 'Fresh Book copy'")
        }),
        "n cancels the book deletion",
    );
    check(
        copy.as_ref().is_some_and(|p| p.exists()),
        "cancel keeps the copy file",
    );
    s.key("d");
    s.wait_for("Delete 'Fresh Book copy'", "delete confirm again");
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            copy.as_ref().is_none_or(|p| !p.exists())
        }),
        "confirming deletes the copied book file",
    );
    check(
        fresh_path.as_ref().is_some_and(|p| p.exists())
            && cfg.join("lorebooks/stall.json").exists(),
        "other books remain after deleting the copy",
    );
    // Copy a character's card lorebook.
    s.key("c");
    check(
        s.wait_for("Guest", "character lorebook picker"),
        "c opens the character lorebook picker",
    );
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Guest Lore")
        }),
        "choosing Guest copies its character book into the lorebooks list",
    );
    let copied = wait_until(Duration::from_secs(5), || {
        std::fs::read_dir(cfg.join("lorebooks"))
            .map(|d| {
                d.flatten().any(|e| {
                    std::fs::read_to_string(e.path())
                        .map(|t| t.contains("GUEST-LORE-CONTENT"))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    });
    check(copied, "copied character lorebook file stores its entries");
    s.stop();
}

pub fn sc_prompt_window_navigation() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "interactpromptnav",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        60,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/prompt");
    check(
        s.wait_for("pre-prompt", "prompt opens"),
        "/prompt opens on the pre-prompt page",
    );
    check(
        s.wait_for("noodle stall", "pre content"),
        "the pre-prompt page shows the card description",
    );
    // Switch to post-prompt with key 2.
    s.key("2");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("post-prompt") && s.text().contains("Eat")
        }),
        "key 2 switches to the post-prompt page with recent history",
    );
    let post_top = s.text();
    // PgDn scrolls, PgUp scrolls back.
    s.key("PageDown");
    check(
        wait_until(Duration::from_secs(5), || s.text() != post_top),
        "PageDown scrolls the post-prompt page",
    );
    let scrolled = s.text();
    s.key("PageUp");
    check(
        wait_until(Duration::from_secs(5), || s.text() != scrolled),
        "PageUp scrolls back",
    );
    // Ctrl+D then Ctrl+U half-page moves change the view too.
    let before_half = s.text();
    s.key("Ctrl+D");
    check(
        wait_until(Duration::from_secs(5), || s.text() != before_half),
        "Ctrl+D scrolls half a page down",
    );
    let half_down = s.text();
    s.key("Ctrl+U");
    check(
        wait_until(Duration::from_secs(5), || s.text() != half_down),
        "Ctrl+U scrolls half a page up",
    );
    // End and Home jump to the ends.
    let before_end = s.text();
    s.key("End");
    check(
        wait_until(Duration::from_secs(5), || s.text() != before_end),
        "End jumps to the bottom",
    );
    let bottom = s.text();
    s.key("Home");
    check(
        wait_until(Duration::from_secs(5), || s.text() != bottom),
        "Home jumps to the top",
    );
    // Mouse wheel scrolls a text window too.
    let before_wheel = s.text();
    s.wheel(true, 50, 12, 3);
    check(
        wait_until(Duration::from_secs(5), || s.text() != before_wheel),
        "mouse wheel scrolls the prompt window",
    );
    // Page switches with Left and Right.
    s.key("Left");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("pre-prompt") && s.text().contains("noodle stall")
        }),
        "Left switches to the pre-prompt page",
    );
    s.key("Right");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("post-prompt")
        }),
        "Right switches back to the post-prompt page",
    );
    // Tab toggles page as well.
    s.key("Tab");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("pre-prompt")
        }),
        "Tab switches pages in the prompt window",
    );
    // Close with Enter; reopen and close with Esc; reopen and close with a click.
    s.key("Enter");
    check(
        s.wait_for("SEND", "closed by Enter"),
        "Enter closes the prompt window",
    );
    type_line(&s, "/prompt");
    s.wait_for("pre-prompt", "prompt reopens");
    s.key("Esc");
    check(
        s.wait_for("SEND", "closed by Esc"),
        "Esc closes the prompt window",
    );
    type_line(&s, "/prompt");
    s.wait_for("pre-prompt", "prompt reopens second time");
    s.click(50, 15);
    check(
        s.wait_for("SEND", "closed by click"),
        "a click closes the prompt window",
    );
    check(
        !mock.paths().contains(&"/completion".to_string()),
        "viewing the prompt sends no generation request",
    );
    s.stop();
}

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("interact_api_controls", sc_api_controls),
        ("interact_formatting_controls", sc_formatting_controls),
        ("interact_note_memory_pickers", sc_note_memory_pickers),
        ("interact_persona_card_forms", sc_persona_card_forms),
        ("interact_lore_controls", sc_lore_controls),
        ("interact_embedding_controls", sc_embedding_controls),
        ("interact_chat_mouse_keys", sc_chat_mouse_keys),
        (
            "interact_search_and_button_hover",
            sc_search_and_button_hover,
        ),
        (
            "interact_api_models_per_connection",
            sc_api_models_per_connection,
        ),
        ("interact_models_command", sc_models_command),
        ("interact_models_reasoning_modal", sc_models_reasoning_modal),
        ("interact_models_after_api_save", sc_models_after_api_save),
        ("interact_mouse_text_selection", sc_mouse_text_selection),
        ("interact_api_small_terminal", sc_api_small_terminal),
        ("interact_keybinds_all", sc_keybinds_all),
        ("interact_default_keybinds", sc_default_keybinds),
        (
            "interact_keybind_conflict_config",
            sc_keybind_conflict_config,
        ),
        ("interact_api_connection_crud", sc_api_connection_crud),
        ("interact_api_presets_reset", sc_api_presets_reset),
        (
            "interact_formatting_presets_tabs_undo",
            sc_formatting_presets_tabs_undo,
        ),
        ("interact_persona_crud_flow", sc_persona_crud_flow),
        (
            "interact_system_prompt_crud_flow",
            sc_system_prompt_crud_flow,
        ),
        ("interact_lore_advanced_fields", sc_lore_advanced_fields),
        ("interact_lore_book_management", sc_lore_book_management),
        (
            "interact_prompt_window_navigation",
            sc_prompt_window_navigation,
        ),
    ]
}
