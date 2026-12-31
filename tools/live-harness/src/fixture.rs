//! Seeded XDG configs: the Tarpi character, a 6-message chat, persona
//! User. Ported from `tools/harness.py:write_fixture`.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub fn root() -> PathBuf {
    // tools/live-harness -> repo root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn binary() -> PathBuf {
    root().join("target/debug/tarpi")
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

pub fn card_json() -> Value {
    let desc = "Tarpi runs a late-night noodle stall in the rain. Dry humour, \
                warm food, a past she does not talk about.";
    let first = "*She ladles broth without looking up.* You're early or I'm late. \
                 Sit. The rain is not paying rent.";
    json!({
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "name": "Tarpi",
        "description": desc,
        "personality": "dry, observant, quietly kind",
        "scenario": "A back-alley noodle stall at 2am, rain on the awning.",
        "first_mes": first,
        "mes_example": "",
        "creator_notes": "harness fixture",
        "data": {
            "name": "Tarpi",
            "description": desc,
            "personality": "dry, observant, quietly kind",
            "scenario": "A back-alley noodle stall at 2am, rain on the awning.",
            "first_mes": first,
            "mes_example": "",
            "creator_notes": "harness fixture",
            "system_prompt": "",
            "post_history_instructions": "",
            "alternate_greetings": [],
            "tags": [],
            "creator": "harness",
            "character_version": "1",
            "extensions": {},
        },
    })
}

const ASSISTANT: [&str; 5] = [
    "*She sets the bowl down, steam curling around her wrist.* Eat first. You can \
     tell me the bad part after the noodles stop being interesting.\n\n\
     \"Or don't tell me at all,\" *she adds, quieter, wiping the counter in slow \
     circles.* \"I have been told I am an excellent listener and a terrible \
     advice-giver. Choose your poison.\"",
    "*The rain picks up. She tilts her head toward the awning as if it had said \
     something rude.*\n\n\"That one is going to stay a while.\" *She taps the \
     counter twice, a small habit.* \"So. The job. You said they moved the \
     deadline up two weeks and nobody told you until the stand-up meeting.\"",
    "*She laughs, short and surprised, then hides it behind her hand.* You know what \
     the worst part of the city is? Everyone is in a hurry to be somewhere they \
     don't want to be.\n\n*She points the ladle at you.* \"You are doing it right \
     now. Sitting still on purpose. It's almost rebellious.\"",
    "*She leans on the counter, chin in her palm, and watches the street.* I had a \
     customer once who ordered the same thing every night for four years. Never \
     said a word. Then one night he ordered something else and I knew his life had \
     changed shape.\n\n\"People are like that. You notice the pattern breaking \
     before you notice the person.\"",
    "*She slides a small dish of pickles over without being asked.* On the house. \
     You look like someone who forgot to eat today.\n\n\"And before you say you \
     are fine: the correct answer is 'yes, thank you, Tarpi, you are very wise.'\"",
];

const USER: [&str; 6] = [
    "i did forget to eat, actually. i've been staring at the same config file for \
     three hours.",
    "The deadline moved because the client \"wants to see momentum.\" I would like \
     to see a nap.",
    "Okay but if I quit my job and open a noodle stall, who is going to pay for the \
     noodles?",
    "You're right. I hate that you're right. Fine, I'll eat and then look at it \
     tomorrow with fresh eyes.",
    "Everything breaks at once and then it's quiet for a month. I don't know which \
     one is worse.",
    "Tell me the story about the man who ordered the same thing for four years \
     again. It's my favourite.",
];

pub fn write_fixture(xdg: &Path, messages: usize) {
    let _ = fs::remove_dir_all(xdg);
    let cfg = xdg.join("tarpi");
    write(
        &cfg.join("config.yaml"),
        "chars_per_token: 3.2\nmsg_separator:\n  enabled: true\n  char: \"\u{254c}\"\n",
    );
    write(
        &cfg.join("characters/Tarpi.json"),
        &serde_json::to_string_pretty(&card_json()).unwrap(),
    );
    // An API connection keeps the "no connection" hint off the status row.
    write(
        &cfg.join("api.yaml"),
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: sk-harness\n    params:\n      model: gpt-4o-mini\n",
    );
    write(
        &cfg.join("persona/user.yaml"),
        "name: User\ntitle: The cool one\ndescription: \"\"\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
    );
    write(&cfg.join("persona/active"), "user\n");

    let mut lines: Vec<String> = vec![json!({
        "user_name": "User",
        "character_name": "Tarpi",
        "create_date": "2026-11-01T21:12:00",
        "chat_metadata": {"integrity": "00000000-0000-4000-8000-000000000000"},
    })
    .to_string()];
    let first = card_json()["first_mes"].as_str().unwrap().to_string();
    let mut texts: Vec<String> = vec![first];
    for i in 1..messages {
        let pool: &[&str] = if i % 2 == 1 { &ASSISTANT } else { &USER };
        // python: pool[(i//2) % len(pool)] with ASSISTANT on odd i.
        texts.push(pool[(i / 2) % pool.len()].to_string());
    }
    for (i, text) in texts.iter().enumerate() {
        let user = i % 2 == 0 && i > 0;
        let mut msg = json!({
            "name": if user { "User" } else { "Tarpi" },
            "is_user": user,
            "is_system": false,
            "send_date": "2026-11-01T21:12:00",
            "mes": text,
            "extra": if user { json!({}) } else { json!({"api": "openai", "model": "gpt-4o-mini"}) },
        });
        if !user && i > 0 {
            msg["gen_started"] = json!("2026-11-01T21:12:00");
            msg["gen_finished"] = json!("2026-11-01T21:12:04");
            msg["swipe_id"] = json!(0);
            msg["swipes"] = json!([text]);
            msg["swipe_info"] = json!([{
                "send_date": "2026-11-01T21:12:00",
                "gen_started": "2026-11-01T21:12:00",
                "gen_finished": "2026-11-01T21:12:04",
                "extra": {"api": "openai", "model": "gpt-4o-mini"},
            }]);
        }
        lines.push(msg.to_string());
    }
    write(
        &cfg.join("chats/Tarpi/Tarpi01.jsonl"),
        &format!("{}\n", lines.join("\n")),
    );
}

static XDG_LOCK: Mutex<()> = Mutex::new(());

/// (xdg_root, cfg_dir). The lock guards the fixture write + setup for
/// callers that share a tag; distinct tags use distinct dirs and run
/// fully in parallel outside this brief critical section. Setup runs
/// inside the lock like the Python version's make_xdg.
pub fn make_xdg<F: FnOnce(&Path)>(
    tag: &str,
    messages: usize,
    setup: Option<F>,
) -> (PathBuf, PathBuf) {
    let _g = XDG_LOCK.lock().unwrap();
    let xdg = root()
        .join("target")
        .join("live-harness")
        .join(format!("full-{tag}"));
    write_fixture(&xdg, messages);
    let cfg = xdg.join("tarpi");
    if let Some(f) = setup {
        f(&cfg);
    }
    (xdg, cfg)
}

pub fn write_api(
    cfg: &Path,
    kind: &str,
    port: u16,
    extra_params: &str,
    model: Option<&str>,
    url_path: &str,
) {
    let (name, k, key, model_line) = match kind {
        "llamacpp" => ("local", "llamacpp_server", "", ""),
        "openai" => ("mock", "openai", "sk-mock", "model: mock-text\n"),
        "chat" => ("mock", "chat", "sk-mock", "model: mock-model\n"),
        "openrouter" => ("mock", "openrouter_chat", "sk-or", "model: mock-or/model\n"),
        "ollama" => ("mock", "ollama_chat", "", "model: mock-ollama:latest\n"),
        _ => unreachable!(),
    };
    let model_line = match model {
        Some(m) => format!("model: {m}\n"),
        None => model_line.to_string(),
    };
    let extra: String = if extra_params.trim().is_empty() {
        String::new()
    } else {
        extra_params
            .trim()
            .lines()
            .map(|l| format!("      {l}\n"))
            .collect()
    };
    let params = if model_line.is_empty() && extra.is_empty() {
        "    params: {}\n".to_string()
    } else {
        format!("    params:\n      {model_line}{extra}")
    };
    write(
        &cfg.join("api.yaml"),
        &format!(
            "active: {name}\nconnections:\n  - name: {name}\n    kind: {k}\n    url: http://127.0.0.1:{port}{url_path}\n    api_key: '{key}'\n{params}"
        ),
    );
}

/// Write an `api.yaml` for a catalog profile (kind id = profile id). Used by
/// the catalog live-harness scenarios.
pub fn write_catalog_api(
    cfg: &Path,
    kind: &str,
    port: u16,
    api_key: &str,
    extra_params: &str,
    model: Option<&str>,
    url_path: &str,
) {
    let model_line = match model {
        Some(m) => format!("model: {m}\n"),
        None => String::new(),
    };
    let extra: String = if extra_params.trim().is_empty() {
        String::new()
    } else {
        extra_params
            .trim()
            .lines()
            .map(|l| format!("      {l}\n"))
            .collect()
    };
    let params = if model_line.is_empty() && extra.is_empty() {
        "    params: {}\n".to_string()
    } else {
        format!("    params:\n      {model_line}{extra}")
    };
    write(
        &cfg.join("api.yaml"),
        &format!(
            "active: {kind}\nconnections:\n  - name: {kind}\n    kind: {kind}\n    url: http://127.0.0.1:{port}{url_path}\n    api_key: '{api_key}'\n{params}"
        ),
    );
}

/// All prompt text in a wire request: the prompt field for text completion,
/// or every chat message's text for chat completions.
pub fn wire_text(body: &Value) -> String {
    if let Some(p) = body.get("prompt").and_then(Value::as_str) {
        return p.to_string();
    }
    let mut out = String::new();
    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for m in msgs {
            if let Some(name) = m.get("name").and_then(Value::as_str) {
                out.push_str(name);
                out.push_str(": ");
            }
            let content = match m.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            out.push_str(&content);
            out.push('\n');
        }
    }
    out
}

pub fn chat_path(cfg: &Path, avatar: &str, file: &str) -> PathBuf {
    cfg.join("chats").join(avatar).join(format!("{file}.jsonl"))
}

pub fn chat_msgs(cfg: &Path, avatar: &str, file: &str) -> Vec<Value> {
    let p = chat_path(cfg, avatar, file);
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let (values, errors) = parse_chat_lines(&text);
    for (line, err) in errors {
        crate::ctx::check_extra(
            false,
            &format!("chat file {} line {line} is valid jsonl", p.display()),
            &err,
        );
    }
    values
}

/// Parse a chat jsonl file's messages, keeping every malformed line as an
/// error instead of silently dropping it (a corrupt file must fail checks
/// that claim to read the chat).
fn parse_chat_lines(text: &str) -> (Vec<Value>, Vec<(usize, String)>) {
    let mut values = Vec::new();
    let mut errors = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => values.push(v),
            Err(e) => errors.push((idx + 1, e.to_string())),
        }
    }
    (values, errors)
}

pub fn header(cfg: &Path, avatar: &str, file: &str) -> Value {
    chat_msgs(cfg, avatar, file)
        .into_iter()
        .next()
        .unwrap_or(Value::Null)
}

pub fn last_assistant(cfg: &Path, avatar: &str, file: &str) -> Value {
    chat_msgs(cfg, avatar, file)
        .into_iter()
        .rev()
        .find(|m| m.get("is_user").and_then(|v| v.as_bool()) != Some(true))
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_chat_lines_are_reported_not_dropped() {
        let (values, errors) = parse_chat_lines("{\"a\":1}\nnot json\n{\"b\":2}\n");
        assert_eq!(values.len(), 2);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, 2);
    }
}
