//! Live scenarios dedicated to exercising the remaining interactive UI
//! surfaces for screenshots: forms, pickers, managers, asks and dialogs.

use crate::ctx::check;
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{launch_chat, make_xdg, type_line, wait_for_state, wait_until};
use crate::sess::Sess;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn source_dir(tag: &str) -> PathBuf {
    let d = fixture::root()
        .join("target/live-harness")
        .join(format!("full-{tag}-src"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn card_with_book(name: &str, greeting: &str, entries: usize) -> Value {
    let mut card = fixture::card_json();
    card["name"] = json!(name);
    card["first_mes"] = json!(greeting);
    card["data"]["name"] = json!(name);
    card["data"]["first_mes"] = json!(greeting);
    card["data"]["alternate_greetings"] = json!([]);
    let items: Vec<Value> = (0..entries)
        .map(|i| {
            json!({
                "keys": [format!("key{}", i + 1)],
                "content": format!("Lore entry {} for {}.", i + 1, name),
                "comment": format!("Entry {}", i + 1),
                "enabled": true,
            })
        })
        .collect();
    card["data"]["character_book"] = json!({ "entries": items });
    card
}

fn seed_ui_forms(cfg: &Path) {
    write(
        &cfg.join("persona/zed.yaml"),
        "name: Zed\ntitle: The Tester\ndescription: \"Zed is a professional tester.\"\nposition: 4\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
    );
    write(
        &cfg.join("system-prompt.jsonl"),
        &format!(
            "{}\n",
            json!({
                "id": "sysfull",
                "name": "SYSFULL",
                "content": "SYSFULL-CONTENT speaks like a pirate.",
                "post_history": "Stay in character.",
                "active": false
            })
        ),
    );
}

pub fn sc_ui_forms() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uiforms",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_ui_forms(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // /persona: picker, position editor, edit form and new form.
    type_line(&s, "/persona");
    check(
        s.wait_for("+ new persona", "persona picker"),
        "persona picker opens",
    );
    check(s.wait_for("Zed", "persona zed"), "seeded persona listed");
    s.key("Down");
    s.key("p");
    check(
        s.wait_for_any(&["position of", "Position"], "position editor")
            .is_some(),
        "position editor opens with depth rows",
    );
    s.capture("position-editor-depth");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("+ new persona") && s.text().contains("Zed")
        }),
        "position editor closes back to persona picker",
    );
    s.key("e");
    check(
        s.wait_for_any(&["Description", "Title"], "persona edit form")
            .is_some(),
        "persona edit form opens",
    );
    s.capture("form-persona-edit");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("+ new persona") && s.text().contains("Zed")
        }),
        "persona edit form closes back to picker",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "picker closes back to chat",
    );

    type_line(&s, "/persona");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("+ new persona") && s.text().contains("Zed")
        }),
        "persona picker reopens",
    );
    s.key("Home");
    s.key("Enter");
    check(
        s.wait_for_any(&["Description", "Title"], "new persona form")
            .is_some(),
        "new persona form opens",
    );
    s.capture("form-persona-new");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("+ new persona") && s.text().contains("Zed")
        }),
        "new persona form closes back to picker",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "persona picker closes back to chat",
    );

    // /system: new and edit forms.
    type_line(&s, "/system");
    check(
        s.wait_for("SYSFULL", "system picker"),
        "system picker opens",
    );
    s.key("Enter");
    check(
        s.wait_for_any(
            &["Post-history instructions", "System prompt"],
            "new system form",
        )
        .is_some(),
        "new system prompt form opens",
    );
    s.capture("form-system-prompt-new");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("SYSFULL")),
        "new system prompt form closes back to picker",
    );
    s.key("Down");
    s.key("e");
    check(
        s.wait_for_any(
            &["Post-history instructions", "System prompt"],
            "edit system form",
        )
        .is_some(),
        "system prompt edit form opens",
    );
    s.capture("form-system-prompt-edit");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("+ new system prompt") && s.text().contains("SYSFULL")
        }),
        "system prompt edit form closes back to picker",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "system prompt picker closes back to chat",
    );

    // /config: dirty guard before discarding.
    type_line(&s, "/config");
    check(
        s.wait_for("chars_per_token", "config form"),
        "config form opens",
    );
    s.send_settle("G", Duration::from_millis(60));
    s.send_settle("o", Duration::from_millis(60));
    s.send_settle("# ui-marker", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            s.text().contains("ui-marker")
        }),
        "config editor shows the typed marker",
    );
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(2), || s.text().contains("NORMAL")),
        "config editor returns to NORMAL mode",
    );
    s.key("Esc");
    check(
        s.wait_for("unsaved changes: Esc again discards", "config dirty guard"),
        "config dirty guard appears",
    );
    s.capture("form-config-unsaved-guard");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "discarding config returns to chat",
    );
    s.stop();
}

fn seed_ui_lore(cfg: &Path) {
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
    write(
        &cfg.join("lorebooks/stall.json"),
        &serde_json::to_string(&book).unwrap(),
    );
    // A character card with an embedded character_book for the "copy from a
    // character" picker.
    write(
        &cfg.join("characters/Guest.json"),
        &serde_json::to_string(&card_with_book("Guest", "Guest waves.", 2)).unwrap(),
    );
}

pub fn sc_ui_lore() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uilore",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_ui_lore(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // Importing a card with a lorebook raises the copy question first.
    let src = source_dir("uilore");
    let src_card = src.join("Lorelia.json");
    write(
        &src_card,
        &serde_json::to_string(&card_with_book("Lorelia", "Lorelia bows.", 1)).unwrap(),
    );
    type_line(&s, &format!("/import {}", src_card.display()));
    check(
        s.wait_for_any(
            &["comes with a lorebook", "Import it and link it"],
            "lore import ask",
        )
        .is_some(),
        "card with a lorebook asks whether to copy it",
    );
    s.capture("dialog-lorebook-import");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Send") || s.text().contains("INSERT")
        }),
        "lore import ask closes back to chat",
    );

    type_line(&s, "/lore");
    check(
        s.wait_for("Stall Lore", "lore books"),
        "lore manager lists the seeded book",
    );
    s.capture("manager-lore-books");

    // New book form (opens in INSERT to type a name; Esc twice cancels).
    s.key("n");
    check(
        s.wait_for_any(&["New lorebook: name", "New lorebook"], "new book form")
            .is_some(),
        "new lorebook form opens",
    );
    s.capture("form-lore-new-book");
    s.key("Esc");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("New lorebook: name") && s.text().contains("Stall Lore")
        }),
        "new book form closes back to the books list",
    );

    // Copy from a character's card.
    s.key("c");
    check(
        s.wait_for_any(&["Lorebook of a character", "Guest"], "chars picker")
            .is_some(),
        "character lorebook picker opens",
    );
    s.capture("modal-lore-from-character");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Lorebook of a character") && s.text().contains("Stall Lore")
        }),
        "character lorebook picker closes",
    );

    // Delete-book confirmation (cancel).
    s.key("d");
    check(
        s.wait_for("Delete 'Stall Lore' for good", "delete book confirm"),
        "deleting a lorebook asks first",
    );
    s.capture("dialog-lore-delete-book-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Delete 'Stall Lore'") && s.text().contains("Stall Lore")
        }),
        "delete-book confirmation cancels",
    );

    // Open the book.
    s.key("Enter");
    check(
        s.wait_for_any(&["Broth stirring", "SETTINGS AND ENTRIES"], "book screen")
            .is_some(),
        "lorebook screen opens",
    );
    s.capture("manager-lore-book");

    // Description text window.
    s.key("Down");
    s.key("Enter");
    check(
        s.wait_for_any(&["Ctrl+S accept", "Description"], "book description editor")
            .is_some(),
        "book description editor opens",
    );
    s.capture("form-lore-book-description");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Ctrl+S accept") && s.text().contains("Broth stirring")
        }),
        "book description editor closes",
    );

    // "On for" character toggle window: first switch "On for every chat"
    // off so the per-character list is available.
    s.key("Down"); // On for every chat
    s.key("Space");
    s.key("Down"); // On for
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter / Space switch", "On for"], "on-for toggle")
            .is_some(),
        "lorebook recipients picker opens",
    );
    s.capture("modal-lore-on-for-toggle");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Enter / Space switch") && s.text().contains("Broth stirring")
        }),
        "lorebook recipients picker closes",
    );

    // Export path window (empty path form opens in INSERT; Esc twice cancels).
    s.key("x");
    check(
        s.wait_for_any(&["Export as", "Enter write the file"], "export path window")
            .is_some(),
        "export path editor opens",
    );
    s.capture("form-lore-export-path");
    s.key("Esc");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Enter write the file") && s.text().contains("Broth stirring")
        }),
        "export path editor closes",
    );

    // Entry screen and its text window.
    s.key("End");
    s.key("Enter");
    check(
        s.wait_for_any(&["Keys", "ENTRY"], "entry screen").is_some(),
        "lore entry screen opens",
    );
    s.capture("manager-lore-entry");
    s.key("End");
    s.key("Enter");
    check(
        s.wait_for_any(&["Content", "Ctrl+S accept"], "entry content editor")
            .is_some(),
        "entry content editor opens",
    );
    s.capture("form-lore-entry-content");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Ctrl+S accept") && s.text().contains("Enter edit")
        }),
        "entry content editor closes",
    );
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Broth stirring")
        }),
        "entry screen returns to the book",
    );

    // New entry changes the book; leaving the book then asks to save/discard.
    s.key("n");
    check(
        s.wait_for_any(&["Keys", "ENTRY"], "new entry screen")
            .is_some(),
        "new entry screen opens",
    );
    s.capture("manager-lore-new-entry");
    s.key("q");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Broth stirring")
        }),
        "new entry returns to the book",
    );
    s.key("q");
    check(
        s.wait_for_any(&["Save changes?", "discard"], "leave unsaved book")
            .is_some(),
        "leaving a changed lorebook asks first",
    );
    s.capture("dialog-lore-unsaved-leave");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Save changes?") && s.text().contains("Stall Lore")
        }),
        "discarding changes returns to the books list",
    );

    // Leave /lore.
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Send") || s.text().contains("INSERT")
        }),
        "leaving /lore returns to chat",
    );
    s.stop();
}

fn seed_ui_colors(cfg: &Path) {
    let mut card = fixture::card_json();
    let desc = "Occupation: {{user}}'s coworker. *She smiles.* \"Hello {{user}}.\"";
    card["description"] = json!(desc);
    card["data"]["description"] = json!(desc);
    write(
        &cfg.join("characters/Tarpi.json"),
        &serde_json::to_string(&card).unwrap(),
    );
    let book = json!({
        "name": "Colour Lore",
        "description": "Notes about {{user}} and *the stall*, with \"quotes\".",
        "entries": [{
            "comment": "Colour entry", "enabled": true, "keys": ["noodle"],
            "content": "Occupation: {{user}}'s coworker. *Soft narration* and \"quiet speech\".",
            "insertion_order": 10, "position": "before_char",
            "extensions": {"position": 0, "depth": 4, "role": 0},
        }],
        "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
    });
    write(
        &cfg.join("lorebooks/colours.json"),
        &serde_json::to_string(&book).unwrap(),
    );
}

/// Macro and prose colours in the composer, character card and lorebook text,
/// with screenshots for visual inspection.
pub fn sc_ui_colors() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uicolors",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_ui_colors(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // Composer: macro and prose colours while typing.
    s.paste("Occupation: {{user}}'s coworker. *soft* \"talk\"");
    check(
        s.wait_for("Occupation: {{user}}", "composer colours"),
        "typed text with macro and prose is shown",
    );
    s.capture("colors-input");
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            !s.text().contains("Occupation:")
        }),
        "Ctrl+U clears the composer draft",
    );

    // /char card fields: description with macro and prose.
    type_line(&s, "/char");
    check(
        s.wait_for("Description", "card opens"),
        "/char opens the card form",
    );
    check(
        s.wait_for("Occupation: {{user}}", "card macro row"),
        "card description with macro is shown",
    );
    s.capture("colors-card");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "card form closes back to chat",
    );

    // /prompt: macros and prose in the prompt viewer too.
    type_line(&s, "/prompt");
    check(s.wait_for("pre-prompt", "prompt viewer"), "/prompt opens");
    s.capture("colors-prompt");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("Send")),
        "prompt viewer closes back to chat",
    );

    // /lore: entry detail and its text editor.
    type_line(&s, "/lore");
    check(
        s.wait_for("Colour Lore", "lore books"),
        "/lore lists the book",
    );
    s.key("Enter");
    check(s.wait_for("Colour entry", "lore book"), "lore book opens");
    s.key("End");
    s.key("Enter");
    check(
        s.wait_for("Occupation: {{user}}", "lore entry"),
        "lore entry opens with its text",
    );
    s.capture("colors-lore-entry");
    s.key("End");
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "lore editor"),
        "lore entry text editor opens",
    );
    s.capture("colors-lore-edit");
    s.key("Esc");
    s.key("Esc");
    s.key("q");
    s.stop();
}

fn seed_ui_managers(cfg: &Path) {
    write(
        &cfg.join("system-prompt.jsonl"),
        &format!(
            "{}\n",
            json!({
                "id": "sysfull",
                "name": "SYSFULL",
                "content": "SYSFULL-CONTENT.",
                "post_history": "",
                "active": false
            })
        ),
    );
}

pub fn sc_ui_managers() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uimanagers",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_ui_managers(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    // /api modal windows and confirms.
    type_line(&s, "/api");
    check(s.wait_for(" API ", "api screen"), "/api opens");
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "name editor modal"),
        "Enter on Name opens the shared text editor modal",
    );
    s.capture("form-api-edit");
    // Vim is on: Esc leaves INSERT for NORMAL, a second Esc cancels the
    // unchanged value and returns to the API screen.
    s.key("Esc");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains(" API ")),
        "api edit closes back to the API screen",
    );

    s.key("n");
    check(
        s.wait_for_any(&["New connection: kind", "llama.cpp"], "kind picker")
            .is_some(),
        "new connection kind picker opens",
    );
    s.capture("modal-api-kind-picker");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains(" API ")),
        "kind picker closes back to the API screen",
    );

    s.key("p");
    check(
        s.wait_for_any(&["Presets (sampler settings)", "Creative"], "api presets")
            .is_some(),
        "api preset picker opens",
    );
    s.capture("modal-api-preset-picker");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains(" API ")),
        "api preset picker closes back to the API screen",
    );

    s.key("R");
    check(
        s.wait_for_any(&["Reset every setting", "Reset"], "reset confirm")
            .is_some(),
        "api reset confirms",
    );
    s.capture("dialog-api-reset-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains(" API ")),
        "api reset confirm closes back to the API screen",
    );

    s.key("d");
    check(
        s.wait_for_any(&["Delete '", "Delete"], "delete confirm")
            .is_some(),
        "api delete confirms",
    );
    s.capture("dialog-api-delete-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains(" API ")),
        "api delete confirm closes back to the API screen",
    );

    s.key("a");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("will be used")
        }),
        "toggling the API active flag marks it used",
    );
    s.key("q");
    check(
        s.wait_for_any(&["Save changes?", "discard"], "quit confirm")
            .is_some(),
        "api quit with changes asks first",
    );
    s.capture("dialog-api-quit-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "discarding API changes returns to chat",
    );

    // /formatting text editor, presets and confirms.
    type_line(&s, "/formatting");
    check(
        s.wait_for("Formatting", "formatting screen"),
        "/formatting opens",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Story string", "Ctrl+S"], "formatting text window")
            .is_some(),
        "formatting text editor opens",
    );
    s.capture("form-formatting-story-string");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Formatting")
        }),
        "formatting text editor closes back to formatting manager",
    );

    s.key("p");
    check(
        s.wait_for_any(
            &["Context template", "presets", "Presets"],
            "formatting presets",
        )
        .is_some(),
        "formatting presets picker opens",
    );
    s.capture("modal-formatting-presets");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Formatting")
        }),
        "formatting presets picker closes back to manager",
    );

    s.key("R");
    check(
        s.wait_for_any(&["Reset every setting", "Reset"], "formatting reset")
            .is_some(),
        "formatting reset confirms",
    );
    s.capture("dialog-formatting-reset-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Formatting")
        }),
        "formatting reset confirm closes back to manager",
    );

    // Dirty the formatting (toggle a setting) then ask to quit.
    for _ in 0..4 {
        s.key("Down");
    }
    s.key("Space");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("unsaved")),
        "toggling a formatting setting marks the header unsaved",
    );
    s.key("q");
    check(
        s.wait_for_any(&["Save changes?", "discard"], "formatting quit confirm")
            .is_some(),
        "formatting quit with changes asks first",
    );
    s.capture("dialog-formatting-quit-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "discarding formatting changes returns to chat",
    );
    s.stop();
}

pub fn sc_ui_startup_guide() {
    let (xdg, _) = make_xdg(
        "uistartguide",
        2,
        Some(|cfg: &Path| {
            // Leave no character cards: start-up creates the default Tarpi and
            // shows the first-run guide under the picker.
            let dir = cfg.join("characters");
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }),
    );
    let s = Sess::start(&xdg, &[], (100, 30));
    check(
        s.wait_for("Tarpi", "startup tarpi"),
        "first-run startup picker shows Tarpi",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("First time here?")
        }),
        "first-run guide footer appears",
    );
    s.capture("startup-character-picker-first-run");
    s.key("Esc");
    let rc = s.wait_exit(Duration::from_secs(5));
    check(rc == Some(0), "Esc quits startup picker cleanly");
    s.stop();
}

pub fn sc_ui_startup_many_characters() {
    // 25 characters (Char01..=Char25, plus the fixture Tarpi): the startup
    // picker cannot show them all at once, so it must window/scroll, at
    // both a normal and a small terminal size.
    let (xdg, _) = make_xdg(
        "uimany",
        2,
        Some(|cfg: &Path| {
            for i in 1..=25 {
                let name = format!("Char{i:02}");
                let mut card = fixture::card_json();
                card["name"] = json!(name.clone());
                card["data"]["name"] = json!(name.clone());
                card["first_mes"] = json!(format!("{name} greets you."));
                card["data"]["first_mes"] = json!(format!("{name} greets you."));
                write(
                    &cfg.join(format!("characters/{name}.json")),
                    &serde_json::to_string(&card).unwrap(),
                );
                let lines = [
                    json!({"user_name": "User", "character_name": name, "create_date": "2026-11-01T21:12:00", "chat_metadata": {}}),
                    json!({"name": name, "is_user": false, "is_system": false, "send_date": "2026-11-01T21:12:00", "mes": format!("{name} greets you."), "extra": {}}),
                ];
                write(
                    &cfg.join(format!("chats/{name}/{name}01.jsonl")),
                    &format!(
                        "{}\n",
                        lines
                            .iter()
                            .map(|l| l.to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                );
            }
        }),
    );

    // Normal size: the picker windows the list; End jumps to the last
    // character and the window follows.
    let s = Sess::start(&xdg, &[], (100, 30));
    check(
        s.wait_for("Char01", "startup picker lists the first character"),
        "startup picker shows Char01",
    );
    check(
        s.wait_for("Char02", "second character"),
        "picker shows the following rows",
    );
    // 26 characters in a capped 12-row window: the hint row carries the
    // window indicator (1/15) so it is obvious the list continues below.
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("1/15")),
        "scroll indicator shows the first window (1/15)",
    );
    s.capture("startup-picker-many-characters");
    s.key("End");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Char25")),
        "End scrolls the picker to Char25",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("15/15")),
        "scroll indicator shows the last window (15/15)",
    );
    s.capture("startup-picker-many-characters-end");
    s.key("Esc");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Esc quits cleanly",
    );
    s.stop();

    // Small size: same list, far fewer rows per page.
    let s = Sess::start(&xdg, &[], (48, 16));
    check(
        s.wait_for("Char01", "small startup picker lists Char01"),
        "small picker shows Char01",
    );
    s.capture("startup-picker-many-characters-small");
    s.key("End");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Char25")),
        "small picker scrolls to Char25",
    );
    s.capture("startup-picker-many-characters-small-end");
    s.key("Esc");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Esc quits cleanly (small)",
    );
    s.stop();
}

fn ui_send(s: &Sess, text: &str, ms: u64) {
    s.send_settle(text, Duration::from_millis(ms));
}

fn ui_wait(s: &Sess, needle: &str, label: &str) -> bool {
    s.wait_for_timeout(needle, Duration::from_secs(10), label, true)
}

fn ui_line(s: &Sess, label: &str) -> Option<String> {
    s.text()
        .lines()
        .find(|l| l.contains(label))
        .map(|l| l.trim_end().to_string())
}

fn ui_wait_row(s: &Sess, label: &str, needle: &str) -> bool {
    wait_until(Duration::from_secs(5), || {
        s.text()
            .lines()
            .any(|l| l.contains(label) && l.contains(needle))
    })
}

fn ui_selected(s: &Sess, label: &str) -> bool {
    s.reversed_rows().iter().any(|(_, t)| t.contains(label))
}

pub fn sc_ui_api_catalog_picker() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "uiapicatalog",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/api");
    check(
        ui_wait(&s, "Connections", "api opens"),
        "/api opens the connection manager",
    );
    s.key("n");
    check(
        ui_wait(&s, "New connection: kind", "kind picker"),
        "n opens the provider catalog picker",
    );
    check(
        s.text().contains("provider catalog") && s.text().contains("Filter:"),
        "the kind picker shows its title, catalog hint and filter line",
    );
    check(
        s.text().contains("56 of 56 providers"),
        "the picker reports all 56 providers",
    );
    check(
        s.text().contains("Generic text completion")
            || s.text().contains("Generic chat completion")
            || s.text().contains("OpenAI"),
        "the grouped provider list is visible",
    );
    s.capture("api-kind-picker");
    // Filter to a provider that does not exist.
    ui_send(&s, "zzzz", 60);
    check(
        ui_wait(&s, "0 of 56 providers", "empty filter"),
        "a filter with no matches reports 0 of 56 providers",
    );
    check(
        s.text().contains("Filter: zzzz"),
        "the typed filter appears on the filter line",
    );
    s.capture("api-kind-picker-empty");
    // Enter with no matches adds nothing; it closes the picker with the
    // existing connections intact.
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("Connections") && !s.text().contains("New connection: kind")
        }),
        "Enter with no matches closes the picker without adding a connection",
    );
    check(
        !s.text().contains("BeaverNet") && s.text().contains("local"),
        "the existing connection list is unchanged after the empty pick",
    );
    // Reopen: the filter is empty again.
    s.key("n");
    check(
        ui_wait(&s, "56 of 56 providers", "picker reopened"),
        "reopening the kind picker starts with an empty filter",
    );
    // Multi-word filter narrows by category and label.
    ui_send(&s, "beaver", 60);
    check(
        ui_wait(&s, "BeaverNet", "beaver filter"),
        "typing beaver finds the BeaverNet profile",
    );
    check(
        s.text().contains("1 of 56 providers"),
        "the count narrows to one provider",
    );
    s.capture("api-kind-picker-filtered");
    s.key("Enter");
    check(
        ui_wait(&s, "new connection", "kind chosen"),
        "Enter adds the BeaverNet connection",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.text()
                .contains("new connection: set its API key and model")
        }),
        "the new catalog connection explains its address is fixed",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("beavernet") && s.text().contains("https://net.beaverai.org/v1")
        }),
        "the new connection shows its catalog name and fixed address",
    );
    check(
        ui_line(&s, "Address").is_some_and(|l| l.contains("net.beaverai.org")),
        "the Address row shows the provider URL",
    );
    check(
        ui_line(&s, "API key").is_some_and(|l| l.contains("(not set)")),
        "the API key row starts unset",
    );
    // The hosted catalog address is locked: Enter opens no editor.
    s.key("Home");
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "Address")),
        "Down selects the Address row",
    );
    s.key("Enter");
    ui_send(&s, "x", 80);
    check(
        !s.text().contains("Enter accept") && ui_wait(&s, "Address", "address locked"),
        "Enter on a hosted catalog Address opens no editor",
    );
    // Edit the API key; the raw key is masked in the list and saved only in api.yaml.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "API key")),
        "Down selects the API key row",
    );
    s.key("Enter");
    check(
        ui_wait(&s, "Enter accept", "api key editor"),
        "Enter opens the API key editor",
    );
    ui_send(&s, "sk-beaver-ui", 50);
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(3), || {
            ui_line(&s, "API key")
                .map(|l| l.contains("*") && !l.contains("sk-beaver-ui"))
                .unwrap_or(false)
        }),
        "the typed API key is masked in the API screen",
    );
    check(
        ui_wait(&s, "API key", "api key row"),
        "the API key row remains visible",
    );
    s.capture("api-catalog-connection");
    s.key("s");
    check(
        wait_until(Duration::from_secs(5), || {
            let y = std::fs::read_to_string(cfg.join("api.yaml")).unwrap_or_default();
            y.contains("kind: beavernet")
                && y.contains("name: beavernet")
                && y.contains("https://net.beaverai.org/v1")
                && y.contains("sk-beaver-ui")
        }),
        "s saves the catalog connection, URL and key to api.yaml",
    );
    // Name validation: empty or duplicate names stay in the editor with a note.
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "API key")),
        "API key row remains selected before renaming",
    );
    s.key("Home");
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "Name")),
        "Home returns to the Name row",
    );
    s.key("Enter");
    check(
        ui_wait(&s, "Enter accept", "name editor"),
        "Enter opens the Name editor",
    );
    s.key("Ctrl+U");
    s.key("Enter");
    check(
        ui_wait(&s, "name cannot be empty", "empty name error"),
        "an empty connection name is refused inside the modal",
    );
    check(
        s.text().contains("Name") && s.text().contains("name cannot be empty"),
        "the Name editor stays open after the validation error",
    );
    ui_send(&s, "BeaverTwo", 50);
    s.key("Enter");
    check(
        ui_wait_row(&s, "Name", "BeaverTwo"),
        "a new name is accepted after the error",
    );
    s.key("s");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("api.yaml"))
                .map(|y| y.contains("name: BeaverTwo") && !y.contains("name: beavernet"))
                .unwrap_or(false)
        }),
        "the renamed connection is saved to api.yaml",
    );
    s.key("q");
    check(
        ui_wait(&s, "Send", "back to chat"),
        "q returns to chat after saving",
    );
    s.stop();
}

pub fn sc_ui_help_search_and_scroll() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uihelpsearch",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    ui_send(&s, "draft-keep-me", 50);
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("draft-keep-me")
        }),
        "a draft is typed before opening help",
    );
    s.key("F1");
    check(
        ui_wait(&s, "type to search", "help opens"),
        "F1 opens the searchable help overlay",
    );
    check(
        s.text().contains("Search") && s.text().contains("Chat"),
        "help shows its Search line and grouped Chat section",
    );
    check(
        s.text().contains("continue the last reply"),
        "help lists actual key and command entries",
    );
    s.capture("help-search-full");
    // Filter to swipe-related entries.
    ui_send(&s, "swipe", 60);
    check(
        ui_wait(&s, "previous / next swipe", "help filter swipe"),
        "typing filters the help reference to swipe entries",
    );
    check(
        s.text().contains("write a new swipe"),
        "the /swipe command entry is included in the filtered results",
    );
    check(
        !s.text().contains("clear a non-empty box"),
        "unrelated help entries are hidden by the filter",
    );
    s.capture("help-search-filtered");
    // Esc with a query clears the search instead of closing help.
    s.key("Esc");
    check(
        ui_wait(&s, "continue the last reply", "esc clears query"),
        "the first Esc with a query clears the search and keeps help open",
    );
    check(
        s.text().contains("Search") && !s.text().contains("Filter: swipe"),
        "help is still open with an empty search",
    );
    // A query with no matches explains how to recover.
    ui_send(&s, "zzzznotfound", 40);
    check(
        ui_wait(
            &s,
            "no matches: press Backspace or Esc to clear the search",
            "help no matches",
        ),
        "a query with no matches shows the recovery hint",
    );
    s.capture("help-search-no-matches");
    for _ in 0..12 {
        s.key("Backspace");
    }
    check(
        ui_wait(&s, "continue the last reply", "backspace clears filter"),
        "Backspacing away the query restores the help entries",
    );
    check(
        s.text().contains("type to search") && s.text().contains("Search"),
        "help remains open after Backspace empties the query",
    );
    // Scroll: PgDn changes the view, End goes to the bottom, Home returns.
    let top = s.text();
    s.key("PageDown");
    check(
        wait_until(Duration::from_secs(3), || {
            let now = s.text();
            now != top && now.contains("scroll")
        }),
        "PageDown scrolls the help reference",
    );
    let paged = s.text();
    s.key("End");
    check(
        wait_until(Duration::from_secs(3), || s.text() != paged),
        "End jumps to the bottom of the help reference",
    );
    check(
        s.text().contains("this searchable reference")
            || s.text().contains("vector memory")
            || s.text().contains("Esc close"),
        "the bottom of help shows later sections",
    );
    s.capture("help-search-end");
    s.key("Home");
    check(
        ui_wait(&s, "continue the last reply", "home returns top"),
        "Home returns to the top of help",
    );
    let before_wheel = s.text();
    s.wheel(true, 50, 12, 3);
    check(
        wait_until(Duration::from_secs(3), || s.text() != before_wheel),
        "mouse wheel scrolls the help overlay",
    );
    // Ctrl+U with a non-empty query clears; Esc then closes.
    ui_send(&s, "vector", 40);
    check(
        ui_wait(&s, "vector memory", "help vector filter"),
        "a second search narrows to vector memory entries",
    );
    s.key("Ctrl+U");
    check(
        ui_wait(&s, "continue the last reply", "ctrl+u clears help"),
        "Ctrl+U clears the help search",
    );
    s.key("Esc");
    check(
        ui_wait(&s, "draft-keep-me", "help closed"),
        "Esc with an empty search closes help and preserves the draft",
    );
    check(
        s.text().contains("draft-keep-me") && !s.text().contains("type to search"),
        "the chat composer still holds the draft after help",
    );
    // Clicking the content closes help too; clicking the Search line does not.
    s.key("F1");
    check(
        ui_wait(&s, "type to search", "help reopens"),
        "F1 opens help again",
    );
    s.click(50, 3);
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("type to search")
        }),
        "clicking the Search line keeps help open",
    );
    s.click(50, 12);
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("type to search") && s.text().contains("draft-keep-me")
        }),
        "clicking outside the Search line closes help",
    );
    s.stop();
}

pub fn sc_ui_small_terminal_screens() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "uismallmatrix",
        Some(&mock),
        "llamacpp",
        None,
        (48, 16),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(
        ui_wait(&s, "Send", "small chat opens"),
        "the chat screen is usable at 48x16",
    );
    check(
        !s.text().contains("too small"),
        "the chat itself is above its minimum size",
    );
    // A tiny size makes the chat report too small and resizing back recovers.
    s.resize(10, 4);
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("too small")),
        "the chat reports too small below its minimum size",
    );
    s.resize(48, 16);
    check(
        ui_wait(&s, "Send", "chat recovers"),
        "resizing the chat back restores the screen",
    );
    s.capture("small-chat-48x16");

    // Each manager opens at 48x16, shows its content, degrades to too small
    // at 10x4, and recovers when resized back.
    let open_and_close = |command: &str, markers: &[&str], tag: &str| {
        type_line(&s, command);
        let shown = s.wait_for_any_timeout(markers, Duration::from_secs(10), tag);
        check(shown.is_some(), &format!("{tag} opens at 48x16"));
        check(
            !s.text().contains("too small"),
            &format!("{tag} fits at 48x16"),
        );
        s.capture(&format!("small-{tag}-48x16"));
        s.resize(10, 4);
        check(
            wait_until(Duration::from_secs(3), || s.text().contains("too small")),
            &format!("{tag} reports too small at 10x4"),
        );
        s.resize(48, 16);
        let back = s.wait_for_any_timeout(markers, Duration::from_secs(10), tag);
        check(
            back.is_some(),
            &format!("{tag} recovers when resized back to 48x16"),
        );
    };

    open_and_close("/api", &["Connections", "Name"], "api");
    s.key("q");
    check(
        ui_wait(&s, "Send", "after api"),
        "q leaves the small API manager",
    );

    open_and_close("/formatting", &["Story string"], "formatting");
    s.key("q");
    check(
        ui_wait(&s, "Send", "after formatting"),
        "q leaves the small formatting manager",
    );

    open_and_close("/presets", &["+ new preset"], "presets");
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "after presets"),
        "Esc leaves the small preset picker",
    );

    open_and_close("/lore", &["Lorebooks", "No lorebooks yet"], "lore");
    s.key("q");
    check(
        ui_wait(&s, "Send", "after lore"),
        "q leaves the small lore manager",
    );

    open_and_close("/note", &["Position", "Author's note"], "note");
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "after note"),
        "Esc leaves the small note form",
    );

    open_and_close("/memory", &["Vector memory", "Results"], "memory");
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "after memory"),
        "Esc leaves the small memory form",
    );

    open_and_close("/embedding", &["Connections", "Lorebooks"], "embedding");
    s.key("q");
    check(
        ui_wait(&s, "Send", "after embedding"),
        "q leaves the small embedding manager",
    );

    // /config is the full-screen config editor; it also handles tiny sizes.
    type_line(&s, "/config");
    check(
        ui_wait(&s, "config.yaml", "small config"),
        "/config opens its editor at 48x16",
    );
    s.capture("small-config-48x16");
    s.resize(10, 4);
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("too small")),
        "the config editor reports too small at 10x4",
    );
    s.resize(48, 16);
    check(
        ui_wait(&s, "config.yaml", "small config recovers"),
        "the config editor recovers at 48x16",
    );
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "after small config"),
        "Esc leaves the unchanged config editor",
    );
    // The small terminal still accepts normal chat input.
    type_line(&s, "still works small");
    check(
        s.alive(),
        "the app stays alive after cycling every screen at small sizes",
    );
    s.stop();
}

pub fn sc_ui_note_persona_interval() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Note reply one.".into(), "Note reply two.".into()]);
    let (s, cfg) = launch_chat(
        "uinotepersona",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            write(
                &cfg.join("persona/user.yaml"),
                "name: User\ntitle: Tester\ndescription: PERSONA_TOP_MARKER\nposition: 2\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
            );
        }),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/note");
    check(
        ui_wait(&s, "Author's note", "note opens"),
        "/note opens the author's note form",
    );
    check(
        ui_wait_row(&s, "Position", "In the chat"),
        "Position starts In the chat",
    );
    // Type the note text in the editor.
    s.key("Enter");
    check(
        ui_wait(&s, "Ctrl+S accept", "note text editor"),
        "Enter opens the note text editor",
    );
    ui_send(&s, "i", 40);
    ui_send(&s, "NOTE_ALPHA keep steady", 30);
    s.key("Ctrl+S");
    s.capture("note-persona-typed");
    check(
        ui_wait_row(&s, "Author's note", "NOTE_ALPHA"),
        "the typed note text appears in the form",
    );
    // Set Position to After the card.
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "Position")),
        "Down selects Position",
    );
    s.key("Right");
    check(
        ui_wait_row(&s, "Position", "After the card"),
        "Right steps Position to After the card",
    );
    s.key("s");
    check(
        ui_wait(&s, "author's note saved", "note saved"),
        "s saves the note settings",
    );
    s.capture("note-persona-after-card");
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "back after note"),
        "Esc returns to chat after saving",
    );
    let header = fixture::header(&cfg, "Tarpi", "Tarpi01");
    let meta = header.get("chat_metadata").cloned().unwrap_or(Value::Null);
    check(
        meta.get("note_prompt").and_then(|v| v.as_str()) == Some("NOTE_ALPHA keep steady"),
        "the note text is stored in chat metadata",
    );
    check(
        meta.get("note_position").and_then(|v| v.as_i64()) == Some(0),
        "note_position 0 (After the card) is stored",
    );
    check(
        meta.get("note_interval").and_then(|v| v.as_i64()) == Some(1),
        "note_interval defaults to 1 (every message)",
    );
    type_line(&s, "first note turn");
    check(
        ui_wait(&s, "Note reply one.", "first note reply"),
        "the first reply lands",
    );
    let p1 = mock
        .last_body()
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    check(
        p1.contains("PERSONA_TOP_MARKER"),
        "the persona placed at the top of the note reaches the prompt",
    );
    check(
        p1.contains("NOTE_ALPHA keep steady"),
        "the saved note text reaches the prompt",
    );
    let pos_persona = p1.find("PERSONA_TOP_MARKER").unwrap_or(usize::MAX);
    let pos_note = p1.find("NOTE_ALPHA keep steady").unwrap_or(usize::MAX);
    check(
        pos_persona < pos_note,
        "a persona at the top of the note is placed above the note text",
    );
    // Reopen /note, set Interval to 0 (never), save.
    type_line(&s, "/note");
    check(
        ui_wait(&s, "Author's note", "note reopens"),
        "/note reopens with saved settings",
    );
    check(
        ui_wait_row(&s, "Position", "After the card")
            && ui_wait_row(&s, "Author's note", "NOTE_ALPHA"),
        "the reopened form shows the saved Position and note text",
    );
    for _ in 0..4 {
        s.key("Down");
    }
    check(
        wait_until(Duration::from_secs(3), || ui_selected(&s, "Interval")),
        "Down four times selects Interval",
    );
    ui_send(&s, "0", 80);
    check(
        ui_wait_row(&s, "Interval", "never"),
        "typing 0 makes the Interval never",
    );
    s.key("s");
    check(
        ui_wait(&s, "interval: never", "interval saved"),
        "saving reports that the interval is never",
    );
    s.key("Esc");
    check(
        ui_wait(&s, "Send", "back after interval"),
        "Esc returns to chat after the interval edit",
    );
    let header = fixture::header(&cfg, "Tarpi", "Tarpi01");
    check(
        header
            .pointer("/chat_metadata/note_interval")
            .and_then(|v| v.as_i64())
            == Some(0),
        "note_interval 0 is stored in chat metadata",
    );
    type_line(&s, "second note turn");
    check(
        ui_wait(&s, "Note reply two.", "second note reply"),
        "the second reply lands",
    );
    let p2 = mock
        .last_body()
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    check(
        p2.contains("PERSONA_TOP_MARKER"),
        "the top-of-note persona is still sent when the interval skips the note",
    );
    check(
        !p2.contains("NOTE_ALPHA keep steady"),
        "the note text is omitted when interval is never",
    );
    check(
        p2.contains("second note turn"),
        "the second user message is in the prompt",
    );
    // The saved note text was not lost by setting the interval to 0.
    let stored = std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
    check(
        stored.contains("NOTE_ALPHA"),
        "the note text remains in the chat metadata after interval 0",
    );
    s.stop();
}

pub fn sc_ui_formatting_template_validation() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "uifmtvalidate",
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
        ui_wait(&s, "Story string", "formatting opens"),
        "/formatting opens",
    );
    check(
        ui_wait(&s, "Context template", "formatting layout"),
        "the formatting screen renders its layout",
    );
    check(
        s.text().contains("Instruct template"),
        "the Context, Instruct and Display sections are shown",
    );
    // Append an unclosed if on an unknown placeholder to the story string.
    s.key("Enter");
    check(
        ui_wait(&s, "Ctrl+S accept", "story editor"),
        "Enter opens the story string editor",
    );
    ui_send(&s, "Go", 80);
    ui_send(&s, "{{#if mystery}}oops", 40);
    s.key("Ctrl+S");
    check(
        ui_wait(&s, "saved as typed, but:", "template warning"),
        "an odd template is accepted with a warning",
    );
    check(
        s.text().contains("mystery") && s.text().contains("never filled in"),
        "the warning names the placeholder that is never filled in",
    );
    check(
        s.text().contains("1 {{#if}} is never"),
        "the warning reports the unclosed conditional",
    );
    s.capture("formatting-template-warning");
    s.key("s");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("formatting.yaml"))
                .map(|t| t.contains("{{#if mystery}}oops"))
                .unwrap_or(false)
        }),
        "s saves the template as typed despite the warning",
    );
    // Undo restores the previous valid story string.
    s.key("u");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("never closed") && !s.text().contains("saved as typed")
        }),
        "u removes the warning status by undoing the template edit",
    );
    check(
        ui_wait(&s, "Story string", "story row after undo"),
        "the formatting list remains usable after undo",
    );
    // Story string depth rejects values outside 0..=9999 and keeps the editor.
    s.key("Down");
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            ui_selected(&s, "Story string depth")
        }),
        "Down twice selects Story string depth",
    );
    s.key("Enter");
    check(
        ui_wait(&s, "Enter accept", "depth editor"),
        "Enter opens the Story string depth editor",
    );
    s.key("x");
    s.key("i");
    ui_send(&s, "10000", 40);
    s.key("Enter");
    check(
        ui_wait(&s, "whole number from 0 to 9999", "depth validation"),
        "an out-of-range depth is refused inside the editor",
    );
    check(
        s.text().contains("Story string depth") && s.text().contains("whole number from 0 to 9999"),
        "the depth editor stays open after the invalid value",
    );
    s.capture("formatting-depth-invalid");
    s.key("Esc");
    ui_send(&s, "0d$", 80);
    s.key("i");
    ui_send(&s, "5", 40);
    s.key("Enter");
    check(
        ui_wait_row(&s, "Story string depth", "5"),
        "a valid depth 5 is accepted after the error",
    );
    s.key("s");
    check(
        wait_until(Duration::from_secs(5), || {
            let y = std::fs::read_to_string(cfg.join("formatting.yaml")).unwrap_or_default();
            y.contains("story_string_depth: '5'") || y.contains("story_string_depth: 5")
        }),
        "s saves the valid depth to formatting.yaml",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("formatting.yaml"))
                .map(|y| !y.contains("{{#if mystery}}"))
                .unwrap_or(false)
        }),
        "the saved file no longer holds the undone broken template",
    );
    // Reset this row with r and verify it goes back to its default in the UI.
    s.key("r");
    check(
        ui_wait_row(&s, "Story string depth", "1"),
        "r resets Story string depth back to 1",
    );
    s.capture("formatting-depth-reset");
    s.key("s");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("formatting.yaml"))
                .map(|y| {
                    y.contains("story_string_depth: '1'") || y.contains("story_string_depth: 1")
                })
                .unwrap_or(false)
        }),
        "s saves the reset depth back to 1",
    );
    s.key("q");
    check(
        ui_wait(&s, "Send", "back after formatting"),
        "q leaves formatting",
    );
    s.stop();
}

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("ui_forms", sc_ui_forms),
        ("ui_colors", sc_ui_colors),
        ("ui_lore", sc_ui_lore),
        ("ui_managers", sc_ui_managers),
        ("ui_startup_guide", sc_ui_startup_guide),
        ("ui_startup_many_characters", sc_ui_startup_many_characters),
        ("ui_api_catalog_picker", sc_ui_api_catalog_picker),
        ("ui_help_search_scroll", sc_ui_help_search_and_scroll),
        ("ui_small_terminal_screens", sc_ui_small_terminal_screens),
        ("ui_note_persona_interval", sc_ui_note_persona_interval),
        (
            "ui_formatting_template_validation",
            sc_ui_formatting_template_validation,
        ),
    ]
}
