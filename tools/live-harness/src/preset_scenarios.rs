//! Preset-suite live scenarios, ported from `tools/preset_harness.py`.
//! Unlike the Python original (module-global session), every scenario
//! here owns its `Sess`, so they run on the same parallel pool as the
//! core scenarios.

use crate::ctx::{check, check_extra};
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{wait_for_state, wait_until};
use crate::sess::Sess;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Bundled preset fixture: checked into the harness so the preset suite
/// runs without depending on a file in the developer's Downloads folder.
fn voyage_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("Voyage-Universal-v6.0.2.json")
}

fn send(s: &Sess, text: &str, settle_secs: f64) {
    // Python settles were calibrated for a slower loop; scale them
    // down — waits poll the screen instead of sleeping blind.
    let scaled = (settle_secs * 0.18).max(0.015);
    s.send_settle(text, Duration::from_secs_f64(scaled));
}

fn type_line(s: &Sess, text: &str) {
    send(s, text, 0.35);
    send(s, "\r", 0.6);
}

fn wait_for(s: &Sess, needle: &str, label: &str) -> bool {
    s.wait_for_timeout(needle, Duration::from_secs(15), label, true)
}

fn screen_text(s: &Sess) -> String {
    s.text()
}

/// First `n` chars (byte-safe for check_extra excerpts).
fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn key_bytes(name: &str) -> String {
    // Only Ctrl+ combos are used via this helper in the preset suite.
    if let Some(rest) = name.strip_prefix("Ctrl+") {
        if rest.chars().count() == 1 {
            let c = rest.chars().next().unwrap().to_ascii_uppercase();
            return ((c as u32 & 0x1f) as u8 as char).to_string();
        }
    }
    name.to_string()
}

fn launch<F: FnOnce(&Path)>(
    tag: &str,
    kind: &str,
    port: u16,
    setup: Option<F>,
    size: (usize, usize),
) -> (Sess, PathBuf) {
    let (xdg, cfg) = fixture::make_xdg(tag, 97, setup);
    write_api_yaml(&cfg, kind, port);
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], size);
    s.wait_for_any_timeout(&["SEND", "Tarpi"], Duration::from_secs(15), "launch");
    (s, cfg)
}

fn write_api_yaml(cfg: &Path, kind: &str, port: u16) {
    let body = if kind == "llamacpp" {
        format!(
            "schema: 3\nactive: local\nconnections:\n  - name: local\n    kind: llamacpp\n    url: http://127.0.0.1:{port}\n    api_key: ''\n    params: {{}}\n"
        )
    } else {
        format!(
            "schema: 3\nactive: chatmock\nconnections:\n  - name: chatmock\n    kind: chat\n    url: http://127.0.0.1:{port}\n    api_key: sk-mock\n    params:\n      model: mock-model\n"
        )
    };
    std::fs::write(cfg.join("api.yaml"), body).unwrap();
}

fn seed_voyage(cfg: &Path) {
    std::fs::create_dir_all(cfg.join("presets")).unwrap();
    let mut data: Value =
        serde_json::from_str(&std::fs::read_to_string(voyage_file()).unwrap()).unwrap();
    if data
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
    {
        let stem = voyage_file()
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        data["name"] = json!(stem);
    }
    std::fs::write(
        cfg.join("presets/voyage-universal-v6-0-2.json"),
        serde_json::to_string(&data).unwrap(),
    )
    .unwrap();
}

fn mini_preset() -> Value {
    json!({
        "name": "MiniVoyage",
        "impersonation_prompt": "[Write your next reply from the point of view of {{user}}.]",
        "prompts": [
            {"identifier": "vars", "name": "Variables", "role": "system",
             "content": "{{ .setting_scene = 0 }}", "marker": false},
            {"identifier": "main", "name": "Main Prompt", "role": "system", "content": "", "system_prompt": true, "marker": true},
            {"identifier": "charDescription", "name": "Char Description", "marker": true},
            {"identifier": "chatHistory", "name": "Chat History", "marker": true},
            {"identifier": "jailbreak", "name": "Post-History Instructions", "role": "system", "content": "", "marker": true},
        ],
        "prompt_order": [
            {"character_id": 100001, "order": [
                {"identifier": "vars", "enabled": true},
                {"identifier": "main", "enabled": true},
                {"identifier": "charDescription", "enabled": true},
                {"identifier": "chatHistory", "enabled": true},
                {"identifier": "jailbreak", "enabled": true},
            ]}
        ],
        "extensions": {"regex_scripts": []},
    })
}

fn write_mini_preset(cfg: &Path, active: bool) {
    std::fs::create_dir_all(cfg.join("presets")).unwrap();
    std::fs::write(
        cfg.join("presets/mini.json"),
        serde_json::to_string_pretty(&mini_preset()).unwrap(),
    )
    .unwrap();
    if active {
        std::fs::write(cfg.join("presets/active"), "mini\n").unwrap();
    }
}

fn chat_lines(cfg: &Path) -> Vec<Value> {
    fixture::chat_msgs(cfg, "Tarpi", "Tarpi01")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or(Value::Null)
}

const TRACKER_REPLY: &str = "<!--\n**scene**:\n* region: Vale\n* location: The Inn\n* date: Day 1\n* time: Night\n* weather: Rain\n* npcs: Tarpi\n-->\n*She nods toward the door.* #7E8C54 \"Evening, traveler. Mind the rain.\"";

fn last_body_prompt(mock: &MockServer) -> String {
    mock.last_body()
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn sc_import() {
    let voyage = voyage_file();
    if !voyage.exists() {
        check(false, &format!("voyage file exists ({})", voyage.display()));
        return;
    }
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "import",
        "llamacpp",
        mock.port(),
        None::<fn(&Path)>,
        (100, 30),
    );
    type_line(&s, &format!("/import {}", voyage.display()));
    check(
        wait_for(&s, "preset added:", "import added"),
        "added with stem name",
    );
    let saved = cfg.join("presets/voyage-universal-v6-0-2.json");
    check(saved.exists(), "preset file saved");
    if saved.exists() {
        let data = read_json(&saved);
        check(
            data.get("prompts")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                == Some(87),
            "87 blocks preserved",
        );
        check(
            data.get("temperature").and_then(|v| v.as_f64()) == Some(1.0)
                && data.get("openai_max_tokens").and_then(|v| v.as_i64()) == Some(16384),
            "samplers preserved",
        );
        check(
            data.pointer("/extensions/regex_scripts")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                == Some(7),
            "7 regex scripts preserved",
        );
    }
    type_line(&s, &format!("/import {}", voyage.display()));
    check(
        wait_for(&s, "skipped", "import skipped"),
        "second import skipped (dedup)",
    );
    check(
        !cfg.join("presets/active").exists(),
        "import does not activate",
    );
    s.stop();
}

fn sc_picker() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "picker",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| {
            seed_voyage(cfg);
            let chat = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let lines: Vec<String> = std::fs::read_to_string(&chat)
                .unwrap()
                .lines()
                .map(|l| l.to_string())
                .collect();
            std::fs::write(&chat, format!("{}\n", lines[..3].join("\n"))).unwrap();
        }),
        (110, 48),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "preset picker"),
        "picker opens",
    );
    check(
        wait_for(&s, "Voyage-Universal", "voyage row"),
        "voyage row listed",
    );
    s.capture("picker-presets");
    send(&s, "\x1b[B", 0.35);
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "preset Voyage-Universal-v6.0.2 on", "activation status"),
        "activation status",
    );
    let api_text = if wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .map(|t| t.contains("preset_stamp:"))
            .unwrap_or(false)
    }) {
        std::fs::read_to_string(cfg.join("api.yaml")).unwrap_or_default()
    } else {
        String::new()
    };
    check(
        api_text.contains("preset_stamp: Voyage-Universal-v6.0.2"),
        "api.yaml stamped",
    );
    check(api_text.contains("temperature: 1"), "temperature applied");
    check(
        api_text.contains("n_predict: 16384"),
        "max tokens applied (cap raised)",
    );
    type_line(&s, "/prompt");
    check(
        wait_for(&s, "preset Voyage-Universal", "prompt title"),
        "/prompt names the preset",
    );
    s.capture("prompt-preset");
    send(&s, "\x1b", 0.5);
    mock.set_scripted(vec![TRACKER_REPLY.to_string()]);
    type_line(&s, "hello there");
    check(
        wait_for(&s, "Evening, traveler", "reply lands"),
        "reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_body_prompt(&mock).contains("hello there")
        }),
        "wire prompt contains the typed message",
    );
    // Tracker display transforms render on the next frames; wait for
    // the native rendering (the python version slept 0.8s here).
    check(
        wait_until(Duration::from_secs(5), || {
            let scr = screen_text(&s);
            scr.contains("Vale") && !scr.contains("**scene**")
        }),
        "native tracker rendering appears on screen",
    );
    let prompt = last_body_prompt(&mock);
    check(
        prompt.contains("Rule: reply structure"),
        "voyage rules in wire prompt",
    );
    check(!prompt.contains("{{"), "no macro residue in wire prompt");
    let i_rule = prompt.find("reply structure").unwrap_or(usize::MAX);
    let i_msg = prompt.find("User: hello there").unwrap_or(usize::MAX);
    check(
        i_rule < i_msg,
        "rules precede the user message in the prompt",
    );
    let i_hist = prompt.find("User: hello there").unwrap_or(0);
    check(
        prompt.find("internally recall").unwrap_or(0) > i_hist,
        "recall block after history",
    );
    for _ in 0..80 {
        if screen_text(&s).contains("Vale") {
            break;
        }
        send(&s, "\x1b[A", 0.12);
    }
    // Display transforms render on following frames; poll for the
    // transformed card instead of assuming the scroll settle was enough.
    check(
        wait_until(Duration::from_secs(5), || {
            let scr = screen_text(&s);
            scr.contains("Vale Day") && !scr.contains("**scene**") && !scr.contains("#7E8C54")
        }),
        "transformed tracker card renders after scrolling up",
    );
    let scr = screen_text(&s);
    check(scr.contains("Vale"), "tracker region rendered on screen");
    check_extra(
        !scr.contains("ValeDay") && scr.contains("Vale Day"),
        "inline tracker fields are spaced, not glued",
        &head_chars(&scr, 1200),
    );
    check_extra(
        !scr.contains("**scene**") && !scr.contains("<!--"),
        "raw tracker syntax hidden natively",
        &head_chars(&scr, 1200),
    );
    check_extra(
        !scr.contains("#7E8C54"),
        "dialogue hex consumed by font transform",
        &head_chars(&scr, 1200),
    );
    s.capture("chat-preset-tracker-native");
    // Stored chat keeps the raw text; poll the file for the landed reply.
    check(
        wait_until(Duration::from_secs(5), || {
            chat_lines(&cfg)
                .iter()
                .rev()
                .find(|m| m.get("is_user").and_then(|v| v.as_bool()) != Some(true))
                .and_then(|m| m.get("mes"))
                .and_then(|v| v.as_str())
                .map(|t| t.contains("#7E8C54"))
                .unwrap_or(false)
        }),
        "stored chat keeps the raw tracker text",
    );
    let msgs = chat_lines(&cfg);
    let last = msgs
        .iter()
        .rev()
        .find(|m| m.get("is_user").and_then(|v| v.as_bool()) != Some(true))
        .cloned()
        .unwrap_or(Value::Null);
    let mes = last.get("mes").and_then(|v| v.as_str()).unwrap_or("");
    check(
        mes.contains("**scene**") && mes.contains("#7E8C54"),
        "stored chat keeps the raw tracker text",
    );
    s.stop();
}

fn sc_vars() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "vars",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| {
            seed_voyage(cfg);
            std::fs::write(cfg.join("presets/active"), "voyage-universal-v6-0-2\n").unwrap();
        }),
        (100, 30),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker"),
        "preset picker opens",
    );
    send(&s, "e", 0.5);
    send(&s, "\t", 0.4);
    send(&s, "\t", 0.4);
    check(
        wait_for(&s, "setting_tracker_scene = 1", "scene var on"),
        "scene tracker starts on",
    );
    s.capture("preset-variables");
    send(&s, "\x1b[B", 0.3);
    send(&s, "\r", 0.6);
    check(
        wait_for(&s, "setting_tracker_scene = 0", "scene var off"),
        "scene tracker flipped off",
    );
    send(&s, "q", 0.4);
    send(&s, "3", 0.4);
    check(
        wait_for(&s, "setting_tracker_scene = 0", "vars via digit"),
        "digit 3 switches pages",
    );
    send(&s, "\x1b", 0.4);
    send(&s, "\x1b", 0.5);
    send(&s, "\x1b", 0.4);
    mock.set_scripted(vec!["A plain reply.".into()]);
    type_line(&s, "still there?");
    check(
        wait_for(&s, "A plain reply", "reply after toggle"),
        "reply lands after toggling the tracker off",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_body_prompt(&mock).contains("still there?")
        }),
        "wire prompt contains the follow-up message",
    );
    let prompt = last_body_prompt(&mock);
    check(
        !prompt.contains("Rule: output scene sheet"),
        "scene-sheet rule gone from prompt",
    );
    check(
        prompt.contains("Rule: reply structure"),
        "other rules still present",
    );
    let data = read_json(&cfg.join("presets/voyage-universal-v6-0-2.json"));
    let opt = data
        .get("prompts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .find(|b| b.get("name").and_then(|v| v.as_str()) == Some("⚙️ Option: Scene tracker"));
    let content = opt
        .as_ref()
        .and_then(|b| b.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    check(
        content.contains("= 0"),
        &format!("toggle persisted to the preset file ({content})"),
    );
    s.stop();
}

fn sc_blocks() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "blocks",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| {
            seed_voyage(cfg);
            std::fs::write(cfg.join("presets/active"), "voyage-universal-v6-0-2\n").unwrap();
        }),
        (100, 30),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker"),
        "preset picker opens",
    );
    send(&s, "e", 0.5);
    send(&s, "\t", 0.5);
    check(
        wait_for(&s, "2 blocks", "blocks screen"),
        "blocks screen opens",
    );
    check(
        wait_for(&s, "Point of View", "top blocks"),
        "top blocks listed",
    );
    s.capture("preset-blocks");
    send(&s, "/", 0.3);
    send(&s, "reply structure", 0.4);
    check(
        wait_for(&s, "🌿Rule: reply structure", "reply structure block"),
        "reply structure block reachable by filter",
    );
    send(&s, "\r", 0.3);
    send(&s, "/", 0.3);
    for _ in 0..15 {
        send(&s, "\x7f", 0.05);
    }
    send(&s, "scene sheet", 0.4);
    let scr = screen_text(&s);
    check(
        scr.contains("output scene sheet"),
        "filter narrows to scene blocks",
    );
    check(
        !scr.to_lowercase().contains("adult content"),
        "filter hides unrelated blocks",
    );
    s.capture("preset-blocks-filtered");
    send(&s, "\x1b", 0.3);
    send(&s, "k", 0.2);
    send(&s, " ", 0.5);
    send(&s, "q", 0.4);
    send(&s, "\x1b", 0.35);
    send(&s, "\x1b", 0.5);
    let data = read_json(&cfg.join("presets/voyage-universal-v6-0-2.json"));
    let group = data
        .get("prompt_order")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .find(|g| g.get("character_id").and_then(|v| v.as_i64()) == Some(100001));
    let order = group
        .as_ref()
        .and_then(|g| g.get("order"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    check(
        order.len() == 83,
        &format!("order intact after toggle ({})", order.len()),
    );
    let by_id: std::collections::HashMap<String, String> = data
        .get("prompts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|b| {
            Some((
                b.get("identifier")?.as_str()?.to_string(),
                b.get("name")?.as_str()?.to_string(),
            ))
        })
        .collect();
    check(
        by_id.values().any(|n| n.contains("reply structure")),
        "blocks still named",
    );
    let scene_id = data
        .get("prompts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .find(|b| b.get("name").and_then(|v| v.as_str()) == Some("🌿Rule: output scene sheet"))
        .and_then(|b| {
            b.get("identifier")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });
    let entry = scene_id.as_ref().and_then(|id| {
        order
            .iter()
            .find(|e| e.get("identifier").and_then(|v| v.as_str()) == Some(id.as_str()))
            .cloned()
    });
    check(
        entry
            .as_ref()
            .and_then(|e| e.get("enabled"))
            .and_then(|v| v.as_bool())
            == Some(false),
        "space toggled the selected block off and persisted",
    );
    s.stop();
}

fn sc_chat() {
    let mock = MockServer::start("preset-chat", 10);
    mock.set_scripted(vec!["Hello from the chat mock.".into()]);
    mock.set_reasons(vec!["pondering the rain".into()]);
    let (s, cfg) = launch(
        "chat",
        "chat",
        mock.port(),
        Some(|cfg: &Path| write_mini_preset(cfg, true)),
        (100, 30),
    );
    type_line(&s, "hi there");
    check(
        wait_for(&s, "Hello from the chat mock", "chat reply"),
        "chat reply lands",
    );
    check(
        wait_for(&s, "thinking", "reasoning shown"),
        "reasoning shown dimmed",
    );
    check(
        !screen_text(&s).contains("pondering the rain"),
        "thinking starts collapsed (default)",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after thinking reply",
    );
    s.capture("chat-thinking-collapsed");
    for (row_i, line) in screen_text(&s).lines().enumerate() {
        if line.contains("thinking") {
            send(&s, &format!("\x1b[<0;3;{}M", row_i + 1), 0.3);
            send(&s, &format!("\x1b[<0;3;{}m", row_i + 1), 0.5);
            break;
        }
    }
    check(
        wait_for(&s, "pondering the rain", "thinking expanded"),
        "clicking the header expands it",
    );
    s.capture("chat-thinking-expanded");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_lines(&cfg)
                .last()
                .and_then(|m| m.get("extra"))
                .and_then(|e| e.get("reasoning"))
                .and_then(|v| v.as_str())
                .map(|r| r.contains("pondering the rain"))
                .unwrap_or(false)
        }),
        "reasoning text persisted in the chat file",
    );
    let msgs = chat_lines(&cfg);
    let last = msgs
        .iter()
        .rev()
        .find(|m| m.get("is_user").and_then(|v| v.as_bool()) != Some(true))
        .cloned()
        .unwrap_or(Value::Null);
    check(
        last.pointer("/extra/reasoning")
            .and_then(|v| v.as_str())
            .map(|r| r.contains("pondering the rain"))
            .unwrap_or(false),
        "reasoning stored on the message",
    );
    check(
        last.get("mes").and_then(|v| v.as_str()) == Some("Hello from the chat mock."),
        "reply text clean",
    );
    let before = chat_lines(&cfg).len();
    mock.set_scripted(vec!["I should definitely answer that.".into()]);
    mock.set_reasons(vec![String::new()]);
    type_line(&s, "/impersonate");
    check(
        wait_for(
            &s,
            "I should definitely answer that",
            "impersonation arrives",
        ),
        "impersonation arrives in the box",
    );
    check(
        chat_lines(&cfg).len() == before,
        "chat file untouched by impersonate",
    );
    check(
        screen_text(&s).contains("I should definitely answer that"),
        "impersonation visible on screen",
    );
    s.capture("chat-impersonation-preset");
    let sent = mock
        .last_body()
        .get("messages")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let last_sent = sent.last().cloned().unwrap_or(Value::Null);
    check(
        last_sent.get("role").and_then(|v| v.as_str()) == Some("system")
            && last_sent
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("point of view of User"),
        "impersonation prompt sent as final system control message",
    );
    s.stop();
}

fn sc_empty_send() {
    let mock = MockServer::start("preset-chat", 10);
    mock.set_scripted(vec![
        "Empty send reply.".into(),
        "Regenerated empty reply.".into(),
        "Swiped empty reply.".into(),
    ]);
    let (s, _cfg) = launch(
        "emptysend",
        "chat",
        mock.port(),
        Some(|cfg: &Path| {
            std::fs::create_dir_all(cfg.join("presets")).unwrap();
            let mut p = mini_preset();
            p["send_if_empty"] = json!("EMPTY_SEND_CUE");
            std::fs::write(
                cfg.join("presets/mini.json"),
                serde_json::to_string_pretty(&p).unwrap(),
            )
            .unwrap();
            std::fs::write(cfg.join("presets/active"), "mini\n").unwrap();
            // Keep only the header and the character's greeting, so there is
            // no user turn before the first generated reply.
            let path = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let text = std::fs::read_to_string(&path).unwrap();
            let mut lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            lines.truncate(2);
            std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        }),
        (100, 30),
    );
    let last_is_cue = || {
        let body = mock.last_body();
        let msgs = body
            .get("messages")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        msgs.iter()
            .rev()
            .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
            .is_some_and(|m| m.get("content").and_then(|v| v.as_str()) == Some("EMPTY_SEND_CUE"))
    };

    send(&s, "\r", 0.6);
    check(
        wait_for(&s, "Empty send reply.", "empty send reply"),
        "empty send reply lands",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after empty send",
    );
    check(
        last_is_cue(),
        "empty send uses the preset Send if empty cue as the final user turn",
    );

    type_line(&s, "/regen");
    check(
        wait_for(&s, "Regenerated empty reply.", "regenerated empty reply"),
        "regenerated empty reply lands",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after regenerating",
    );
    check(
        last_is_cue(),
        "regenerate keeps the Send if empty cue when history ends on the character",
    );

    type_line(&s, "/swipe");
    check(
        wait_for(&s, "Swiped empty reply.", "swiped empty reply"),
        "swiped empty reply lands",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after swiping",
    );
    check(
        last_is_cue(),
        "swipe keeps the Send if empty cue when history ends on the character",
    );
    s.stop();
}

fn sc_think() {
    let mock = MockServer::start("preset-llamacpp", 10);
    mock.set_scripted(vec!["<think>secret plan</think>Visible answer here.".into()]);
    let (s, cfg) = launch(
        "think",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| write_mini_preset(cfg, true)),
        (100, 30),
    );
    type_line(&s, "hi");
    check(
        wait_for(&s, "Visible answer here", "visible reply"),
        "visible reply shown",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after think-tag reply",
    );
    s.capture("chat-think-stripped");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_lines(&cfg)
                .last()
                .and_then(|m| m.get("mes"))
                .and_then(|v| v.as_str())
                == Some("Visible answer here.")
        }),
        "stripped think-tag reply persisted",
    );
    let msgs = chat_lines(&cfg);
    let last = msgs
        .iter()
        .rev()
        .find(|m| m.get("is_user").and_then(|v| v.as_bool()) != Some(true))
        .cloned()
        .unwrap_or(Value::Null);
    check(
        last.get("mes").and_then(|v| v.as_str()) == Some("Visible answer here."),
        "think stripped from saved text",
    );
    check(
        last.pointer("/extra/reasoning")
            .and_then(|v| v.as_str())
            .map(|r| r.contains("secret plan"))
            .unwrap_or(false),
        "reasoning stored",
    );
    s.stop();
}

fn run_tarpi_xdg(args: &[&str], xdg: &Path) -> (i32, String, String) {
    crate::scenarios::run_cli(args, xdg)
}

fn sc_importst() {
    let mock = MockServer::start("st", 10);
    mock.set_st_preset(mini_preset());
    let xdg = fixture::root().join("target/live-harness/preset-importst");
    let _ = std::fs::remove_dir_all(&xdg);
    std::fs::create_dir_all(&xdg).unwrap();
    let (rc, out, err) = run_tarpi_xdg(
        &["import-st", &format!("http://127.0.0.1:{}", mock.port())],
        &xdg,
    );
    check(rc == 0, &format!("import-st exits 0 ({err}{out})"));
    check(
        out.contains("RP presets: 1 added"),
        "preset counted as added",
    );
    check(
        xdg.join("tarpi/presets/voyagemini.json").exists(),
        "preset file written",
    );
}

fn sc_sync() {
    let server_xdg = fixture::root().join("target/live-harness/preset-sync-server");
    let _ = std::fs::remove_dir_all(&server_xdg);
    fixture::write_fixture(&server_xdg, 97);
    let scfg = server_xdg.join("tarpi");
    std::fs::write(
        scfg.join("config.yaml"),
        "sync:\n  items: [chat, api, system, config, preset]\n  serve_trust_all: true\n",
    )
    .unwrap();
    write_mini_preset(&scfg, true);
    let port = 17878;
    let mut proc = std::process::Command::new(fixture::binary())
        .args(["serve", "--port", &port.to_string()])
        .current_dir(fixture::root())
        .env("XDG_CONFIG_HOME", &server_xdg)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn serve");
    if let Some(mut e) = proc.stderr.take() {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut b = [0u8; 4096];
            while e.read(&mut b).unwrap_or(0) > 0 {}
        });
    }
    let token = Arc::new(std::sync::Mutex::new(Option::<String>::None));
    if let Some(mut out) = proc.stdout.take() {
        let token2 = token.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            for line in BufReader::new(&mut out).lines() {
                let Ok(line) = line else { break };
                if line.contains("[no token]") {
                    *token2.lock().unwrap() = Some(String::new());
                    continue;
                }
                if let Some(pos) = line.find("token ") {
                    let tok: String = line[pos + 6..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit())
                        .collect();
                    if tok.len() >= 16 {
                        *token2.lock().unwrap() = Some(tok);
                        // Keep draining stdout: closing the pipe
                        // would EPIPE-kill the server.
                        continue;
                    }
                }
            }
        });
    }
    let got = wait_until(Duration::from_secs(20), || token.lock().unwrap().is_some());
    check(got, "serve printed its token");
    let client_xdg = fixture::root().join("target/live-harness/preset-sync-client");
    let _ = std::fs::remove_dir_all(&client_xdg);
    std::fs::create_dir_all(client_xdg.join("tarpi")).unwrap();
    std::fs::write(
        client_xdg.join("tarpi/config.yaml"),
        format!("sync:\n  serve_url: 127.0.0.1:{port}\n  serve_trust_all: true\n"),
    )
    .unwrap();
    let (rc, out, err) = run_tarpi_xdg(&["connect", "--migrate"], &client_xdg);
    check(rc == 0, &format!("connect --migrate exits 0 ({out}{err})"));
    check(
        client_xdg.join("tarpi/presets/mini.json").exists(),
        "preset file migrated",
    );
    check(
        !client_xdg.join("tarpi/presets/active").exists(),
        "active pointer NOT synced",
    );
    let _ = proc.kill();
    let _ = proc.wait();
}

fn sc_nopreset() {
    let mock = MockServer::start("preset-llamacpp", 10);
    mock.set_scripted(vec!["Classic reply.".into()]);
    let (s, _cfg) = launch(
        "nopreset",
        "llamacpp",
        mock.port(),
        None::<fn(&Path)>,
        (100, 30),
    );
    type_line(&s, "hello there");
    check(
        wait_for(&s, "Classic reply", "classic reply"),
        "classic reply lands",
    );
    let prompt = last_body_prompt(&mock);
    check(
        prompt.contains("late-night noodle stall"),
        "story string used",
    );
    check(
        !prompt.contains("Voyage") && !prompt.contains("reply structure"),
        "no preset leakage",
    );
    s.stop();
}

fn sc_lint() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, _cfg) = launch(
        "lint",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| {
            seed_voyage(cfg);
            std::fs::write(cfg.join("presets/active"), "voyage-universal-v6-0-2\n").unwrap();
        }),
        (100, 30),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker"),
        "preset picker opens",
    );
    send(&s, "e", 0.5);
    send(&s, "\t\t\t", 0.8);
    check(wait_for(&s, "lint (2)", "lint screen"), "lint screen opens");
    check(
        wait_for(&s, "stay inactive", "lint note"),
        "order lint note shown",
    );
    s.capture("preset-lint");
    s.stop();
}

fn sc_manage() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "manage",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| write_mini_preset(cfg, true)),
        (100, 30),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker"),
        "preset picker opens",
    );
    send(&s, "d", 0.5);
    check(
        wait_for(&s, "Delete 'MiniVoyage'? y = yes", "delete confirm"),
        "delete asks first",
    );
    s.capture("picker-presets-delete-confirm");
    send(&s, "y", 0.5);
    check(
        wait_for(&s, "in use", "delete refused"),
        "deleting active preset refused with note",
    );
    s.capture("picker-presets-in-use-note");
    send(&s, "e", 0.6);
    check(
        wait_for(&s, "Apply samplers on activation", "preset form"),
        "preset form opens",
    );
    s.capture("form-preset");
    // The form page lists the fields like `/lore`; Enter opens the Name
    // text window (one line: Enter accepts).
    send(&s, "\r", 0.35);
    check(
        screen_text(&s).contains("Enter accept"),
        "name editor opens",
    );
    // The shared text editor opens in NORMAL mode when vim modes are on.
    for _ in 0..12 {
        send(&s, "x", 0.08);
    }
    send(&s, "\r", 0.3);
    send(&s, &key_bytes("Ctrl+S"), 0.6);
    check(
        wait_for(&s, "give the preset a name", "name validation"),
        "empty name refused, editor stays open",
    );
    s.capture("form-preset-validation");
    send(&s, "\r", 0.3);
    send(&s, "MiniVoyage", 0.4);
    send(&s, "\r", 0.3);
    // Click the Continue postfix field rather than counting Down presses.
    let mut field_row = None;
    for _ in 0..20 {
        let text = screen_text(&s);
        if let Some(r) = text.lines().position(|l| l.contains("Continue postfix")) {
            field_row = Some(r);
            break;
        }
        s.wheel(true, 50, 15, 1);
    }
    check(field_row.is_some(), "continue postfix field visible");
    if let Some(r) = field_row {
        let y = r as u16 + 1;
        s.send_settle(&format!("\x1b[<0;20;{y}M"), Duration::from_millis(60));
        s.send_settle(&format!("\x1b[<0;20;{y}m"), Duration::from_millis(60));
    }
    send(&s, "\r", 0.3);
    check(
        screen_text(&s).contains("Ctrl+S accept"),
        "continue postfix editor opens",
    );
    send(&s, "i", 0.2);
    send(&s, ">>>", 0.3);
    send(&s, &key_bytes("Ctrl+S"), 0.4);
    send(&s, &key_bytes("Ctrl+S"), 0.7);
    let saved = wait_until(Duration::from_secs(5), || {
        read_json(&cfg.join("presets/mini.json"))
            .get("continue_postfix")
            .and_then(|v| v.as_str())
            .map(|v| v.contains(">>>"))
            .unwrap_or(false)
    });

    check(saved, "form save persisted continue_postfix");
    send(&s, "\x1b", 0.5);
    check(
        wait_for(&s, "+ new preset", "back to picker"),
        "form closes back to picker",
    );
    send(&s, "\x1b[A", 0.3);
    send(&s, "\r", 0.7);
    check(
        wait_for(&s, "preset none on", "none activated"),
        "none row activates the built-in preset",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("presets/active"))
            .map(|t| t.trim() == "none")
            .unwrap_or(false)
    });
    check(ok, "active pointer is the built-in none");
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker for import"),
        "preset picker reopens for import",
    );
    send(&s, "\x1b", 0.4);
    type_line(
        &s,
        &format!("/import {}", cfg.join("presets/mini.json").display()),
    );
    check(
        wait_for(&s, "skipped", "import skipped"),
        "import command dedups",
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker again"),
        "preset picker reopens before deleting",
    );
    send(&s, "\x1b[B", 0.3);
    send(&s, "d", 0.4);
    send(&s, "y", 0.7);
    let ok = wait_until(Duration::from_secs(15), || {
        !screen_text(&s).contains("MiniVoyage")
    });
    check(ok, "deleted preset leaves the picker");
    check(
        !cfg.join("presets/mini.json").exists(),
        "preset file deleted",
    );
    s.stop();
}

fn sc_blocksedit() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "blocksedit",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| write_mini_preset(cfg, true)),
        (100, 30),
    );
    type_line(&s, "/presets");
    check(
        wait_for(&s, "+ new preset", "picker"),
        "preset picker opens",
    );
    send(&s, "e", 0.5);
    send(&s, "\t", 0.5);
    check(
        wait_for(&s, "2 blocks", "blocks screen"),
        "blocks screen opens",
    );
    send(&s, "\r", 0.6);
    check(
        wait_for(&s, "preset block", "block form"),
        "block page opens",
    );
    s.capture("form-preset-block");
    send(&s, "\x1b", 0.5);
    check(
        wait_for(&s, "2 blocks", "back to blocks"),
        "cancel returns to blocks",
    );
    send(&s, "a", 0.6);
    check(
        wait_for(&s, "preset block", "new block form"),
        "add opens the block page",
    );
    send(&s, "\x1b[B", 0.3);
    send(&s, "\r", 0.3);
    check(
        screen_text(&s).contains("Ctrl+S accept"),
        "block content editor opens",
    );
    send(&s, "i", 0.2);
    send(&s, "BE CALM NOW", 0.4);
    s.capture("form-preset-block-new");
    send(&s, &key_bytes("Ctrl+S"), 0.4);
    send(&s, &key_bytes("Ctrl+S"), 0.7);
    send(&s, "\x1b", 0.5);
    check(
        wait_for(&s, "2 blocks", "blocks after add"),
        "back to blocks after save",
    );
    let data = read_json(&cfg.join("presets/mini.json"));
    check(
        data.get("prompts")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter().any(|b| {
                    b.get("name").and_then(|v| v.as_str()) == Some("New rule")
                        && b.get("content").and_then(|v| v.as_str()) == Some("BE CALM NOW")
                })
            })
            .unwrap_or(false),
        "new block content persisted",
    );
    send(&s, "/", 0.3);
    send(&s, "New rule", 0.4);
    check(
        wait_for(&s, "New rule", "new block listed"),
        "new block listed",
    );
    send(&s, "\r", 0.3);
    send(&s, "\x1b[1;5A", 0.4);
    check(
        screen_text(&s).contains("2 blocks"),
        "reorder keeps the screen sane",
    );
    send(&s, "d", 0.5);
    check(
        wait_for(&s, "delete block", "delete confirm"),
        "delete asks first",
    );
    s.capture("preset-block-delete-confirm");
    send(&s, "y", 0.6);
    check(
        wait_for(&s, "no blocks match", "block gone"),
        "block deleted under the filter",
    );
    let data = read_json(&cfg.join("presets/mini.json"));
    let any_new = data
        .get("prompts")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .any(|b| b.get("name").and_then(|v| v.as_str()) == Some("New rule"))
        })
        .unwrap_or(false);
    check(!any_new, "deletion persisted to disk");
    send(&s, "q", 0.4);
    send(&s, "\x1b", 0.35);
    send(&s, "\x1b", 0.5);
    s.stop();
}

fn sc_raw() {
    let mock = MockServer::start("preset-llamacpp", 10);
    mock.set_scripted(vec![TRACKER_REPLY.to_string()]);
    let (s, _cfg) = launch(
        "raw",
        "llamacpp",
        mock.port(),
        Some(|cfg: &Path| {
            let mut preset = mini_preset();
            if voyage_file().exists() {
                let real: Value =
                    serde_json::from_str(&std::fs::read_to_string(voyage_file()).unwrap()).unwrap();
                let keep = [
                    "Voyage - Header",
                    "Voyage - Dialogue Colour",
                    "Voyage - Stylesheet",
                ];
                let scripts: Vec<Value> = real
                    .pointer("/extensions/regex_scripts")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|sc| {
                        keep.contains(&sc.get("scriptName").and_then(|v| v.as_str()).unwrap_or(""))
                    })
                    .collect();
                preset["extensions"]["regex_scripts"] = json!(scripts);
            }
            std::fs::create_dir_all(cfg.join("presets")).unwrap();
            std::fs::write(
                cfg.join("presets/mini.json"),
                serde_json::to_string(&preset).unwrap(),
            )
            .unwrap();
            std::fs::write(cfg.join("presets/active"), "mini\n").unwrap();
            std::fs::write(
                cfg.join("formatting.yaml"),
                "display:\n  preset_display: raw\n",
            )
            .unwrap();
            let chat = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let lines: Vec<String> = std::fs::read_to_string(&chat)
                .unwrap()
                .lines()
                .map(|l| l.to_string())
                .collect();
            std::fs::write(&chat, format!("{}\n", lines[..3].join("\n"))).unwrap();
        }),
        (110, 48),
    );
    type_line(&s, "hello there");
    check(
        wait_for(&s, "Evening, traveler", "reply lands"),
        "reply lands",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let scr = screen_text(&s);
            scr.contains("<!--") && scr.contains("region: Vale")
        }),
        "raw mode shows the tracker syntax before the check",
    );
    let scr = screen_text(&s);
    check(
        scr.contains("<!--") && scr.contains("region: Vale"),
        "raw mode shows the tracker syntax",
    );
    check(scr.contains("#7E8C54"), "raw mode shows the dialogue hex");
    s.capture("chat-preset-raw");
    s.stop();
}

fn sc_presetimport() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let home_dir = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("tarpi-preset-live-test");
    let _ = std::fs::remove_dir_all(&home_dir);
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::write(
        home_dir.join("MyPreset.json"),
        serde_json::to_string(&mini_preset()).unwrap(),
    )
    .unwrap();
    let (s, cfg) = launch(
        "presetimport",
        "llamacpp",
        mock.port(),
        None::<fn(&Path)>,
        (100, 30),
    );
    for ch in "/import ~/tarpi-preset-live-test".chars() {
        send(&s, &ch.to_string(), 0.03);
    }
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            screen_text(&s).contains("/import ~/tarpi-preset-live-test")
        }),
        "typed import path is shown in the composer",
    );
    send(&s, "\t", 0.7);
    check(
        wait_for(&s, "/import ~/tarpi-preset-live-test/", "folder filled"),
        "Tab fills the ~/ folder into the box",
    );
    send(&s, "\r", 0.7);
    check(
        wait_for(&s, "MyPreset.json", "file listed"),
        "menu lists the preset file inside",
    );
    s.capture("menu-import-path-preset");
    send(&s, "\t", 0.7);
    let scr = screen_text(&s);
    check(
        scr.contains("/import ~/tarpi-preset-live-test/MyPreset.json"),
        "filled path keeps ~/ and the /import command",
    );
    send(&s, "\r", 1.0);
    check(
        wait_for(&s, "preset added: MiniVoyage", "imported via menu"),
        "Enter imports the filled path",
    );
    check(
        cfg.join("presets/minivoyage.json").exists(),
        "preset landed in ~/.config/tarpi/presets",
    );
    s.stop();
    let _ = std::fs::remove_dir_all(&home_dir);
}

fn click_screen_row(s: &Sess, substr: &str, col: u16) -> bool {
    for (row_i, line) in screen_text(s).lines().enumerate() {
        if line.contains(substr) {
            send(s, &format!("\x1b[<0;{col};{}M", row_i + 1), 0.25);
            send(s, &format!("\x1b[<0;{col};{}m", row_i + 1), 0.5);
            return true;
        }
    }
    false
}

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

fn sc_editmode() {
    let mock = MockServer::start("preset-llamacpp", 10);
    let (s, cfg) = launch(
        "editmode",
        "llamacpp",
        mock.port(),
        None::<fn(&Path)>,
        (100, 30),
    );
    check(
        click_screen_row(&s, "i did forget to eat", 5),
        "clicked the last message",
    );
    let loaded = wait_for_state(&s, Duration::from_secs(5), || {
        input_box_text(&screen_text(&s)).contains("i did forget to eat")
    });
    check(
        loaded,
        "clicking any message loads it into the box for editing",
    );
    s.capture("chat-editing-message-preset");
    let scr = screen_text(&s);
    check(
        input_box_text(&scr).contains("i did forget to eat"),
        "message loaded into the box for editing",
    );
    send(&s, "!", 0.3);
    send(&s, "\r", 0.8);
    let ok = wait_until(Duration::from_secs(5), || {
        chat_lines(&cfg)
            .iter()
            .rev()
            .find(|m| m.get("is_user").and_then(|v| v.as_bool()) == Some(true))
            .and_then(|m| m.get("mes"))
            .and_then(|v| v.as_str())
            .map(|t| t.ends_with('!'))
            .unwrap_or(false)
    });
    check(ok, "edit saved to the chat");
    s.stop();
}

fn sc_thinkstream() {
    let mock = MockServer::start("preset-chat", 250);
    mock.set_scripted(vec!["Slow hello.".into()]);
    mock.set_reasons(vec!["pondering slowly".into()]);
    let (s, cfg) = launch(
        "thinkstream",
        "chat",
        mock.port(),
        Some(|cfg: &Path| write_mini_preset(cfg, true)),
        (100, 30),
    );
    type_line(&s, "hi there");
    check(
        wait_for(&s, "thinking", "thinking header mid-stream"),
        "thinking header appears while streaming",
    );
    check(
        !screen_text(&s).contains("pondering slowly"),
        "collapsed by default mid-stream",
    );
    s.capture("chat-thinking-streaming");
    for (row_i, line) in screen_text(&s).lines().enumerate() {
        if line.contains("thinking") {
            send(&s, &format!("\x1b[<0;3;{}M", row_i + 1), 0.25);
            send(&s, &format!("\x1b[<0;3;{}m", row_i + 1), 0.5);
            break;
        }
    }
    check(
        s.wait_for_timeout(
            "pondering slowly",
            Duration::from_secs(10),
            "expanded mid-stream",
            true,
        ),
        "click expands it mid-stream",
    );
    s.capture("chat-thinking-streaming-expanded");
    check(
        wait_for(&s, "Slow hello", "reply completes"),
        "reply completes",
    );
    check(
        screen_text(&s).contains("pondering slowly"),
        "expanded state sticks after landing",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            screen_text(&s).contains("Send")
        }),
        "chat returns to Send after the slow stream",
    );
    s.capture("chat-thinking-expanded-final");
    let ok = wait_until(Duration::from_secs(5), || {
        chat_lines(&cfg)
            .last()
            .and_then(|m| m.pointer("/extra/reasoning"))
            .and_then(|v| v.as_str())
            .map(|r| r.contains("pondering slowly"))
            .unwrap_or(false)
    });
    check(ok, "reasoning stored");
    s.stop();
}

fn sc_apimodel() {
    let mock = MockServer::start("preset-chat", 10);
    let (s, cfg) = launch(
        "apimodel",
        "chat",
        mock.port(),
        None::<fn(&Path)>,
        (100, 30),
    );
    fn goto_model_row(s: &Sess) {
        send(s, "\x1b[6~\x1b[6~\x1b[6~", 0.5);
        send(s, "\x1b[A\x1b[A\x1b[A", 0.4);
    }
    type_line(&s, "/api");
    check(
        wait_for(&s, "Connections", "api screen"),
        "api screen opens",
    );
    goto_model_row(&s);
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "alpha-7b", "model list"),
        "server model list loads",
    );
    s.capture("manager-api-model-picker");
    send(&s, "beta", 0.4);
    check(
        wait_for(&s, "beta-chat", "beta match"),
        "filter narrows to beta-chat",
    );
    s.capture("manager-api-model-picker-filtered");
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "model set to beta-chat", "beta picked"),
        "beta-chat picked",
    );
    send(&s, "s", 0.8);
    let saved = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .unwrap_or_default()
            .contains("beta-chat")
    });
    check(saved, "picked model saved to api.yaml");
    send(&s, "\x1b[B", 0.4);
    check(
        wait_for(&s, "‹ default ›", "effort default"),
        "effort defaults to unset (shown as default)",
    );
    send(&s, "\x1b[C", 0.4);
    check(wait_for(&s, "‹ low ›", "effort low"), "effort steps to low");
    send(&s, "\x1b[C", 0.4);
    check(
        wait_for(&s, "‹ medium ›", "effort medium"),
        "effort steps to medium",
    );
    send(&s, "\r", 0.5);
    send(&s, "\x15", 0.3);
    send(&s, "turbo", 0.4);
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "‹ turbo ›", "effort typed"),
        "typed custom effort shown",
    );
    send(&s, "\x1b[D", 0.3);
    check(
        wait_for(&s, "‹ high ›", "effort high"),
        "effort steps back to high",
    );
    send(&s, "\x1b[D\x1b[D", 0.3);
    send(&s, "s", 0.8);
    let saved_yaml = wait_until(Duration::from_secs(5), || {
        let y = std::fs::read_to_string(cfg.join("api.yaml")).unwrap_or_default();
        y.contains("reasoning_effort") && y.contains("low")
    });
    check(saved_yaml, "effort saved to api.yaml");
    goto_model_row(&s);
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "alpha-7b", "model list again"),
        "list loads again",
    );
    send(&s, "typed-9", 0.4);
    send(&s, "\r", 0.8);
    check(
        wait_for(&s, "model set to typed-9", "typed picked"),
        "typed model picked",
    );
    send(&s, "s", 0.8);
    let saved = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .unwrap_or_default()
            .contains("typed-9")
    });
    check(saved, "typed model saved to api.yaml");
    send(&s, "q", 0.5);
    s.stop();
}

fn seed_character_order(cfg: &Path) {
    let card_path = cfg.join("characters/Tarpi.json");
    let mut card = read_json(&card_path);
    card["data"]["extensions"]["tarpi_character_id"] = json!(7);
    std::fs::write(&card_path, serde_json::to_string_pretty(&card).unwrap()).unwrap();
    let preset = json!({
        "name": "CharOrder",
        "prompts": [
            {"identifier": "main", "name": "Main", "role": "system", "content": "", "system_prompt": true, "marker": true},
            {"identifier": "worldInfoBefore", "name": "WI before", "marker": true},
            {"identifier": "charDescription", "name": "Char description", "marker": true},
            {"identifier": "global-rule", "name": "Global rule", "role": "system", "content": "GLOBAL_ORDER_ONLY", "marker": false},
            {"identifier": "char-rule", "name": "Char rule", "role": "system", "content": "CHARACTER_ORDER_ONLY", "marker": false},
            {"identifier": "chatHistory", "name": "History", "marker": true},
            {"identifier": "jailbreak", "name": "Post history", "role": "system", "content": "POST_RULE", "marker": true}
        ],
        "prompt_order": [
            {"character_id": 100001, "order": [
                {"identifier": "main", "enabled": true},
                {"identifier": "worldInfoBefore", "enabled": true},
                {"identifier": "charDescription", "enabled": true},
                {"identifier": "global-rule", "enabled": true},
                {"identifier": "chatHistory", "enabled": true},
                {"identifier": "jailbreak", "enabled": true}
            ]},
            {"character_id": 7, "order": [
                {"identifier": "main", "enabled": true},
                {"identifier": "worldInfoBefore", "enabled": true},
                {"identifier": "charDescription", "enabled": true},
                {"identifier": "char-rule", "enabled": true},
                {"identifier": "chatHistory", "enabled": true},
                {"identifier": "jailbreak", "enabled": true}
            ]}
        ],
        "extensions": {"regex_scripts": []}
    });
    std::fs::create_dir_all(cfg.join("presets")).unwrap();
    std::fs::write(
        cfg.join("presets/charorder.json"),
        serde_json::to_string_pretty(&preset).unwrap(),
    )
    .unwrap();
    std::fs::write(cfg.join("presets/active"), "charorder\n").unwrap();
}

fn sc_character_order() {
    let mock = MockServer::start("preset-llamacpp", 10);
    mock.set_scripted(vec!["Character order reply.".into()]);
    let (s, _cfg) = launch(
        "charorder",
        "llamacpp",
        mock.port(),
        Some(seed_character_order),
        (100, 30),
    );
    type_line(&s, "hello per character order");
    check(
        wait_for(&s, "Character order reply", "character order reply"),
        "reply lands with per-character prompt order",
    );
    let prompt = last_body_prompt(&mock);
    check(
        prompt.contains("CHARACTER_ORDER_ONLY"),
        "the character's prompt_order group supplies its block",
    );
    check(
        !prompt.contains("GLOBAL_ORDER_ONLY"),
        "the global group's block is replaced by the character group",
    );
    check(
        prompt.contains("POST_RULE") && prompt.contains("late-night noodle stall"),
        "shared blocks and card fields stay in the selected order",
    );
    s.stop();
}

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("preset:apimodel", sc_apimodel),
        ("preset:import", sc_import),
        ("preset:picker", sc_picker),
        ("preset:vars", sc_vars),
        ("preset:blocks", sc_blocks),
        ("preset:chat", sc_chat),
        ("preset:character_order", sc_character_order),
        ("preset:empty_send", sc_empty_send),
        ("preset:think", sc_think),
        ("preset:importst", sc_importst),
        ("preset:sync", sc_sync),
        ("preset:nopreset", sc_nopreset),
        ("preset:lint", sc_lint),
        ("preset:manage", sc_manage),
        ("preset:blocksedit", sc_blocksedit),
        ("preset:raw", sc_raw),
        ("preset:presetimport", sc_presetimport),
        ("preset:editmode", sc_editmode),
        ("preset:thinkstream", sc_thinkstream),
    ]
}
