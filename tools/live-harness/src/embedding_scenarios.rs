//! Live scenarios for the connection-based embedding manager, Local
//! Model2Vec embeddings, legacy config migration and the `tarpi m2v convert`
//! subcommand.

use crate::ctx::check;
use crate::mock::MockServer;
use crate::scenarios::{launch_chat, run_cli, type_line, wait_until};
use crate::sess::Sess;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

fn send(s: &Sess, text: &str, settle: f64) {
    let ms = (settle * 1000.0).max(10.0) as u64;
    s.send_settle(text, Duration::from_millis(ms));
}

fn line_containing(s: &Sess, needle: &str) -> Option<String> {
    s.text()
        .lines()
        .find(|l| l.contains(needle))
        .map(|l| l.trim_end().to_string())
}

fn has_connection_row(s: &Sess, name: &str) -> bool {
    // Wide terminals put the form beside the connections column, so a
    // connection row's line continues into the right column: match the
    // name at the line start, followed by the column padding (two+
    // spaces) or the line end — `API` must not match the `API 2` row.
    s.text().lines().any(|l| {
        let t = l.trim();
        let t = t.strip_prefix("* ").map(str::trim_start).unwrap_or(t);
        t == name
            || t.strip_prefix(name)
                .is_some_and(|rest| rest.starts_with("  "))
    })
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

/// Walk the focused area from its top (Home, then Down) until `label`
/// is selected; the walk clamps at the area's end.
fn walk_area(s: &Sess, label: &str) -> bool {
    s.key("Home");
    if !wait_until(Duration::from_millis(400), || selected_line(s).is_some()) {
        return has_selected(s, label);
    }
    for _ in 0..80 {
        if has_selected(s, label) {
            return true;
        }
        let before = selected_line(s);
        s.key("Down");
        let moved = wait_until(Duration::from_millis(400), || selected_line(s) != before);
        if !moved {
            return has_selected(s, label);
        }
    }
    has_selected(s, label)
}

fn select_label(s: &Sess, label: &str, _down: bool) -> bool {
    if has_selected(s, label) {
        return true;
    }
    // Arrows stay inside the focused area now (Tab crosses), so try
    // the current area first, then Tab into the other area and retry.
    if walk_area(s, label) {
        return true;
    }
    s.key("Tab");
    walk_area(s, label)
}

fn select_connection_row(s: &Sess, name: &str) -> bool {
    let on_row = |s: &Sess| {
        selected_line(s)
            .is_some_and(|l| l.contains(name) && !l.contains('\u{2039}') && !l.contains("+ new"))
    };
    if on_row(s) {
        return true;
    }
    // Home goes to the top of the focused area: if that is the first
    // form field, Tab crosses into the Connections list first.
    s.key("Home");
    if !wait_until(Duration::from_millis(400), || selected_line(s).is_some()) {
        return false;
    }
    if selected_line(s).is_some_and(|l| l.contains("Enabled")) {
        s.key("Tab");
        s.key("Home");
        if !wait_until(Duration::from_millis(400), || selected_line(s).is_some()) {
            return false;
        }
    }
    for _ in 0..32 {
        if on_row(s) {
            return true;
        }
        let before = selected_line(s);
        s.key("Down");
        if !wait_until(Duration::from_millis(400), || selected_line(s) != before) {
            return on_row(s);
        }
    }
    on_row(s)
}

fn wait_row(s: &Sess, label: &str, needle: &str) -> bool {
    wait_until(Duration::from_secs(5), || {
        line_containing(s, label)
            .map(|l| l.contains(needle))
            .unwrap_or(false)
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

fn live_features() -> String {
    std::env::var("TARPI_LIVE_FEATURES")
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn feature_enabled(name: &str) -> bool {
    live_features()
        .split([',', ' ', '+'])
        .any(|f| f.trim() == name)
}

fn onnx_kind_enabled() -> bool {
    feature_enabled("tract") || feature_enabled("onnx")
}

/// Write a tiny valid 256-d `.m2v` fixture. Topic words are on separate axes:
/// "dragon", "silver", "accordion" on axis 0; "noodle", "rain" on axis 1;
/// "sister" on axis 2.
pub fn write_topic_m2v(path: &Path) {
    use m2v_format_shim::*;
    let vocab = [
        "dragon",
        "silver",
        "accordion",
        "noodle",
        "rain",
        "sister",
        "tarpi",
        "user",
        "hello",
        "world",
        "semantic",
        "local",
        "memory",
    ];
    let dims = 256usize;
    let vocab_size = vocab.len();
    let table_cap = (vocab_size * 2).next_power_of_two();
    let mut strings = Vec::new();
    let mut slots = vec![
        VocabSlot {
            hash: 0,
            str_offset: 0,
            str_len: 0,
            token_id: 0
        };
        table_cap
    ];
    let mask = table_cap - 1;
    for (tid, tok) in vocab.iter().enumerate() {
        let off = strings.len() as u32;
        strings.extend_from_slice(tok.as_bytes());
        let hash = fnv1a_64(tok.as_bytes());
        let mut i = (hash as usize) & mask;
        while slots[i].hash != 0 {
            i = (i + 1) & mask;
        }
        slots[i] = VocabSlot {
            hash,
            str_offset: off,
            str_len: tok.len() as u16,
            token_id: tid as u16,
        };
    }
    let vocab_offset = 64u64;
    let strings_offset = vocab_offset + (table_cap * 16) as u64;
    let scales_offset = (strings_offset + strings.len() as u64 + 3) & !3;
    let weights_offset = (scales_offset + (vocab_size * 4) as u64 + 31) & !31;
    let mut buf = vec![0u8; weights_offset as usize + vocab_size * dims];
    for (i, slot) in slots.iter().enumerate() {
        let off = 64 + i * 16;
        buf[off..off + 8].copy_from_slice(&slot.hash.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&slot.str_offset.to_le_bytes());
        buf[off + 12..off + 14].copy_from_slice(&slot.str_len.to_le_bytes());
        buf[off + 14..off + 16].copy_from_slice(&slot.token_id.to_le_bytes());
    }
    buf[strings_offset as usize..strings_offset as usize + strings.len()].copy_from_slice(&strings);
    for i in 0..vocab_size {
        buf[scales_offset as usize + i * 4..scales_offset as usize + i * 4 + 4]
            .copy_from_slice(&(1.0f32 / 127.0).to_le_bytes());
        let axis = match vocab[i] {
            "dragon" | "silver" | "accordion" => 0usize,
            "noodle" | "rain" => 1,
            "sister" => 2,
            _other => 3 + (i % 4),
        };
        if axis < dims {
            let off = weights_offset as usize + i * dims + axis;
            buf[off] = 127u8;
        }
    }
    let flags = 0x02u16 | 0x04u16; // lowercase | wordpiece
    let crc = crc32_shim(&buf[64..]);
    let mut hdr = Vec::with_capacity(64);
    hdr.extend_from_slice(b"M2V_DATA");
    hdr.extend_from_slice(&1u16.to_le_bytes());
    hdr.extend_from_slice(&flags.to_le_bytes());
    hdr.extend_from_slice(&(dims as u32).to_le_bytes());
    hdr.extend_from_slice(&(vocab_size as u32).to_le_bytes());
    hdr.extend_from_slice(&(table_cap as u32).to_le_bytes());
    hdr.extend_from_slice(&u32::MAX.to_le_bytes());
    hdr.extend_from_slice(&crc.to_le_bytes());
    hdr.extend_from_slice(&vocab_offset.to_le_bytes());
    hdr.extend_from_slice(&strings_offset.to_le_bytes());
    hdr.extend_from_slice(&scales_offset.to_le_bytes());
    hdr.extend_from_slice(&weights_offset.to_le_bytes());
    buf[..64].copy_from_slice(&hdr);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, buf).unwrap();
}

/// Local copies of m2v v1 format constants/helpers so the harness has no
/// dependency on tarpi internals.
mod m2v_format_shim {
    #[derive(Clone, Copy)]
    pub struct VocabSlot {
        pub hash: u64,
        pub str_offset: u32,
        pub str_len: u16,
        pub token_id: u16,
    }
    pub fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        if hash == 0 {
            1
        } else {
            hash
        }
    }
    pub fn crc32_shim(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
                crc = (crc >> 1) ^ mask;
            }
        }
        !crc
    }
}

/// Write a synthetic Model2Vec source directory (`model.safetensors` +
/// `tokenizer.json`) used to exercise the converter CLI.
fn write_model_source(dir: &Path, tokenizer_model: &str) {
    let tokens = [
        "dragon",
        "silver",
        "accordion",
        "noodle",
        "rain",
        "sister",
        "tarpi",
        "user",
        "hello",
        "world",
        "memory",
    ];
    let rows = tokens.len();
    let cols = 256usize;
    let vocab: serde_json::Map<String, Value> = tokens
        .iter()
        .enumerate()
        .map(|(i, t)| (t.to_string(), Value::from(i)))
        .collect();
    let tok = json!({
        "normalizer": {"type": "BertNormalizer", "lowercase": true},
        "pre_tokenizer": {"type": "BertPreTokenizer"},
        "model": {"type": tokenizer_model, "vocab": vocab, "unk_token": "[UNK]"}
    });
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
    let mut raw = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let v = if c == r % cols { 1.0f32 } else { 0.0f32 };
            raw.extend_from_slice(&v.to_le_bytes());
        }
    }
    let header = json!({
        "embeddings": {
            "dtype": "F32",
            "shape": [rows, cols],
            "data_offsets": [0, raw.len()]
        }
    });
    let header_bytes = serde_json::to_vec(&header).unwrap();
    let pad = (8 - (header_bytes.len() % 8)) % 8;
    let mut file = Vec::new();
    file.extend_from_slice(&((header_bytes.len() + pad) as u64).to_le_bytes());
    file.extend_from_slice(&header_bytes);
    file.extend_from_slice(&vec![b' '; pad]);
    file.extend_from_slice(&raw);
    std::fs::write(dir.join("model.safetensors"), file).unwrap();
}

fn embedding_yaml(
    server: Option<u16>,
    local_path: Option<&Path>,
    lore_conn: &str,
    memory_conn: &str,
    lore_enabled: bool,
    min_score: usize,
) -> String {
    let mut yaml = String::from("connections:\n");
    if let Some(port) = server {
        yaml.push_str(&format!(
            "  - id: c1\n    name: Mock API\n    kind: api\n    url: http://127.0.0.1:{port}/v1/embeddings\n    api_key: \"\"\n    model: mock-embed\n"
        ));
    }
    if let Some(path) = local_path {
        let id = if server.is_some() { "c2" } else { "c1" };
        yaml.push_str(&format!(
            "  - id: {id}\n    name: LocalM2v\n    kind: local_m2v\n    model_path: \"{}\"\n",
            path.display()
        ));
    }
    yaml.push_str(&format!(
        "lorebooks:\n  enabled: {lore_enabled}\n  connection: {lore_conn}\n  query_mode: latest\n  prefix_mode: auto\n  input_type: auto\n  min_score: {min_score}\n  margin: 0\n  results: 1\n  timeout_ms: 5000\nmemory:\n  enabled: true\n  connection: {memory_conn}\n  timeout_ms: 5000\n"
    ));
    yaml
}

fn seed_local_semantic(cfg: &Path, local_only: bool, with_server: Option<u16>) {
    let model_path = cfg.join("models/local.m2v");
    write_topic_m2v(&model_path);
    let book = json!({
        "name": "Local Semantic Lore",
        "entries": [{
            "comment": "Local rain lore", "enabled": true, "keys": [],
            "content": "SEMANTIC-LOCAL-91: silver accordion dragon at the noodle stall.",
            "insertion_order": 10, "position": "before_char",
            "extensions": {"position": 0, "depth": 4, "role": 0},
        }],
        "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
    });
    std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
    std::fs::write(
        cfg.join("lorebooks/local.json"),
        serde_json::to_string(&book).unwrap(),
    )
    .unwrap();
    let (lore_conn, mem_conn, server) = if local_only {
        ("c1", "c1", with_server)
    } else {
        ("c2", "c1", with_server)
    };
    std::fs::write(
        cfg.join("embeddings.yaml"),
        embedding_yaml(server, Some(&model_path), lore_conn, mem_conn, true, 10),
    )
    .unwrap();
    std::fs::write(
        cfg.join("vector-memory.yaml"),
        "enabled: true\nresults: 1\nrecent: 2\nmin_score: 30\ndepth: 4\nrole: system\ntemplate: \"EMBED-MEMORY {{result}}\"\n",
    )
    .unwrap();
    // Seed a matching older message in the fixture chat and end on the query
    // so both lorebook matching and vector-memory recall use "dragon".
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if lines.len() >= 5 {
        lines[1]["mes"] = json!("Hello there.");
        lines[2]["mes"] = json!("Good evening.");
        lines[3]["mes"] = json!("The silver accordion dragon danced at dawn over the harbour.");
        lines[4]["mes"] = json!("Nice weather.");
    }
    lines.push(json!({
        "name": "User",
        "is_user": true,
        "is_system": false,
        "send_date": "2026-11-01T21:13:00",
        "mes": "dragon",
        "extra": {},
    }));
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

/// Write the tiny deterministic ONNX embedding fixture used by live tests.
/// Layout mirrors a Hugging Face export: model/onnx/model.onnx plus tokenizer,
/// config and 1_Pooling/config.json one level up.
fn write_onnx_tiny_model(dir: &Path) {
    let files: [(&str, &[u8]); 4] = [
        (
            "onnx/model.onnx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/onnx-tiny/onnx/model.onnx"
            )),
        ),
        (
            "tokenizer.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/onnx-tiny/tokenizer.json"
            )),
        ),
        (
            "config.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/onnx-tiny/config.json"
            )),
        ),
        (
            "1_Pooling/config.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/onnx-tiny/1_Pooling/config.json"
            )),
        ),
    ];
    for (rel, bytes) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
}

fn seed_local_onnx(cfg: &Path) {
    let model_dir = cfg.join("models/tiny-onnx");
    write_onnx_tiny_model(&model_dir);
    let book = json!({
        "name": "Onnx Semantic Lore",
        "entries": [{
            "comment": "Onnx rain lore", "enabled": true, "keys": [],
            "content": "SEMANTIC-ONNX-42: silver accordion dragon at the noodle stall.",
            "insertion_order": 10, "position": "before_char",
            "extensions": {"position": 0, "depth": 4, "role": 0},
        }],
        "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
    });
    std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
    std::fs::write(
        cfg.join("lorebooks/onnx.json"),
        serde_json::to_string(&book).unwrap(),
    )
    .unwrap();
    std::fs::write(
        cfg.join("embeddings.yaml"),
        format!(
            "connections:\n  - id: c1\n    name: TinyONNX\n    kind: local_onnx\n    model_path: \"{}\"\nlorebooks:\n  enabled: true\n  connection: c1\n  query_mode: latest\n  prefix_mode: auto\n  input_type: auto\n  min_score: 10\n  margin: 0\n  results: 1\n  timeout_ms: 5000\nmemory:\n  enabled: true\n  connection: c1\n  timeout_ms: 5000\n",
            model_dir.display()
        ),
    )
    .unwrap();
    std::fs::write(
        cfg.join("vector-memory.yaml"),
        "enabled: true\nresults: 1\nrecent: 2\nmin_score: 30\ndepth: 4\nrole: system\ntemplate: \"EMBED-MEMORY {{result}}\"\n",
    )
    .unwrap();
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if lines.len() >= 5 {
        lines[1]["mes"] = json!("Hello there.");
        lines[2]["mes"] = json!("Good evening.");
        lines[3]["mes"] = json!("The silver accordion dragon danced at dawn over the harbour.");
        lines[4]["mes"] = json!("Nice weather.");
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

fn seed_connections_ui(cfg: &Path, port: u16) {
    let model_path = cfg.join("models/local.m2v");
    write_topic_m2v(&model_path);
    let book = json!({
        "name": "Embedding Stall Lore",
        "entries": [{
            "comment": "Rain lore", "enabled": true, "keys": [],
            "content": "SEMANTIC-CAL-9: {{char}} serves noodle soup.",
            "insertion_order": 10, "position": "before_char",
            "extensions": {"position": 0, "depth": 4, "role": 0},
        }],
        "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
    });
    std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
    std::fs::write(
        cfg.join("lorebooks/embedstall.json"),
        serde_json::to_string(&book).unwrap(),
    )
    .unwrap();
    std::fs::write(
        cfg.join("embeddings.yaml"),
        embedding_yaml(Some(port), None, "c1", "c1", true, 10),
    )
    .unwrap();
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut text = std::fs::read_to_string(&p).unwrap_or_default();
    let msg = json!({
        "name": "User",
        "is_user": true,
        "is_system": false,
        "send_date": "2026-11-01T21:13:00",
        "mes": "noodle",
        "extra": {},
    });
    text.push_str(&msg.to_string());
    text.push('\n');
    std::fs::write(&p, text).unwrap();
}

pub fn sc_embedding_connections_ui() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Embedding reply.".into()]);
    let port = mock.port();
    let (s, cfg) = launch_chat(
        "embedconnui",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_connections_ui(cfg, port)),
        (120, 42),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/embed");
    check(
        s.wait_for("Connections", "embedding manager opens"),
        "/embed opens the connection manager",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Connections")
                && t.contains("+ new")
                && has_connection_row(&s, "Mock API")
                && !t.contains("Mock API (Api)\n")
                && t.contains("e edit")
                && !t.contains("Settings ·")
                && t.contains("Lorebooks")
                && t.contains("Vector memory")
                && t.contains("‹ Mock API ›")
                && !t.contains("1 Lorebooks")
                && !t.contains("2 Vector memory")
        }),
        "top Connections group + stacked Lorebooks/Vector memory sections with < > selector, no tabs",
    );
    let text_now = s.text();
    let lines_now: Vec<&str> = text_now.lines().collect();
    let at = |needle: &str| {
        lines_now
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or(usize::MAX)
    };
    check(
        at("Connections") <= at("Lorebooks")
            && at("* Mock API") < at("+ new")
            && at("Lorebooks") < at("Vector memory"),
        "Connections sit beside Lorebooks/Vector memory (existing connections first, + new last)",
    );
    s.capture("manager-embedding-connections");

    // e on an existing connection row opens the edit modal and edits work.
    s.key("e");
    check(
        s.wait_for("Edit connection · Mock API", "existing edit modal"),
        "e opens the Edit connection modal for an existing connection",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.contains("Name")
                && t.contains("URL")
                && t.contains("API key")
                && t.contains("Model")
                && !t.contains("Model file")
        }),
        "Api edit modal shows Name/URL/API key/Model and hides the main e hint",
    );
    // Api fields order: Name, URL, API key, Model.
    s.key("Down");
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("API key"))
        }),
        "Down highlights the API key field in the edit modal",
    );
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "api key editor")
            .is_some(),
        "Enter on an edit modal field opens its text editor",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("INSERT")),
        "connection field editor opens in INSERT mode with vim on",
    );
    // Already in INSERT at the end of the text: clear and retype.
    s.key("Ctrl+U");
    send(&s, "live-key", 0.02);
    s.key("Enter");
    check(
        wait_file(&cfg, "embeddings.yaml", "api_key: live-key"),
        "editing an existing connection field persists to embeddings.yaml",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("Edit connection · Mock API")
        }),
        "accepting a field edit returns to the edit modal",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Edit connection")
                && has_connection_row(&s, "Mock API")
                && s.text().contains("e edit")
        }),
        "Esc closes the existing-connection edit modal back to Connections",
    );

    // Add a Local connection via the kind picker modal.
    s.key("n");
    check(
        s.wait_for("New connection: kind", "new connection modal"),
        "n opens the Api/Local kind picker",
    );
    let kind_list = if onnx_kind_enabled() {
        "Api/LocalM2v/LocalOnnx"
    } else {
        "Api/LocalM2v"
    };
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.contains("New connection: kind")
                && t.contains("  Api")
                && t.contains("  LocalM2v")
                && (t.contains("  LocalOnnx") == onnx_kind_enabled())
                && !t.contains("Type:")
                && !t.contains("OpenAI-compatible")
                && !t.contains("Model2Vec")
                && !t.contains("Enter add")
                && !t.contains("Esc cancel")
        }),
        &format!("kind picker is a plain highlighted {kind_list} list like /api"),
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("Api")),
        "first kind row is highlighted",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("LocalM2v"))
        }),
        "Down highlights the LocalM2v row",
    );
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Edit connection · LocalM2v")
                && t.contains("Model file")
                && t.contains("Status")
                && t.contains("missing: set model file")
                && !t.contains("Settings ·")
                && !t.contains("e edit")
        }),
        "choosing LocalM2v adds it and opens the settings modal immediately",
    );
    check(
        selected_line(&s).is_some_and(|l| l.contains("Name")),
        "edit modal highlights its first field",
    );
    check(
        wait_file(&cfg, "embeddings.yaml", "kind: local_m2v")
            && wait_file(&cfg, "embeddings.yaml", "name: LocalM2v"),
        "LocalM2v connection persisted to embeddings.yaml",
    );
    // Local fields order: Name, Model file, Status.
    s.key("Down");
    s.key("Enter");
    check(
        s.wait_for_any(&["Enter accept", "Ctrl+S accept"], "model file editor")
            .is_some(),
        "Enter on Model file opens the path editor",
    );
    // Opens in INSERT at the end: clear and type the path.
    s.key("Ctrl+U");
    let path = cfg.join("models/local.m2v");
    send(&s, &path.display().to_string(), 0.02);
    s.key("Enter");
    check(
        wait_file(&cfg, "embeddings.yaml", "models/local.m2v"),
        "Local model path persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            line_containing(&s, "ready · 256 dims").is_some()
        }),
        "Local status becomes ready · 256 dims in the editor",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Edit connection")
                && !s.text().contains("Model file")
                && has_connection_row(&s, "LocalM2v")
                && has_connection_row(&s, "Mock API")
                && !s.text().contains("LocalM2v (LocalM2v)")
                && !s.text().contains("Mock API (Api)\n")
        }),
        "Esc closes the editor; Connections lists Api/Local names without kind tags",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("e edit")),
        "e edit hint returns on the selected connection row",
    );
    // Reopening an existing connection with e works too.
    s.key("e");
    check(
        s.wait_for("Edit connection · LocalM2v", "reopened edit modal"),
        "e on the LocalM2v row reopens the edit modal",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Edit connection")
        }),
        "Esc closes the reopened edit modal",
    );

    // Change the Lorebooks selector to Local with < > and verify it persists.
    // Park the pointer first: a stale hover from earlier clicks renders
    // its row reversed too, which the selection tracking below would
    // otherwise mistake for the keyboard selection.
    s.mouse_move(1, 1);
    check(
        select_label(&s, "Enabled", true),
        "Lorebooks Enabled row selected",
    );
    check(
        wait_until(Duration::from_secs(3), || !s.text().contains("e edit")),
        "e edit hint is hidden when a non-connection row is selected",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("Mock API"))
        }),
        "Lorebooks Connection selector row selected",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(5), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("LocalM2v"))
        }),
        "Right cycles Lorebooks selector from Api to LocalM2v",
    );
    let yaml_after_lore = read_file(&cfg, "embeddings.yaml");
    check(
        yaml_after_lore.matches("connection: c1").count() == 1,
        "Lorebooks selector changed to the Local id while Vector memory stays on c1",
    );
    check(
        wait_file(&cfg, "embeddings.yaml", "connection: c-"),
        "Local connection id persisted in lorebooks selector",
    );

    // Selector has no manual input: Enter cycles to off instead of editing;
    // off persists and then Left returns to Local.
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("off"))
        }),
        "Enter on a selector cycles connections to the off option instead of editing",
    );
    check(
        !s.text().contains("Enter accept"),
        "Enter on a selector opens no text editor",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            read_file(&cfg, "embeddings.yaml")
                .lines()
                .any(|l| l.trim_start().starts_with("connection:") && l.contains("off"))
        }),
        "selecting off persists in embeddings.yaml",
    );
    s.key("Left");
    check(
        wait_until(Duration::from_secs(5), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("LocalM2v"))
        }),
        "Left returns Lorebooks selector from off to LocalM2v",
    );

    // Local locks Input type and Timeout rows.
    check(
        select_label(&s, "Input type", true),
        "Input type row selected",
    );
    check(
        wait_row(&s, "Input type", "not used by Local"),
        "Input type shows not used by Local",
    );
    s.key("Right");
    let yaml = read_file(&cfg, "embeddings.yaml");
    check(
        yaml.contains("input_type: auto"),
        "Right on locked Input type leaves it Auto",
    );
    check(
        select_label(&s, "Timeout (ms)", true),
        "Lorebooks Timeout row selected",
    );
    check(
        wait_row(&s, "Timeout (ms)", "not used by Local"),
        "Timeout shows not used by Local",
    );
    s.key("Right");
    let yaml = read_file(&cfg, "embeddings.yaml");
    check(
        yaml.contains("timeout_ms: 5000"),
        "Right on locked Timeout leaves it 5000",
    );

    // Vector memory has its own selector.
    check(
        select_label(&s, "Use embeddings", true),
        "Vector memory Use embeddings row selected",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("Mock API"))
        }),
        "Vector memory Connection selector selected",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(5), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("LocalM2v"))
        }),
        "Vector memory selector independently switches to LocalM2v",
    );
    check(
        read_file(&cfg, "embeddings.yaml")
            .matches("connection: c1")
            .count()
            == 0
            && read_file(&cfg, "embeddings.yaml")
                .matches("connection: c-")
                .count()
                == 2,
        "both scopes now select the Local connection",
    );
    s.key("Left");
    check(
        wait_until(Duration::from_secs(5), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("Mock API"))
        }),
        "Vector memory selector switches back to Mock API",
    );
    check(
        read_file(&cfg, "embeddings.yaml")
            .matches("connection: c1")
            .count()
            == 1
            && read_file(&cfg, "embeddings.yaml")
                .matches("connection: c-")
                .count()
                == 1,
        "Lorebooks stays Local while Vector memory is Mock API",
    );

    // t calibrates the connection of the focused group: Vector memory is Api
    // here, so one HTTP embedding request must go to the mock.
    let emb_before = mock.gen_bodies("/v1/embeddings").len();
    s.key("t");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Embedding test") && t.contains("dimensions")
        }),
        "t on Vector memory group opens the calibration report",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.gen_bodies("/v1/embeddings").len() > emb_before
        }),
        "t on Vector memory Api connection sent an HTTP embedding request",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Embedding test")
        }),
        "Esc closes the calibration report",
    );

    // t on Lorebooks group uses Local and sends no HTTP request.
    check(
        select_label(&s, "Enabled", true),
        "Lorebooks Enabled row selected for Local calibration",
    );
    s.key("Down");
    let emb_before_local = mock.gen_bodies("/v1/embeddings").len();
    s.key("t");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Embedding test") && t.contains("256 dimensions")
        }),
        "t on Local Lorebooks connection reports 256 dimensions",
    );
    check(
        mock.gen_bodies("/v1/embeddings").len() == emb_before_local,
        "Local calibration made no HTTP embedding request",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Embedding test")
        }),
        "Esc closes the Local calibration report",
    );

    // Delete confirmation and reference remap from the Connections group.
    check(
        select_connection_row(&s, "LocalM2v"),
        "LocalM2v connection row selected in the Connections group",
    );
    s.key("d");
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.contains("Delete connection") && t.contains("Delete 'LocalM2v'?")
        }),
        "d asks before deleting the LocalM2v connection",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Delete connection")
        }),
        "Esc cancels deletion",
    );
    check(
        read_file(&cfg, "embeddings.yaml").contains("kind: local_m2v"),
        "cancelled deletion kept the LocalM2v connection",
    );
    s.key("d");
    check(
        wait_until(Duration::from_secs(3), || {
            s.text().contains("Delete 'LocalM2v'?")
        }),
        "d asks again for deletion",
    );
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            let y = read_file(&cfg, "embeddings.yaml");
            !y.contains("kind: local_m2v")
                && y.contains("name: Mock API")
                && y.matches("connection: c1").count() == 2
                && !y.contains("connection: c-")
        }),
        "deleting Local remaps scopes back to the remaining Api connection",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            !has_connection_row(&s, "LocalM2v")
                && has_connection_row(&s, "Mock API")
                && t.matches("‹ Mock API ›").count() >= 2
        }),
        "UI shows one Api connection selected by both scope selectors",
    );
    // After deletion the Connections list has focus on Mock API:
    // Down reaches + new at the end and clamps there (never spilling
    // into Lorebooks); Tab is the only way into the form.
    s.mouse_move(1, 1);
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Mock API"))
        }),
        "Mock API selected in the Connections list",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("+ new"))
        }),
        "Down from the last connection lands on + new",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("+ new"))
        }),
        "Down at + new stays in the Connections list (no spill into Lorebooks)",
    );
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Enabled"))
        }),
        "Tab enters the form at Enabled",
    );
    s.key("Tab");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Mock API"))
        }),
        "Tab returns to the Connections list",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat after embedding"),
        "q leaves the embedding manager",
    );
    type_line(&s, "/embedding");
    check(
        s.wait_for("Connections", "embedding full command"),
        "/embedding opens the embedding manager too",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back after embedding full"),
        "/embedding closes back to chat",
    );
    s.stop();
}

pub fn sc_embedding_local_chat() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Local embedding reply.".into()]);
    let (s, _cfg) = launch_chat(
        "embedlocalchat",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_local_semantic(cfg, true, None)),
        (120, 42),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "dragon");
    check(
        s.wait_for("Local embedding reply.", "local embedding reply"),
        "reply arrives with Local lorebook + vector memory embeddings",
    );
    let bodies = mock.gen_bodies("/v1/embeddings");
    check(
        bodies.is_empty(),
        "Local embeddings sent no HTTP embeddings requests",
    );
    let prompt = mock
        .gen_bodies("/completion")
        .last()
        .map(|b| {
            b.get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default();
    check(
        prompt.contains("SEMANTIC-LOCAL-91"),
        "Local lorebook semantic entry reached the chat prompt",
    );
    check(
        prompt.contains("EMBED-MEMORY")
            && prompt.contains("The silver accordion dragon danced at dawn over the harbour."),
        "Local vector-memory recall reached the chat prompt",
    );
    type_line(&s, "/memory");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("embeddings on") && t.contains("Recall: embeddings via LocalM2v (LocalM2v)")
        }),
        "/memory window shows LocalM2v connection",
    );
    s.key("Esc");
    check(s.wait_for("SEND", "back from memory"), "Esc leaves /memory");
    s.stop();
}

pub fn sc_embedding_local_onnx_chat() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Onnx embedding reply.".into()]);
    let (s, cfg) = launch_chat(
        "embedonnxchat",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_local_onnx(cfg)),
        (120, 42),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    // Inspect the LocalOnnx connection in /embed: metadata status and the
    // local calibration test must both work without an embeddings HTTP call.
    type_line(&s, "/embed");
    check(
        s.wait_for("Connections", "embedding manager opens for LocalOnnx"),
        "/embed opens with a LocalOnnx connection",
    );
    if !onnx_kind_enabled() {
        // Default build has neither runtime feature: LocalOnnx must not be
        // offered when creating a new connection.
        s.key("n");
        check(
            s.wait_for("New connection: kind", "default build kind picker"),
            "default build opens the new connection picker",
        );
        check(
            wait_until(Duration::from_secs(3), || {
                let t = s.text();
                t.contains("  Api") && t.contains("  LocalM2v") && !t.contains("  LocalOnnx")
            }),
            "default build kind picker has Api/LocalM2v and no LocalOnnx",
        );
        s.key("Esc");
        check(
            wait_until(Duration::from_secs(3), || {
                !s.text().contains("New connection: kind")
            }),
            "Esc closes the kind picker",
        );
        s.key("q");
        check(
            s.wait_for("SEND", "back after default kind check"),
            "q leaves the embedding manager",
        );
        s.stop();
        return;
    }
    check(
        wait_until(Duration::from_secs(5), || {
            has_connection_row(&s, "TinyONNX") && s.text().contains("‹ TinyONNX ›")
        }),
        "LocalOnnx connection is listed and selected",
    );
    s.key("e");
    check(
        s.wait_for("Edit connection · TinyONNX", "onnx edit modal"),
        "e opens the LocalOnnx connection editor",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            line_containing(&s, "ready · 8 dims").is_some()
        }),
        "LocalOnnx status reports ready with 8 dims from metadata",
    );
    // Fields: Name, Model file, Runtime, Device, Status. Cycle Runtime
    // within the compiled choices; with both features enabled leave it on
    // ONNX Runtime so calibration/chat below exercise the ORT backend.
    s.key("Down");
    s.key("Down");
    let expect_tract = feature_enabled("tract");
    let expect_ort = feature_enabled("onnx");
    let initial_runtime_label = if expect_tract {
        "Tract"
    } else {
        "ONNX Runtime"
    };
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s)
                .is_some_and(|l| l.contains("Runtime") && l.contains(initial_runtime_label))
        }),
        &format!("Runtime row is selected and shows {initial_runtime_label}"),
    );
    s.key("Right");
    if expect_tract && expect_ort {
        check(
            wait_file(&cfg, "embeddings.yaml", "runtime: ort"),
            "Right cycles the LocalOnnx Runtime selector to ONNX Runtime and persists",
        );
        check(
            wait_until(Duration::from_secs(3), || {
                selected_line(&s).is_some_and(|l| l.contains("ONNX Runtime"))
            }),
            "Runtime row shows ONNX Runtime after cycling",
        );
    } else if expect_ort {
        check(
            wait_until(Duration::from_secs(3), || {
                selected_line(&s)
                    .is_some_and(|l| l.contains("Runtime") && l.contains("ONNX Runtime"))
            }),
            "Runtime row stays ONNX Runtime (only runtime compiled)",
        );
    } else {
        check(
            wait_until(Duration::from_secs(3), || {
                selected_line(&s).is_some_and(|l| l.contains("Runtime") && l.contains("Tract"))
            }),
            "Runtime row stays Tract (only runtime compiled)",
        );
    }
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Device") && l.contains("CPU"))
        }),
        "Device row is selected and shows CPU",
    );
    s.key("Right");
    check(
        wait_file(&cfg, "embeddings.yaml", "onnx_device: gpu"),
        "Right cycles the LocalOnnx Device selector to GPU and persists",
    );
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            read_file(&cfg, "embeddings.yaml").contains("onnx_device: cpu")
                && selected_line(&s).is_some_and(|l| l.contains("Device") && l.contains("CPU"))
        }),
        "Right cycles the LocalOnnx Device selector back to CPU and persists",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Edit connection") && has_connection_row(&s, "TinyONNX")
        }),
        "Esc closes the LocalOnnx editor",
    );
    let emb_before = mock.gen_bodies("/v1/embeddings").len();
    s.key("t");
    check(
        wait_until(Duration::from_secs(20), || {
            let t = s.text();
            t.contains("Embedding test") && t.contains("8 dimensions")
        }),
        "t on the LocalOnnx connection calibrates and reports 8 dimensions",
    );
    check(
        mock.gen_bodies("/v1/embeddings").len() == emb_before,
        "LocalOnnx calibration made no HTTP embeddings request",
    );
    s.key("Esc");
    check(
        wait_until(Duration::from_secs(3), || {
            !s.text().contains("Embedding test")
        }),
        "Esc closes the LocalOnnx calibration report",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back from onnx embedding manager"),
        "q leaves the embedding manager",
    );

    type_line(&s, "dragon");
    check(
        s.wait_for("Onnx embedding reply.", "onnx embedding reply"),
        "reply arrives with LocalOnnx lorebook + vector memory embeddings",
    );
    check(
        mock.gen_bodies("/v1/embeddings").len() == emb_before,
        "LocalOnnx chat sent no HTTP embeddings requests",
    );
    let prompt = mock
        .gen_bodies("/completion")
        .last()
        .map(|b| {
            b.get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default();
    check(
        prompt.contains("SEMANTIC-ONNX-42"),
        "LocalOnnx lorebook semantic entry reached the chat prompt",
    );
    check(
        prompt.contains("EMBED-MEMORY")
            && prompt.contains("The silver accordion dragon danced at dawn over the harbour."),
        "LocalOnnx vector-memory recall reached the chat prompt",
    );
    type_line(&s, "/memory");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("embeddings on") && t.contains("Recall: embeddings via TinyONNX (LocalOnnx)")
        }),
        "/memory window shows the LocalOnnx connection",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back from onnx memory"),
        "Esc leaves /memory",
    );
    let expected_runtime = if expect_tract && !expect_ort {
        "tract"
    } else if expect_ort {
        "ort"
    } else {
        "tract"
    };
    check(
        read_file(&cfg, "embeddings.yaml").contains("kind: local_onnx")
            && read_file(&cfg, "embeddings.yaml").contains(&format!("runtime: {expected_runtime}")),
        &format!("embeddings.yaml keeps kind: local_onnx and runtime: {expected_runtime}"),
    );
    s.stop();
}

pub fn sc_embedding_mixed_backends() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Mixed backend reply.".into()]);
    let port = mock.port();
    let (s, cfg) = launch_chat(
        "embedmixed",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_local_semantic(cfg, false, Some(port))),
        (120, 42),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/memory");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("embeddings on") && t.contains("Recall: embeddings via Mock API (Api)")
        }),
        "/memory uses the Api connection selected for Vector memory",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back from mixed memory"),
        "Esc leaves /memory",
    );
    type_line(&s, "dragon");
    check(
        s.wait_for("Mixed backend reply.", "mixed backend reply"),
        "reply arrives with mixed Local lore + Api memory",
    );
    let emb = mock.gen_bodies("/v1/embeddings");
    check(
        !emb.is_empty(),
        "Api vector-memory connection used HTTP embeddings",
    );
    check(
        emb.iter().all(|b| {
            b.get("model").and_then(Value::as_str) == Some("mock-embed")
                && b.get("input").and_then(Value::as_array).is_some_and(|a| {
                    a.iter().any(|v| {
                        v.as_str()
                            .is_some_and(|t| t.contains("dragon") || t.contains("silver"))
                    })
                })
        }),
        "HTTP embedding batches came from the Api Vector memory connection",
    );
    let prompt = mock
        .gen_bodies("/completion")
        .last()
        .map(|b| {
            b.get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default();
    check(
        prompt.contains("SEMANTIC-LOCAL-91"),
        "Local lorebook semantic entry matched without HTTP",
    );
    check(
        prompt.contains("EMBED-MEMORY")
            && prompt.contains("The silver accordion dragon danced at dawn over the harbour."),
        "Api vector-memory recall reached the prompt alongside Local lore",
    );
    check(
        read_file(&cfg, "embeddings.yaml").contains("kind: local_m2v")
            && read_file(&cfg, "embeddings.yaml").contains("kind: api"),
        "embeddings.yaml keeps both Local and Api connections",
    );
    s.stop();
}

pub fn sc_embedding_local_fallback() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Fallback reply.".into()]);
    let (s, cfg) = launch_chat(
        "embedlocalfallback",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let book = json!({
                "name": "Keyword Fallback Lore",
                "entries": [{
                    "comment": "Keyword entry", "enabled": true, "keys": ["dragon"],
                    "content": "KEYWORD-LOCAL-55: keyword fallback still fires.",
                    "insertion_order": 10, "position": "before_char",
                    "extensions": {"position": 0, "depth": 4, "role": 0},
                }],
                "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
            });
            std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
            std::fs::write(
                cfg.join("lorebooks/fallback.json"),
                serde_json::to_string(&book).unwrap(),
            )
            .unwrap();
            std::fs::write(
                cfg.join("embeddings.yaml"),
                "connections:\n  - id: c1\n    name: Missing Local\n    kind: local_m2v\n    model_path: \"/definitely/missing/model.m2v\"\nlorebooks:\n  enabled: true\n  connection: c1\n  min_score: 10\n  margin: 0\n  results: 1\n  timeout_ms: 5000\nmemory:\n  enabled: false\n  connection: c1\n  timeout_ms: 5000\n",
            )
            .unwrap();
        }),
        (120, 42),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "dragon");
    check(
        s.wait_for("Fallback reply.", "fallback reply"),
        "reply arrives when the Local model file is missing",
    );
    check(
        mock.gen_bodies("/v1/embeddings").is_empty(),
        "missing Local connection did not fall back to any HTTP embeddings",
    );
    let prompt = mock
        .gen_bodies("/completion")
        .last()
        .map(|b| {
            b.get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default();
    check(
        prompt.contains("KEYWORD-LOCAL-55"),
        "keyword lore entry still reached the prompt",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("embedding failed, using keywords only")
        }),
        "main chat status explains the Local embedding failure fallback",
    );
    check(
        read_file(&cfg, "embeddings.yaml").contains("/definitely/missing/model.m2v"),
        "missing path config remained intact",
    );
    s.stop();
}

pub fn sc_embedding_legacy_migration() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Migrated reply.".into()]);
    let (s, cfg) = launch_chat(
        "embedlegacy",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let port = 1; // unused by legacy config test; UI only
            let _ = port;
            std::fs::write(
                cfg.join("embeddings.yaml"),
                "enabled: true\nurl: http://127.0.0.1:1/v1\napi_key: \"\"\nmodel: legacy-lore\nmemory_enabled: true\nmemory_use_lorebook: false\nmemory_url: http://127.0.0.1:2/v1\nmemory_api_key: \"\"\nmemory_model: legacy-memory\nmemory_timeout_ms: 4321\ntimeout_ms: 1234\nmin_score: 17\nmargin: 0\nresults: 1\n",
            )
            .unwrap();
        }),
        (120, 42),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/embed");
    check(
        s.wait_for("Connections", "legacy config opens manager"),
        "legacy embeddings.yaml opens the connection manager",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            has_connection_row(&s, "API")
                && has_connection_row(&s, "API 2")
                && t.contains("‹ API 2 ›")
                && !t.contains("Settings ·")
        }),
        "legacy flat config migrates to two Api connections and selectors",
    );
    // Make one change so the migrated schema is written back.
    check(
        select_label(&s, "Use embeddings", true),
        "Vector memory Use embeddings row selected",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            selected_line(&s).is_some_and(|l| l.contains("Connection") && l.contains("API 2"))
        }),
        "migrated Vector memory selector points at the second connection",
    );
    s.key("Down");
    s.key("Right");
    check(
        wait_file(&cfg, "embeddings.yaml", "timeout_ms: 4821"),
        "editing migrated memory timeout persisted",
    );
    let yaml = read_file(&cfg, "embeddings.yaml");
    check(
        yaml.contains("connections:") && yaml.contains("lorebooks:") && yaml.contains("memory:"),
        "saved embeddings.yaml now uses the new connection schema",
    );
    check(
        !yaml.contains("memory_use_lorebook") && !yaml.contains("memory_url"),
        "legacy keys were replaced after saving",
    );
    check(
        yaml.contains("name: API") && yaml.contains("name: API 2"),
        "both migrated connections are saved",
    );
    check(
        yaml.contains("min_score: 17") && yaml.contains("timeout_ms: 4821"),
        "legacy tuning values and edited timeout were preserved",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back from migration"),
        "q leaves /embedding after migration",
    );
    s.stop();
}

pub fn sc_m2v_convert_cli() {
    let base = std::env::temp_dir().join(format!(
        "tarpi-live-m2v-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let model_dir = base.join("source-model");
    let out = base.join("out/packed.m2v");
    let xdg = base.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    write_model_source(&model_dir, "WordPiece");

    let (code, stdout, stderr) = run_cli(&["m2v", "--help"], &xdg);
    check(
        code == 0 && (stdout.contains("convert") || stderr.contains("convert")),
        "tarpi m2v --help lists convert",
    );
    let (code, stdout, _) = run_cli(&["--help"], &xdg);
    check(
        code == 0 && stdout.contains("m2v convert"),
        "tarpi --help mentions the m2v convert subcommand",
    );

    let dir_s = model_dir.display().to_string();
    let out_s = out.display().to_string();
    let (code, stdout, stderr) = run_cli(&["m2v", "convert", &dir_s, &out_s, "--verify"], &xdg);
    check(code == 0, &format!("tarpi m2v convert succeeds: {stderr}"));
    check(
        stdout.contains("wrote")
            && stdout.contains("256 dims")
            && stdout.contains("11 vocab")
            && stdout.contains("verified:")
            && stdout.contains("cosine parity"),
        &format!("converter reports summary + verify parity: {stdout}"),
    );
    let bytes = std::fs::read(&out).unwrap_or_default();
    check(
        bytes.len() > 64 && bytes.starts_with(b"M2V_DATA"),
        "converted file has the .m2v magic header",
    );
    check(
        bytes.len() >= 11 * 256,
        "converted file contains quantized rows for all vocab tokens",
    );

    // Existing output refuses overwrite without --force.
    let (code, _, _) = run_cli(&["m2v", "convert", &dir_s, &out_s], &xdg);
    check(code != 0, "convert refuses to overwrite without --force");
    let (code, stdout, _) = run_cli(
        &["m2v", "convert", &dir_s, &out_s, "--force", "--verify"],
        &xdg,
    );
    check(
        code == 0 && stdout.contains("verified:"),
        "convert --force overwrites and verifies",
    );

    // Invalid inputs fail cleanly.
    let (code, _, _) = run_cli(
        &[
            "m2v",
            "convert",
            base.join("missing").to_string_lossy().as_ref(),
            base.join("nope.m2v").to_string_lossy().as_ref(),
        ],
        &xdg,
    );
    check(code != 0, "convert fails on a missing source directory");
    let bad_dir = base.join("bad-model");
    write_model_source(&bad_dir, "BPE");
    let (code, stdout, stderr) = run_cli(
        &[
            "m2v",
            "convert",
            bad_dir.to_string_lossy().as_ref(),
            base.join("bad.m2v").to_string_lossy().as_ref(),
        ],
        &xdg,
    );
    let combined = format!("{stdout}{stderr}");
    check(
        code != 0 && combined.contains("WordPiece"),
        "convert rejects non-WordPiece tokenizers with a clear error",
    );
    let _ = std::fs::remove_dir_all(&base);
}

pub fn sc_embedding_connections_cli_and_local_smoke() {
    // Direct use of the Local .m2v fixture without chat: ensure the fixture
    // itself is valid for the other scenarios by converting/opening quickly
    // via the CLI convert source roundtrip. (Chat/UI scenarios also prove it
    // through the real app.)
    let base = std::env::temp_dir().join(format!(
        "tarpi-live-m2v-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let model_dir = base.join("model");
    let out = base.join("out.m2v");
    let xdg = base.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    write_model_source(&model_dir, "WordPiece");
    let (code, stdout, stderr) = run_cli(
        &[
            "m2v",
            "convert",
            model_dir.to_string_lossy().as_ref(),
            out.to_string_lossy().as_ref(),
            "--verify",
            "--split-camel",
        ],
        &xdg,
    );
    check(
        code == 0 && stdout.contains("verified:"),
        &format!("m2v convert --split-camel --verify works: {stdout}{stderr}"),
    );
    let _ = std::fs::remove_dir_all(&base);
}

pub fn sc_embedding_empty_selectors() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Empty embedding reply.".into()]);
    let (s, _cfg) = launch_chat(
        "embedempty",
        Some(&mock),
        "llamacpp",
        None,
        (120, 42),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/embed");
    check(
        s.wait_for("Connections", "embedding manager opens empty"),
        "/embed opens with no connections configured",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("‹ none ›")
                && t.matches("‹ none ›").count() == 2
                && !t.contains("‹ (none) ›")
        }),
        "both connection selectors show none without parentheses",
    );
    check(
        s.text()
            .lines()
            .any(|l| l.trim_start().starts_with("+ new")),
        "Connections group still offers + new",
    );
    check(
        select_label(&s, "Enabled", true),
        "Lorebooks Enabled row selected in empty manager",
    );
    s.key("Down");
    s.key("Right");
    check(
        wait_until(Duration::from_secs(3), || {
            let t = s.text();
            t.matches("‹ none ›").count() == 2
                && !t.contains("‹ off ›")
                && !t.contains("‹ (none) ›")
        }),
        "with no connections the selector stays none and offers no off option",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back after empty embedding"),
        "q leaves the empty embedding manager",
    );
    s.stop();
}

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("embedding_local_chat", sc_embedding_local_chat),
        ("embedding_local_onnx_chat", sc_embedding_local_onnx_chat),
        ("embedding_mixed_backends", sc_embedding_mixed_backends),
        ("embedding_local_fallback", sc_embedding_local_fallback),
        ("embedding_legacy_migration", sc_embedding_legacy_migration),
        ("embedding_m2v_convert", sc_m2v_convert_cli),
        ("embedding_empty_selectors", sc_embedding_empty_selectors),
        (
            "embedding_m2v_convert_flags",
            sc_embedding_connections_cli_and_local_smoke,
        ),
    ]
}
