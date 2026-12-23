//! Live scenarios dedicated to exercising the remaining interactive UI
//! surfaces for screenshots: forms, pickers, managers, asks and dialogs.

use crate::ctx::check;
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{launch_chat, make_xdg, type_line, wait_for_state};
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
            !s.text().contains("Ctrl+S accept") && s.text().contains("Keys")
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

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("ui_forms", sc_ui_forms),
        ("ui_colors", sc_ui_colors),
        ("ui_lore", sc_ui_lore),
        ("ui_managers", sc_ui_managers),
        ("ui_startup_guide", sc_ui_startup_guide),
        ("ui_startup_many_characters", sc_ui_startup_many_characters),
    ]
}
