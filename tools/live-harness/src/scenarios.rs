//! Core live scenarios, ported from `tools/full_harness.py`.
//! Settle sleeps are an order of magnitude smaller than the Python
//! versions; `wait_for` polls the screen at 10 ms and file assertions
//! poll the file, so correctness does not depend on fixed sleeps.

use crate::ctx::{check, check_extra, record_timing};
use crate::fixture::{self, chat_msgs, header, last_assistant};
use crate::mock::MockServer;
use crate::sess::Sess;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn type_line(s: &Sess, text: &str) {
    s.send_settle(text, Duration::from_millis(15));
    s.send_settle("\r", Duration::from_millis(30));
}

pub fn make_xdg<F: FnOnce(&Path)>(
    tag: &str,
    messages: usize,
    setup: Option<F>,
) -> (PathBuf, PathBuf) {
    fixture::make_xdg(tag, messages, setup)
}

/// Text inside the composer box (the rows above the INSERT/SEND mode line),
/// joined into one string. Avoids matching text in the transcript instead.
pub fn composer_text(scr: &str) -> String {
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

#[allow(clippy::too_many_arguments)]
pub fn launch_chat(
    tag: &str,
    mock: Option<&Arc<MockServer>>,
    kind: &str,
    setup: Option<&dyn Fn(&Path)>,
    size: (usize, usize),
    messages: usize,
    args: &[&str],
    url_path: &str,
) -> (Sess, PathBuf) {
    let (xdg, cfg) = fixture::make_xdg(tag, messages, setup.map(|f| |p: &Path| f(p)));
    if let Some(mock) = mock {
        fixture::write_api(&cfg, kind, mock.port(), "", None, url_path);
    }
    let s = Sess::start(&xdg, args, size);
    s.wait_splash();
    (s, cfg)
}

pub fn launch_chat_simple(
    tag: &str,
    mock: Option<&Arc<MockServer>>,
    kind: &str,
) -> (Sess, PathBuf) {
    launch_chat(
        tag,
        mock,
        kind,
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    )
}

pub fn run_cli(args: &[&str], xdg: &Path) -> (i32, String, String) {
    let t0 = Instant::now();
    let out = std::process::Command::new(fixture::binary())
        .args(args)
        .current_dir(fixture::root())
        .env("XDG_CONFIG_HOME", xdg)
        .output()
        .expect("run_cli spawn");
    record_timing(
        &format!("cli tarpi {}", args.join(" ")),
        t0.elapsed().as_secs_f64(),
        "cli",
    );
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

static HELD_PORTS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

pub fn free_port(for_serve: bool) -> u16 {
    // A bound-but-NOT-listening TCP socket (raw libc bind, no listen):
    // connects to it are refused, and no other scenario can grab the
    // port mid-run. (A Rust TcpListener would complete handshakes,
    // making "unreachable" hang instead of refusing.) For serve,
    // release it so `tarpi serve` can bind the port itself.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        assert!(fd >= 0, "socket failed");
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as u16;
        addr.sin_addr = libc::in_addr {
            s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
        };
        addr.sin_port = 0;
        let rc = libc::bind(
            fd,
            &addr as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as u32,
        );
        assert_eq!(rc, 0, "bind failed: {}", std::io::Error::last_os_error());
        let mut bound: libc::sockaddr_in = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_in>() as u32;
        let rc = libc::getsockname(
            fd,
            &mut bound as *mut libc::sockaddr_in as *mut libc::sockaddr,
            &mut len,
        );
        assert_eq!(rc, 0, "getsockname failed");
        let port = u16::from_be(bound.sin_port);
        if for_serve {
            libc::close(fd);
        } else {
            HELD_PORTS.lock().unwrap().push(fd);
        }
        port
    }
}

pub fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut f: F) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until `path` exists (file-save assertions use this instead of fixed sleeps).
pub fn wait_until_file(path: impl AsRef<Path>, timeout: Duration) -> bool {
    let path = path.as_ref().to_path_buf();
    wait_until(timeout, || path.exists())
}

/// Wait until a screen-state predicate holds while the session stays alive.
pub fn wait_for_state<F: FnMut() -> bool>(s: &Sess, timeout: Duration, mut state: F) -> bool {
    wait_until(timeout, || s.alive() && state())
}

fn paths(srv: &MockServer) -> Vec<String> {
    srv.paths()
}
fn gen_bodies(srv: &MockServer, path: &str) -> Vec<Value> {
    srv.gen_bodies(path)
}

fn jstr(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}
fn jbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// The parsed JSON content of the latest `tool` message in any recorded
/// chat-completion request body.
fn last_tool_result(bodies: &[Value]) -> Option<Value> {
    bodies.iter().rev().find_map(|b| {
        b.get("messages")?
            .as_array()?
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .and_then(|m| m.get("content").and_then(Value::as_str))
            .and_then(|c| serde_json::from_str::<Value>(c).ok())
    })
}

pub fn sc_cli_help_version() {
    let (xdg, _) = make_xdg("clihelp", 2, None::<fn(&Path)>);
    let (rc, out, err) = run_cli(&["--help"], &xdg);
    check_extra(
        rc == 0,
        "--help exits 0",
        &err[err.len().saturating_sub(300)..],
    );
    for needle in [
        "/api",
        "/import",
        "/formatting",
        "tarpi connect",
        "tarpi serve",
    ] {
        check(out.contains(needle), &format!("--help mentions {needle}"));
    }
    crate::screenshot::capture_text("cli-help", &out);
    let (rc, out, _) = run_cli(&["--version"], &xdg);
    check(
        rc == 0 && out.trim().starts_with("tarpi"),
        "--version prints name+version",
    );
    crate::screenshot::capture_text("cli-version", &out);
}

pub fn sc_cli_list_and_errors() {
    let (xdg, _) = make_xdg("clilist", 2, None::<fn(&Path)>);
    let (rc, out, _err) = run_cli(&["-l"], &xdg);
    check(rc == 0 && out.contains("Tarpi"), "-l lists characters");
    crate::screenshot::capture_text("cli-list-characters", &out);
    let (rc, out, _err) = run_cli(&["Tarpi", "-l"], &xdg);
    check(
        rc == 0 && out.contains("Tarpi01") && out.contains("messages"),
        "-l lists chats with counts",
    );
    crate::screenshot::capture_text("cli-list-chats", &out);
    let (rc, out, err) = run_cli(&["NoSuchChar"], &xdg);
    check(
        rc != 0 && format!("{out}{err}").contains("no character matches"),
        "unknown character errors",
    );
    let (rc, out, err) = run_cli(&["Tarpi", "99"], &xdg);
    check(
        rc != 0 && format!("{out}{err}").contains("no chat number"),
        "unknown chat number errors",
    );
}

pub fn sc_cli_chat_resolution() {
    let (xdg, _) = make_xdg("clires", 3, None::<fn(&Path)>);
    let s = Sess::start(&xdg, &["Tarpi", "1"], (100, 30));
    check(
        s.wait_for("SEND", "chat 1 opens"),
        "chat by number (Tarpi 1) opens",
    );
    s.stop();
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    check(s.wait_for("SEND", "chat by name"), "chat by name opens");
    s.stop();
}

pub fn sc_cli_new_chat() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "clinew",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "-n"],
        "",
    );
    check(
        cfg.join("chats/Tarpi/Tarpi02.jsonl").exists(),
        "-n creates Tarpi02 file",
    );
    check(
        s.wait_for("SEND", "new chat screen"),
        "new chat screen opens",
    );
    s.stop();
}

pub fn sc_startup_picker() {
    let (xdg, _) = make_xdg("startup", 3, None::<fn(&Path)>);
    let s = Sess::start(&xdg, &[], (100, 30));
    check(
        s.wait_for("Tarpi", "startup picker"),
        "no-arg launch shows character picker",
    );
    check(
        s.reversed_rows()
            .iter()
            .any(|(_, text)| text.contains("Tarpi")),
        "startup character row is highlighted on selection",
    );
    check(
        !s.text()
            .lines()
            .any(|l| l.trim_start().starts_with('\u{203a}')),
        "startup character list has no cursor glyph",
    );
    s.capture("startup-character-picker");
    s.key("Enter");
    check(
        s.wait_for("SEND", "chat after pick"),
        "Enter in startup picker opens the chat",
    );
    s.stop();
    let s = Sess::start(&xdg, &[], (100, 30));
    check(
        s.wait_for_timeout("Tarpi", Duration::from_secs(15), "startup picker 2", false),
        "second launch shows the startup picker before Esc",
    );
    s.key("Esc");
    let rc = s.wait_exit(Duration::from_secs(5));
    check(
        rc == Some(0),
        &format!("Esc in startup picker quits cleanly (rc={rc:?})"),
    );
    s.stop();
}

pub fn sc_backend_llama() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Llama says hi. *waves*".into()]);
    let (s, cfg) = launch_chat_simple("llama", Some(&mock), "llamacpp");
    type_line(&s, "hello llama");
    check(
        s.wait_for("Llama says hi", "llama reply"),
        "llama.cpp streamed reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("Llama says hi. *waves*")
        }),
        "llama.cpp reply persisted",
    );
    // The token counter asks /tokenize after the reply lands.
    check(
        wait_until(Duration::from_secs(5), || {
            paths(&mock).contains(&"/tokenize".to_string())
        }),
        "token counter requests /tokenize",
    );
    let ps = paths(&mock);
    check(
        ps.contains(&"/completion".to_string()),
        &format!("POST /completion called ({ps:?})"),
    );
    check(
        ps.contains(&"/props".to_string()),
        &format!("health probe hit /props ({ps:?})"),
    );
    check(
        ps.contains(&"/tokenize".to_string()),
        &format!("token counter asked /tokenize ({ps:?})"),
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty()
            && bodies
                .last()
                .unwrap()
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("hello llama"),
        "user text in wire prompt",
    );
    check(
        !bodies.is_empty()
            && bodies
                .last()
                .unwrap()
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("noodle stall"),
        "story string in wire prompt",
    );
    let last = last_assistant(&cfg, "Tarpi", "Tarpi01");
    check(
        jstr(&last, "mes") == "Llama says hi. *waves*",
        "reply persisted verbatim",
    );
    check(
        !jstr(&last, "gen_started").is_empty() && !jstr(&last, "gen_finished").is_empty(),
        "gen timestamps recorded",
    );
    s.stop();
}

pub fn sc_backend_openai() {
    let mock = MockServer::start("openai", 10);
    mock.set_scripted(vec!["OpenAI text reply.".into()]);
    let (s, cfg) = launch_chat_simple("openai", Some(&mock), "openai");
    type_line(&s, "hello openai");
    check(
        s.wait_for("OpenAI text reply", "openai reply"),
        "openai text-completion reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("OpenAI text reply.")
        }),
        "openai text-completion reply persisted",
    );
    let reqs: Vec<_> = mock
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v1/completions")
        .collect();
    check(
        !reqs.is_empty(),
        &format!("POST /v1/completions called ({:?})", paths(&mock)),
    );
    if let Some(last) = reqs.last() {
        let auth = last
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        check(
            auth.starts_with("Bearer sk-mock"),
            &format!("bearer key sent ({auth})"),
        );
        check(
            last.body.get("model").and_then(|v| v.as_str()) == Some("mock-text"),
            "configured model sent",
        );
        check(
            last.body.get("prompt").is_some(),
            "text completion uses prompt field",
        );
    }
    check(
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "OpenAI text reply.",
        "reply persisted",
    );
    s.stop();
}

pub fn sc_backend_openai_nonstream() {
    let mock = MockServer::start("openai", 10);
    mock.set_scripted(vec!["Whole reply at once.".into()]);
    let (xdg, cfg) = make_xdg("openainonstream", 6, None::<fn(&Path)>);
    fixture::write_api(&cfg, "openai", mock.port(), "stream: false\n", None, "");
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    type_line(&s, "no stream please");
    check(
        s.wait_for("Whole reply at once", "nonstream reply"),
        "non-streamed reply lands",
    );
    let bodies = gen_bodies(&mock, "/v1/completions");
    check(
        !bodies.is_empty() && bodies.last().unwrap().get("stream") == Some(&json!(false)),
        "stream:false sent in body",
    );
    check(
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Whole reply at once.",
        "non-streamed reply persisted",
    );
    s.stop();
}

pub fn sc_backend_chat() {
    let mock = MockServer::start("chat", 10);
    mock.set_scripted(vec!["Chat completion reply.".into()]);
    mock.set_reasons(vec!["secret reasoning".into()]);
    let (s, cfg) = launch_chat_simple("chatk", Some(&mock), "chat");
    type_line(&s, "hello chat");
    check(
        s.wait_for("Chat completion reply", "chat reply"),
        "chat-completions reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("Chat completion reply.")
        }),
        "chat-completions reply persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        !bodies.is_empty(),
        &format!("POST /v1/chat/completions called ({:?})", paths(&mock)),
    );
    if let Some(last) = bodies.last() {
        let msgs = last
            .get("messages")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let last_msg = msgs.last().cloned().unwrap_or(Value::Null);
        check(
            jstr(&last_msg, "role") == "user" && jstr(&last_msg, "content").contains("hello chat"),
            "last wire message is the user text",
        );
        check(
            msgs.iter().any(|m| jstr(m, "role") == "system"),
            "system/story message present",
        );
    }
    let last = last_assistant(&cfg, "Tarpi", "Tarpi01");
    check(
        jstr(&last, "mes") == "Chat completion reply.",
        &format!("reply text clean of reasoning ({})", jstr(&last, "mes")),
    );
    check(
        last.pointer("/extra/reasoning")
            .and_then(|v| v.as_str())
            .map(|r| r.contains("secret reasoning"))
            .unwrap_or(false),
        "provider reasoning stored even without a preset (shown per thinking-display)",
    );
    s.stop();
}

pub fn sc_backend_openrouter() {
    let mock = MockServer::start("openrouter", 10);
    mock.set_scripted(vec!["OpenRouter reply here.".into()]);
    let (s, _cfg) = launch_chat(
        "openrouter",
        Some(&mock),
        "openrouter",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "/api",
    );
    type_line(&s, "hello router");
    check(
        s.wait_for("OpenRouter reply here", "or reply"),
        "openrouter reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            paths(&mock).contains(&"/v1/key".to_string())
        }),
        "openrouter probe hits /v1/key",
    );
    let ps = paths(&mock);
    check(
        ps.contains(&"/v1/completions".to_string()),
        &format!("openrouter completion path ({ps:?})"),
    );
    let bodies = gen_bodies(&mock, "/v1/completions");
    check(
        !bodies.is_empty()
            && bodies.last().unwrap().get("model").and_then(|v| v.as_str())
                == Some("mock-or/model"),
        "openrouter model sent",
    );
    check(
        ps.contains(&"/v1/key".to_string()),
        &format!("connection test/probe hit /v1/key ({ps:?})"),
    );
    s.stop();
}

pub fn sc_backend_ollama() {
    let mock = MockServer::start("ollama", 10);
    mock.set_scripted(vec!["Ollama local reply.".into()]);
    let (s, cfg) = launch_chat_simple("ollama", Some(&mock), "ollama");
    type_line(&s, "hello ollama");
    check(
        s.wait_for("Ollama local reply", "ollama reply"),
        "ollama NDJSON reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("Ollama local reply.")
        }),
        "ollama reply persisted",
    );
    let bodies = gen_bodies(&mock, "/api/generate");
    check(
        !bodies.is_empty(),
        &format!("POST /api/generate called ({:?})", paths(&mock)),
    );
    if let Some(last) = bodies.last() {
        check(
            last.get("model").and_then(|v| v.as_str()) == Some("mock-ollama:latest"),
            "ollama model sent",
        );
        check(
            jstr(last, "prompt").contains("hello ollama"),
            "raw prompt sent to ollama",
        );
    }
    check(
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Ollama local reply.",
        "reply persisted",
    );
    // Opening /api fetches the model list and enriches Ollama entries with
    // /api/show thinking levels.
    type_line(&s, "/api");
    check(
        s.wait_for_any(&["Ollama", "mock-ollama"], "/api opens for ollama")
            .is_some(),
        "/api opens on the Ollama connection",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths().iter().any(|p| p == "/api/show")
        }),
        "Ollama model list enrichment posts /api/show",
    );
    let show_bodies = gen_bodies(&mock, "/api/show");
    check(
        show_bodies
            .last()
            .and_then(|b| b.get("model").and_then(|v| v.as_str()))
            == Some("mock-ollama:latest"),
        "Ollama /api/show asks for the configured model's thinking levels",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back after ollama api"),
        "leaving /api returns to the Ollama chat",
    );
    s.stop();
}

pub fn sc_backend_tools() {
    let mock = MockServer::start("chat-tools", 5);
    mock.set_scripted(vec![
        "Plain off reply.".into(),
        "The dice say first.".into(),
        "The dice say second.".into(),
        "After off reply.".into(),
    ]);
    let (s, cfg) = launch_chat_simple("tools", Some(&mock), "chat");

    // Default: tools are off, so the request body has no `tools` field.
    type_line(&s, "hello without tools");
    check(
        s.wait_for("Plain off reply", "default-off reply"),
        "reply lands with tools off",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        !bodies.is_empty() && bodies.last().unwrap().get("tools").is_none(),
        "tools off by default: no tools in wire body",
    );

    // Turn tools on for this chat with /tools and make the mock call one.
    type_line(&s, "/tools on");
    type_line(&s, "roll for me");
    check(
        s.wait_for("The dice say first", "tool follow-up reply"),
        "scripted tool follow-up lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "The dice say first."
        }),
        "final tool prose persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    let call_body = bodies
        .iter()
        .find(|b| {
            b.get("tools").is_some()
                && b.get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|ms| {
                        ms.iter().any(|m| {
                            m.get("role").and_then(Value::as_str) == Some("user")
                                && m.get("content").and_then(Value::as_str) == Some("roll for me")
                        })
                    })
        })
        .expect("tool-call request sent with schemas");
    check(
        call_body["tools"].as_array().is_some_and(|t| {
            t.iter()
                .any(|x| x.pointer("/function/name").and_then(Value::as_str) == Some("roll_dice"))
        }),
        "roll_dice schema offered after /tools on",
    );
    let follow = bodies.last().expect("follow-up request");
    let follow_msgs = follow["messages"].as_array().cloned().unwrap_or_default();
    check(
        follow_msgs.iter().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("assistant")
                && m.pointer("/tool_calls/0/id").and_then(Value::as_str) == Some("call_live")
        }),
        "follow-up carries the assistant tool_call",
    );
    let tool_result = follow_msgs
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        .and_then(|m| m.get("content").and_then(Value::as_str))
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .expect("follow-up carries the tool result JSON");
    let rolls: Vec<i64> = tool_result["rolls"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    check(
        tool_result["formula"] == "2d6+1"
            && rolls.len() == 2
            && tool_result["total"].as_i64() == Some(rolls.iter().sum::<i64>() + 1),
        &format!("roll_dice executed locally: {tool_result}"),
    );
    check(
        s.text().contains("roll_dice") || s.text().contains("\u{2699}"),
        "tool call row shown in the transcript",
    );

    // The chat file has only real messages; tool call/result rows are
    // turn-local and never persisted.
    let saved = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(
        saved.iter().all(|m| {
            m.get("tool_calls").is_none()
                && !m
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r == "tool")
                && m.get("tool_call_id").is_none()
        }),
        "tool trace is not written to the chat file",
    );

    // A tools reply swiped with /swipe must keep the old reply as a swipe.
    type_line(&s, "/swipe");
    check(
        s.wait_for("The dice say second", "swipe with tools reply"),
        "new tool swipe reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "The dice say second."
        }),
        "swiped reply persisted",
    );
    s.key("Left");
    check(
        s.wait_for("The dice say first", "old swipe kept"),
        "swipe kept the old reply as a swipe",
    );
    s.key("Right");
    check(
        s.wait_for("The dice say second", "back to new swipe"),
        "new swipe is still selectable",
    );

    // Turning tools off per chat removes the schemas again.
    type_line(&s, "/tools off");
    type_line(&s, "after tools off");
    check(
        s.wait_for("After off reply", "tools-off reply"),
        "reply lands after /tools off",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        !bodies.is_empty() && bodies.last().unwrap().get("tools").is_none(),
        "/tools off removes tools from later requests",
    );
    let saved = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(
        saved.iter().all(|m| {
            m.get("tool_calls").is_none()
                && m.get("tool_call_id").is_none()
                && m.get("role").and_then(Value::as_str) != Some("tool")
        }),
        "no tool trace persisted after the whole session",
    );
    s.capture("chat-tools");
    s.stop();
}

pub fn sc_tools_ask_choices() {
    let mock = MockServer::start("chat-tools", 5);
    mock.set_scripted(vec!["Ask choice reply.".into(), "Ask mouse reply.".into()]);
    let (s, cfg) = launch_chat_simple("askchoices", Some(&mock), "chat");

    type_line(&s, "/tools on");
    type_line(&s, "ask pick");
    check(
        s.wait_for("Pick a path", "ask title shown"),
        "ask replaces the input box with its title",
    );
    check(
        s.wait_for("Which way?", "ask question shown"),
        "ask shows its question",
    );
    check(
        s.wait_for("1. Left", "ask choices shown"),
        "ask shows its choices",
    );
    check(
        !s.text().contains("Custom answer"),
        "custom answer row is off unless allow_custom is true",
    );
    check(
        !s.text().contains("INSERT") && !s.text().contains("SEND"),
        "the composer is replaced while ask waits",
    );

    // Keyboard: Down picks the second choice, Enter submits it.
    s.key("Down");
    s.key("Enter");
    check(
        s.wait_for("Ask choice reply", "ask choice follow-up reply"),
        "answering ask resumes the tool loop",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Ask choice reply."
        }),
        "final prose after ask is persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        bodies.iter().any(|b| {
            b.get("tools").and_then(Value::as_array).is_some_and(|ts| {
                ts.iter()
                    .any(|t| t.pointer("/function/name").and_then(Value::as_str) == Some("ask"))
            })
        }),
        "ask schema is offered with tools on",
    );
    let answer = last_tool_result(&bodies).expect("ask tool result sent back");
    check(
        answer["answer"] == "Right" && answer["custom"] == false,
        &format!("keyboard answer recorded: {answer}"),
    );

    // Mouse: a click on a visible choice answers it directly.
    type_line(&s, "ask pick");
    check(
        s.wait_for("Pick a path", "second ask shown"),
        "ask can be called again",
    );
    check(
        s.wait_for("1. Left", "left choice drawn"),
        "choices are visible for the click",
    );
    let text = s.text();
    let (row, col) = text
        .lines()
        .enumerate()
        .find_map(|(i, line)| {
            line.find("1. Left")
                .map(|b| (i as u16 + 1, line[..b].chars().count() as u16 + 1))
        })
        .expect("Left choice row on screen");
    s.click(col, row);
    check(
        s.wait_for("Ask mouse reply", "mouse answer follow-up reply"),
        "clicking a choice answers ask",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Ask mouse reply."
        }),
        "final prose after mouse answer is persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    let answer = last_tool_result(&bodies).expect("mouse ask tool result sent back");
    check(
        answer["answer"] == "Left" && answer["custom"] == false,
        &format!("mouse answer recorded: {answer}"),
    );

    let saved = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(
        saved.iter().all(|m| {
            m.get("tool_calls").is_none()
                && m.get("tool_call_id").is_none()
                && m.get("role").and_then(Value::as_str) != Some("tool")
        }),
        "ask call/result rows are never persisted",
    );
    s.capture("tools-ask-choices");
    s.stop();
}

pub fn sc_tools_ask_custom_and_cancel() {
    let mock = MockServer::start("chat-tools", 5);
    mock.set_scripted(vec![
        "Ask custom reply.".into(),
        "After cancel reply.".into(),
    ]);
    let (s, cfg) = launch_chat_simple("askcustom", Some(&mock), "chat");

    type_line(&s, "/tools on");
    type_line(&s, "ask custom");
    check(
        s.wait_for("Choose a drink", "custom ask title"),
        "custom-enabled ask shows its title",
    );
    check(
        s.wait_for("Custom answer", "custom answer row shown"),
        "allow_custom adds the custom answer row",
    );

    // End moves to the custom row; Enter opens it, then typing submits.
    s.key("End");
    s.key("Enter");
    check(
        s.wait_for("type your answer", "custom field active"),
        "custom row becomes a text field",
    );
    type_line(&s, "Juice please");
    check(
        s.wait_for("Ask custom reply", "custom ask follow-up reply"),
        "typed custom answer resumes the tool loop",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Ask custom reply."
        }),
        "final prose after custom answer is persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    let answer = last_tool_result(&bodies).expect("custom ask tool result sent back");
    check(
        answer["answer"] == "Juice please" && answer["custom"] == true,
        &format!("custom answer recorded: {answer}"),
    );

    // Esc cancels a waiting ask without sending a follow-up request.
    type_line(&s, "ask pick");
    check(
        s.wait_for("Pick a path", "cancel ask shown"),
        "ask shown before cancelling",
    );
    check(
        s.wait_for("2. Right", "cancel ask choices"),
        "choices visible before cancelling",
    );
    let before_cancel = gen_bodies(&mock, "/v1/chat/completions").len();
    s.key("Esc");
    check(
        s.wait_for("SEND", "composer back after cancelling ask"),
        "Esc closes ask and restores the input box",
    );
    check(
        wait_until(Duration::from_millis(400), || {
            gen_bodies(&mock, "/v1/chat/completions").len() == before_cancel
        }),
        "cancelling ask sends no follow-up request",
    );

    // The input box still works after a cancelled ask.
    type_line(&s, "after cancel");
    check(
        s.wait_for("After cancel reply", "normal reply after cancellation"),
        "a normal turn works after cancelling ask",
    );
    let saved = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(
        saved.iter().all(|m| {
            m.get("tool_calls").is_none()
                && m.get("tool_call_id").is_none()
                && m.get("role").and_then(Value::as_str) != Some("tool")
        }),
        "cancelled/completed ask traces are never persisted",
    );
    s.capture("tools-ask-custom-cancel");
    s.stop();
}

pub fn sc_advanced_lorebook() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "Lore reply one.".into(),
        "Lore reply two.".into(),
        "Lore reply three.".into(),
        "Lore reply four.".into(),
        "Lore reply five.".into(),
    ]);
    let setup = |cfg: &Path| {
        std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
        let book = json!({
            "name": "AdvancedWorld",
            "scan_depth": 4,
            "entries": [
                { "keys": ["/dr[ae]gon/i"], "content": "REGEX_LORE", "comment": "regex" },
                { "keys": ["bessie"], "content": "Bessie knows rufus.", "comment": "chain 1" },
                { "keys": ["rufus"], "content": "RECURSION_LORE", "comment": "chain 2" },
                { "keys": ["next"], "content": "PRIORITY_LORE", "comment": "group winner",
                  "group": "pick", "groupOverride": true, "insertion_order": 20 },
                { "keys": ["next"], "content": "LOSER_LORE", "comment": "group loser",
                  "group": "pick", "insertion_order": 10 },
                { "keys": ["stickykey"], "content": "STICKY_LORE", "comment": "sticky",
                  "sticky": 2, "cooldown": 1 },
                { "keys": ["cont"], "content": "CONTINUE_LORE", "comment": "continue only",
                  "triggers": ["continue"] },
                { "keys": ["filterkey"], "content": "FILTER_LORE", "comment": "filtered",
                  "characterFilter": { "names": ["Tarpi"], "tags": [] } }
            ],
            "extensions": { "tarpi": { "enabled": true, "active": true, "characters": [] } }
        });
        std::fs::write(
            cfg.join("lorebooks/advancedworld.json"),
            serde_json::to_string_pretty(&book).unwrap(),
        )
        .unwrap();
    };
    let (s, cfg) = launch_chat(
        "advlore",
        Some(&mock),
        "llamacpp",
        Some(&setup),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let prompt = |mock: &Arc<MockServer>| -> String {
        mock.last_body()
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    type_line(&s, "Dragon");
    check(
        s.wait_for("Lore reply one", "regex lore reply"),
        "regex-key turn lands",
    );
    check(
        prompt(&mock).contains("REGEX_LORE"),
        "regex key activated its entry",
    );

    type_line(&s, "bessie next filterkey");
    check(
        s.wait_for("Lore reply two", "chain lore reply"),
        "recursion + group + filter turn lands",
    );
    let p = prompt(&mock);
    check(
        p.contains("RECURSION_LORE"),
        "recursion activated an entry from another entry's text",
    );
    check(
        p.contains("PRIORITY_LORE") && !p.contains("LOSER_LORE"),
        "inclusion group picked its priority winner only",
    );
    check(
        p.contains("FILTER_LORE"),
        "character-filtered entry matched the active character",
    );

    type_line(&s, "stickykey");
    check(
        s.wait_for("Lore reply three", "sticky trigger reply"),
        "sticky trigger turn lands",
    );
    check(
        prompt(&mock).contains("STICKY_LORE"),
        "sticky entry activates",
    );

    type_line(&s, "cont nothing");
    check(
        s.wait_for("Lore reply four", "sticky follow-up reply"),
        "follow-up turn lands",
    );
    let p = prompt(&mock);
    check(
        p.contains("STICKY_LORE"),
        "sticky entry stays active without its key",
    );
    check(
        !p.contains("CONTINUE_LORE"),
        "continue-triggered entry stays out of a normal turn",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            fixture::header(&cfg, "Tarpi", "Tarpi01")
                .pointer("/chat_metadata/tarpi_lore_state")
                .is_some()
        }),
        "timed lore state persisted in chat metadata",
    );

    type_line(&s, "/continue");
    check(
        s.wait_for("Lore reply five", "continue lore reply"),
        "/continue turn lands",
    );
    check(
        prompt(&mock).contains("CONTINUE_LORE"),
        "continue trigger lets its entry activate",
    );
    s.stop();
}

/// A small valid 1x1 PNG.
const DOT_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lK3Q6wAAAABJRU5ErkJggg==";

pub fn sc_preset_parity() {
    let mock = MockServer::start("chat", 10);
    mock.set_scripted(vec![
        "Media reply.".into(),
        "Continue reply.".into(),
        "Regen reply.".into(),
        "Swipe reply.".into(),
        "Summary reply.".into(),
    ]);
    let setup = |cfg: &Path| {
        // Card with a known description so persona positioning is easy to assert.
        let card_path = cfg.join("characters/Tarpi.json");
        let mut card: Value =
            serde_json::from_str(&std::fs::read_to_string(&card_path).unwrap()).unwrap();
        card["description"] = json!("KNOWN_DESC.");
        card["data"]["description"] = json!("KNOWN_DESC.");
        std::fs::write(&card_path, serde_json::to_string_pretty(&card).unwrap()).unwrap();
        // Persona after the character description.
        std::fs::write(
            cfg.join("persona/user.yaml"),
            "name: User\ntitle: The cool one\ndescription: PERSONA_AFTER_CHAR\nposition: 1\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
        )
        .unwrap();
        let preset = json!({
            "name": "Parity",
            "media_inlining": true,
            "request_images": false,
            "prompts": [
                {"identifier": "main", "name": "Main", "role": "system", "content": "", "system_prompt": true, "marker": true},
                {"identifier": "charDescription", "name": "Char description", "marker": true},
                {"identifier": "personaDescription", "name": "Persona description", "marker": true},
                {"identifier": "only-continue", "name": "Continue block", "role": "system", "content": "CONTINUE_TRIGGER_BLOCK", "marker": false, "injection_trigger": ["continue"]},
                {"identifier": "only-regen", "name": "Regen block", "role": "system", "content": "REGEN_TRIGGER_BLOCK", "marker": false, "injection_trigger": ["regenerate"]},
                {"identifier": "only-swipe", "name": "Swipe block", "role": "system", "content": "SWIPE_TRIGGER_BLOCK", "marker": false, "injection_trigger": ["swipe"]},
                {"identifier": "only-quiet", "name": "Quiet block", "role": "system", "content": "QUIET_TRIGGER_BLOCK", "marker": false, "injection_trigger": ["quiet"]},
                {"identifier": "chatHistory", "name": "Chat history", "marker": true},
                {"identifier": "jailbreak", "name": "Post history", "role": "system", "content": "POST_RULE", "system_prompt": true, "marker": true}
            ],
            "prompt_order": [{"character_id": 100001, "order": [
                {"identifier": "main", "enabled": true},
                {"identifier": "charDescription", "enabled": true},
                {"identifier": "personaDescription", "enabled": true},
                {"identifier": "only-continue", "enabled": true},
                {"identifier": "only-regen", "enabled": true},
                {"identifier": "only-swipe", "enabled": true},
                {"identifier": "only-quiet", "enabled": true},
                {"identifier": "chatHistory", "enabled": true},
                {"identifier": "jailbreak", "enabled": true}
            ]}],
            "extensions": {"regex_scripts": []}
        });
        std::fs::create_dir_all(cfg.join("presets")).unwrap();
        std::fs::write(
            cfg.join("presets/parity.json"),
            serde_json::to_string_pretty(&preset).unwrap(),
        )
        .unwrap();
        std::fs::write(cfg.join("presets/active"), "parity\n").unwrap();
    };
    let (xdg, cfg) = fixture::make_xdg("parity", 4, Some(|p: &Path| setup(p)));
    fixture::write_api(&cfg, "chat", mock.port(), "vision: true\n", None, "");
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (110, 32));
    s.wait_splash();
    let last_text = |mock: &Arc<MockServer>| -> String {
        let bodies = gen_bodies(mock, "/v1/chat/completions");
        bodies
            .last()
            .map(|b| serde_json::to_string(b).unwrap_or_default())
            .unwrap_or_default()
    };
    type_line(
        &s,
        &format!("look ![dot](data:image/png;base64,{DOT_PNG_B64})"),
    );
    let landed = wait_until(Duration::from_secs(10), || {
        s.text().contains("Media reply.")
            || chat_msgs(&cfg, "Tarpi", "Tarpi01")
                .iter()
                .any(|m| jstr(m, "mes") == "Media reply.")
    });
    if landed && !s.text().contains("Media reply.") {
        // An inline image resolving can keep the viewport anchored above the
        // newly arrived reply (intentional resize anchoring). Scroll to it,
        // as the ↓ indicator offers, then assert the reply is visible.
        for _ in 0..6 {
            s.key("PageDown");
            if wait_until(Duration::from_millis(300), || {
                s.text().contains("Media reply.")
            }) {
                break;
            }
        }
    }
    check(
        landed && s.text().contains("Media reply."),
        "media inline reply lands and can be scrolled into view",
    );
    let body = last_text(&mock);
    check(
        body.contains("PERSONA_AFTER_CHAR") && body.contains("KNOWN_DESC.\\nPERSONA_AFTER_CHAR"),
        "persona position 1 follows the character description",
    );
    check(
        body.contains("image_url") && body.contains("data:image/png;base64,"),
        "chat image was inlined as an OpenAI image_url part",
    );
    check(
        !body.contains("CONTINUE_TRIGGER_BLOCK")
            && !body.contains("REGEN_TRIGGER_BLOCK")
            && !body.contains("SWIPE_TRIGGER_BLOCK")
            && !body.contains("QUIET_TRIGGER_BLOCK"),
        "mode-triggered blocks stay out of a normal turn",
    );
    // /prompt shows the media-aware preview (post-prompt page) and the
    // after-character persona (pre-prompt page).
    type_line(&s, "/prompt");
    check(
        s.wait_for("pre-prompt", "prompt preview opens"),
        "/prompt opens on the pre-prompt page",
    );
    check(
        s.wait_for("PERSONA_AFTER_CHAR", "prompt preview persona"),
        "/prompt shows the after-character persona",
    );
    s.key("Tab");
    check(
        s.wait_for("[image: dot]", "prompt preview placeholder"),
        "/prompt shows the image placeholder on the post-prompt page",
    );
    s.key("Enter");
    check(s.wait_for("SEND", "prompt closes"), "Enter closes /prompt");
    type_line(&s, "/continue");
    check(
        s.wait_for("Continue reply.", "continue reply lands"),
        "/continue reply lands",
    );
    let body = last_text(&mock);
    check(
        body.contains("CONTINUE_TRIGGER_BLOCK"),
        "continue trigger includes its block",
    );
    check(
        !body.contains("REGEN_TRIGGER_BLOCK") && !body.contains("SWIPE_TRIGGER_BLOCK"),
        "continue keeps other mode blocks out",
    );
    type_line(&s, "/regen");
    check(
        s.wait_for("Regen reply.", "regen reply lands"),
        "/regen reply lands",
    );
    let body = last_text(&mock);
    check(
        body.contains("REGEN_TRIGGER_BLOCK") && !body.contains("SWIPE_TRIGGER_BLOCK"),
        "regenerate trigger is distinct from swipe",
    );
    type_line(&s, "/swipe");
    check(
        s.wait_for("Swipe reply.", "swipe reply lands"),
        "/swipe reply lands",
    );
    let body = last_text(&mock);
    check(
        body.contains("SWIPE_TRIGGER_BLOCK") && !body.contains("REGEN_TRIGGER_BLOCK"),
        "swipe trigger is distinct from regenerate",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            chat_msgs(&cfg, "Tarpi", "Tarpi01")
                .iter()
                .any(|m| m.get("mes").and_then(Value::as_str) == Some("Swipe reply."))
        }),
        "swipe reply persisted",
    );
    // /summarize is the quiet generation path: only quiet-triggered blocks
    // are included, and the summary branch is saved.
    type_line(&s, "/summarize");
    check(
        wait_until(Duration::from_secs(10), || {
            last_text(&mock).contains("QUIET_TRIGGER_BLOCK")
        }),
        "quiet summary request includes the quiet-triggered block",
    );
    check(
        !last_text(&mock).contains("CONTINUE_TRIGGER_BLOCK")
            && !last_text(&mock).contains("SWIPE_TRIGGER_BLOCK"),
        "quiet summary leaves other mode blocks out",
    );
    check(
        wait_until(Duration::from_secs(10), || {
            std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl"))
                .unwrap_or_default()
                .contains("Summary reply.")
        }),
        "quiet summary branch persisted",
    );
    s.stop();
}

pub fn sc_tools_unsupported_connection() {
    let mock = MockServer::start("openai", 5);
    mock.set_scripted(vec!["Should not be called.".into()]);
    let (s, _cfg) = launch_chat_simple("toolsunsup", Some(&mock), "openai");
    type_line(&s, "/tools on");
    type_line(&s, "hello with unsupported tools");
    let hit = s.wait_for_any(
        &["does not support tool calling", "/tools off"],
        "unsupported tools error",
    );
    check(
        hit.is_some(),
        "enabling tools on a text-completion backend reports an explicit pre-send error",
    );
    check(
        wait_until(Duration::from_millis(300), || {
            gen_bodies(&mock, "/v1/completions").is_empty()
        }),
        "no completion request is sent when tools are unsupported",
    );
    s.capture("tools-unsupported");
    s.stop();
}

pub fn sc_backend_error_recovery() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_error(true);
    let (s, cfg) = launch_chat_simple("errrec", Some(&mock), "llamacpp");
    let before = last_assistant(&cfg, "Tarpi", "Tarpi01").get("mes").cloned();
    type_line(&s, "this will fail");
    let hit = s.wait_for_any(&["mock boom", "500", "error"], "error surfaces");
    check(hit.is_some(), "backend 500 surfaces on screen");
    s.capture("chat-backend-error");
    let bogus = wait_until(Duration::from_millis(300), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .iter()
            .any(|m| jstr(m, "mes") == "Mock llamacpp reply.")
    });
    check(!bogus, "no bogus assistant message from failed generation");
    mock.set_error(false);
    mock.set_scripted(vec!["Recovered reply.".into()]);
    type_line(&s, "try again");
    check(
        s.wait_for("Recovered reply", "recovery"),
        "generation works again after the error",
    );
    // The reply streams onto the screen before the writer actor has acked
    // the save; wait for the persisted chat line, like the other scenarios.
    let persisted = wait_until(Duration::from_secs(5), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Recovered reply."
    });
    check(persisted, "recovery reply persisted");
    check(before.is_some(), "fixture intact");
    s.stop();
}

pub fn sc_backend_unreachable() {
    let port = free_port(false);
    let (xdg, cfg) = make_xdg("unreach", 6, None::<fn(&Path)>);
    fixture::write_api(&cfg, "llamacpp", port, "", None, "");
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    type_line(&s, "anyone there?");
    let hit = s.wait_for_any_timeout(
        &["refused", "connect", "error", "down"],
        Duration::from_secs(15),
        "unreachable error",
    );
    check(hit.is_some(), "unreachable backend surfaces an error");
    s.capture("chat-backend-unreachable");
    check(s.alive(), "tarpi still alive after connection failure");
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "/quit still exits cleanly",
    );
    s.stop();
}

fn launch_catalog(
    tag: &str,
    mock: &Arc<MockServer>,
    kind: &str,
    api_key: &str,
    extra_params: &str,
    model: Option<&str>,
) -> (Sess, PathBuf) {
    let (xdg, cfg) = make_xdg(tag, 6, None::<fn(&Path)>);
    fixture::write_catalog_api(&cfg, kind, mock.port(), api_key, extra_params, model, "");
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    (s, cfg)
}

fn catalog_reasoning_persisted(cfg: &Path, needle: &str) -> bool {
    last_assistant(cfg, "Tarpi", "Tarpi01")
        .pointer("/extra/reasoning")
        .and_then(|v| v.as_str())
        .map(|r| r.contains(needle))
        .unwrap_or(false)
}

fn status_shows_exact(s: &Sess, value: &str) -> bool {
    let text = s.text();
    text.contains(&format!("{value} tokens")) && !text.contains(&format!("~{value}"))
}

/// xAI catalog profile: flat reasoning_effort policy, `reasoning` alias trace,
/// `stream_options.include_usage`, and authoritative total_tokens arithmetic
/// (total 1476 includes separately reported reasoning; prompt+completion is
/// only 1339, so a wrong recomputation would surface in the status row).
pub fn sc_backend_catalog_xai() {
    let mock = MockServer::start("catalog-openai", 5);
    mock.set_scripted(vec!["xAI catalog reply.".into()]);
    mock.set_reasons(vec!["xAI hidden thought".into()]);
    mock.set_reasoning_field("reasoning");
    mock.set_usage(json!({
        "prompt_tokens": 1269,
        "completion_tokens": 70,
        "total_tokens": 1476,
        "completion_tokens_details": {"reasoning_tokens": 137},
        "prompt_tokens_details": {"cached_tokens": 1152}
    }));
    let (s, cfg) = launch_catalog(
        "catxai",
        &mock,
        "xai",
        "xai-key",
        "reasoning_effort: high\n",
        Some("grok-test"),
    );
    type_line(&s, "hello xai");
    check(
        s.wait_for("xAI catalog reply", "catalog xai reply"),
        "xAI catalog reply streams to the screen",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "xAI catalog reply."
        }),
        "xAI catalog reply persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            catalog_reasoning_persisted(&cfg, "xAI hidden thought")
        }),
        "provider reasoning from `reasoning` alias persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        bodies.len() == 1,
        &format!("one xAI chat request sent ({})", bodies.len()),
    );
    if let Some(body) = bodies.last() {
        check(
            jstr(body, "reasoning_effort") == "high",
            "xAI request sends flat reasoning_effort=high",
        );
        check(
            body.pointer("/stream_options/include_usage") == Some(&json!(true)),
            "xAI streamed request asks for usage",
        );
        check(
            body.get("messages").and_then(|m| m.as_array()).is_some(),
            "xAI request uses chat messages",
        );
    }
    check(
        mock.requests().iter().any(|r| {
            r.path == "/v1/chat/completions"
                && r.headers
                    .get("authorization")
                    .map(|v| v == "Bearer xai-key")
                    .unwrap_or(false)
        }),
        "xAI bearer auth header sent",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            status_shows_exact(&s, "1,476")
        }),
        "status row shows authoritative xAI total 1,476 tokens (not 1,339)",
    );
    s.stop();
}

/// Anthropic native Messages: adaptive thinking + output_config, `x-api-key`
/// and version headers, split streamed usage merged into one report, and
/// opt-in structured `/v1/messages/count_tokens` preflight count.
pub fn sc_backend_catalog_anthropic() {
    let mock = MockServer::start("catalog-anthropic", 5);
    mock.set_scripted(vec!["Anthropic catalog reply.".into()]);
    mock.set_reasons(vec!["Anthropic hidden thought".into()]);
    let (s, cfg) = launch_catalog(
        "catanthropic",
        &mock,
        "anthropic",
        "sk-ant-harness",
        "use_tokenizer: true\nreasoning_effort: high\n",
        Some("claude-test"),
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths()
                .iter()
                .any(|p| p == "/v1/messages/count_tokens")
        }),
        "Anthropic preflight count hits /v1/messages/count_tokens",
    );
    let counts = gen_bodies(&mock, "/v1/messages/count_tokens");
    check(
        counts.len() == 1
            && jstr(&counts[0], "model") == "claude-test"
            && counts[0]
                .get("messages")
                .and_then(|m| m.as_array())
                .is_some(),
        "Anthropic count body carries model + structured messages",
    );
    if let Some(body) = counts.last() {
        check(
            body.get("system")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty()),
            "Anthropic count body carries top-level system",
        );
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "321")),
        "Anthropic count response (321) is shown exact",
    );
    type_line(&s, "hello claude");
    check(
        s.wait_for("Anthropic catalog reply", "catalog anthropic reply"),
        "Anthropic native streamed reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Anthropic catalog reply."
        }),
        "Anthropic reply persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            catalog_reasoning_persisted(&cfg, "Anthropic hidden thought")
        }),
        "Anthropic thinking delta persisted as reasoning",
    );
    let bodies = gen_bodies(&mock, "/v1/messages");
    check(
        bodies.len() == 1,
        &format!("one Anthropic native request sent ({})", bodies.len()),
    );
    if let Some(body) = bodies.last() {
        check(
            body.get("thinking") == Some(&json!({"type": "adaptive"}))
                && body.pointer("/output_config/effort") == Some(&json!("high")),
            "Anthropic request uses adaptive thinking + output_config.effort",
        );
        check(
            body.get("system").is_some()
                && body.pointer("/messages/0/role").and_then(|v| v.as_str()) != Some("system"),
            "Anthropic request lifts system out of messages",
        );
    }
    check(
        mock.requests().iter().any(|r| {
            r.path == "/v1/messages"
                && r.headers
                    .get("x-api-key")
                    .map(|v| v == "sk-ant-harness")
                    .unwrap_or(false)
                && r.headers.contains_key("anthropic-version")
        }),
        "Anthropic auth uses x-api-key + anthropic-version",
    );
    // input 100 + cache read 50 + cache write 10 + output 20 = 180.
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "180")),
        "status row shows merged Anthropic stream usage total 180",
    );
    s.stop();
}

/// Gemini native generateContent stream: x-goog-api-key, thinkingConfig,
/// thought-flagged parts, usageMetadata total (including thoughts) and
/// opt-in `:countTokens` preflight count.
pub fn sc_backend_catalog_gemini() {
    let mock = MockServer::start("catalog-gemini", 5);
    mock.set_scripted(vec!["Gemini catalog reply.".into()]);
    mock.set_reasons(vec!["Gemini hidden thought".into()]);
    let (s, cfg) = launch_catalog(
        "catgemini",
        &mock,
        "gemini",
        "g-key",
        "use_tokenizer: true\nreasoning_effort: high\n",
        Some("gemini-test"),
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths()
                .iter()
                .any(|p| p == "/v1beta/models/gemini-test:countTokens")
        }),
        "Gemini preflight count hits :countTokens",
    );
    let counts = gen_bodies(&mock, "/v1beta/models/gemini-test:countTokens");
    check(
        counts.len() == 1
            && counts[0]
                .get("contents")
                .and_then(|c| c.as_array())
                .is_some()
            && counts[0]
                .pointer("/systemInstruction/parts/0/text")
                .is_some(),
        "Gemini count body has native contents + systemInstruction",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "222")),
        "Gemini count response (222) is shown exact",
    );
    type_line(&s, "hello gemini");
    check(
        s.wait_for("Gemini catalog reply", "catalog gemini reply"),
        "Gemini native streamed reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Gemini catalog reply."
        }),
        "Gemini reply persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            catalog_reasoning_persisted(&cfg, "Gemini hidden thought")
        }),
        "Gemini thought-flagged part persisted as reasoning",
    );
    let bodies = gen_bodies(&mock, "/v1beta/models/gemini-test:streamGenerateContent");
    check(
        bodies.len() == 1,
        &format!("one Gemini native stream request sent ({})", bodies.len()),
    );
    if let Some(body) = bodies.last() {
        check(
            body.pointer("/generationConfig/thinkingConfig/thinkingLevel") == Some(&json!("high"))
                && body.pointer("/generationConfig/thinkingConfig/includeThoughts")
                    == Some(&json!(true)),
            "Gemini request maps effort to thinkingConfig.thinkingLevel + includeThoughts",
        );
    }
    check(
        mock.requests().iter().any(|r| {
            r.path == "/v1beta/models/gemini-test:streamGenerateContent"
                && r.headers
                    .get("x-goog-api-key")
                    .map(|v| v == "g-key")
                    .unwrap_or(false)
        }),
        "Gemini auth uses x-goog-api-key",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "9")),
        "status row shows Gemini usageMetadata total 9 (incl. thoughts)",
    );
    s.stop();
}

/// Cohere v2 native chat stream: thinking toggle, content-delta
/// thinking/text, message-end usage and `/v1/tokenize` preflight count.
pub fn sc_backend_catalog_cohere() {
    let mock = MockServer::start("catalog-cohere", 5);
    mock.set_scripted(vec!["Cohere catalog reply.".into()]);
    mock.set_reasons(vec!["Cohere hidden thought".into()]);
    let (s, cfg) = launch_catalog(
        "catcohere",
        &mock,
        "cohere",
        "co-key",
        "use_tokenizer: true\nreasoning_effort: high\n",
        Some("command-test"),
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths().iter().any(|p| p == "/v1/tokenize")
        }),
        "Cohere preflight count hits /v1/tokenize",
    );
    let counts = gen_bodies(&mock, "/v1/tokenize");
    check(
        counts
            .last()
            .map(|b| jstr(b, "model") == "command-test" && !jstr(b, "text").is_empty())
            .unwrap_or(false),
        "Cohere tokenize body sends model + prompt text",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "5")),
        "Cohere tokenize response (5) is shown exact",
    );
    type_line(&s, "hello cohere");
    check(
        s.wait_for("Cohere catalog reply", "catalog cohere reply"),
        "Cohere native streamed reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Cohere catalog reply."
        }),
        "Cohere reply persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            catalog_reasoning_persisted(&cfg, "Cohere hidden thought")
        }),
        "Cohere content-delta thinking persisted as reasoning",
    );
    let bodies = gen_bodies(&mock, "/v2/chat");
    check(
        bodies.len() == 1,
        &format!("one Cohere native request sent ({})", bodies.len()),
    );
    if let Some(body) = bodies.last() {
        check(
            body.pointer("/thinking/type").and_then(|v| v.as_str()) == Some("enabled"),
            "Cohere request enables thinking",
        );
    }
    check(
        mock.requests().iter().any(|r| {
            r.path == "/v2/chat"
                && r.headers
                    .get("authorization")
                    .map(|v| v == "Bearer co-key")
                    .unwrap_or(false)
        }),
        "Cohere bearer auth header sent",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "10")),
        "status row shows Cohere message-end usage total 10",
    );
    s.stop();
}

/// OptionalRetry stream-usage policy: Hugging Face rejects a request carrying
/// stream_options with a pre-stream 400; tarpi retries once without the field
/// and the reply/usage arrive normally.
pub fn sc_backend_catalog_retry() {
    let mock = MockServer::start("catalog-openai", 5);
    mock.set_scripted(vec!["HF retry reply.".into()]);
    mock.set_reasons(vec!["HF hidden thought".into()]);
    mock.fail_first_stream_options();
    let (s, cfg) = launch_catalog(
        "catretry",
        &mock,
        "huggingface",
        "hf_test",
        "reasoning_effort: medium\n",
        Some("mock-model"),
    );
    type_line(&s, "hello huggingface");
    check(
        s.wait_for("HF retry reply", "catalog retry reply"),
        "reply lands after one stream_options retry",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "HF retry reply."
        }),
        "retried reply persisted",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            catalog_reasoning_persisted(&cfg, "HF hidden thought")
        }),
        "retried stream still delivers reasoning",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        bodies.len() == 2,
        &format!("first request + one retry sent ({})", bodies.len()),
    );
    if bodies.len() == 2 {
        check(
            bodies[0].get("stream_options").is_some(),
            "first attempt includes stream_options",
        );
        check(
            bodies[1].get("stream_options").is_none(),
            "retry omits stream_options",
        );
        check(
            jstr(&bodies[1], "reasoning_effort") == "medium" && bodies[1].get("messages").is_some(),
            "retry preserves reasoning + messages",
        );
    }
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "15")),
        "retried stream usage total 15 is shown exact",
    );
    s.stop();
}

/// Local catalog profile (llama.cpp server): preflight counting is on by
/// default, uses `/tokenize` without the hosted opt-in, and response usage
/// stays exact.
pub fn sc_backend_catalog_local() {
    let mock = MockServer::start("catalog-openai", 5);
    mock.set_scripted(vec!["Local catalog reply.".into()]);
    let (s, cfg) = launch_catalog(
        "catlocal",
        &mock,
        "llamacpp_server",
        "",
        "",
        Some("mock-model"),
    );
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths().iter().any(|p| p == "/tokenize")
        }),
        "local catalog profile auto-enables /tokenize counting",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "42")),
        "local /tokenize count (42) is shown exact before any reply",
    );
    type_line(&s, "hello local catalog");
    check(
        s.wait_for("Local catalog reply", "local catalog reply"),
        "local catalog reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Local catalog reply."
        }),
        "local catalog reply persisted",
    );
    let bodies = gen_bodies(&mock, "/v1/chat/completions");
    check(
        bodies.len() == 1
            && bodies[0].pointer("/stream_options/include_usage") == Some(&json!(true)),
        "local catalog chat request asks for stream usage",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || status_shows_exact(&s, "15")),
        "local catalog usage total 15 is shown exact",
    );
    s.stop();
}

/// `/api` provider catalog picker: 50+ entries, filter, Esc cancel, Enter
/// adds a profile with its default URL and saves it to api.yaml.
/// Env-gated real-network provider probe. Without `TARPI_LIVE_PROBES` this
/// scenario is a no-op skip; with it, profiles that have credentials + model
/// env vars are probed and a Markdown + JSON observation report is written.
pub fn sc_provider_probe() {
    use crate::provider_probe as pp;
    use std::collections::HashMap;
    let env: HashMap<String, String> = std::env::vars().collect();
    let profiles = match pp::requested_profiles(&env) {
        Ok(None) => {
            check(
                true,
                "live provider probes skipped (set TARPI_LIVE_PROBES=xai,anthropic or all; see tools/live-harness/README.md)",
            );
            return;
        }
        Err(e) => {
            check(false, &format!("TARPI_LIVE_PROBES invalid: {e}"));
            return;
        }
        Ok(Some(v)) => v,
    };
    let mut targets = Vec::new();
    let mut observations = Vec::new();
    for profile in profiles {
        match pp::resolve_target(profile, &env) {
            pp::TargetResolution::Run(t) => targets.push(t),
            pp::TargetResolution::Skip(reason) => {
                let model_key = format!("TARPI_LIVE_MODEL_{}", pp::env_suffix(profile.id));
                let model = env.get(&model_key).cloned().unwrap_or_default();
                observations.push(pp::ProbeObservation::skipped(profile, &model, &reason));
            }
        }
    }
    if !targets.is_empty() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build probe runtime");
        observations.extend(rt.block_on(pp::probe_targets(&targets)));
    }
    let date = pp::today_utc();
    let md = pp::markdown_report(&date, &observations);
    let js = pp::json_report(&date, &observations);
    let base = std::env::var_os("TARPI_LIVE_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| fixture::root().join("target/live-harness/provider-probe-report.md"));
    let (md_path, json_path) = match pp::write_reports(&base, &md, &js) {
        Ok(paths) => {
            check(
                true,
                &format!("live probe report written: {}", paths.0.display()),
            );
            check(
                true,
                &format!("live probe JSON written: {}", paths.1.display()),
            );
            paths
        }
        Err(e) => {
            check(false, &format!("could not write live probe report: {e}"));
            return;
        }
    };
    let secrets: Vec<String> = env
        .iter()
        .filter(|(k, _)| k.starts_with("TARPI_LIVE_KEY_"))
        .map(|(_, v)| v.clone())
        .filter(|v| v.trim().len() >= 4)
        .collect();
    let md_on_disk = std::fs::read_to_string(&md_path).unwrap_or_default();
    let js_on_disk = std::fs::read_to_string(&json_path).unwrap_or_default();
    check(
        secrets
            .iter()
            .all(|k| !md_on_disk.contains(k) && !js_on_disk.contains(k)),
        "live probe reports contain no API key values",
    );
    let skipped = observations
        .iter()
        .filter(|o| o.status == "skipped")
        .count();
    if targets.is_empty() {
        check(
            true,
            &format!("no live probe targets runnable ({skipped} skipped for missing keys/models)"),
        );
    } else {
        for target in &targets {
            if let Some(o) = observations
                .iter()
                .find(|o| o.profile == target.profile.id && o.status != "skipped")
            {
                let extra = o.error.clone().unwrap_or_default();
                check_extra(
                    o.status == "ok",
                    &format!(
                        "live probe {}: status={} http={:?} reasoning={} count={}",
                        o.profile, o.status, o.http_status, o.reasoning_attempt, o.count.status
                    ),
                    &extra,
                );
            }
        }
        if skipped > 0 {
            check(
                true,
                &format!("{skipped} requested profiles skipped for missing env"),
            );
        }
    }
}

/// Mock-backed self-test for the provider probe harness: exercises the same
/// HTTP probe/report code against the catalog mock servers without network
/// credentials, including reasoning rejection + baseline retry and redaction.
pub fn sc_provider_probe_selftest() {
    use crate::provider_probe as pp;
    let xai = MockServer::start("catalog-openai", 0);
    xai.set_scripted(vec!["probe ok".into()]);
    xai.set_reasons(vec!["probe thought".into()]);
    xai.set_reasoning_field("reasoning");
    let rejected = MockServer::start("catalog-openai", 0);
    rejected.set_scripted(vec!["baseline ok".into()]);
    rejected.reject_reasoning(true);
    let anthropic = MockServer::start("catalog-anthropic", 0);
    anthropic.set_scripted(vec!["probe ok".into()]);
    anthropic.set_reasons(vec!["probe thought".into()]);
    let gemini = MockServer::start("catalog-gemini", 0);
    gemini.set_scripted(vec!["probe ok".into()]);
    gemini.set_reasons(vec!["probe thought".into()]);
    let cohere = MockServer::start("catalog-cohere", 0);
    cohere.set_scripted(vec!["probe ok".into()]);
    cohere.set_reasons(vec!["probe thought".into()]);

    let targets = vec![
        pp::ProbeTarget::new(
            "xai",
            format!("http://127.0.0.1:{}", xai.port()),
            "sk-selftest-xai-secret".into(),
            "mock-grok".into(),
            "high",
            5000,
        )
        .unwrap(),
        pp::ProbeTarget::new(
            "openai_cloud",
            format!("http://127.0.0.1:{}", rejected.port()),
            "sk-selftest-reject-secret".into(),
            "mock-gpt".into(),
            "high",
            5000,
        )
        .unwrap(),
        pp::ProbeTarget::new(
            "anthropic",
            format!("http://127.0.0.1:{}", anthropic.port()),
            "sk-selftest-ant-secret".into(),
            "mock-claude".into(),
            "high",
            5000,
        )
        .unwrap(),
        pp::ProbeTarget::new(
            "gemini",
            format!("http://127.0.0.1:{}", gemini.port()),
            "sk-selftest-gem-secret".into(),
            "gemini-test".into(),
            "high",
            5000,
        )
        .unwrap(),
        pp::ProbeTarget::new(
            "cohere",
            format!("http://127.0.0.1:{}", cohere.port()),
            "sk-selftest-co-secret".into(),
            "mock-command".into(),
            "high",
            5000,
        )
        .unwrap(),
    ];
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let obs = rt.block_on(pp::probe_targets(&targets));
    let find = |id: &str| obs.iter().find(|o| o.profile == id).unwrap();

    let ox = find("xai");
    check(
        ox.status == "ok"
            && ox.reasoning_attempt == "accepted"
            && ox
                .reasoning_fields
                .iter()
                .any(|f| f.contains("reasoning_effort"))
            && ox.trace_fields.iter().any(|f| f == "reasoning")
            && ox.usage_keys.iter().any(|k| k == "total_tokens")
            && ox
                .stream_usage_placement
                .iter()
                .any(|p| p == "usage-only-chunk(empty choices)")
            && ox.count.status == "not_supported",
        "probe records xAI reasoning fields, `reasoning` trace, usage keys, placement and no count route",
    );

    let or = find("openai_cloud");
    check(
        or.status == "ok"
            && or.reasoning_attempt == "rejected"
            && or.reasoning_http_status == Some(400)
            && or
                .reasoning_fields
                .iter()
                .any(|f| f.contains("reasoning_effort"))
            && or.usage_keys.iter().any(|k| k == "total_tokens")
            && or.trace_fields.is_empty(),
        "probe records rejected reasoning field and retries baseline without it",
    );

    let oa = find("anthropic");
    check(
        oa.status == "ok"
            && oa.reasoning_attempt == "accepted"
            && oa.trace_fields.iter().any(|f| f == "delta.thinking")
            && oa.usage_keys.iter().any(|k| k == "input_tokens")
            && oa.usage_keys.iter().any(|k| k == "output_tokens")
            && oa.usage_keys.iter().any(|k| k == "cache_read_input_tokens")
            && oa
                .stream_usage_placement
                .iter()
                .any(|p| p == "message_start.message.usage")
            && oa
                .stream_usage_placement
                .iter()
                .any(|p| p == "message_delta.usage")
            && oa.count.status == "ok"
            && oa.count.count == Some(321),
        "probe records Anthropic split streamed usage, thinking delta and count_tokens (321)",
    );

    let og = find("gemini");
    check(
        og.status == "ok"
            && og.reasoning_attempt == "accepted"
            && og.trace_fields.iter().any(|f| f == "parts[].thought")
            && og.usage_keys.iter().any(|k| k == "thoughtsTokenCount")
            && og
                .stream_usage_placement
                .iter()
                .any(|p| p == "chunk.usageMetadata")
            && og.count.status == "ok"
            && og.count.count == Some(222),
        "probe records Gemini thought parts, usageMetadata keys and countTokens (222)",
    );

    let oc = find("cohere");
    check(
        oc.status == "ok"
            && oc.reasoning_attempt == "accepted"
            && oc
                .trace_fields
                .iter()
                .any(|f| f == "delta.message.content.thinking")
            && oc.usage_keys.iter().any(|k| k == "tokens.input_tokens")
            && oc
                .stream_usage_placement
                .iter()
                .any(|p| p == "message-end.delta.usage")
            && oc.count.status == "ok"
            && oc.count.count == Some(5),
        "probe records Cohere thinking delta, message-end usage and tokenize count (5)",
    );

    let date = pp::today_utc();
    let md = pp::markdown_report(&date, &obs);
    let js = pp::json_report(&date, &obs);
    let base = fixture::root().join("target/live-harness/provider-probe-selftest.md");
    let (md_path, json_path) = pp::write_reports(&base, &md, &js).expect("write selftest report");
    check(
        md_path.exists()
            && json_path.exists()
            && md.contains("| Profile | Model | Status |")
            && md.contains("`xai`")
            && md.contains("`anthropic`")
            && js["profiles"].as_array().map(|a| a.len()) == Some(5),
        "probe report writes Markdown + JSON with required columns and all profiles",
    );
    let md_on_disk = std::fs::read_to_string(&md_path).unwrap_or_default();
    let js_on_disk = std::fs::read_to_string(&json_path).unwrap_or_default();
    let secrets = [
        "sk-selftest-xai-secret",
        "sk-selftest-reject-secret",
        "sk-selftest-ant-secret",
        "sk-selftest-gem-secret",
        "sk-selftest-co-secret",
    ];
    check(
        secrets
            .iter()
            .all(|s| !md_on_disk.contains(s) && !js_on_disk.contains(s)),
        "probe reports contain no API key values or raw responses",
    );
}

pub fn sc_api_provider_picker() {
    let mock = MockServer::start("llamacpp", 5);
    let (s, cfg) = launch_chat_simple("catpick", Some(&mock), "llamacpp");
    type_line(&s, "/api");
    check(
        s.wait_for_any(&["llama.cpp", "local"], "/api opens")
            .is_some(),
        "/api manager opens on the legacy connection",
    );
    s.send_settle("n", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("New connection: kind")
                && t.contains("56 of 56 providers")
                && t.contains("Filter:")
                && t.contains("Generic endpoints")
                && t.contains("Frontier cloud APIs")
                && t.contains("Generic text completion")
                && t.contains("Generic chat completion")
                && !t.contains("[Generic]")
                && !t.contains("[Frontier")
        }),
        "catalog picker opens grouped (no inline tags), with generic rows and a visible filter line",
    );
    check(
        !s.text().contains("[Generic]") && !s.text().contains("[Frontier"),
        "provider rows carry no [category] tag text",
    );
    s.capture("provider-catalog-picker");
    // Scrolling to the end and back to the top keeps group headings and the
    // selected row visible.
    s.key("End");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Local / self-hosted") && t.contains("Docker Model Runner")
        }),
        "End scrolls to the last group with its heading visible",
    );
    s.key("Home");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Generic endpoints")
                && t.contains("Generic text completion")
                && t.contains("Generic chat completion")
        }),
        "Home returns to the top with the Generic endpoints heading visible",
    );
    // Esc cancels without adding a connection.
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("New connection: kind")
        }),
        "Esc cancels the catalog picker",
    );
    // Reopen, filter to BeaverNet, pick it.
    s.send_settle("n", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("New connection: kind")
        }),
        "catalog picker reopens",
    );
    s.send_settle("beaver", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("BeaverNet")
                && t.contains("Filter: beaver")
                && t.contains("1 of 56 providers")
                && t.contains("Gateways and routers")
                && !t.contains("[Gateway")
        }),
        "typing filters the catalog to BeaverNet with a clear filter display and kept group header",
    );
    s.capture("provider-catalog-picker-filtered");
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("https://net.beaverai.org/v1") && !t.contains("(locked)")
        }),
        "Enter adds BeaverNet with its catalog default URL (grayed, no locked label)",
    );
    // The catalog address row is locked: Enter opens no Address editor
    // (the settings list, with its Connections column, stays on screen
    // instead of a modal covering it).
    s.key("Down");
    s.send_settle("\r", Duration::from_millis(120));
    check(
        s.text().contains("Connections"),
        "catalog profile Address row does not open the editor",
    );
    s.send_settle("s", Duration::from_millis(150));
    let saved = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .map(|t| {
                t.contains("kind: beavernet")
                    && t.contains("url: https://net.beaverai.org/v1")
                    && t.contains("kind: llamacpp")
            })
            .unwrap_or(false)
    });
    check(saved, "api.yaml saves the catalog profile and keeps legacy");
    // The two newest gateway profiles are in the picker too.
    s.send_settle("n", Duration::from_millis(80));
    s.send_settle("refuse", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Refuseless") && t.contains("1 of 56 providers")
        }),
        "filtering finds the Refuseless catalog profile",
    );
    s.key("Ctrl+U");
    s.send_settle("sand", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("SandBase") && t.contains("1 of 56 providers")
        }),
        "filtering finds the SandBase catalog profile",
    );
    s.capture("provider-catalog-picker-sandbase");
    s.key("Esc");
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat from picker"),
        "q leaves /api after picking a provider",
    );
    s.stop();
}

/// Old schema-less `api.yaml`: provider-specific legacy `chat`/`openrouter`
/// connections auto-migrate once to catalog profiles and save themselves,
/// while generic text/chat and unknown custom-URL kinds stay.
pub fn sc_api_legacy_migration() {
    let (xdg, cfg) = make_xdg("apimigrate", 6, None::<fn(&Path)>);
    let old = "active: nanogpt
connections:
- name: beaverai
  kind: chat
  url: https://net.beaverai.org/v1
  api_key: k-beaver
  params:
    model: iamroot/vllm8002-vision/Qwen4-35B-A3B-Heavy-Deckard
    reasoning_effort: low
- name: nanogpt
  kind: chat
  url: https://api.nano-gpt.com/api/v1
  api_key: k-nano
  params:
    model: dealignai/qwen4-35b-a3b-abliterated
    reasoning_effort: off
- name: openrouter
  kind: openrouter
  url: https://openrouter.ai/api
  api_key: k-or
- name: custom_chat
  kind: chat
  url: https://custom.example.test/v1
  api_key: k-custom
- name: generic_text
  kind: openai
  url: https://api.openai.com/v1
  api_key: k-text
- name: local
  kind: llamacpp
  url: http://127.0.0.1:8888
  api_key: ''
  params:
    n_predict: 16384
- name: old_ollama
  kind: ollama
  url: http://127.0.0.1:11434
  api_key: ''
  params:
    num_predict: 512
";
    std::fs::write(cfg.join("api.yaml"), old).unwrap();
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    let migrated = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .map(|t| {
                t.contains("schema: 3")
                    && t.contains("kind: beavernet")
                    && t.contains("kind: nanogpt")
                    && t.contains("kind: openrouter_chat")
                    && t.contains("kind: llamacpp_server")
                    && t.contains("kind: ollama_chat")
                    && t.contains("kind: chat")
                    && t.contains("kind: openai")
                    && t.contains("name: custom_chat")
                    && t.contains("max_tokens: 16384")
                    && t.contains("max_tokens: 512")
            })
            .unwrap_or(false)
    });
    let saved = std::fs::read_to_string(cfg.join("api.yaml")).unwrap_or_default();
    check_extra(
        migrated,
        "old api.yaml migrates legacy beaver/nano/openrouter/llama.cpp/ollama connections once and saves",
        &saved.replace("k-beaver", "<key>"),
    );
    check(
        saved.contains("reasoning_effort: low") && saved.contains("reasoning_effort: off"),
        "migration preserves params (model and reasoning effort)",
    );
    check(s.alive(), "tarpi stays alive after auto-migration");
    s.stop();
}

pub fn sc_send_persist() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Persisted reply.".into()]);
    let (s, cfg) = launch_chat_simple("persist", Some(&mock), "llamacpp");
    type_line(&s, "persist me please");
    check(s.wait_for("Persisted reply", "reply"), "reply lands");
    let ok = wait_until(Duration::from_secs(5), || {
        let users: Vec<_> = chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .into_iter()
            .filter(|m| jbool(m, "is_user"))
            .collect();
        users.last().map(|m| jstr(m, "mes")) == Some("persist me please".to_string())
            && jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Persisted reply."
    });
    check(ok, "user message appended to jsonl");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "chat returns to Send after persisting",
    );
    s.capture("main-chat");
    let last = last_assistant(&cfg, "Tarpi", "Tarpi01");
    check(
        jstr(&last, "name") == "Tarpi" && !jbool(&last, "is_user"),
        "assistant identity recorded",
    );
    check(
        jstr(&last, "mes") == "Persisted reply.",
        "assistant text recorded",
    );
    check(
        last.get("swipes").is_none()
            && last.get("tarpi_swipes").is_some_and(|c| {
                c.get("v") == Some(&json!(1)) && c.get("alts") == Some(&json!([null]))
            }),
        "first swipe recorded compactly",
    );
    s.stop();
}

pub fn sc_swipe_flip() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["First take.".into(), "Second take.".into()]);
    let (s, cfg) = launch_chat_simple("swipe", Some(&mock), "llamacpp");
    type_line(&s, "give me a take");
    check(s.wait_for("First take", "first reply"), "first reply lands");
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("tarpi_swipes")
                .is_some_and(|c| c.get("alts") == Some(&json!([null])))
        }),
        "first swipe stored compactly",
    );
    type_line(&s, "/swipe");
    check(
        s.wait_for("Second take", "second swipe"),
        "second swipe lands",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        let last = last_assistant(&cfg, "Tarpi", "Tarpi01");
        let alts = last
            .get("tarpi_swipes")
            .and_then(|c| c.get("alts"))
            .and_then(|v| v.as_array());
        last.get("swipes").is_none() && alts.is_some_and(|a| a.len() == 2 && a[1].is_null())
    });
    check(ok, "both swipes stored as diffs");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "chat returns to Send after swipe",
    );
    s.capture("chat-swipe-2-of-2");
    s.key("Left");
    check(
        s.wait_for("First take", "swipe left"),
        "Left flips back to first swipe",
    );
    s.key("Right");
    check(
        s.wait_for("Second take", "swipe right"),
        "Right flips forward to second swipe",
    );
    s.stop();
}

pub fn sc_regen_continue() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "Original reply.".into(),
        "Regenerated reply.".into(),
        " continued bit.".into(),
    ]);
    let (s, cfg) = launch_chat_simple("regen", Some(&mock), "llamacpp");
    type_line(&s, "say something");
    check(s.wait_for("Original reply", "orig"), "original reply lands");
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Original reply."
        }),
        "original reply persisted",
    );
    type_line(&s, "/regen");
    check(
        s.wait_for("Regenerated reply", "regen"),
        "regen reply lands",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Regenerated reply."
    });
    check(ok, "regen replaced the last reply");
    type_line(&s, "/continue");
    check(s.wait_for("continued bit", "continue"), "continue streams");
    let ok = wait_until(Duration::from_secs(5), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes")
            == "Regenerated reply. continued bit."
    });
    check(ok, "continue appended to the same message");
    s.stop();
}

pub fn sc_undo() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Undo test reply.".into()]);
    let (s, cfg) = launch_chat_simple("undo", Some(&mock), "llamacpp");
    let n0 = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "undo me");
    check(
        s.wait_for("Undo test reply", "reply"),
        "reply lands for undo test",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n0 + 2
    });
    check(
        ok,
        &format!(
            "exchange appended 2 lines ({n0}->{})",
            chat_msgs(&cfg, "Tarpi", "Tarpi01").len()
        ),
    );
    let n1 = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "/undo");
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n1 - 1
    });
    check(ok, "/undo removes the last message");
    type_line(&s, "/undo 1");
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n0
    });
    check(ok, "/undo 1 removes the user message, back to seed");
    s.stop();
}

pub fn sc_impersonate() {
    let mock = MockServer::start("chat", 120);
    mock.set_scripted(vec!["As if I would say that.".into()]);
    let (s, cfg) = launch_chat_simple("impers", Some(&mock), "chat");
    let before = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "/impersonate");
    let streaming = wait_for_state(&s, Duration::from_secs(5), || {
        s.text().contains("IMPERSONATING")
    });
    check(
        streaming,
        "impersonation shows the IMPERSONATING tag while streaming",
    );
    s.capture("chat-impersonating-stream");
    check(
        s.wait_for("As if I would say that", "impersonation"),
        "impersonated text lands in the box",
    );
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == before,
        "chat file untouched by impersonate",
    );
    check(
        s.text().contains("As if I would say that"),
        "impersonation visible in the input box",
    );
    s.capture("chat-impersonation-result");
    s.stop();
}

pub fn sc_stop_generation() {
    let mock = MockServer::start("llamacpp", 250);
    mock.set_hold(true);
    mock.set_scripted(vec![
        "A very long sentence that keeps arriving piece by piece forever. ".repeat(3),
    ]);
    let (s, cfg) = launch_chat_simple("stopgen", Some(&mock), "llamacpp");
    type_line(&s, "talk forever");
    let hit = s.wait_for_any(
        &["A very long", "A ver", "very long sentence"],
        "streaming starts",
    );
    check(
        hit.is_some(),
        "streaming starts (reveal throttle shows the first pieces)",
    );
    s.capture("chat-streaming-generation");
    s.key("Esc");
    check(s.alive(), "tarpi alive after Esc-stop");
    check(
        wait_until_file(
            cfg.join("chats/Tarpi/Tarpi01.jsonl"),
            Duration::from_secs(5),
        ),
        "chat file exists after Esc-stop",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "chat returns to Send after stop",
    );
    let msgs = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(!msgs.is_empty(), "chat file still valid jsonl after stop");
    mock.set_hold(false);
    mock.release();
    mock.set_scripted(vec!["After stop reply.".into()]);
    type_line(&s, "are you back?");
    check(
        s.wait_for("After stop reply", "post-stop reply"),
        "generation works after Esc-stop",
    );
    mock.release();
    s.stop();
}

pub fn sc_generation_survives_api() {
    let mock = MockServer::start("llamacpp", 300);
    mock.set_scripted(vec!["Slow reply behind manager.".into()]);
    let (s, cfg) = launch_chat_simple("genapi", Some(&mock), "llamacpp");
    type_line(&s, "slow one");
    check(
        s.wait_for("Slow reply", "streaming"),
        "streaming before /api",
    );
    type_line(&s, "/api");
    check(
        s.wait_for("API", "api manager"),
        "/api opens mid-generation",
    );
    // Live drain: the reply completes into the chat file while /api
    // is still open (the old modal loop froze gen processing).
    let landed = wait_until(Duration::from_secs(25), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Slow reply behind manager."
    });
    check(
        landed,
        "reply lands in the chat file while /api is still open (live drain)",
    );
    s.key("q");
    check(
        s.wait_for("Slow reply behind manager", "reply after api"),
        "reply lands complete after manager closes",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Slow reply behind manager."
    });
    check(ok, "full reply persisted despite manager interlude");
    s.stop();
}

pub fn sc_prompt_window() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Prompt window reply.".into()]);
    let (s, _cfg) = launch_chat_simple("promptwin", Some(&mock), "llamacpp");
    type_line(&s, "/prompt");
    check(
        s.wait_for("noodle stall", "prompt window"),
        "/prompt shows the built prompt (story string)",
    );
    check(
        s.wait_for("Tarpi", "prompt window char"),
        "/prompt names the character",
    );
    check(
        s.text().contains("1 pre-prompt") && s.text().contains("2 post-prompt"),
        "/prompt shows the numbered 1/2 page tabs",
    );
    s.capture("prompt-pre");
    let pre = s.text();
    s.key("Tab");
    let switched = wait_until(Duration::from_secs(5), || s.text() != pre);
    check(switched, "/prompt Tab shows the post-prompt page");
    s.capture("prompt-post");
    s.key("Esc");
    type_line(&s, "window then send");
    check(
        s.wait_for("Prompt window reply", "reply"),
        "send after /prompt works",
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("window then send"),
        "wire prompt carries the message",
    );
    s.stop();
}

pub fn sc_command_menu_history() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat_simple("cmdmenu", Some(&mock), "llamacpp");
    s.send_settle("/", Duration::from_millis(80));
    let hit = s.wait_for_any_timeout(
        &["/api", "/chats", "/help", "/regen"],
        Duration::from_secs(6),
        "command menu",
    );
    check(hit.is_some(), "slash opens the command menu");
    s.capture("command-menu-all");
    s.send_settle("re", Duration::from_millis(60));
    check(
        s.wait_for("/regen", "menu filter"),
        "menu filters to /regen",
    );
    s.capture("command-menu-filtered");
    s.key("Esc");
    for _ in 0..4 {
        s.key("Backspace");
    }
    type_line(&s, "/help");
    check(s.wait_for("Help", "help opens"), "/help opens");
    s.capture("help-overlay");
    s.key("Esc");
    check(
        s.wait_for("SEND", "back to chat"),
        "Esc closes help back to chat",
    );
    s.send_settle("/", Duration::from_millis(60));
    s.key("Up");
    check(
        s.wait_for("/help", "recall"),
        "Up after / recalls the last command",
    );
    s.capture("input-command-history");
    s.stop();
}

pub fn sc_input_paste_vim_substitute() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Input test reply.".into()]);
    let (s, _cfg) = launch_chat_simple("input", Some(&mock), "llamacpp");
    s.paste("alpha line\nbeta line");
    let ok = wait_until(Duration::from_secs(5), || {
        let t = s.text();
        t.contains("alpha line") && t.contains("beta line")
    });
    check(ok, "bracketed paste lands both lines in the box");
    s.capture("input-multiline-paste");
    for _ in 0..24 {
        s.key("Backspace");
    }
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            !s.text().contains("alpha line") && !s.text().contains("beta line")
        }),
        "Backspace clears the pasted lines",
    );
    s.send_settle("qq", Duration::from_millis(80));
    check(
        s.wait_for("NORMAL", "normal mode"),
        "qq switches to NORMAL mode",
    );
    s.capture("input-vim-normal");
    s.send_settle("o", Duration::from_millis(60));
    check(
        s.wait_for("INSERT", "insert mode"),
        "o re-enters INSERT on a new line",
    );
    s.send_settle("gamma rays", Duration::from_millis(60));
    s.send_settle("qq", Duration::from_millis(80));
    s.send_settle("v", Duration::from_millis(40));
    check(s.wait_for("VISUAL", "visual mode"), "v enters VISUAL mode");
    s.capture("input-vim-visual");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(2), || !s.text().contains("VISUAL")),
        "Esc leaves VISUAL mode",
    );
    s.send_settle("V", Duration::from_millis(40));
    check(
        s.wait_for("V-LINE", "visual line mode"),
        "V enters V-LINE mode",
    );
    s.capture("input-vim-visual-line");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(2), || !s.text().contains("V-LINE")),
        "Esc leaves V-LINE mode",
    );
    s.send_settle(":s/gamma/delta/", Duration::from_millis(60));
    let preview = s.text();
    check(
        preview.contains("delta"),
        ":s preview shows the replacement",
    );
    s.capture("input-vim-substitute-command");
    s.key("Enter");
    let ok = wait_until(Duration::from_secs(5), || {
        let t = s.text();
        t.contains("delta") && !t.rsplit("INSERT").next().unwrap_or("").contains("gamma")
    });
    check(ok, "substitution applied on Enter");
    s.key("Enter");
    check(
        s.wait_for("Input test reply", "send from NORMAL"),
        "Enter sends the edited draft",
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("delta rays"),
        "substituted text reached the wire",
    );
    s.stop();
}

pub fn sc_spellcheck() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "spell",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("config.yaml"),
                "editor:\n  spellcheck: true\nchars_per_token: 3.2\n",
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    s.send_settle("the wrld", Duration::from_millis(20));
    // Check only the composer row: a "t"/"e"/"h" in the chat above must not
    // stand in for the typed misspelling, and a missing row must fail.
    let row_text =
        |row: &Vec<(String, String)>| -> String { row.iter().map(|(t, _)| t.as_str()).collect() };
    let composer_row = || -> Option<Vec<(String, String)>> {
        s.styled_rows()
            .into_iter()
            .find(|row| row_text(row).contains("the wrld"))
    };
    check(
        wait_until(Duration::from_secs(5), || composer_row().is_some()),
        "typed text rendered on the composer row",
    );
    let underlined_at = |row: &Vec<(String, String)>, byte_idx: usize| -> bool {
        let text = row_text(row);
        let char_idx = text[..byte_idx].chars().count();
        let Some((_, sig)) = row.get(char_idx) else {
            return false;
        };
        sig.split('|')
            .nth(2)
            .is_some_and(|flags| flags.contains('u'))
    };
    let wrong_underlined = || -> bool {
        composer_row()
            .and_then(|row| row_text(&row).find("wrld").map(|i| underlined_at(&row, i)))
            .unwrap_or(false)
    };
    // The spell mark is drawn on the next frame after the edit, so poll
    // instead of reading one immediate snapshot.
    check(
        wait_until(Duration::from_secs(5), wrong_underlined),
        "misspelled word carries the spell underline on the composer row",
    );
    let correct_plain = composer_row()
        .and_then(|row| {
            row_text(&row)
                .find("the wrld")
                .map(|i| !underlined_at(&row, i))
        })
        .unwrap_or(false);
    check(
        correct_plain,
        "correct word on the composer row is not underlined",
    );
    s.capture("input-spellcheck-underline");
    s.key("Tab");
    let menu = wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Tab next"));
    check(menu, "Tab opens the spelling suggestions");
    s.capture("input-spellcheck-suggestions");
    s.stop();
}

pub fn sc_mouse_scroll() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "wheel",
        Some(&mock),
        "llamacpp",
        None,
        (100, 24),
        97,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let before = s.text();
    s.wheel(false, 10, 5, 5);
    let ok = wait_until(Duration::from_secs(5), || s.text() != before);
    check(ok, "wheel-up scrolls the view");
    s.capture("chat-scrolled-up");
    s.send_settle(&"\x1b[5~".repeat(80), Duration::from_millis(200));
    let ok = wait_until(Duration::from_secs(5), || {
        s.text().contains("She ladles broth")
    });
    check(ok, "scrolled to the greeting at the top");
    s.capture("chat-scrolled-top");
    s.send_settle(&"\x1b[6~".repeat(40), Duration::from_millis(200));
    let hit = s.wait_for_any_timeout(
        &["INSERT", "SEND"],
        Duration::from_secs(6),
        "wheel back to present",
    );
    check(hit.is_some(), "wheel-down returns toward the present");
    s.stop();
}

pub fn sc_resize_small() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat_simple("resize", Some(&mock), "llamacpp");
    check(s.wait_for("SEND", "normal size"), "chat opens at 100x30");
    s.capture("chat-100x30");
    s.resize(44, 12);
    check(
        s.wait_for("SEND", "small send"),
        "chat still usable at 44x12",
    );
    check(
        s.text().lines().all(|l| l.chars().count() <= 44),
        "screen respects 44 columns",
    );
    s.capture("chat-narrow-44x12");
    s.resize(12, 5);
    let tiny = wait_until(Duration::from_secs(5), || s.text().contains("too small"));
    check(tiny, "chat shows the too-small notice below 10x6");
    s.capture("chat-too-small-12x5");
    s.resize(100, 30);
    check(
        s.wait_for("SEND", "big again"),
        "chat usable after growing back",
    );
    check(
        s.wait_for("noodle", "content back"),
        "content redrawn after resize",
    );
    s.stop();
}

pub fn sc_help_and_quit_paths() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat_simple("helpquit", Some(&mock), "llamacpp");
    s.send_settle("draftkept", Duration::from_millis(60));
    s.key("F1");
    let hit = s.wait_for_any(&["Help", "keys", "Keys"], "F1 help");
    check(hit.is_some(), "F1 opens help");
    s.capture("help-overlay-with-draft");
    s.key("Esc");
    check(s.wait_for("SEND", "help closes"), "Esc closes help");
    check(
        s.text().contains("draftkept"),
        "draft preserved across help",
    );
    for _ in 0..12 {
        s.key("Backspace");
    }
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            !s.text().contains("draftkept")
        }),
        "Backspace clears the draft after help",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "/quit exits 0",
    );
    s.stop();
    let (s2, _) = launch_chat_simple("helpquit2", Some(&mock), "llamacpp");
    s2.key("Ctrl+C");
    check(
        s2.wait_exit(Duration::from_secs(5)) == Some(0),
        "Ctrl+C exits 0",
    );
    s2.stop();
    let (s3, _) = launch_chat_simple("helpquit3", Some(&mock), "llamacpp");
    s3.key("Ctrl+D");
    check(
        s3.wait_exit(Duration::from_secs(5)) == Some(0),
        "Ctrl+D exits 0",
    );
    s3.stop();
}

pub fn sc_new_chat_command() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("newcmd", Some(&mock), "llamacpp");
    type_line(&s, "/new");
    check(s.wait_for("SEND", "new chat"), "/new opens a fresh chat");
    s.capture("chat-new-empty");
    let ok = wait_until_file(
        cfg.join("chats/Tarpi/Tarpi02.jsonl"),
        Duration::from_secs(5),
    );
    check(ok, "/new created Tarpi02");
    let msgs = chat_msgs(&cfg, "Tarpi", "Tarpi02");
    check(
        msgs.len() >= 2,
        &format!("new chat seeded with greeting ({})", msgs.len()),
    );
    s.stop();
}

fn seed_second_chat(cfg: &Path) {
    let src = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let text = std::fs::read_to_string(&src).unwrap();
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    lines[1] = r#"{"name":"Tarpi","is_user":false,"is_system":false,"send_date":"2026-11-01T21:12:00","mes":"Second chat greeting here.","extra":{}}"#.to_string();
    std::fs::write(
        cfg.join("chats/Tarpi/Tarpi02.jsonl"),
        format!("{}\n", lines[..2].join("\n")),
    )
    .unwrap();
}

pub fn sc_chats_picker() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "chats",
        Some(&mock),
        "llamacpp",
        Some(&|c: &Path| seed_second_chat(c)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/chats");
    check(
        s.wait_for("Tarpi02", "chats list"),
        "/chats lists both chats",
    );
    s.capture("picker-chats");
    s.key("Up");
    s.key("Enter");
    check(
        s.wait_for("Second chat greeting here", "switched"),
        "Enter switches to the picked chat",
    );
    type_line(&s, "/chats");
    check(
        s.wait_for("Tarpi02", "chats again"),
        "/chats reopens with Tarpi02 listed",
    );
    s.key("Down");
    s.key("d");
    let ask = s.wait_for_any(&["Delete", "delete"], "delete ask");
    check(ask.is_some(), "delete asks first");
    s.capture("picker-chats-delete-confirm");
    s.send_settle("y", Duration::from_millis(80));
    let ok = wait_until(Duration::from_secs(5), || {
        !cfg.join("chats/Tarpi/Tarpi01.jsonl").exists()
    });
    check(ok, "chat file deleted after confirm");
    check(
        cfg.join("chats/Tarpi/Tarpi02.jsonl").exists(),
        "current chat untouched by the delete",
    );
    s.stop();
}

fn seed_guest(cfg: &Path) {
    let mut card = fixture::card_json();
    card["name"] = json!("Guest");
    card["first_mes"] = json!("Guest greets you from her balcony.");
    card["data"]["name"] = json!("Guest");
    card["data"]["first_mes"] = json!("Guest greets you from her balcony.");
    std::fs::write(
        cfg.join("characters/Guest.json"),
        serde_json::to_string(&card).unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(cfg.join("chats/Guest")).unwrap();
    let lines = [
        json!({"user_name": "User", "character_name": "Guest", "create_date": "2026-11-01T21:12:00", "chat_metadata": {}}),
        json!({"name": "Guest", "is_user": false, "is_system": false, "send_date": "2026-11-01T21:12:00", "mes": "Guest greets you from her balcony.", "extra": {}}),
    ];
    std::fs::write(
        cfg.join("chats/Guest/Guest01.jsonl"),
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

pub fn sc_chars_picker() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "chars",
        Some(&mock),
        "llamacpp",
        Some(&|c: &Path| seed_guest(c)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/chars");
    check(s.wait_for("Guest", "chars list"), "/chars lists Guest");
    s.capture("picker-characters");
    s.key("d");
    let ask = s.wait_for_any(&["Delete", "delete"], "chars delete ask");
    check(ask.is_some(), "d asks before deleting a character");
    s.capture("picker-characters-delete-confirm");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(2), || s.text().contains("Guest")),
        "cancelling character delete keeps Guest in the picker",
    );
    s.key("Home");
    s.key("Enter");
    let hit = s.wait_for_any_timeout(
        &["Guest greets", "guest"],
        Duration::from_secs(10),
        "guest chat",
    );
    check(hit.is_some(), "picking Guest opens her chat");
    s.stop();
}

pub fn sc_persona_switch() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Persona reply.".into()]);
    let (s, cfg) = launch_chat(
        "persona",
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
    type_line(&s, "/persona");
    check(s.wait_for("Zed", "persona list"), "/persona lists Zed");
    s.capture("picker-personas");
    s.key("Down");
    s.key("Enter");
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("persona/active"))
            .map(|t| t.trim() == "zed")
            .unwrap_or(false)
    });
    check(ok, "active persona switched on disk");
    type_line(&s, "who am i");
    check(
        s.wait_for("Persona reply", "reply"),
        "reply after persona switch",
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("Zed:"),
        "new persona name heads the prompt",
    );
    check(
        !bodies.is_empty()
            && jstr(bodies.last().unwrap(), "prompt").contains("professional tester"),
        "persona description in prompt",
    );
    s.stop();
}

pub fn sc_system_prompt() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Arr, reply.".into()]);
    let (s, cfg) = launch_chat(
        "sysprompt",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("system-prompt.jsonl"),
                format!(
                    "{}\n",
                    json!({"id": "sysfull", "name": "SYSFULL", "content": "SYSFULL-CONTENT-777 speaks like a pirate.", "post_history": "", "active": false})
                ),
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/system");
    check(
        s.wait_for("SYSFULL", "system list"),
        "/system lists the seeded prompt",
    );
    s.capture("picker-system-prompts");
    s.key("Down");
    s.key("Enter");
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("system-prompt.jsonl"))
            .map(|t| {
                t.lines()
                    .next()
                    .and_then(|l| serde_json::from_str::<Value>(l).ok())
                    .and_then(|v| v.get("active").cloned())
                    == Some(json!(true))
            })
            .unwrap_or(false)
    });
    check(ok, "system prompt activated on disk");
    type_line(&s, "ahoy");
    check(
        s.wait_for("Arr, reply", "reply"),
        "reply after system switch",
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty()
            && jstr(bodies.last().unwrap(), "prompt").contains("SYSFULL-CONTENT-777"),
        "system prompt reached the wire prompt",
    );
    s.stop();
}

pub fn sc_note() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Noted reply.".into()]);
    let (s, cfg) = launch_chat_simple("note", Some(&mock), "llamacpp");
    type_line(&s, "/note");
    check(
        s.wait_for("Position", "note form"),
        "Author's Note form opens (its Position field is shown)",
    );
    check(
        s.wait_for("Role", "note form rendered"),
        "Author's Note form renders its fields",
    );
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "note text editor"),
        "Enter opens the Author's Note text editor",
    );
    s.send_settle("i", Duration::from_millis(50));
    for ch in "NOTETEXT-123 remember the pickles".chars() {
        s.send_settle(&ch.to_string(), Duration::from_millis(5));
    }
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            s.text().contains("NOTETEXT-123")
        }),
        "typed note text appears in the editor",
    );
    s.capture("form-authors-note");
    s.key("Ctrl+S");
    let hit = s.wait_for_any(&["author's note saved", "saved"], "note saved");
    check(hit.is_some(), "note save reports success");
    s.key("Esc");
    s.key("Esc");
    if s.text().contains("Role") {
        s.key("Esc");
    }
    check(
        s.wait_splash_timeout(Duration::from_secs(6)),
        "back in the chat after the note form",
    );
    let meta = header(&cfg, "Tarpi", "Tarpi01")
        .get("chat_metadata")
        .cloned()
        .unwrap_or(Value::Null);
    check(
        meta.get("note_prompt").and_then(|v| v.as_str())
            == Some("NOTETEXT-123 remember the pickles"),
        "note stored in chat metadata",
    );
    type_line(&s, "barely hungry");
    check(s.wait_for("Noted reply", "reply"), "reply after note");
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("NOTETEXT-123"),
        "note injected into the prompt",
    );
    s.stop();
}

pub fn sc_memory_recall() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Memory reply.".into()]);
    let (s, _cfg) = launch_chat(
        "memory",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("vector-memory.yaml"),
                "enabled: true\nresults: 3\nrecent: 2\nmin_score: 15\ndepth: 4\nrole: system\n",
            )
            .unwrap();
            let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let mut lines: Vec<Value> = std::fs::read_to_string(&p)
                .unwrap()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            lines[2]["mes"] = json!("The silver accordion dragon danced at dawn over the harbour.");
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
        }),
        (100, 30),
        20,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/memory");
    let hit = s.wait_for_any(
        &[
            "Vector memory",
            "vector memory",
            "results",
            "Relevant memories",
        ],
        "/memory window",
    );
    check(hit.is_some(), "/memory window opens");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("word matching")
                && t.contains("Recall: word matching fallback")
                && t.contains("embeddings setup incomplete")
        }),
        "/memory header and mode lines explain word matching fallback when embeddings are incomplete",
    );
    s.capture("form-vector-memory");
    s.key("Esc");
    type_line(&s, "what did the accordion dragon do at dawn?");
    check(s.wait_for("Memory reply", "reply"), "reply with memory on");
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty()
            && jstr(bodies.last().unwrap(), "prompt").contains("silver accordion dragon"),
        "recalled old message injected into prompt",
    );
    s.stop();
}

pub fn sc_lore() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Lore reply.".into()]);
    let (s, _cfg) = launch_chat(
        "lore",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let book = json!({
                "name": "Stall Lore",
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
        }),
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
    s.capture("manager-lore-books");
    s.key("Esc");
    check(s.wait_for("SEND", "back"), "Esc leaves /lore back to chat");
    type_line(&s, "another noodle please");
    check(s.wait_for("Lore reply", "reply"), "reply with lore active");
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("LOREFACT-42"),
        "keyed lore entry reached the prompt",
    );
    s.stop();
}

pub fn sc_embedding_lore() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "Semantic lore reply.".into(),
        "Keyword fallback reply.".into(),
    ]);
    let port = mock.port();
    let (s, _cfg) = launch_chat(
        "embedlore",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let long: String = (0..8)
                .map(|i| {
                    format!(
                        "LONG-LORE-88 section {i}: {}\n",
                        "alpha beta gamma delta ".repeat(30)
                    )
                })
                .collect();
            let book = json!({
                "name": "Embedding Stall Lore",
                "entries": [
                    {
                        "comment": "Semantic rain", "enabled": true, "keys": [],
                        "content": "SEMANTIC-LORE-77: {{char}} remembers {{user}} beside the noodle stall in the rain.",
                        "insertion_order": 10, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Long lore", "enabled": true, "keys": [],
                        "content": long,
                        "insertion_order": 20, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Keyword fallback", "enabled": true, "keys": ["lorekey"],
                        "content": "KEYWORD-LORE-55: keyword fallback still fires.",
                        "insertion_order": 30, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                ],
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
                format!(
                    "enabled: true\nurl: http://127.0.0.1:{port}/v1/embeddings\napi_key: \"\"\nmodel: mock-embed\nquery_mode: latest\nprefix_mode: auto\ninput_type: auto\nmin_score: 10\nmargin: 0\nresults: 1\ntimeout_ms: 5000\n"
                ),
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/lore");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("Lorebooks") && t.contains("embeddings on")
        }),
        "/lore header shows the embeddings on indicator",
    );
    s.capture("manager-lore-embeddings-on");
    s.key("Esc");
    check(
        s.wait_for("SEND", "back to chat from lore"),
        "Esc leaves /lore after checking the embeddings header",
    );
    type_line(&s, "noodle");
    check(
        s.wait_for("Semantic lore reply.", "semantic lore reply"),
        "reply arrives with semantic lore enabled",
    );
    let emb = gen_bodies(&mock, "/v1/embeddings");
    check(!emb.is_empty(), "embedding endpoint received requests");
    check(
        emb.iter()
            .any(|b| b.get("input") == Some(&json!(["noodle"]))),
        "semantic query embeds the latest message only",
    );
    let doc_req = emb.iter().find(|b| {
        b.get("input").and_then(Value::as_array).is_some_and(|a| {
            a.iter()
                .any(|v| v.as_str().is_some_and(|t| t.starts_with("Semantic rain:")))
        })
    });
    check(
        doc_req.is_some(),
        "entry embedding request contains the enriched entry title",
    );
    if let Some(req) = doc_req {
        let inputs: Vec<&str> = req["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        check(
            inputs.contains(&"Semantic rain: SEMANTIC-LORE-77: Tarpi remembers User beside the noodle stall in the rain."),
            "entry title, character/user macros enriched before embedding",
        );
        check(
            inputs.iter().all(|t| !t.contains("{{")),
            "entry embedding text has no unresolved macros",
        );
        let long_chunks = inputs
            .iter()
            .filter(|t| t.starts_with("Long lore: "))
            .count();
        check(
            long_chunks >= 2,
            "long lore entry was chunked before embedding",
        );
        check(
            inputs
                .iter()
                .any(|t| t.starts_with("Long lore: ") && t.len() >= 800),
            "long entry chunk carries its header and substantial text",
        );
    }
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("SEMANTIC-LORE-77"),
        "semantic lore entry reached the chat prompt without keys",
    );
    check(
        !bodies.is_empty() && !jstr(bodies.last().unwrap(), "prompt").contains("LONG-LORE-88"),
        "unrelated long entry stayed out of the prompt",
    );

    // Endpoint failure: keyword matching still works and the error indicator
    // stays on the chat status row after the reply starts/finishes.
    mock.set_embedding_error(true);
    let emb_before = gen_bodies(&mock, "/v1/embeddings").len();
    type_line(&s, "lorekey");
    check(
        s.wait_for("Keyword fallback reply.", "reply while embeddings fail"),
        "reply arrives using keyword lore after an embedding failure",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            gen_bodies(&mock, "/v1/embeddings").len() > emb_before
        }),
        "failing embedding endpoint was attempted",
    );
    let failed_body = gen_bodies(&mock, "/completion")
        .last()
        .cloned()
        .unwrap_or_default();
    check(
        jstr(&failed_body, "prompt").contains("KEYWORD-LORE-55"),
        "keyword lore entry still reached the prompt when embeddings failed",
    );
    check(
        !jstr(&failed_body, "prompt").contains("SEMANTIC-LORE-77"),
        "semantic-only lore stayed out when embeddings failed",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("embedding failed, using keywords only")
        }),
        "main chat keeps showing the embedding failure indicator",
    );

    // Slow embedding request: it is part of the normal processing UI and
    // the screen stays responsive to typing while the request is pending.
    mock.set_embedding_error(false);
    mock.set_embedding_hold(true);
    mock.set_scripted(vec!["Slow embedding reply.".into()]);
    type_line(&s, "slow noodle");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("generating\u{2026}") && s.text().contains("Stop")
        }),
        "pending embedding shows the generating status and Stop action",
    );
    s.send_settle("draft while embedding", Duration::from_millis(30));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("draft while embedding")
        }),
        "typing stays responsive while embedding is pending",
    );
    check(
        s.text().contains("generating\u{2026}"),
        "still shows generating while the embedding request is pending",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("draft while embedding")
        }),
        "Ctrl+U clears the draft while embedding is pending",
    );
    mock.set_embedding_hold(false);
    check(
        s.wait_for("Slow embedding reply.", "slow embedding reply"),
        "reply arrives after the slow embedding request completes",
    );

    // Stop/Esc cancels the pending embedding before generation starts.
    let completions = gen_bodies(&mock, "/completion").len();
    mock.set_embedding_hold(true);
    mock.set_scripted(vec!["Should not be generated.".into()]);
    type_line(&s, "cancel noodle");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("generating\u{2026}") && s.text().contains("Stop")
        }),
        "second pending embedding shows the processing state",
    );
    s.key("Esc");
    check(
        s.wait_for("stopped", "stop pending embedding"),
        "Esc stops a pending embedding request",
    );
    mock.set_embedding_hold(false);
    check(
        !wait_until(Duration::from_millis(400), || {
            gen_bodies(&mock, "/completion").len() > completions
                || s.text().contains("Should not be generated.")
        }),
        "stopped embedding never starts generation",
    );

    // `/prompt` opens instantly with the local keyword/word preview even
    // while the embedding endpoint is held, then fills in semantic lorebook
    // matches in the background and caches the finished prompt.
    mock.set_embedding_hold(true);
    let emb_before = gen_bodies(&mock, "/v1/embeddings").len();
    type_line(&s, "/prompt");
    check(
        wait_until(Duration::from_secs(2), || s.text().contains("pre-prompt")),
        "/prompt opens locally while embeddings are enabled and the endpoint is held",
    );
    check(
        wait_until(Duration::from_secs(2), || {
            gen_bodies(&mock, "/v1/embeddings").len() > emb_before
        }),
        "/prompt background build requested semantic embeddings",
    );
    check(
        !s.text().contains("SEMANTIC-LORE-77"),
        "held /prompt shows the local preview before semantic matches arrive",
    );
    mock.set_embedding_hold(false);
    check(
        wait_until(Duration::from_secs(5), || {
            s.text().contains("SEMANTIC-LORE-77")
        }),
        "background embeddings fill semantic lorebook entries into /prompt",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back from prompt preview"),
        "Esc closes the /prompt preview",
    );
    // Reopening the same prompt state uses the cached semantic preview with
    // no further embedding request, even when the endpoint is held again.
    mock.set_embedding_hold(true);
    let emb_after = gen_bodies(&mock, "/v1/embeddings").len();
    type_line(&s, "/prompt");
    check(
        wait_until(Duration::from_secs(2), || {
            let t = s.text();
            t.contains("pre-prompt") && t.contains("SEMANTIC-LORE-77")
        }),
        "cached /prompt reopens instantly with semantic lorebook entries",
    );
    check(
        gen_bodies(&mock, "/v1/embeddings").len() == emb_after,
        "cached /prompt sent no new embedding request",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back from cached prompt preview"),
        "Esc closes the cached /prompt preview",
    );
    mock.set_embedding_hold(false);
    s.stop();
}

pub fn sc_lore_insertion_order() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Insertion reply.".into()]);
    let port = mock.port();
    let (s, _cfg) = launch_chat(
        "loreinsertion",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::create_dir_all(cfg.join("lorebooks")).unwrap();
            // The alphabetically earlier book has higher insertion orders, so
            // prompt order can only be right when books are merged globally.
            let book_a = json!({
                "name": "A Earlier File",
                "entries": [
                    {
                        "comment": "Filtered semantic", "enabled": true, "keys": [],
                        "content": "FILTERED-SEMANTIC-01 noodle broth from another character",
                        "insertion_order": 1, "position": "before_char",
                        "characterFilter": { "names": ["Nobody"] },
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Semantic A", "enabled": true, "keys": [],
                        "content": "AAA-SEMANTIC-05 noodle bowl on the counter",
                        "insertion_order": 5, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Key A", "enabled": true, "keys": ["noodle"],
                        "content": "AAA-KEY-50 card lore",
                        "insertion_order": 50, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                ],
                "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
            });
            let book_z = json!({
                "name": "Z Later File",
                "entries": [
                    {
                        "comment": "Key Z", "enabled": true, "keys": ["noodle"],
                        "content": "ZZZ-KEY-10 stall lore",
                        "insertion_order": 10, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Vector off", "enabled": true, "keys": [],
                        "content": "VECTORIZED-OFF-NOISE noodle hidden from embeddings",
                        "insertion_order": 15, "position": "before_char", "vectorized": false,
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                    {
                        "comment": "Semantic Z", "enabled": true, "keys": [],
                        "content": "ZZZ-SEMANTIC-20 noodle rain",
                        "insertion_order": 20, "position": "before_char",
                        "extensions": {"position": 0, "depth": 4, "role": 0},
                    },
                ],
                "extensions": {"tarpi": {"enabled": true, "active": true, "characters": []}},
            });
            std::fs::write(
                cfg.join("lorebooks/aaa.json"),
                serde_json::to_string_pretty(&book_a).unwrap(),
            )
            .unwrap();
            std::fs::write(
                cfg.join("lorebooks/zzz.json"),
                serde_json::to_string_pretty(&book_z).unwrap(),
            )
            .unwrap();
            std::fs::write(
                cfg.join("embeddings.yaml"),
                format!(
                    "connections:\n  - id: c1\n    name: Mock API\n    kind: api\n    url: http://127.0.0.1:{port}/v1/embeddings\n    api_key: \"\"\n    model: mock-embed\nlorebooks:\n  enabled: true\n  connection: c1\n  query_mode: latest\n  prefix_mode: auto\n  input_type: auto\n  min_score: 10\n  margin: 0\n  results: 1\n  timeout_ms: 5000\nmemory:\n  enabled: false\n  connection: c1\n  timeout_ms: 5000\n"
                ),
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "noodle");
    check(
        s.wait_for("Insertion reply.", "lore insertion reply"),
        "reply arrives with keyed and semantic lorebooks active",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let prompt = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    for (marker, label) in [
        ("AAA-SEMANTIC-05", "semantic entry from the earlier file"),
        ("ZZZ-KEY-10", "keyword entry from the later file"),
        ("ZZZ-SEMANTIC-20", "semantic entry from the later file"),
        ("AAA-KEY-50", "keyword entry from the earlier file"),
    ] {
        check(
            prompt.contains(marker),
            &format!("keyed/semantic lore inserted: {label}"),
        );
    }
    check(
        !prompt.contains("FILTERED-SEMANTIC-01"),
        "filtered semantic entry does not consume the semantic slot",
    );
    check(
        !prompt.contains("VECTORIZED-OFF-NOISE"),
        "vectorized=false entry stays out of the prompt",
    );
    let pos = |needle: &str| prompt.find(needle);
    let ordered = match (
        pos("AAA-SEMANTIC-05"),
        pos("ZZZ-KEY-10"),
        pos("ZZZ-SEMANTIC-20"),
        pos("AAA-KEY-50"),
    ) {
        (Some(a), Some(b), Some(c), Some(d)) => a < b && b < c && c < d,
        _ => false,
    };
    check(
        ordered,
        "lore entries from all books are inserted in global insertion order",
    );

    let emb = gen_bodies(&mock, "/v1/embeddings");
    let doc_inputs: Vec<&str> = emb
        .iter()
        .flat_map(|b| {
            b.get("input")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
        })
        .collect();
    check(
        doc_inputs.iter().any(|t| t.contains("AAA-SEMANTIC-05")),
        "semantic-only lore was embedded",
    );
    check(
        doc_inputs
            .iter()
            .all(|t| !t.contains("VECTORIZED-OFF-NOISE")),
        "vectorized=false entry is not sent to the embedding endpoint",
    );
    s.stop();
}

fn seed_embedding_memory(cfg: &Path, port: u16, lorebook_enabled: bool) {
    std::fs::write(
        cfg.join("vector-memory.yaml"),
        "enabled: true\nresults: 1\nrecent: 2\nmin_score: 30\ndepth: 4\nrole: system\ntemplate: \"EMBED-MEMORY {{result}}\"\n",
    )
    .unwrap();
    std::fs::write(
        cfg.join("embeddings.yaml"),
        format!(
            "connections:\n  - id: c1\n    name: Mock API\n    kind: api\n    url: http://127.0.0.1:{port}/v1/embeddings\n    api_key: \"\"\n    model: mock-embed\nlorebooks:\n  enabled: {lorebook_enabled}\n  connection: c1\n  query_mode: latest\n  prefix_mode: auto\n  input_type: auto\n  min_score: 10\n  margin: 0\n  results: 1\n  timeout_ms: 5000\nmemory:\n  enabled: true\n  connection: c1\n  timeout_ms: 5000\n"
        ),
    )
    .unwrap();
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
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

fn check_embedding_memory_prompt(mock: &MockServer, prompt: &str) {
    let emb = gen_bodies(mock, "/v1/embeddings");
    check(
        !emb.is_empty(),
        "embedding memory endpoint received requests",
    );
    check(
        emb.iter()
            .any(|b| b.get("input") == Some(&json!(["dragon Nice weather."]))),
        "vector memory embeds the latest-two-message query",
    );
    let doc_req = emb.iter().find(|b| {
        b.get("input").and_then(Value::as_array).is_some_and(|a| {
            a.iter().any(|v| {
                v.as_str() == Some("The silver accordion dragon danced at dawn over the harbour.")
            })
        })
    });
    check(
        doc_req.is_some(),
        "vector memory embeds older chat messages",
    );
    if let Some(req) = doc_req {
        let inputs: Vec<&str> = req["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        check(
            !inputs.contains(&"Nice weather."),
            "recent messages in Skip are not embedded for recall",
        );
    }
    check(
        prompt.contains("EMBED-MEMORY")
            && prompt.contains("The silver accordion dragon danced at dawn over the harbour."),
        "embedding-recalled memory reached the chat prompt",
    );
    check(
        prompt.matches("EMBED-MEMORY").count() == 1,
        "embedding memory is injected once, without a duplicate word-match note",
    );
}

pub fn sc_embedding_memory() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Embedding memory reply.".into()]);
    let port = mock.port();
    let (s, _cfg) = launch_chat(
        "embedmem",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_embedding_memory(cfg, port, true)),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/memory");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s.text();
            t.contains("embeddings on")
                && t.contains("Recall: embeddings via Mock API (Api)")
                && t.contains("Match is cosine similarity %")
        }),
        "/memory header and mode lines show embeddings on via the Lorebook connection",
    );
    s.capture("form-vector-memory-embeddings");
    s.key("Esc");
    check(
        s.wait_for("SEND", "back to chat from memory"),
        "Esc leaves /memory after checking the embeddings header",
    );
    type_line(&s, "dragon");
    check(
        s.wait_for("Embedding memory reply.", "embedding memory reply"),
        "reply arrives with embedding vector memory enabled",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let prompt = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check_embedding_memory_prompt(&mock, &prompt);
    s.stop();

    // Vector memory embeddings also run when Lorebooks Enabled is off; it does
    // not depend on lorebook semantic matching being switched on.
    let mock2 = MockServer::start("llamacpp", 10);
    mock2.set_scripted(vec!["Independent memory reply.".into()]);
    let port2 = mock2.port();
    let (s2, _cfg2) = launch_chat(
        "embedmem2",
        Some(&mock2),
        "llamacpp",
        Some(&|cfg: &Path| seed_embedding_memory(cfg, port2, false)),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s2, "/memory");
    check(
        wait_until(Duration::from_secs(5), || {
            let t = s2.text();
            t.contains("embeddings on") && t.contains("Recall: embeddings via Mock API (Api)")
        }),
        "/memory header still shows embeddings on with Lorebooks disabled",
    );
    s2.key("Esc");
    check(
        s2.wait_for("SEND", "back to chat from memory 2"),
        "Esc leaves /memory in the standalone session",
    );
    type_line(&s2, "dragon");
    check(
        s2.wait_for("Independent memory reply.", "independent memory reply"),
        "reply arrives with vector memory embeddings but Lorebooks disabled",
    );
    let bodies2 = gen_bodies(&mock2, "/completion");
    let prompt2 = bodies2
        .last()
        .map(|b| jstr(b, "prompt"))
        .unwrap_or_default();
    check(
        prompt2.contains("EMBED-MEMORY")
            && prompt2.contains("The silver accordion dragon danced at dawn over the harbour."),
        "vector memory still embeds when Lorebooks Enabled is off",
    );
    check(
        prompt2.matches("EMBED-MEMORY").count() == 1,
        "standalone vector memory is injected once without a duplicate word-match note",
    );
    check_embedding_memory_prompt(&mock2, &prompt2);
    s2.stop();
}

pub fn sc_api_manager() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["After manager reply.".into()]);
    let (s, cfg) = launch_chat_simple("apimgr", Some(&mock), "llamacpp");
    type_line(&s, "/api");
    let hit = s.wait_for_any(&["llama.cpp", "mock-llama", "local"], "/api opens");
    check(hit.is_some(), "/api manager opens showing the connection");
    s.capture("manager-api-settings");
    let n_before = mock.paths().iter().filter(|p| *p == "/props").count();
    s.send_settle("t", Duration::from_millis(200));
    let ok = wait_until(Duration::from_secs(5), || {
        mock.paths().iter().filter(|p| *p == "/props").count() > n_before
    });
    check(ok, "'t' re-probes the server (/props hit)");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("connected")
        }),
        "API manager shows connected after probe",
    );
    s.capture("manager-api-connected");
    s.send_settle("s", Duration::from_millis(150));
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("api.yaml"))
            .map(|t| t.contains("kind: llamacpp"))
            .unwrap_or(false)
    });
    check(ok, "api.yaml saved and intact");
    s.key("q");
    check(
        s.wait_for("SEND", "back to chat"),
        "q leaves /api back to chat",
    );
    type_line(&s, "back and chatting");
    check(
        s.wait_for("After manager reply", "reply after api"),
        "chat works after leaving /api",
    );
    s.stop();
}

pub fn sc_formatting_manager() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["After formatting reply.".into()]);
    let (s, cfg) = launch_chat_simple("fmtmgr", Some(&mock), "llamacpp");
    type_line(&s, "/formatting");
    let hit = s.wait_for_any(
        &["Story", "Instruct", "template", "Context"],
        "/formatting opens",
    );
    check(hit.is_some(), "/formatting manager opens");
    s.capture("manager-formatting");
    s.send_settle("s", Duration::from_millis(150));
    check(
        wait_until_file(cfg.join("formatting.yaml"), Duration::from_secs(5)),
        "formatting save created formatting.yaml",
    );
    s.key("q");
    check(
        s.wait_for("SEND", "back"),
        "leaving /formatting returns to chat",
    );
    type_line(&s, "back again");
    check(
        s.wait_for("After formatting reply", "reply after formatting"),
        "chat works after leaving /formatting",
    );
    s.stop();
}

pub fn sc_config_editor() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("configed", Some(&mock), "llamacpp");
    type_line(&s, "/config");
    check(
        s.wait_for("chars_per_token", "config text"),
        "/config shows config.yaml",
    );
    s.capture("form-config");
    s.send_settle("G", Duration::from_millis(60));
    s.send_settle("o", Duration::from_millis(60));
    s.send_settle("# full-marker-9", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            s.text().contains("full-marker-9")
        }),
        "config editor shows the typed marker",
    );
    s.capture("form-config-modified");
    s.key("Ctrl+S");
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_to_string(cfg.join("config.yaml"))
            .map(|t| t.contains("full-marker-9"))
            .unwrap_or(false)
    });
    check(ok, "config edit saved to disk");
    s.key("Esc");
    s.key("Esc");
    check(
        s.wait_for("SEND", "back"),
        "leaving /config returns to chat",
    );
    s.stop();
}

pub fn sc_char_card() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("charcard", Some(&mock), "llamacpp");
    type_line(&s, "/char");
    check(
        s.wait_for("Description", "card form"),
        "/char opens the card form",
    );
    check(s.text().contains("Tarpi"), "card form shows the character");
    s.capture("form-character-card");
    s.key("Esc");
    s.key("Esc");
    check(s.wait_for("SEND", "back"), "Esc leaves the card form");
    let data: Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap())
            .unwrap();
    check(
        data.to_string().contains("noodle stall"),
        "card file intact after cancel",
    );
    s.stop();
}

fn plain_greeting(cfg: &Path) {
    let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let send_date = lines[1].get("send_date").cloned().unwrap_or(Value::Null);
    let mes = lines[1]["mes"].clone();
    lines[1]["extra"] = json!({});
    lines[1]["swipes"] = json!([mes]);
    lines[1]["swipe_id"] = json!(0);
    lines[1]["swipe_info"] = json!([{"send_date": send_date, "extra": {}}]);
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

pub fn sc_greetings() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "greet",
        Some(&mock),
        "llamacpp",
        Some(&|c: &Path| plain_greeting(c)),
        (100, 30),
        1,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/new-greeting");
    let hit = s.wait_for_any(&["Enter save", "Save card"], "greeting editor");
    check(hit.is_some(), "/new-greeting opens the greeting editor");
    s.capture("form-new-greeting");
    s.send_settle(
        "iAlt greeting seven seven seven.",
        Duration::from_millis(80),
    );
    check(
        wait_for_state(&s, Duration::from_secs(2), || {
            s.text().contains("Alt greeting seven seven seven.")
        }),
        "greeting editor shows typed greeting",
    );
    s.capture("form-new-greeting-typed");
    s.key("Enter");
    let hit = s.wait_for_any(
        &["saved to the character card", "Alt greeting"],
        "greeting saved",
    );
    check(hit.is_some(), "greeting save reports success");
    let ok = wait_until(Duration::from_secs(5), || {
        let data: Value = serde_json::from_str(
            &std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap_or_default(),
        )
        .unwrap_or(Value::Null);
        let alts = data
            .get("data")
            .and_then(|d| d.get("alternate_greetings"))
            .or_else(|| data.get("alternate_greetings"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        alts.iter()
            .any(|a| a.as_str().unwrap_or("").contains("seven seven seven"))
    });
    check(ok, "new greeting saved to the card");
    let first = chat_msgs(&cfg, "Tarpi", "Tarpi01")
        .into_iter()
        .find(|m| m.get("mes").is_some())
        .unwrap_or(Value::Null);
    check(
        jstr(&first, "mes").contains("seven seven seven"),
        "new greeting is now showing in the chat",
    );
    s.key("Ctrl+P");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Card save")
        }),
        "editing the first greeting shows the Card save button",
    );
    s.capture("chat-editing-greeting-card-save");
    s.key("Esc");
    check(
        s.wait_for("edit cancelled", "edit cancel"),
        "cancelling greeting edit works",
    );
    type_line(&s, "/del-greeting");
    let ask = s.wait_for_any(
        &[
            "Delete greeting",
            "removed from this chat",
            "delete greeting",
        ],
        "delete greeting ask",
    );
    check(ask.is_some(), "/del-greeting asks first");
    s.capture("dialog-delete-greeting");
    s.key("n");
    s.stop();
}

pub fn sc_char_img_no_picture() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat_simple("charimg", Some(&mock), "llamacpp");
    type_line(&s, "/char-img");
    let hit = s.wait_for_any_timeout(
        &["no picture", "has no picture", "no image"],
        Duration::from_secs(10),
        "no picture note",
    );
    check(
        hit.is_some(),
        "/char-img on a JSON card reports it has no picture",
    );
    s.capture("chat-char-img-no-picture");
    check(s.alive(), "tarpi alive after /char-img");
    s.stop();
}

fn import_src(tag: &str) -> PathBuf {
    let d = fixture::root()
        .join("target/live-harness")
        .join(format!("full-{tag}-src"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn sc_import_card_tabmenu() {
    let mock = MockServer::start("llamacpp", 10);
    let src = import_src("importcard");
    let mut card = fixture::card_json();
    card["name"] = json!("Newchar");
    card["data"]["name"] = json!("Newchar");
    card["data"]["first_mes"] = json!("Newchar says hello.");
    card["data"]["alternate_greetings"] = json!([]);
    std::fs::write(
        src.join("Newchar.json"),
        serde_json::to_string(&card).unwrap(),
    )
    .unwrap();
    let (s, cfg) = launch_chat_simple("importcard", Some(&mock), "llamacpp");
    for ch in format!("/import {}", src.display()).chars() {
        s.send_settle(&ch.to_string(), Duration::from_millis(8));
    }
    let src_name = src.file_name().unwrap().to_string_lossy().into_owned();
    check(
        wait_for_state(&s, Duration::from_secs(2), || s.text().contains(&src_name)),
        "typed import path is shown in the composer",
    );
    s.key("Tab");
    s.key("Enter");
    check(
        s.wait_for("Newchar.json", "menu file"),
        "path menu lists the card file",
    );
    s.capture("menu-import-path");
    s.key("Tab");
    s.key("Enter");
    let hit = s.wait_for_any(&["imported", "Newchar"], "imported");
    check(hit.is_some(), "card imported via Tab menu");
    let ok = wait_until_file(cfg.join("characters/Newchar.json"), Duration::from_secs(5));
    check(ok, "imported card file saved");
    type_line(&s, "/chars");
    check(
        s.wait_for("Newchar", "chars list"),
        "imported character appears in /chars",
    );
    s.stop();
}

pub fn sc_import_duplicate_ask() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("importdup", Some(&mock), "llamacpp");
    let src_card = cfg.join("characters/Tarpi.json");
    type_line(&s, &format!("/import {}", src_card.display()));
    let hit = s.wait_for_any_timeout(
        &["Tarpi-1", "another Tarpi", "name is taken", "already"],
        Duration::from_secs(12),
        "duplicate ask",
    );
    check(hit.is_some(), "importing a taken name asks first");
    s.capture("dialog-duplicate-character");
    s.send_settle("c", Duration::from_millis(100));
    let ok = wait_until(Duration::from_secs(5), || {
        let n = std::fs::read_dir(cfg.join("characters"))
            .map(|d| {
                d.filter(|e| {
                    e.as_ref()
                        .map(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                        .unwrap_or(false)
                })
                .count()
            })
            .unwrap_or(0);
        n == 1
    });
    check(ok, "cancel leaves exactly the original card");
    check(s.wait_for("SEND", "back"), "back to chat after cancel");
    s.stop();
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub(crate) fn png_with_card(card: &Value) -> Vec<u8> {
    // Minimal 8x8 RGB PNG built by hand: signature + IHDR + IDAT
    // (stored zlib blocks) + tEXt(chara) + IEND — what
    // tarpi's PNG card reader needs.
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        let mut crc_data = ty.to_vec();
        crc_data.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
    }
    let mut out: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut out, b"IHDR", &ihdr);
    // Raw image data: filter byte 0 + 8px * 3 per row, 8 rows.
    let mut raw: Vec<u8> = Vec::new();
    for _ in 0..8 {
        raw.push(0);
        raw.extend(std::iter::repeat([200u8, 30, 30]).flatten().take(24));
    }
    // zlib stored stream: header + stored blocks (<=65535 each) + adler32.
    let mut zlib: Vec<u8> = vec![0x78, 0x01];
    let mut chunks = raw.chunks(0xFFFF).peekable();
    while let Some(c) = chunks.next() {
        let last = chunks.peek().is_none();
        zlib.push(if last { 1 } else { 0 });
        zlib.extend_from_slice(&(c.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(c);
    }
    let (mut a, mut b): (u32, u32) = (1, 0);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    chunk(&mut out, b"IDAT", &zlib);
    let mut text: Vec<u8> = b"chara\0".to_vec();
    // base64 of the card JSON
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let json_bytes = serde_json::to_string(card).unwrap();
    let jb = json_bytes.as_bytes();
    let mut enc = String::new();
    for c in jb.chunks(3) {
        let n = c.len();
        let v = ((c[0] as u32) << 16)
            | ((*c.get(1).unwrap_or(&0) as u32) << 8)
            | (*c.get(2).unwrap_or(&0) as u32);
        enc.push(B64[(v >> 18) as usize & 63] as char);
        enc.push(B64[(v >> 12) as usize & 63] as char);
        enc.push(if n > 1 {
            B64[(v >> 6) as usize & 63] as char
        } else {
            '='
        });
        enc.push(if n > 2 {
            B64[v as usize & 63] as char
        } else {
            '='
        });
    }
    text.extend_from_slice(enc.as_bytes());
    chunk(&mut out, b"tEXt", &text);
    chunk(&mut out, b"IEND", &[]);
    out
}

pub fn sc_import_png_card() {
    let mock = MockServer::start("llamacpp", 10);
    let src = import_src("importpng");
    let mut card = fixture::card_json();
    card["name"] = json!("Pixel");
    card["data"]["name"] = json!("Pixel");
    card["data"]["first_mes"] = json!("Pixel waves in eight-bit glory.");
    card["data"]["alternate_greetings"] = json!([]);
    std::fs::write(src.join("Pixel.png"), png_with_card(&card)).unwrap();
    let (s, cfg) = launch_chat_simple("importpng", Some(&mock), "llamacpp");
    type_line(&s, &format!("/import {}", src.join("Pixel.png").display()));
    let hit = s.wait_for_any_timeout(
        &["imported", "Pixel"],
        Duration::from_secs(15),
        "png imported",
    );
    check(hit.is_some(), "PNG card imports");
    let ok = wait_until_file(cfg.join("characters/Pixel.png"), Duration::from_secs(5));
    check(ok, "PNG card saved as .png avatar");
    type_line(&s, "/chars");
    check(
        s.wait_for("Pixel", "chars list"),
        "imported PNG card appears in /chars",
    );
    s.key("Home");
    s.key("Enter");
    let opened = wait_for_state(&s, Duration::from_secs(15), || {
        s.text().contains("Pixel waves in eight-bit glory.")
    });
    check(opened, "picking Pixel opens its chat");
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "Pixel chat is ready",
    );
    type_line(&s, "/char-img");
    let modal = s.wait_for("any key closes", "picture modal");
    check(modal, "/char-img opens the picture modal for a PNG card");
    s.capture("modal-character-image-blocks");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("any key closes") && s.text().contains("Send")
        }),
        "picture modal closes back to chat",
    );
    s.stop();
}

pub fn sc_import_lorebook() {
    let mock = MockServer::start("llamacpp", 10);
    let src = import_src("importlore");
    let wi = json!({
        "name": "Imported Lore",
        "entries": {
            "0": {"key": ["accordion"], "content": "LOREFACT-99: the accordion dragon honks at dawn.", "comment": "Accordion"},
            "1": {"key": ["harbour"], "content": "LOREFACT-100: the harbour bells ring twice.", "comment": "Harbour"}
        }
    });
    std::fs::write(
        src.join("ImportedLore.json"),
        serde_json::to_string(&wi).unwrap(),
    )
    .unwrap();
    let (s, cfg) = launch_chat_simple("importlore", Some(&mock), "llamacpp");
    type_line(
        &s,
        &format!("/import {}", src.join("ImportedLore.json").display()),
    );
    let hit = s.wait_for_any(&["Imported Lore", "lorebook"], "lorebook imported");
    check(hit.is_some(), "/import adds a standalone lorebook");
    let ok = wait_until(Duration::from_secs(5), || {
        std::fs::read_dir(cfg.join("lorebooks"))
            .map(|d| {
                d.flatten().any(|e| {
                    e.file_name().to_string_lossy().contains("Imported")
                        || e.file_name().to_string_lossy().contains("imported")
                })
            })
            .unwrap_or(false)
    });
    check(ok, "lorebook file saved");
    type_line(&s, "/lore");
    check(
        s.wait_for("Imported Lore", "lore list"),
        "imported lorebook listed in /lore",
    );
    s.stop();
}

pub fn sc_summarize_deletebranch() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "The user was tired; Tarpi fed them noodles and listened.".into(),
    ]);
    let (s, cfg) = launch_chat(
        "summarize",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        97,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/summarize");
    let hit = s.wait_for_any_timeout(
        &["summary branch", "summarized"],
        Duration::from_secs(40),
        "summary done",
    );
    check(hit.is_some(), "/summarize completes and reports the branch");
    let ok = wait_until_file(
        cfg.join("chats/Tarpi/Tarpi01_before-summary.jsonl"),
        Duration::from_secs(5),
    );
    check(ok, "pre-summary backup copy kept");
    let msgs: Vec<Value> = chat_msgs(&cfg, "Tarpi", "Tarpi01")
        .into_iter()
        .filter(|m| m.get("mes").is_some())
        .collect();
    check(
        msgs.len() == 1
            && msgs[0]
                .get("tarpi_branch")
                .and_then(|b| b.get("active"))
                .and_then(|v| v.as_i64())
                == Some(1),
        "summary is the showing branch",
    );
    s.capture("chat-summary-branch");
    type_line(&s, "/deletebranch");
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() > 10
    });
    check(ok, "/deletebranch restores the full conversation");
    s.stop();
}

pub fn sc_one_shot() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("oneshot", Some(&mock), "llamacpp");
    type_line(&s, "/one-shot");
    let hit = s.wait_for_any(&["again to confirm", "lose editing"], "arm");
    check(hit.is_some(), "first /one-shot arms with a warning");
    s.capture("chat-one-shot-armed");
    type_line(&s, "/one-shot");
    let hit = s.wait_for_any(&["now one-shot", "one-shot"], "locked");
    check(hit.is_some(), "second /one-shot locks the chat");
    let locked = wait_until(Duration::from_secs(5), || {
        header(&cfg, "Tarpi", "Tarpi01").pointer("/chat_metadata/tarpi_one_shot")
            == Some(&json!(true))
    });
    check(locked, "lock persisted in chat metadata");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("one-shot \u{b7} read-only")
        }),
        "screen shows the one-shot read-only tag",
    );
    s.capture("chat-one-shot-locked");
    let n = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "/undo");
    let hit = s.wait_for_any(&["one-shot"], "undo blocked");
    check(hit.is_some(), "/undo blocked with explanation");
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n,
        "locked chat unchanged by /undo",
    );
    s.stop();
}

pub fn sc_no_connection() {
    let (xdg, cfg) = make_xdg(
        "noconn",
        6,
        Some(|cfg: &Path| {
            std::fs::write(cfg.join("api.yaml"), "active: ''\nconnections: []\n").unwrap();
        }),
    );
    let _ = cfg;
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    check(
        s.wait_for_timeout("SEND", Duration::from_secs(15), "chat", false),
        "chat opens with no API connection",
    );
    type_line(&s, "hello?");
    let hit = s.wait_for_any_timeout(
        &["no API connection", "no connection", "API connection"],
        Duration::from_secs(12),
        "no-connection error",
    );
    check(hit.is_some(), "sending with no connection explains itself");
    s.capture("chat-no-connection");
    check(s.alive(), "tarpi alive");
    s.stop();
}

struct ServeSetup {
    _server_xdg: PathBuf,
    scfg: PathBuf,
    proc: std::process::Child,
    token: String,
    port: u16,
}

fn serve_setup(tag: &str, mock: &Arc<MockServer>) -> ServeSetup {
    serve_setup_clean(tag, mock, true)
}

fn serve_setup_clean(tag: &str, mock: &Arc<MockServer>, clean_api_keys: bool) -> ServeSetup {
    serve_setup_with_items(tag, mock, clean_api_keys, "chat, api")
}

fn serve_setup_with_items(
    tag: &str,
    mock: &Arc<MockServer>,
    clean_api_keys: bool,
    items: &str,
) -> ServeSetup {
    let (server_xdg, scfg) = make_xdg(tag, 6, None::<fn(&Path)>);
    std::fs::write(
        scfg.join("config.yaml"),
        format!(
            "sync:\n  items: [{items}]\n  serve_trust_all: true\n  encrypted: false\n{}",
            if clean_api_keys {
                ""
            } else {
                "  clean_api_keys: false\n"
            }
        ),
    )
    .unwrap();
    fixture::write_api(&scfg, "llamacpp", mock.port(), "", None, "");
    let port = free_port(true);
    let mut proc = std::process::Command::new(fixture::binary())
        .args(["serve", "--port", &port.to_string()])
        .current_dir(fixture::root())
        .env("XDG_CONFIG_HOME", &server_xdg)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn tarpi serve");
    if let Some(mut errpipe) = proc.stderr.take() {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            while errpipe.read(&mut buf).unwrap_or(0) > 0 {}
        });
    }
    let token = Arc::new(Mutex::new(String::new()));
    let lines = Arc::new(Mutex::new(String::new()));
    if let Some(mut out) = proc.stdout.take() {
        let token2 = token.clone();
        let lines2 = lines.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(&mut out);
            let mut acc = String::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                acc.push_str(&line);
                acc.push('\n');
                *lines2.lock().unwrap() = acc.clone();
                if let Some(pos) = line.find("token ") {
                    let tok: String = line[pos + 6..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit())
                        .collect();
                    if tok.len() >= 16 {
                        *token2.lock().unwrap() = tok;
                    }
                }
            }
        });
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if !token.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        if lines.lock().unwrap().contains("[no token]") {
            break;
        }
    }
    let token_str = token.lock().unwrap().clone();
    ServeSetup {
        token: token_str,
        _server_xdg: server_xdg,
        scfg,
        proc,
        port,
    }
}

fn stop_proc(proc: &mut std::process::Child) {
    let _ = proc.kill();
    let _ = proc.wait();
}

pub fn sc_sync_migrate_conflict() {
    let mock = MockServer::start("llamacpp", 10);
    let mut srv = serve_setup("syncmig", &mock);
    let client_xdg = fixture::root()
        .join("target/live-harness")
        .join("full-syncmig-client");
    let _ = std::fs::remove_dir_all(&client_xdg);
    std::fs::create_dir_all(client_xdg.join("tarpi/chats/Tarpi")).unwrap();
    std::fs::write(
        client_xdg.join("tarpi/config.yaml"),
        format!(
            "sync:\n  serve_url: 127.0.0.1:{}\n  serve_trust_all: true\n  encrypted: false\n",
            srv.port
        ),
    )
    .unwrap();
    std::fs::write(
        client_xdg.join("tarpi/chats/Tarpi/Tarpi01.jsonl"),
        "{\"user_name\":\"User\",\"character_name\":\"Tarpi\",\"chat_metadata\":{}}\n{\"name\":\"User\",\"is_user\":true,\"is_system\":false,\"send_date\":\"2026-01-01T00:00:00\",\"mes\":\"LOCALONLYTEXT\",\"extra\":{}}\n",
    )
    .unwrap();
    let (rc, out, err) = run_cli(&["connect", "--migrate"], &client_xdg);
    check(rc == 0, &format!("connect --migrate exits 0 ({out}{err})"));
    let mut conflicts: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(client_xdg.join("tarpi/chats/Tarpi")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.contains(".conflict-") {
                conflicts.push(e.path());
            }
        }
    }
    check(
        !conflicts.is_empty(),
        &format!("differing local file kept as .conflict-<time> ({conflicts:?})"),
    );
    if let Some(c) = conflicts.first() {
        let text = std::fs::read_to_string(c).unwrap_or_default();
        check(
            text.contains("LOCALONLYTEXT"),
            "conflict copy holds the local-only text",
        );
    }
    let live = std::fs::read_to_string(client_xdg.join("tarpi/chats/Tarpi/Tarpi01.jsonl"))
        .unwrap_or_default();
    check(
        !live.contains("LOCALONLYTEXT"),
        "migrated server version in place",
    );
    stop_proc(&mut srv.proc);
}

pub fn sc_sync_live_connect() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Sync round-trip reply.".into()]);
    let mut srv = serve_setup("synclive", &mock);
    let client_xdg = fixture::root()
        .join("target/live-harness")
        .join("full-synclive-client");
    let _ = std::fs::remove_dir_all(&client_xdg);
    std::fs::create_dir_all(client_xdg.join("tarpi")).unwrap();
    std::fs::write(
        client_xdg.join("tarpi/config.yaml"),
        format!(
            "sync:\n  serve_url: 127.0.0.1:{}\n  serve_trust_all: true\n  encrypted: false\n",
            srv.port
        ),
    )
    .unwrap();
    let mut args: Vec<&str> = vec!["connect"];
    if !srv.token.is_empty() {
        args.push(&srv.token);
    }
    let s = Sess::start(&client_xdg, &args, (100, 30));
    let hit = s.wait_for_any_timeout(
        &["Tarpi", "SEND"],
        Duration::from_secs(25),
        "connected chat",
    );
    check(
        hit.is_some(),
        "connect opens the synced character picker/chat",
    );
    s.key("Enter");
    check(
        s.wait_for("SEND", "synced chat ready"),
        "synced chat reaches the Send state after picking Tarpi",
    );
    type_line(&s, "hello across the wire");
    check(
        s.wait_for("Sync round-trip reply", "sync reply"),
        "chat works over the sync link",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "connect client quits cleanly",
    );
    let ok = wait_until(Duration::from_secs(15), || {
        std::fs::read_to_string(srv.scfg.join("chats/Tarpi/Tarpi01.jsonl"))
            .map(|t| t.contains("hello across the wire"))
            .unwrap_or(false)
    });
    check(ok, "client edit synced back to the server copy");
    s.stop();
    stop_proc(&mut srv.proc);
}

/// `command_hist` over the server provider: the client gets the server's
/// command history and its new entries are synced back.
pub fn sc_sync_command_history() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["History reply.".into()]);
    let mut srv = serve_setup_with_items("synchist", &mock, true, "chat, api, command_hist");
    std::fs::write(
        srv.scfg.join("command_history"),
        "/help\nserver-history-entry\n",
    )
    .unwrap();
    let client_xdg = fixture::root()
        .join("target/live-harness")
        .join("full-synchist-client");
    let _ = std::fs::remove_dir_all(&client_xdg);
    std::fs::create_dir_all(client_xdg.join("tarpi")).unwrap();
    std::fs::write(
        client_xdg.join("tarpi/config.yaml"),
        format!(
            "sync:\n  serve_url: 127.0.0.1:{}\n  serve_trust_all: true\n  encrypted: false\n",
            srv.port
        ),
    )
    .unwrap();
    let s = Sess::start(&client_xdg, &["connect"], (100, 30));
    let hit = s.wait_for_any_timeout(
        &["Tarpi", "SEND"],
        Duration::from_secs(25),
        "connected chat",
    );
    check(hit.is_some(), "connect opens the synced character picker");
    s.key("Enter");
    check(
        s.wait_for("SEND", "synced chat ready"),
        "synced chat reaches the Send state",
    );
    let other_copy = client_xdg
        .join("tarpi/remote")
        .join(format!("127.0.0.1-{}", srv.port))
        .join("command_history");
    let got_server_hist = wait_until(Duration::from_secs(10), || {
        std::fs::read_to_string(&other_copy)
            .map(|t| t.contains("server-history-entry"))
            .unwrap_or(false)
    });
    check(
        got_server_hist,
        "client copy received the server's command history",
    );
    type_line(&s, "history-from-client");
    check(
        s.wait_for("History reply.", "history chat reply"),
        "chat works with command_hist enabled",
    );
    let server_got_client = wait_until(Duration::from_secs(15), || {
        std::fs::read_to_string(srv.scfg.join("command_history"))
            .map(|t| t.contains("history-from-client") && t.contains("server-history-entry"))
            .unwrap_or(false)
    });
    check(
        server_got_client,
        "server's command_history received the client's entry",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "connect client quits cleanly",
    );
    s.stop();
    stop_proc(&mut srv.proc);
}

pub fn sc_sync_server_clean_api_keys() {
    let mock = MockServer::start("llamacpp", 10);
    let mut srv = serve_setup_clean("srvclean", &mock, true);
    let server_api_path = srv.scfg.join("api.yaml");
    std::fs::write(
        &server_api_path,
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:7777/v1\n    api_key: SERVER-OWN-API\n",
    )
    .unwrap();

    let client_xdg = fixture::root()
        .join("target/live-harness")
        .join("full-srvclean-client");
    let _ = std::fs::remove_dir_all(&client_xdg);
    std::fs::create_dir_all(client_xdg.join("tarpi")).unwrap();
    std::fs::write(
        client_xdg.join("tarpi/api.yaml"),
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://old:1/v1\n    api_key: CLIENT-OWN-API\n",
    )
    .unwrap();
    std::fs::write(
        client_xdg.join("tarpi/config.yaml"),
        format!(
            "sync:\n  serve_url: 127.0.0.1:{}\n  serve_trust_all: true\n  encrypted: false\n",
            srv.port
        ),
    )
    .unwrap();

    let (rc, out, err) = run_cli(&["connect", "--migrate"], &client_xdg);
    check(
        rc == 0,
        &format!("migrate from clean server exits 0 ({out}{err})"),
    );
    check(
        !out.contains("clean_api_keys false"),
        &format!("clean default server does not warn about raw keys ({out:?})"),
    );
    let client_api = std::fs::read_to_string(client_xdg.join("tarpi/api.yaml")).unwrap_or_default();
    check(
        client_api.contains("127.0.0.1:7777/v1")
            && client_api.contains("CLIENT-OWN-API")
            && !client_api.contains("SERVER-OWN-API"),
        &format!("migrate merges server api config with the client's own key ({client_api:?})"),
    );
    let server_api = std::fs::read_to_string(&server_api_path).unwrap_or_default();
    check(
        server_api.contains("SERVER-OWN-API") && !server_api.contains("CLIENT-OWN-API"),
        "migrate never wrote the client key to the server",
    );

    // While a connect session syncs the remote copy, change the shared URL and
    // keep the client's own key: the upload is cleaned, and the server merges
    // its own key into it.
    let s = Sess::start(&client_xdg, &["connect"], (100, 30));
    let hit = s.wait_for_any_timeout(
        &["Tarpi", "SEND"],
        Duration::from_secs(25),
        "connected chat",
    );
    check(hit.is_some(), "connect from migrated copy opens chat");
    if hit.is_some() {
        s.key("Enter");
        let _ = s.wait_for_timeout("SEND", Duration::from_secs(10), "ready", false);
    }
    let remote_api_path = client_xdg
        .join("tarpi/remote")
        .join(format!("127.0.0.1-{}", srv.port))
        .join("api.yaml");
    let ready = wait_until(Duration::from_secs(10), || remote_api_path.exists());
    check(ready, "connect created the remote sync copy");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&remote_api_path)
        .unwrap();
    std::io::Write::write_all(
        &mut f,
        b"active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://edited:2/v1\n    api_key: CLIENT-OWN-API\n",
    )
    .unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(120))
        .unwrap();
    drop(f);
    let pushed = wait_until(Duration::from_secs(15), || {
        std::fs::read_to_string(&server_api_path)
            .map(|t| t.contains("edited:2"))
            .unwrap_or(false)
    });
    check(pushed, "client uploaded edited API config to the server");
    let server_api = std::fs::read_to_string(&server_api_path).unwrap_or_default();
    check(
        server_api.contains("edited:2")
            && server_api.contains("SERVER-OWN-API")
            && !server_api.contains("CLIENT-OWN-API"),
        &format!("clean upload stored server URL and the server's own key ({server_api:?})"),
    );
    let client_api = std::fs::read_to_string(&remote_api_path).unwrap_or_default();
    check(
        client_api.contains("CLIENT-OWN-API") && !client_api.contains("SERVER-OWN-API"),
        "client kept its local key after the upload",
    );
    type_line(&s, "/quit");
    let _ = s.wait_exit(Duration::from_secs(8));
    s.stop();
    stop_proc(&mut srv.proc);

    // clean_api_keys false: the server shares raw keys over the link and
    // warns; the client receives them as-is.
    let mut srv = serve_setup_clean("srvraw", &mock, false);
    let server_api_path = srv.scfg.join("api.yaml");
    std::fs::write(
        &server_api_path,
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:7777/v1\n    api_key: SERVER-RAW-API\n",
    )
    .unwrap();
    let raw_xdg = fixture::root()
        .join("target/live-harness")
        .join("full-srvraw-client");
    let _ = std::fs::remove_dir_all(&raw_xdg);
    std::fs::create_dir_all(raw_xdg.join("tarpi")).unwrap();
    std::fs::write(
        raw_xdg.join("tarpi/api.yaml"),
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://old:1/v1\n    api_key: CLIENT-RAW-API\n",
    )
    .unwrap();
    std::fs::write(
        raw_xdg.join("tarpi/config.yaml"),
        format!(
            "sync:\n  serve_url: 127.0.0.1:{}\n  serve_trust_all: true\n  encrypted: false\n",
            srv.port
        ),
    )
    .unwrap();
    let (rc, out, err) = run_cli(&["connect", "--migrate"], &raw_xdg);
    check(
        rc == 0 && out.contains("clean_api_keys false"),
        &format!("clean_api_keys false migration warns about raw keys ({out}{err})"),
    );
    let raw_api = std::fs::read_to_string(raw_xdg.join("tarpi/api.yaml")).unwrap_or_default();
    check(
        raw_api.contains("SERVER-RAW-API") && !raw_api.contains("CLIENT-RAW-API"),
        &format!("raw API key synced when clean_api_keys is false ({raw_api:?})"),
    );
    stop_proc(&mut srv.proc);
}

pub fn sc_quit_mid_generation() {
    let mock = MockServer::start("llamacpp", 300);
    mock.set_hold(true);
    mock.set_scripted(vec![
        "Endless streamed sentence goes on and on and on. ".repeat(3)
    ]);
    let (s, cfg) = launch_chat_simple("quitmid", Some(&mock), "llamacpp");
    type_line(&s, "never ending");
    let hit = s.wait_for_any(&["Endless streamed", "Endle"], "streaming");
    check(hit.is_some(), "streaming before quit");
    type_line(&s, "/quit");
    let rc = s.wait_exit(Duration::from_secs(8));
    check(
        rc == Some(0),
        &format!("/quit mid-generation exits 0 promptly (rc={rc:?})"),
    );
    let msgs = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    check(
        !msgs.is_empty(),
        "chat file coherent after mid-generation quit",
    );
    mock.release();
    s.stop();
}

fn seed_alias_greeting(cfg: &Path) {
    plain_greeting(cfg);
    let p = fixture::chat_path(cfg, "Tarpi", "Tarpi01");
    let mut lines: Vec<Value> = std::fs::read_to_string(&p)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    if let Some(first) = lines.get_mut(1) {
        let mes = first["mes"].clone();
        first["swipes"] = json!([mes, "SECOND-GREETING-FOR-DELETE"]);
        first["swipe_id"] = json!(0);
        first["swipe_info"] = json!([
            {"send_date": "2026-11-01T21:12:00", "extra": {}},
            {"send_date": "2026-11-01T21:12:00", "extra": {}}
        ]);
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

fn seed_alias_fixture(cfg: &Path) {
    seed_guest(cfg);
    plain_greeting(cfg);
    seed_second_chat(cfg);
    std::fs::write(
        cfg.join("persona/zed.yaml"),
        "name: Zed\ntitle: The Tester\ndescription: \"Zed is a professional tester.\"\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
    )
    .unwrap();
    let book = json!({
        "name": "Stall Lore",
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
    std::fs::write(
        cfg.join("system-prompt.jsonl"),
        format!(
            "{}\n",
            json!({"id": "sysfull", "name": "SYSFULL", "content": "SYSFULL-CONTENT-777 speaks like a pirate.", "post_history": "", "active": false})
        ),
    )
    .unwrap();
}

/// A lone raw ESC byte (what terminals without the kitty keyboard protocol
/// send) must work just like the CSI-u Esc the rest of the harness sends.
pub fn sc_lone_esc() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat_simple("loneesc", Some(&mock), "llamacpp");
    s.key("F1");
    check(s.wait_for("Help", "help opens"), "F1 opens help");
    s.send_settle("\x1b", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("Search  ")
        }),
        "a lone raw 0x1b ESC closes help",
    );
    // The same raw ESC opens/closes a form too, after the command menu.
    type_line(&s, "/note");
    check(
        s.wait_for("Position", "note form"),
        "/note opens the Author's Note form",
    );
    s.send_settle("\x1b", Duration::from_millis(120));
    let closed = wait_for_state(&s, Duration::from_secs(5), || {
        !s.text().contains("Position") && s.text().contains("INSERT")
    });
    check(closed, "a lone raw 0x1b ESC closes the form back to chat");
    s.stop();
}

/// A light terminal (white background, dark foreground through OSC 10/11 and
/// a light OSC 4 palette) must take the light-theme prose colours.
pub fn sc_light_terminal() {
    use crate::screen::TermColor;
    let mock = MockServer::start("llamacpp", 10);
    let (xdg, cfg) = fixture::make_xdg("lightterm", 6, None::<fn(&Path)>);
    fixture::write_api(&cfg, "llamacpp", mock.port(), "", None, "");
    let s = crate::sess::Sess::start_with_palette(
        &xdg,
        &["Tarpi", "Tarpi01"],
        (100, 30),
        crate::screenshot::LIGHT,
    );
    check(s.wait_splash(), "chat opens with a light terminal palette");
    s.send_settle("*soft* \"talk\"", Duration::from_millis(30));
    check(
        wait_until(Duration::from_secs(5), || {
            s.text()
                .lines()
                .any(|l| l.contains("soft") && l.contains("talk"))
        }),
        "prose draft appears in the composer",
    );
    let styled = || -> (bool, bool) {
        let snap = s.snapshot();
        let Some(row) = snap.cells.iter().find(|row| {
            let t: String = row.iter().map(|c| c.text.as_str()).collect();
            t.contains("soft") && t.contains("talk")
        }) else {
            return (false, false);
        };
        let text: String = row.iter().map(|c| c.text.as_str()).collect();
        let cell = |needle: &str| -> Option<&crate::screen::Cell> {
            let byte = text.find(needle)?;
            let idx = text[..byte].chars().count();
            row.get(idx)
        };
        let narration = cell("soft")
            .and_then(|c| c.style.fg)
            .is_some_and(|c| matches!(c, TermColor::Rgb(r, g, b) if r == g && g == b && r > 128));
        let speech = cell("talk").and_then(|c| c.style.fg)
            == Some(TermColor::Rgb(
                crate::screenshot::LIGHT.palette[3].0,
                crate::screenshot::LIGHT.palette[3].1,
                crate::screenshot::LIGHT.palette[3].2,
            ));
        (narration, speech)
    };
    check(
        wait_until(Duration::from_secs(5), || styled().0),
        "light-theme narration is a light grey from the reported palette",
    );
    check(
        styled().1,
        "light-theme speech is the reported light yellow",
    );
    s.stop();
}

/// The pty is the child's controlling terminal, Ctrl+C behaves on it, and
/// leaving the alternate screen restores the main screen.
pub fn sc_terminal_ctrl_c() {
    let mock = MockServer::start("chat", 10);
    let (s, _cfg) = launch_chat_simple("termctrlc", Some(&mock), "chat");
    let pid = s.pid().expect("tarpi pid");
    check(
        s.foreground_pgrp() == Some(pid as i32),
        "the pty foreground process group is tarpi (controlling terminal)",
    );
    s.send_settle("draft", Duration::from_millis(50));
    s.key("Ctrl+C");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("draft") && s.alive()
        }),
        "Ctrl+C clears a non-empty draft on the controlling terminal",
    );
    s.key("Ctrl+C");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Ctrl+C on an empty box exits 0",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().trim().is_empty()),
        "leaving the alternate screen restores the main screen",
    );
    s.stop();
}

/// Passes over the 40 slash-command aliases that were never typed by the
/// harness, checking each drives its command rather than "unknown command".
pub fn sc_slash_aliases() {
    // ---- UI/menu aliases (one session, seeded with every target) ----
    let mock = MockServer::start("llamacpp", 10);
    let (s, _cfg) = launch_chat(
        "aliasmenus",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_alias_fixture(cfg)),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let chat_ready = || {
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SEND") || s.text().contains("INSERT")
        })
    };

    for alias in ["an", "author", "authors-note"] {
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_for("Position", alias),
            &format!("/{alias} opens the Author's Note form"),
        );
        s.key("Esc");
        s.key("Esc");
        check(chat_ready(), &format!("/{alias} closes back to chat"));
    }

    type_line(&s, "/character");
    check(
        s.wait_for("Description", "character alias"),
        "/character opens the character card form",
    );
    s.key("Esc");
    s.key("Esc");
    check(chat_ready(), "/character closes back to chat");

    type_line(&s, "/charimg");
    let hit = s.wait_for_any_timeout(
        &["no picture", "has no picture", "no image"],
        Duration::from_secs(10),
        "charimg alias",
    );
    check(
        hit.is_some(),
        "/charimg reports the JSON card has no picture",
    );

    for alias in ["conn", "connection"] {
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_for("Connections", alias),
            &format!("/{alias} opens the API connection manager"),
        );
        s.key("q");
        check(chat_ready(), &format!("/{alias} closes back to chat"));
    }

    type_line(&s, "/find config file");
    check(
        s.wait_for("Enter jump", "find alias"),
        "/find opens the chat search window with results",
    );
    s.key("Esc");
    check(chat_ready(), "/find closes back to chat");

    type_line(&s, "/format");
    let hit = s.wait_for_any(
        &["Story", "Instruct", "template", "Context"],
        "format alias",
    );
    check(hit.is_some(), "/format opens the formatting manager");
    s.key("q");
    check(chat_ready(), "/format closes back to chat");

    type_line(&s, "/h");
    check(s.wait_for("Help", "h alias"), "/h opens help");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Search  ")
        }),
        "/h closes help",
    );

    for alias in ["lorebook", "lorebooks", "world-info", "worldinfo"] {
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_for("Stall Lore", alias),
            &format!("/{alias} opens the lorebook manager"),
        );
        s.key("Esc");
        check(chat_ready(), &format!("/{alias} closes back to chat"));
    }

    for alias in ["me", "personas"] {
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_for("Zed", alias),
            &format!("/{alias} opens the persona picker"),
        );
        s.key("Esc");
        check(chat_ready(), &format!("/{alias} closes back to chat"));
    }

    type_line(&s, "/open");
    check(
        s.wait_for("Tarpi02", "open alias"),
        "/open lists the chats in the picker",
    );
    s.key("Esc");
    check(chat_ready(), "/open closes back to chat");

    type_line(&s, "/switch");
    check(
        s.wait_for("Guest", "switch alias"),
        "/switch lists the characters in the picker",
    );
    s.key("Esc");
    check(chat_ready(), "/switch closes back to chat");

    for alias in ["sys", "sysprompt", "system-prompt"] {
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_for("SYSFULL", alias),
            &format!("/{alias} opens the system prompt picker"),
        );
        s.key("Esc");
        check(chat_ready(), &format!("/{alias} closes back to chat"));
    }
    s.stop();

    // ---- greeting editor / delete aliases (plain greeting fixture) ----
    let (s, _cfg) = launch_chat(
        "aliasgreet",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| seed_alias_greeting(cfg)),
        (100, 30),
        1,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/ng");
    let hit = s.wait_for_any(&["Enter save", "Save card"], "ng alias");
    check(hit.is_some(), "/ng opens the new-greeting editor");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SEND") || s.text().contains("INSERT")
        }),
        "/ng closes back to chat on Esc",
    );
    type_line(&s, "/dg");
    let hit = s.wait_for_any(
        &[
            "Delete greeting",
            "removed from this chat",
            "delete greeting",
        ],
        "dg alias",
    );
    check(hit.is_some(), "/dg asks before deleting the greeting");
    s.key("n");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SEND") || s.text().contains("INSERT")
        }),
        "/dg cancel stays in chat",
    );
    s.stop();

    // ---- generation / branch / undo aliases ----
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        " continued c".into(),
        " continued cont".into(),
        "Regenerated alias.".into(),
        "Rerolled alias.".into(),
        "Impersonated alias text.".into(),
        "Summary alias one.".into(),
        "Summary alias two.".into(),
        "Summary alias three.".into(),
    ]);
    let (s, cfg) = launch_chat(
        "aliasgen",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let msg_count = || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .into_iter()
            .filter(|m| m.get("mes").is_some())
            .count()
    };
    let last_mes = || jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes");

    type_line(&s, "/c");
    check(
        wait_until(Duration::from_secs(10), || {
            last_mes().contains("continued c")
        }),
        "/c continues the last reply",
    );
    type_line(&s, "/cont");
    check(
        wait_until(Duration::from_secs(10), || {
            last_mes().contains("continued cont")
        }),
        "/cont continues the last reply",
    );
    type_line(&s, "/regenerate");
    check(
        wait_until(Duration::from_secs(10), || {
            last_mes() == "Regenerated alias."
        }),
        "/regenerate replaces the last reply",
    );
    type_line(&s, "/reroll");
    check(
        wait_until(Duration::from_secs(10), || last_mes() == "Rerolled alias."),
        "/reroll replaces the last reply",
    );

    let before_imp = msg_count();
    type_line(&s, "/imp");
    check(
        wait_until(Duration::from_secs(10), || {
            s.text().contains("Impersonated alias text.")
        }),
        "/imp streams an impersonated reply into the box",
    );
    check(
        msg_count() == before_imp,
        "/imp does not write the impersonation into the chat file",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            !s.text().contains("Impersonated alias text.")
        }),
        "draft cleared after /imp",
    );

    // Summarize aliases: delete the summary branch between runs, using the
    // two deletebranch aliases too.
    for (alias, confirm_alias) in [
        ("summ", Some("db")),
        ("summarise", Some("deletebrach")),
        ("summary", None),
    ] {
        type_line(&s, &format!("/{alias}"));
        check(
            wait_until(Duration::from_secs(25), || msg_count() == 1),
            &format!("/{alias} makes the summary branch"),
        );
        if let Some(del) = confirm_alias {
            type_line(&s, &format!("/{del}"));
            check(
                wait_until(Duration::from_secs(10), || msg_count() == 6),
                &format!("/{del} restores the full conversation branch"),
            );
        }
    }
    type_line(&s, "/deletebranch");
    check(
        wait_until(Duration::from_secs(10), || msg_count() == 6),
        "canonical /deletebranch restores the full conversation before undo",
    );

    type_line(&s, "/delete");
    check(
        wait_until(Duration::from_secs(10), || msg_count() == 5),
        "/delete undoes the last message",
    );
    type_line(&s, "/u");
    check(
        wait_until(Duration::from_secs(10), || msg_count() == 4),
        "/u undoes the last message",
    );
    s.stop();

    // ---- lifecycle aliases each need a fresh session ----
    for alias in ["nc", "newchat"] {
        let (s, cfg) = launch_chat_simple(&format!("alias{alias}"), Some(&mock), "llamacpp");
        type_line(&s, &format!("/{alias}"));
        check(
            wait_until(Duration::from_secs(10), || {
                chat_msgs(&cfg, "Tarpi", "Tarpi01")
                    .into_iter()
                    .filter(|m| m.get("mes").is_some())
                    .count()
                    == 1
            }),
            &format!("/{alias} deletes this chat and starts a fresh one"),
        );
        s.stop();
    }

    let (s, _cfg) = launch_chat_simple("aliasoneshot", Some(&mock), "llamacpp");
    type_line(&s, "/oneshot");
    let hit = s.wait_for_any(&["again to confirm", "lose editing"], "oneshot alias");
    check(
        hit.is_some(),
        "/oneshot arms one-shot mode with its warning",
    );
    s.stop();

    for alias in ["exit", "q"] {
        let (s, _cfg) = launch_chat_simple(&format!("aliasquit{alias}"), Some(&mock), "llamacpp");
        type_line(&s, &format!("/{alias}"));
        check(
            s.wait_exit(Duration::from_secs(5)) == Some(0),
            &format!("/{alias} quits cleanly"),
        );
        s.stop();
    }
}

pub fn sc_cli_subcommand_help_and_errors() {
    let (xdg, _) = make_xdg("clisubhelp", 2, None::<fn(&Path)>);
    let cases: [(&[&str], &[&str], &str); 5] = [
        (
            &["serve", "--help"],
            &["--local", "--port", "--new-token"],
            "serve",
        ),
        (
            &["connect", "--help"],
            &["--local-api", "--migrate", "--use"],
            "connect",
        ),
        (
            &["git-sync", "--help"],
            &["--status", "--once", "--pull", "--set-items"],
            "git-sync",
        ),
        (&["import-st", "--help"], &["--overwrite"], "import-st"),
        (
            &["m2v", "convert", "--help"],
            &["--verify", "--split-camel", "--force"],
            "m2v convert",
        ),
    ];
    for (args, needles, label) in cases {
        let (rc, out, err) = run_cli(args, &xdg);
        check(
            rc == 0,
            &format!(
                "{label} --help exits 0 (err={:?})",
                &err[..err.len().min(300)]
            ),
        );
        let combined = format!("{out}{err}");
        for needle in needles {
            check(
                combined.contains(needle),
                &format!("{label} --help mentions {needle}"),
            );
        }
    }
    let bad: [(&[&str], &str); 4] = [
        (&["m2v"], "m2v missing subcommand"),
        (&["m2v", "bogus"], "m2v unknown subcommand"),
        (&["serve", "--no-such-option"], "serve unknown option"),
        (&["git-sync", "--not-a-flag"], "git-sync unknown option"),
    ];
    for (args, label) in bad {
        let (rc, _out, _err) = run_cli(args, &xdg);
        check(rc != 0, &format!("{label} is rejected"));
    }
}

pub fn sc_cli_chat_resolution_variants() {
    let (xdg, cfg) = make_xdg(
        "cliresvars",
        4,
        Some(|cfg: &Path| {
            seed_second_chat(cfg);
            if let Ok(f) = std::fs::OpenOptions::new()
                .write(true)
                .open(cfg.join("chats/Tarpi/Tarpi02.jsonl"))
            {
                let _ = f.set_modified(std::time::SystemTime::now() + Duration::from_secs(20));
            }
        }),
    );
    let (rc, out, err) = run_cli(&["Tarpi", "-l"], &xdg);
    check(rc == 0, &format!("Tarpi -l exits 0 ({err:?})"));
    check(
        out.contains("Tarpi01") && out.contains("Tarpi02") && out.contains("messages"),
        &format!("chat list shows both numbered chats ({out:?})"),
    );

    let s = Sess::start(&xdg, &["Tarpi", "2"], (100, 30));
    check(
        s.wait_for("Second chat greeting here", "numeric chat"),
        "a numeric chat argument opens that numbered chat",
    );
    s.stop();

    let s = Sess::start(&xdg, &["tarpi", "tarpi02"], (100, 30));
    check(
        s.wait_for("Second chat greeting here", "case-insensitive chat"),
        "character and chat names resolve case-insensitively",
    );
    s.stop();

    let s = Sess::start(&xdg, &["Tarpi"], (100, 30));
    check(
        s.wait_for("Second chat greeting here", "latest chat"),
        "omitting the chat opens the latest chat",
    );
    s.stop();

    let (rc, out, err) = run_cli(&["Tarpi", "tarpi"], &xdg);
    let combined = format!("{out}{err}");
    check(
        rc != 0 && combined.contains("matches several chats"),
        &format!("ambiguous chat query lists the matches ({combined:?})"),
    );
    let (rc, out, err) = run_cli(&["Tarpi", "9"], &xdg);
    let combined = format!("{out}{err}");
    check(
        rc != 0 && combined.contains("no chat number 9"),
        &format!("missing chat number is explained ({combined:?})"),
    );

    let s = Sess::start(&xdg, &["Tarpi", "-n"], (100, 30));
    check(
        wait_until_file(
            cfg.join("chats/Tarpi/Tarpi03.jsonl"),
            Duration::from_secs(5),
        ),
        "-n allocates the next free chat number after Tarpi02",
    );
    check(
        s.wait_for("SEND", "new chat ready"),
        "-n opens the new chat screen",
    );
    s.stop();
}

pub fn sc_config_validation_cli_errors() {
    let (xdg, cfg) = make_xdg("cfgvalidatecli", 2, None::<fn(&Path)>);
    let cases: [(&str, &str, &str); 15] = [
        ("bad_yaml", "chars_per_token: [broken\n", "parsing"),
        (
            "negative",
            "chars_per_token: -1\n",
            "chars_per_token must be a positive number",
        ),
        (
            "zero",
            "chars_per_token: 0\n",
            "chars_per_token must be a positive number",
        ),
        ("unknown", "bogus_key: 1\n", "unknown option"),
        (
            "typo",
            "editor:\n  vim:\n    enable: false\n",
            "did you mean `enabled`?",
        ),
        (
            "tools_rounds",
            "tools:\n  max_rounds: 0\n",
            "tools.max_rounds must be between",
        ),
        (
            "tools_chars",
            "tools:\n  max_result_chars: 10\n",
            "tools.max_result_chars",
        ),
        (
            "vim_keys",
            "editor:\n  vim:\n    normal_mode_keys: q\n",
            "normal_mode_keys must be two",
        ),
        (
            "msg_char",
            "msg_seperator:\n  char: \"ab\"\n",
            "exactly one visible character",
        ),
        ("sync_use", "sync:\n  use: cloud\n", "sync.use"),
        (
            "git_missing",
            "sync:\n  use: git\n",
            "requires sync.git.remote",
        ),
        (
            "git_branch",
            "sync:\n  use: git\n  git:\n    remote: r.git\n    branch: \"bad branch\"\n",
            "sync.git.branch",
        ),
        (
            "git_path",
            "sync:\n  use: git\n  git:\n    remote: r.git\n    path: \"../escape\"\n",
            "sync.git.path",
        ),
        (
            "git_creds",
            "sync:\n  use: git\n  git:\n    remote: https://user:pass@example.com/r.git\n",
            "must not embed credentials",
        ),
        (
            "git_auth",
            "sync:\n  use: git\n  git:\n    remote: r.git\n    auth: token\n",
            "requires an http(s) remote",
        ),
    ];
    for (label, text, expected) in cases {
        std::fs::write(cfg.join("config.yaml"), text).unwrap();
        let (rc, out, err) = run_cli(&["-l"], &xdg);
        let combined = format!("{out}{err}");
        check(
            rc != 0 && combined.contains(expected),
            &format!("{label} config is refused with {expected:?} ({combined:?})"),
        );
    }
    std::fs::write(
        cfg.join("config.yaml"),
        "chars_per_token: 4.5\ncommand_menu: false\neditor:\n  autopair: false\n  vim:\n    normal_mode_keys: jk\ntools:\n  max_rounds: 2\n  max_result_chars: 512\nmsg_separator:\n  char: \"-\"\n",
    )
    .unwrap();
    let (rc, out, err) = run_cli(&["-l"], &xdg);
    check(
        rc == 0 && out.contains("Tarpi"),
        &format!("valid configuration loads and lists characters ({err:?})"),
    );
    // Legacy config.toml is still read when config.yaml is absent.
    std::fs::remove_file(cfg.join("config.yaml")).unwrap();
    std::fs::write(cfg.join("config.toml"), "chars_per_token = 4.5\n").unwrap();
    let (rc, out, err) = run_cli(&["-l"], &xdg);
    check(
        rc == 0 && out.contains("Tarpi"),
        &format!("config.toml fallback still works ({err:?})"),
    );
}

pub fn sc_config_editor_validation_and_apply() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat_simple("cfgvalidateui", Some(&mock), "llamacpp");
    type_line(&s, "/config");
    check(
        s.wait_for("config.yaml", "config editor opens"),
        "/config opens the full-screen editor",
    );
    s.key("G");
    s.send_settle("o", Duration::from_millis(80));
    s.send_settle("bogus_option: 1", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("bogus_option")
        }),
        "typed invalid option appears in the editor",
    );
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text();
            t.contains("unknown option") || t.contains("not saved")
        }),
        "saving an unknown option reports the error in the editor",
    );
    check(
        !std::fs::read_to_string(cfg.join("config.yaml"))
            .unwrap_or_default()
            .contains("bogus_option"),
        "invalid config is not written to disk",
    );
    s.key("Esc");
    s.key("u");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("bogus_option")
        }),
        "undo removes the invalid inserted line",
    );
    s.key("G");
    s.send_settle("o", Duration::from_millis(80));
    s.send_settle("command_menu: false", Duration::from_millis(80));
    s.key("Ctrl+S");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("config.yaml"))
                .map(|t| t.contains("command_menu: false"))
                .unwrap_or(false)
        }),
        "valid edit is saved to config.yaml",
    );
    s.key("Esc");
    s.send_settle(":wq\r", Duration::from_millis(120));
    check(
        s.wait_for("SEND", "back after :wq"),
        ":wq closes the config editor back to chat",
    );
    type_line(&s, "/config");
    check(
        s.wait_for("command_menu: false", "reopened config shows saved value"),
        "/config reloads the saved value",
    );
    s.key("G");
    s.send_settle("o", Duration::from_millis(80));
    s.send_settle("# discard-marker", Duration::from_millis(80));
    s.key("Esc");
    s.send_settle(":q!\r", Duration::from_millis(120));
    check(
        s.wait_for("SEND", "back after :q!"),
        ":q! closes the config editor back to chat",
    );
    check(
        !std::fs::read_to_string(cfg.join("config.yaml"))
            .unwrap_or_default()
            .contains("discard-marker"),
        ":q! discards unsaved config edits",
    );
    s.stop();
}

pub fn sc_command_history_persistence() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["History reply.".into(), "Second run reply.".into()]);
    let (xdg, cfg) = make_xdg("cmdhistpersist", 4, None::<fn(&Path)>);
    fixture::write_api(&cfg, "llamacpp", mock.port(), "", None, "");
    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    check(s.wait_for("SEND", "first run ready"), "chat opens");
    type_line(&s, "/help");
    check(
        s.wait_for("Help", "help opens"),
        "/help opens the help overlay",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "help closes"),
        "Esc closes help back to chat",
    );
    type_line(&s, "history message");
    check(
        s.wait_for("History reply.", "reply lands"),
        "a normal message lands and is stored",
    );
    type_line(&s, "/bogus-command");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().to_lowercase().contains("unknown")
        }),
        "unknown command is rejected",
    );
    s.key("Ctrl+U");
    s.send_settle("draft-before-history", Duration::from_millis(60));
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let c = composer_text(&s.text());
            c.contains("history message") && !c.contains("draft-before-history")
        }),
        "Up recalls the newest history entry over a one-line draft",
    );
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()).contains("/help")
        }),
        "Up again recalls the previous command",
    );
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()).contains("history message")
        }),
        "Down returns to the newer entry",
    );
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()).contains("draft-before-history")
        }),
        "Down past the newest entry restores the draft",
    );
    s.key("Ctrl+U");
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "first session quits cleanly",
    );
    s.stop();
    let hist = std::fs::read_to_string(cfg.join("command_history")).unwrap_or_default();
    let entries: Vec<&str> = hist.lines().collect();
    check(entries.contains(&"/help"), "command_history stores /help");
    check(
        entries.contains(&"history message"),
        "command_history stores the sent message",
    );
    check(
        !entries.iter().any(|l| l.contains("bogus-command")),
        "unknown commands are not stored in command_history",
    );

    let s = Sess::start(&xdg, &["Tarpi", "Tarpi01"], (100, 30));
    s.wait_splash();
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()) == "/quit"
        }),
        "history survives a restart (Up recalls /quit)",
    );
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()) == "history message"
        }),
        "Up again recalls the sent message",
    );
    s.key("Up");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()) == "/help"
        }),
        "Up a third time recalls /help in order",
    );
    s.key("Down");
    s.key("Down");
    s.key("Down");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()).is_empty()
        }),
        "Down past the end in the new session restores the empty draft",
    );
    s.stop();
}

pub fn sc_vim_text_objects_and_undo() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Vim reply.".into()]);
    let (s, cfg) = launch_chat_simple("vimtextobj", Some(&mock), "llamacpp");
    s.send_settle("alpha beta gamma", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("alpha beta gamma")
        }),
        "draft starts in INSERT mode",
    );
    s.send_settle("qq", Duration::from_millis(80));
    check(s.wait_for("NORMAL", "normal mode"), "qq enters NORMAL mode");
    s.send_settle("0w", Duration::from_millis(80));
    s.send_settle("dw", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text();
            t.contains("alpha gamma") && !t.contains("beta")
        }),
        "0w dw deletes the word under the cursor",
    );
    s.send_settle("u", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("alpha beta gamma")
        }),
        "u undoes the delete",
    );
    s.send_settle("0wciw", Duration::from_millis(120));
    s.send_settle("delta", Duration::from_millis(60));
    s.send_settle("qq", Duration::from_millis(80));
    s.capture("chat-vim-ciw");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text();
            t.contains("alpha delta gamma") && !t.contains("beta")
        }),
        "ciw replaces the inner word",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || s.text().contains("NORMAL")),
        "the normal-mode keys return to NORMAL mode",
    );
    s.send_settle("0rX", Duration::from_millis(80));
    s.capture("chat-vim-replace");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Xlpha delta gamma")
        }),
        "r replaces one character under the cursor",
    );
    s.send_settle("u", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("alpha delta gamma")
        }),
        "u undoes the character replace",
    );
    s.key("Enter");
    check(
        s.wait_for("Vim reply.", "vim reply"),
        "Enter sends from NORMAL mode",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .into_iter()
            .rev()
            .find(|m| m.get("is_user").and_then(|v| v.as_bool()) == Some(true))
            .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(str::to_string))
            == Some("alpha delta gamma".to_string())
    });
    check(ok, "edited draft is saved verbatim as the user message");
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("alpha delta gamma"),
        "edited draft reaches the wire prompt",
    );
    s.stop();
}

pub fn sc_autopair_typing_and_config() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Autopair reply.".into()]);
    let (s, cfg) = launch_chat_simple("autopairon", Some(&mock), "llamacpp");
    s.send_settle("foo ", Duration::from_millis(50));
    s.send_settle("(", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("foo ()"))
        }),
        "typing ( inserts its closing pair",
    );
    s.send_settle("a", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("foo (a)"))
        }),
        "typing between the pair inserts inside it",
    );
    s.send_settle(")", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("foo (a)"))
        }),
        "typing the closer steps over it instead of doubling",
    );
    s.send_settle(" b", Duration::from_millis(60));
    s.send_settle(" \"", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("foo (a) b \"\""))
        }),
        "quote key inserts a matching quote pair",
    );
    s.send_settle("hi", Duration::from_millis(60));
    s.send_settle("\"", Duration::from_millis(60));
    s.send_settle("!", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("foo (a) b \"hi\"!"))
        }),
        "typing the quote closer steps over and typing continues after it",
    );
    s.key("Enter");
    check(
        s.wait_for("Autopair reply.", "autopair reply"),
        "autopaired draft sends and replies",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .into_iter()
            .rev()
            .find(|m| m.get("is_user").and_then(|v| v.as_bool()) == Some(true))
            .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(str::to_string))
            == Some("foo (a) b \"hi\"!".to_string())
    });
    check(
        ok,
        "autopaired text is stored exactly once in the chat file",
    );
    let bodies = gen_bodies(&mock, "/completion");
    check(
        !bodies.is_empty() && jstr(bodies.last().unwrap(), "prompt").contains("foo (a) b \"hi\"!"),
        "autopaired text reaches the prompt unchanged",
    );
    s.stop();

    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Plain reply.".into()]);
    let (s, cfg) = launch_chat(
        "autopairoff",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("config.yaml"),
                "chars_per_token: 3.2\neditor:\n  autopair: false\n",
            )
            .unwrap();
        }),
        (100, 30),
        4,
        &["Tarpi", "Tarpi01"],
        "",
    );
    s.send_settle("(", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            composer_text(&s.text()) == "("
        }),
        "autopair off shows a lone opening bracket",
    );
    check(
        !s.text().contains("()"),
        "autopair off does not insert a closing bracket",
    );
    s.send_settle("a", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().lines().any(|l| l.contains("(a"))
        }),
        "autopair off keeps typing unpaired",
    );
    s.key("Enter");
    check(
        s.wait_for("Plain reply.", "plain reply"),
        "unpaired draft sends",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        chat_msgs(&cfg, "Tarpi", "Tarpi01")
            .into_iter()
            .rev()
            .find(|m| m.get("is_user").and_then(|v| v.as_bool()) == Some(true))
            .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(str::to_string))
            == Some("(a".to_string())
    });
    check(ok, "autopair off saves the draft without a closing bracket");
    s.stop();
}

pub fn sc_chat_edit_last_and_reply_mode_cycle() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Original answer.".into()]);
    let (s, cfg) = launch_chat_simple("editlastcycle", Some(&mock), "llamacpp");
    type_line(&s, "hello original");
    check(
        s.wait_for("Original answer.", "reply"),
        "initial reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Original answer."
        }),
        "initial reply persisted",
    );
    let n_before = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    s.key("Ctrl+P");
    check(
        s.wait_for_any(&["Save", "editing"], "edit last reply")
            .is_some(),
        "Ctrl+P opens the last reply in the composer for editing",
    );
    check(
        s.text().contains("Original answer."),
        "the last reply text is loaded into the composer",
    );
    s.send_settle(" EDIT", Duration::from_millis(60));
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Original answer. EDIT"
        }),
        "Enter saves the edited reply",
    );
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n_before,
        "editing does not append a new message",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "composer returns to Send after saving the reply",
    );

    s.key("Ctrl+O");
    check(
        s.wait_for_any(&["Save", "editing"], "edit last user")
            .is_some(),
        "Ctrl+O opens the last user message for editing",
    );
    check(
        s.text().contains("hello original"),
        "the last user message text is loaded",
    );
    s.send_settle(" USEREDIT", Duration::from_millis(60));
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            chat_msgs(&cfg, "Tarpi", "Tarpi01")
                .into_iter()
                .rev()
                .find(|m| m.get("is_user").and_then(|v| v.as_bool()) == Some(true))
                .and_then(|m| m.get("mes").and_then(|v| v.as_str()).map(str::to_string))
                == Some("hello original USEREDIT".to_string())
        }),
        "Enter saves the edited user message",
    );
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n_before,
        "editing the user message does not append a message",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || s.text().contains("Send")),
        "composer returns to Send after editing the user message",
    );

    s.send_settle("/regen warm nudge", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("/regen warm nudge")
        }),
        "draft holds /regen with a nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("/swipe warm nudge")
        }),
        "Ctrl+T cycles /regen to /swipe keeping the nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("/next warm nudge")
        }),
        "Ctrl+T cycles /swipe to /next keeping the nudge",
    );
    s.key("Ctrl+T");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("/regen warm nudge")
        }),
        "Ctrl+T wraps /next back to /regen",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("warm nudge")
        }),
        "Ctrl+U clears the cycled draft",
    );
    s.stop();
}

pub fn sc_chat_nudges_wire_and_not_persisted() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "First reply.".into(),
        "Regen with direction.".into(),
        "Swiped with direction.".into(),
        "Next reply.".into(),
    ]);
    let (s, cfg) = launch_chat_simple("nudgewire", Some(&mock), "llamacpp");
    type_line(&s, "nudge test");
    check(
        s.wait_for("First reply.", "first reply"),
        "first reply lands",
    );
    let n0 = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "/regen please be brief");
    check(
        s.wait_for("Regen with direction.", "regen reply"),
        "/regen with a nudge replaces the last reply",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("please be brief") && p.contains("Direction for Tarpi's next reply"),
        "regen nudge is added as the final direction in the prompt",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let raw =
                std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Regen with direction."
                && !raw.contains("please be brief")
        }),
        "regen nudge is never saved in the chat file",
    );
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == n0,
        "regen keeps the same message count",
    );

    type_line(&s, "/swipe cautious spin");
    check(
        s.wait_for("Swiped with direction.", "swipe reply"),
        "/swipe with a nudge creates the next swipe",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("cautious spin") && p.contains("Direction for"),
        "swipe nudge reaches the wire prompt",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        let raw =
            std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
        let last = last_assistant(&cfg, "Tarpi", "Tarpi01");
        jstr(&last, "mes") == "Swiped with direction."
            && last
                .get("tarpi_swipes")
                .and_then(|s| s.get("alts"))
                .and_then(|a| a.as_array())
                .map(|a| a.len())
                == Some(2)
            && !raw.contains("cautious spin")
    });
    check(ok, "swipe nudge is not saved and both swipes remain");

    let before_next = chat_msgs(&cfg, "Tarpi", "Tarpi01").len();
    type_line(&s, "/next steer reply");
    check(
        s.wait_for("Next reply.", "next reply"),
        "/next with a nudge asks for another reply",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("steer reply") && p.contains("Direction for"),
        "/next nudge reaches the wire prompt",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            let raw =
                std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
            jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Next reply."
                && !raw.contains("steer reply")
        }),
        "/next reply is saved without the nudge text",
    );
    check(
        chat_msgs(&cfg, "Tarpi", "Tarpi01").len() == before_next + 1,
        "/next adds one assistant message and no user message",
    );
    s.stop();
}

pub fn sc_one_shot_blocks_commands() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Locked reply.".into()]);
    let (s, cfg) = launch_chat_simple("oneshotblocks", Some(&mock), "llamacpp");
    type_line(&s, "/one-shot");
    check(
        s.wait_for_any(&["again to confirm", "lose editing"], "arm")
            .is_some(),
        "first /one-shot arms",
    );
    type_line(&s, "/one-shot");
    check(
        wait_until(Duration::from_secs(5), || {
            header(&cfg, "Tarpi", "Tarpi01").pointer("/chat_metadata/tarpi_one_shot")
                == Some(&json!(true))
        }),
        "second /one-shot locks the chat on disk",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("one-shot \u{b7} read-only")
        }),
        "read-only one-shot tag is shown",
    );
    let blocked = [
        ("/undo", "undo"),
        ("/regen", "regen"),
        ("/swipe", "swipe"),
        ("/continue", "continue"),
        ("/new-greeting", "new-greeting"),
        ("/del-greeting", "del-greeting"),
        ("/summarize", "summarize"),
        ("/deletebranch", "deletebranch"),
    ];
    for (cmd, label) in blocked {
        let before = chat_msgs(&cfg, "Tarpi", "Tarpi01");
        type_line(&s, cmd);
        wait_until(Duration::from_millis(200), || false);
        let after = chat_msgs(&cfg, "Tarpi", "Tarpi01");
        check(
            after.len() == before.len()
                && jstr(after.last().unwrap_or(&Value::Null), "mes")
                    == jstr(before.last().unwrap_or(&Value::Null), "mes"),
            &format!("{label} is blocked in a one-shot chat"),
        );
        check(
            s.alive()
                && !s.text().contains("Save card")
                && !s.text().contains("summarizing")
                && s.text().contains("one-shot"),
            &format!("{label} is refused without opening an editor or generation"),
        );
    }
    type_line(&s, "after lock message");
    check(
        s.wait_for("Locked reply.", "locked reply"),
        "sending still works in a one-shot chat",
    );
    let ok = wait_until(Duration::from_secs(5), || {
        jstr(&last_assistant(&cfg, "Tarpi", "Tarpi01"), "mes") == "Locked reply."
    });
    check(ok, "reply is persisted in the one-shot chat");
    check(
        header(&cfg, "Tarpi", "Tarpi01").pointer("/chat_metadata/tarpi_one_shot")
            == Some(&json!(true)),
        "lock remains set after sending",
    );
    s.stop();
}

pub fn sc_summarize_custom_prompt_and_branches() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["SUMMARY-ALPHA".into()]);
    let (s, cfg) = launch_chat(
        "sumcustom",
        Some(&mock),
        "llamacpp",
        None,
        (100, 30),
        12,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "/summarize-prompt");
    check(
        s.wait_for("Summarize prompt", "summarize prompt editor"),
        "/summarize-prompt opens the full-screen editor",
    );
    check(
        s.text().contains("summarize-prompt.yaml"),
        "the editor names its data file",
    );
    s.key("G");
    s.send_settle("o", Duration::from_millis(80));
    s.send_settle(
        "CUSTOM-SUMMARY-MARKER keep it short",
        Duration::from_millis(80),
    );
    s.key("Esc");
    s.send_settle(":wq\r", Duration::from_millis(120));
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("summarize-prompt.yaml"))
                .map(|t| t.contains("CUSTOM-SUMMARY-MARKER"))
                .unwrap_or(false)
        }),
        "custom summarize prompt is saved to summarize-prompt.yaml",
    );
    check(
        s.wait_for("SEND", "back after prompt edit"),
        "saving and closing returns to the chat",
    );

    type_line(&s, "/summarize");
    check(
        wait_until(Duration::from_secs(30), || {
            chat_msgs(&cfg, "Tarpi", "Tarpi01").len() <= 3 && s.alive()
        }),
        "/summarize writes a summary branch",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SUMMARY-ALPHA")
        }),
        "summary text is shown",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("CUSTOM-SUMMARY-MARKER"),
        "saved custom instructions are sent with the summary request",
    );
    check_extra(
        p.contains("=== CHAT ===")
            && (p.contains("The deadline moved") || p.contains("forget to eat")),
        "chat text is included after the instructions",
        &p.chars().take(1200).collect::<String>(),
    );
    check(
        cfg.join("chats/Tarpi/Tarpi01_before-summary.jsonl")
            .exists(),
        "original chat is backed up as _before-summary",
    );
    let first = chat_msgs(&cfg, "Tarpi", "Tarpi01")
        .into_iter()
        .find(|m| m.get("mes").is_some())
        .unwrap_or(Value::Null);
    check(
        first
            .pointer("/tarpi_branch/active")
            .and_then(|v| v.as_i64())
            == Some(1),
        "summary branch is active in the chat header message",
    );
    check(
        jstr(&first, "mes") == "SUMMARY-ALPHA",
        "the summary is the branch's first message",
    );

    s.key("Ctrl+Left");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Eat first") || s.text().contains("The deadline moved")
        }),
        "Ctrl+Left returns to the original conversation branch",
    );
    s.key("Ctrl+Right");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("SUMMARY-ALPHA")
        }),
        "Ctrl+Right returns to the summary branch",
    );
    type_line(&s, "/deletebranch");
    check(
        wait_until(Duration::from_secs(10), || {
            chat_msgs(&cfg, "Tarpi", "Tarpi01").len() > 10
        }),
        "/deletebranch restores the original conversation",
    );
    check(
        s.wait_for("Eat first", "restored branch visible")
            || s.text().contains("The deadline moved"),
        "restored conversation is visible in the chat",
    );
    check(
        !cfg.join("chats/Tarpi/Tarpi01_before-summary.jsonl")
            .exists(),
        "deleting the summary branch removes its _before-summary backup",
    );
    s.stop();
}

pub fn sc_memory_settings_threshold_template() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec![
        "Strict memory reply.".into(),
        "Loose memory reply.".into(),
    ]);
    let (s, cfg) = launch_chat(
        "memorytune",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            std::fs::write(
                cfg.join("vector-memory.yaml"),
                "enabled: true\nresults: 1\nrecent: 2\nmin_score: 100\ndepth: 4\nrole: system\ntemplate: \"MEM-TEMPLATE {{result}}\"\n",
            )
            .unwrap();
            let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let mut lines: Vec<Value> = std::fs::read_to_string(&p)
                .unwrap()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            lines[2]["mes"] = json!("The silver accordion dragon danced at dawn over the harbour.");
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
        }),
        (100, 30),
        20,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "zzz qqq unrelated words");
    check(
        s.wait_for("Strict memory reply.", "strict reply"),
        "reply lands with a high match threshold",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        !p.contains("MEM-TEMPLATE"),
        "no memory template is added when nothing matched at a strict threshold",
    );

    type_line(&s, "/memory");
    check(
        s.wait_for("Results", "memory window"),
        "/memory opens the settings window",
    );
    check(
        wait_until(Duration::from_secs(3), || s.text().contains("MEM-TEMPLATE")),
        "memory window shows the custom template",
    );
    // Click the Match row and type a lower threshold.
    let click_row = |label: &str| {
        let row = s
            .text()
            .lines()
            .position(|l| l.trim_start().starts_with(label));
        if let Some(i) = row {
            s.click(20, i as u16 + 1);
            true
        } else {
            false
        }
    };
    check(click_row("Match"), "Match row is visible and clickable");
    s.send_settle("5", Duration::from_millis(80));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text()
                .lines()
                .any(|l| l.contains("Match") && l.contains("5%"))
        }),
        "typing 5 sets Match to 5%",
    );
    s.send_settle("s", Duration::from_millis(120));
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("vector-memory.yaml"))
                .map(|t| t.contains("min_score: 5"))
                .unwrap_or(false)
        }),
        "lowered min_score is saved to vector-memory.yaml",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back after memory"),
        "Esc returns to chat",
    );

    type_line(&s, "silver accordion");
    check(
        s.wait_for("Loose memory reply.", "loose reply"),
        "reply lands with the relaxed threshold",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("MEM-TEMPLATE") && p.contains("silver accordion dragon"),
        "relaxed threshold injects the old message through the custom template",
    );
    check(
        !p.contains("{{result}}"),
        "the template placeholder is replaced",
    );
    let raw = std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
    check(
        !raw.contains("MEM-TEMPLATE"),
        "recalled memory is never persisted to the chat",
    );
    s.stop();
}

pub fn sc_lore_export_duplicate_delete() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "loreexportdup",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let book = json!({
                "name": "Harness Export",
                "description": "Export fixture.",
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
                cfg.join("lorebooks/harness-export.json"),
                serde_json::to_string(&book).unwrap(),
            )
            .unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    let v2_path = fixture::root().join("harness-export-copy.json");
    let st_path = fixture::root().join("harness-export-copy-st.json");
    let _ = std::fs::remove_file(&v2_path);
    let _ = std::fs::remove_file(&st_path);

    type_line(&s, "/lore");
    check(
        s.wait_for("Harness Export", "lore list"),
        "/lore lists the export fixture",
    );
    check(
        wait_until(Duration::from_secs(3), || {
            s.reversed_rows()
                .iter()
                .any(|(_, t)| t.contains("Harness Export"))
        }),
        "the lore book row is selected",
    );
    // Duplicate the book: the copy starts off and unlinked.
    s.key("D");
    check(
        s.wait_for("Harness Export copy", "duplicate listed"),
        "D duplicates the selected book",
    );
    let dup_id = std::fs::read_dir(cfg.join("lorebooks"))
        .unwrap()
        .flatten()
        .find_map(|e| {
            let t = std::fs::read_to_string(e.path()).ok()?;
            let v: Value = serde_json::from_str(&t).ok()?;
            (v.get("name").and_then(|n| n.as_str()) == Some("Harness Export copy"))
                .then(|| e.path())
        });
    check(dup_id.is_some(), "duplicate lorebook file is written");
    if let Some(p) = &dup_id {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap_or_default())
            .unwrap_or(Value::Null);
        check(
            v.get("description").and_then(|d| d.as_str()) == Some("Export fixture.")
                && v.pointer("/entries/0/content")
                    .and_then(|x| x.as_str())
                    .is_some_and(|x| x.contains("LOREFACT-42")),
            "duplicate keeps the description and entry content",
        );
        check(
            v.pointer("/extensions/tarpi/enabled")
                .and_then(|x| x.as_bool())
                == Some(true)
                && v.pointer("/extensions/tarpi/active")
                    .and_then(|x| x.as_bool())
                    == Some(false)
                && v.pointer("/extensions/tarpi/characters")
                    .and_then(|x| x.as_array())
                    .is_some_and(|a| a.is_empty()),
            "duplicate starts enabled but off for every chat and character",
        );
    }
    // Duplicate export: V2 JSON.
    s.key("x");
    check(
        s.wait_for("Export as a V2 lorebook", "v2 export prompt"),
        "x opens the V2 export path window",
    );
    s.key("Enter");
    check(
        wait_until_file(&v2_path, Duration::from_secs(5)),
        "Enter writes the V2 lorebook to the prefilled path",
    );
    let v2: Value = serde_json::from_str(&std::fs::read_to_string(&v2_path).unwrap_or_default())
        .unwrap_or(Value::Null);
    check(
        v2.get("name").and_then(|v| v.as_str()) == Some("Harness Export copy")
            && v2
                .get("entries")
                .and_then(|v| v.as_array())
                .is_some_and(|a| a.len() == 1),
        "V2 export has the book name and entries array",
    );
    // Exporting the same path again is refused and leaves the file intact.
    s.key("x");
    check(
        s.wait_for("Export as a V2 lorebook", "second v2 export prompt"),
        "x reopens the V2 export path window",
    );
    s.key("Enter");
    check(
        s.wait_for("alrea", "existing export"),
        "exporting to an existing file is refused",
    );
    check(
        std::fs::read_to_string(&v2_path)
            .unwrap_or_default()
            .contains("Harness Export copy"),
        "refused export leaves the existing file untouched",
    );
    s.key("Esc");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            !s.text().contains("Export as a V2 lorebook")
        }),
        "cancelling the refused export closes its window",
    );
    // SillyTavern export.
    s.key("X");
    check(
        s.wait_for("Export as SillyTavern World Info", "st export prompt"),
        "X opens the SillyTavern export path window",
    );
    s.key("Enter");
    check(
        wait_until_file(&st_path, Duration::from_secs(5)),
        "Enter writes the SillyTavern export",
    );
    let st: Value = serde_json::from_str(&std::fs::read_to_string(&st_path).unwrap_or_default())
        .unwrap_or(Value::Null);
    check(
        st.get("entries")
            .and_then(|v| v.as_object())
            .is_some_and(|m| m.len() == 1),
        "SillyTavern export has an entries object",
    );
    check(
        st.to_string().contains("LOREFACT-42"),
        "SillyTavern export carries entry content",
    );
    // Delete the duplicated copy.
    s.key("d");
    check(
        s.wait_for("Delete 'Harness Export copy'", "delete confirm"),
        "d asks before deleting the duplicated book",
    );
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            dup_id.as_ref().is_none_or(|p| !p.exists())
        }),
        "confirming deletes the duplicate book",
    );
    check(
        cfg.join("lorebooks/harness-export.json").exists(),
        "original lorebook remains after deleting the duplicate",
    );
    let _ = std::fs::remove_file(&v2_path);
    let _ = std::fs::remove_file(&st_path);
    s.stop();
}

pub fn sc_char_card_comments_and_field_edits() {
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Comment reply.".into(), "Edited card reply.".into()]);
    let (s, cfg) = launch_chat(
        "cardcomments",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            let path = cfg.join("characters/Tarpi.json");
            let mut card: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let desc = "// hidden line note\nTarpi runs a late-night noodle stall. https://example.test/menu\n/* block comment */ Visible description.";
            card["description"] = json!(desc);
            card["data"]["description"] = json!(desc);
            std::fs::write(&path, serde_json::to_string_pretty(&card).unwrap()).unwrap();
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );
    type_line(&s, "comment check");
    check(
        s.wait_for("Comment reply.", "comment reply"),
        "reply lands with commented card fields",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("Visible description."),
        "visible card text reaches the prompt",
    );
    check(
        p.contains("https://example.test/menu"),
        "a URL starting // is not mistaken for a comment",
    );
    check(
        !p.contains("hidden line note") && !p.contains("block comment"),
        "line and block comments are stripped before sending",
    );
    type_line(&s, "/char");
    check(
        s.wait_for("Description", "card form"),
        "/char opens the character card",
    );
    s.key("Down");
    check(
        wait_until(Duration::from_secs(3), || {
            s.reversed_rows()
                .iter()
                .any(|(_, t)| t.contains("Description"))
        }),
        "Down selects the Description field",
    );
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "description editor"),
        "Enter opens the Description editor",
    );
    check(
        s.text().contains("// hidden line note") && s.text().contains("/* block comment */"),
        "comments are shown verbatim in the card field editor",
    );
    s.key("G");
    s.send_settle("o", Duration::from_millis(80));
    s.send_settle("VISIBLE-EDIT", Duration::from_millis(80));
    s.key("Esc");
    s.key("Ctrl+S");
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("characters/Tarpi.json"))
                .map(|t| t.contains("VISIBLE-EDIT"))
                .unwrap_or(false)
        }),
        "Ctrl+S saves the Description edit",
    );
    let saved = std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap_or_default();
    check(
        saved.contains("hidden line note")
            && saved.contains("block comment")
            && saved.contains("https://example.test/menu"),
        "saving the edited field preserves existing comments and URL",
    );
    s.key("Esc");
    let _ = s.wait_for_any(&["SEND", "Send"], "card form closes");
    s.key("Esc");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Send") || s.text().contains("SEND")
        }),
        "leaving the card returns to chat",
    );
    type_line(&s, "after card edit");
    check(
        s.wait_for("Edited card reply.", "edited reply"),
        "next reply uses the edited card",
    );
    let bodies = gen_bodies(&mock, "/completion");
    let p = bodies.last().map(|b| jstr(b, "prompt")).unwrap_or_default();
    check(
        p.contains("VISIBLE-EDIT"),
        "the new description line reaches the next prompt",
    );
    check(
        !p.contains("hidden line note") && !p.contains("block comment"),
        "comments stay stripped after editing and saving",
    );
    s.stop();
}

pub fn sc_greeting_delete_and_swipes() {
    let mock = MockServer::start("llamacpp", 10);
    let (s, cfg) = launch_chat(
        "greetdelete",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            plain_greeting(cfg);
            let path = cfg.join("characters/Tarpi.json");
            let mut card: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            card["data"]["alternate_greetings"] = json!(["ALTONE-111", "ALTTWO-222"]);
            std::fs::write(&path, serde_json::to_string_pretty(&card).unwrap()).unwrap();
        }),
        (100, 30),
        1,
        &["Tarpi", "Tarpi01"],
        "",
    );
    check(
        s.wait_for("She ladles broth", "first greeting"),
        "chat opens on the first greeting",
    );
    s.key("Right");
    check(
        s.wait_for("ALTONE-111", "first alternate"),
        "Right switches to the first alternate greeting",
    );
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("greeting 2/3")
        }),
        "status reports greeting 2/3",
    );
    s.key("Right");
    check(
        s.wait_for("ALTTWO-222", "second alternate"),
        "Right again switches to the second alternate greeting",
    );
    s.key("Left");
    check(
        s.wait_for("ALTONE-111", "back to first alternate"),
        "Left returns to the first alternate greeting",
    );

    type_line(&s, "/del-greeting");
    check(
        s.wait_for_any(
            &["Delete greeting", "alternate greeting 1", "delete greeting"],
            "delete ask",
        )
        .is_some(),
        "/del-greeting asks before removing the shown greeting",
    );
    s.key("n");
    check(
        s.wait_for_any(&["greeting kept", "kept"], "kept").is_some(),
        "answering n keeps the greeting",
    );
    let card_after_no: Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap())
            .unwrap();
    check(
        card_after_no["data"]["alternate_greetings"]
            .as_array()
            .map(|a| a.len())
            == Some(2),
        "cancel leaves the card's alternate greetings untouched",
    );
    type_line(&s, "/del-greeting");
    check(
        s.wait_for_any(
            &["Delete greeting", "alternate greeting 1", "delete greeting"],
            "delete ask again",
        )
        .is_some(),
        "/del-greeting asks again",
    );
    s.key("y");
    check(
        wait_until(Duration::from_secs(5), || {
            let card: Value = serde_json::from_str(
                &std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap_or_default(),
            )
            .unwrap_or(Value::Null);
            card["data"]["alternate_greetings"]
                .as_array()
                .map(|a| a.len() == 1 && a[0].as_str() == Some("ALTTWO-222"))
                .unwrap_or(false)
        }),
        "confirming deletes the shown alternate from the card",
    );
    check(
        s.wait_for("ALTTWO-222", "now showing next"),
        "the next remaining greeting becomes current",
    );
    let raw_chat =
        std::fs::read_to_string(cfg.join("chats/Tarpi/Tarpi01.jsonl")).unwrap_or_default();
    check(
        raw_chat.contains("She ladles broth")
            && raw_chat.contains("ALTTWO-222")
            && !raw_chat.contains("ALTONE-111"),
        "the chat keeps the first greeting and the remaining alternate, dropping the deleted one",
    );

    type_line(&s, "/new-greeting");
    check(
        s.wait_for("Save card", "new greeting editor"),
        "/new-greeting opens the editor",
    );
    s.send_settle("iNEWALT-333", Duration::from_millis(80));
    s.key("Enter");
    check(
        wait_until(Duration::from_secs(5), || {
            let card: Value = serde_json::from_str(
                &std::fs::read_to_string(cfg.join("characters/Tarpi.json")).unwrap_or_default(),
            )
            .unwrap_or(Value::Null);
            card["data"]["alternate_greetings"]
                .as_array()
                .is_some_and(|a| {
                    a.len() == 2
                        && a.iter()
                            .any(|x| x.as_str().unwrap_or("").contains("NEWALT-333"))
                })
        }),
        "saving a new greeting appends it to the card",
    );
    check(
        s.wait_for("NEWALT-333", "new greeting shown"),
        "new greeting becomes the current swipe",
    );
    s.stop();
}

pub fn sc_import_inline_json_and_errors() {
    let mock = MockServer::start("llamacpp", 10);
    let src = import_src("importinline");
    let bad = src.join("broken.json");
    std::fs::write(&bad, "{not valid json").unwrap();
    let (s, cfg) = launch_chat_simple("importinline", Some(&mock), "llamacpp");
    let count_chars = || {
        std::fs::read_dir(cfg.join("characters"))
            .map(|d| d.flatten().count())
            .unwrap_or(0)
    };
    let before = count_chars();
    type_line(
        &s,
        &format!("/import {}", src.join("missing.json").display()),
    );
    check(
        s.wait_for_any_timeout(
            &["import failed", "not an existing file"],
            Duration::from_secs(10),
            "missing import error",
        )
        .is_some(),
        "missing import path reports an error",
    );
    check(
        count_chars() == before,
        "missing import path adds no character file",
    );
    type_line(&s, &format!("/import {}", bad.display()));
    check(
        s.wait_for_any_timeout(
            &["import failed", "not valid JSON", "not a PNG"],
            Duration::from_secs(10),
            "broken import error",
        )
        .is_some(),
        "broken JSON import reports an error",
    );
    check(
        count_chars() == before,
        "broken JSON adds no character file",
    );
    type_line(&s, "/import");
    check(
        s.wait_for_any_timeout(
            &["Import a", "card", "lorebook", "preset"],
            Duration::from_secs(8),
            "import options",
        )
        .is_some(),
        "/import with no argument shows the /import options",
    );
    s.key("Esc");
    check(
        s.wait_for("SEND", "back after import options"),
        "Esc closes the import options",
    );
    s.key("Ctrl+U");
    let inline = r#"{"spec":"chara_card_v2","spec_version":"2.0","name":"Inline","data":{"name":"Inline","description":"inline desc","personality":"","scenario":"","first_mes":"Inline says hi.","mes_example":""}}"#;
    s.paste(&format!("/import {inline}"));
    s.key("Enter");
    check(
        s.wait_for_any_timeout(
            &["imported", "Inline.json"],
            Duration::from_secs(15),
            "inline import",
        )
        .is_some(),
        "inline JSON card imports",
    );
    check(
        wait_until_file(cfg.join("characters/Inline.json"), Duration::from_secs(5)),
        "inline card is saved as a character file",
    );
    let saved = std::fs::read_to_string(cfg.join("characters/Inline.json")).unwrap_or_default();
    let v: Value = serde_json::from_str(&saved).unwrap_or(Value::Null);
    check(
        v.get("data")
            .and_then(|d| d.get("name"))
            .and_then(|n| n.as_str())
            == Some("Inline")
            || v.get("name").and_then(|n| n.as_str()) == Some("Inline"),
        "saved inline card keeps its name",
    );
    type_line(&s, "/chars");
    check(
        s.wait_for("Inline", "inline in chars"),
        "the imported character appears in /chars",
    );
    s.key("Esc");
    check(s.wait_for("SEND", "back after chars"), "Esc closes /chars");
    s.stop();
}

pub fn sc_api_test_context_extra_body() {
    let mock = MockServer::start("chat", 10);
    let (s, cfg) = launch_chat_simple("apitestctx", Some(&mock), "chat");
    type_line(&s, "/api");
    check(s.wait_for("Connections", "api opens"), "/api opens");
    let click_row = |label: &str| -> bool {
        if let Some(row) = s
            .text()
            .lines()
            .position(|l| l.trim_start().starts_with(label))
        {
            s.click(60, row as u16 + 1);
            true
        } else {
            false
        }
    };
    check(click_row("Context size"), "Context size row is visible");
    let probes = mock.paths().iter().filter(|p| *p == "/v1/models").count();
    s.send_settle("t", Duration::from_millis(120));
    check(
        wait_until(Duration::from_secs(5), || {
            mock.paths().iter().filter(|p| *p == "/v1/models").count() > probes
        }),
        "t probes the server on demand",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            let t = s.text().to_lowercase();
            t.contains("connected") || t.contains("mock-model")
        }),
        "the probe reports the server connection info",
    );
    s.send_settle("c", Duration::from_millis(120));
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text()
                .lines()
                .any(|l| l.contains("Context size") && l.contains("131072"))
        }),
        "c copies the server-reported context size",
    );
    s.send_settle("s", Duration::from_millis(120));
    check(
        wait_until(Duration::from_secs(5), || {
            std::fs::read_to_string(cfg.join("api.yaml"))
                .map(|t| t.contains("max_context: 131072"))
                .unwrap_or(false)
        }),
        "s saves the copied context size to api.yaml",
    );

    // Invalid stop-string JSON stays in the editor with an error.
    check(
        click_row("Extra stop strings"),
        "Extra stop strings row visible",
    );
    s.key("Enter");
    check(
        s.wait_for("Enter accept", "stop strings modal"),
        "Enter opens the stop strings editor",
    );
    s.key("Ctrl+U");
    s.send_settle("not-json", Duration::from_millis(80));
    s.key("Enter");
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            let t = s.text().to_lowercase();
            t.contains("json list") || t.contains("must be")
        }),
        "invalid stop strings JSON is refused with an explanation",
    );
    check(
        s.text().contains("must be a JSON list") || s.text().contains("json list"),
        "the stop strings editor shows the refusal and stays open",
    );
    for _ in 0..6 {
        s.key("Esc");
        if wait_for_state(&s, Duration::from_millis(200), || {
            !s.text().contains("┌ Extra stop strings")
        }) {
            break;
        }
    }
    check(
        wait_for_state(&s, Duration::from_secs(3), || {
            s.text().contains("Connections") && !s.text().contains("┌ Extra stop strings")
        }),
        "cancelling closes the editor back to /api",
    );

    // Scroll to the Advanced settings and edit Extra request fields.
    let mut found = false;
    for _ in 0..6 {
        if s.text().contains("Extra request fields") {
            found = true;
            break;
        }
        s.send_settle("\x1b[6~", Duration::from_millis(120));
    }
    if !found {
        found = s.text().contains("Extra request fields");
    }
    check(found, "Extra request fields row is reachable by paging");
    check(
        click_row("Extra request fields"),
        "Extra request fields row visible",
    );
    s.key("Enter");
    check(
        s.wait_for("Ctrl+S accept", "extra body editor"),
        "Extra request fields opens the multi-line editor",
    );
    s.key("Ctrl+U");
    s.send_settle("{\"stream_options\": null}", Duration::from_millis(120));
    s.key("Ctrl+S");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Connections")
        }),
        "Ctrl+S accepts the JSON object back to /api",
    );
    s.send_settle("s", Duration::from_millis(150));
    check(
        wait_until(Duration::from_secs(5), || {
            let t = std::fs::read_to_string(cfg.join("api.yaml")).unwrap_or_default();
            t.contains("stream_options") && t.contains("extra_body")
        }),
        "s saves extra_body to api.yaml",
    );
    s.key("q");
    check(s.wait_for("SEND", "back to chat"), "q returns to chat");
    s.stop();
}

pub fn sc_audit() {
    let out = std::process::Command::new("python3")
        .arg(fixture::root().join("tools/async_audit.py"))
        .current_dir(fixture::root())
        .output()
        .expect("run audit");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    check_extra(
        out.status.success(),
        "async audit gate passes",
        &format!("{stdout}{stderr}"),
    );
    check(
        stdout.contains("0 violations"),
        "audit reports 0 violations",
    );
}

pub fn sc_unit() {
    let out = std::process::Command::new("cargo")
        .args(["test", "--quiet"])
        .current_dir(fixture::root())
        .output()
        .expect("cargo test");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let total: u64 = text
        .lines()
        .filter_map(|l| {
            let rest = l.split("test result: ok. ").nth(1)?;
            rest.split(' ').next()?.parse::<u64>().ok()
        })
        .sum();
    check_extra(
        out.status.success() && total > 0,
        &format!("cargo test green ({total} passed)"),
        &text[text.len().saturating_sub(1500)..],
    );
}

/// Small CLI details that are easy to break: favorite stars, alphabetical
/// ordering, chat counts/sizes and helpful errors for missing files.
pub fn sc_cli_list_favorites() {
    let (xdg, _) = make_xdg(
        "clifav",
        2,
        Some(|cfg: &Path| {
            let mut card = fixture::card_json();
            card["name"] = json!("Zed");
            card["data"]["name"] = json!("Zed");
            card["fav"] = json!(true);
            std::fs::write(
                cfg.join("characters/Zed.json"),
                serde_json::to_string(&card).unwrap(),
            )
            .unwrap();
        }),
    );
    let (rc, out, _err) = run_cli(&["-l"], &xdg);
    check(rc == 0, "-l with a favorite exits 0");
    check(out.contains("★ Zed"), "favorite card has a star in -l");
    crate::screenshot::capture_text("cli-list-favorites", &out);
    let tarpi = out.find("Tarpi").unwrap_or(usize::MAX);
    let zed = out.find("★ Zed").unwrap_or(usize::MAX);
    check(tarpi < zed, "-l sorts cards by name");
    let (rc, out, _err) = run_cli(&["Tarpi", "-l"], &xdg);
    check(
        rc == 0 && out.contains("messages") && out.contains("kb"),
        "-l chat list shows message count and file size",
    );
    crate::screenshot::capture_text("cli-list-chat-counts", &out);
}

/// Small input and editing details: word/line clearing keys, prompt page
/// switching, and editing the last reply with Ctrl+P then cancelling it.
pub fn sc_small_input_editing() {
    let mock = MockServer::start("smalledit", 10);
    mock.set_scripted(vec!["Small reply.".into()]);
    let (s, cfg) = launch_chat_simple("smalledit", Some(&mock), "llamacpp");

    // Ctrl+W deletes one word, Ctrl+U clears the rest of the draft.
    s.send_settle("zqxjk vwxyz", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("zqxjk vwxyz")
        }),
        "typed draft appears in the box",
    );
    s.key("Ctrl+W");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("zqxjk") && !s.text().contains("vwxyz")
        }),
        "Ctrl+W removes one word",
    );
    s.key("Ctrl+U");
    check(
        wait_for_state(&s, Duration::from_secs(5), || !s.text().contains("zqxjk")),
        "Ctrl+U clears the draft",
    );

    // /prompt has two pages: pre-prompt (card description) and post-prompt
    // (recent history). Tab and BackTab switch between them.
    type_line(&s, "/prompt");
    check(
        s.wait_for("pre-prompt", "prompt pre page"),
        "/prompt opens on page 1",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("late-night noodle stall")
        }),
        "pre-prompt page contains the card description",
    );
    s.key("Tab");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("The deadline moved")
        }),
        "Tab switches /prompt to the post-prompt page",
    );
    s.key("BackTab");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("late-night noodle stall")
        }),
        "BackTab returns /prompt to the pre-prompt page",
    );
    s.key("Enter");
    check(s.wait_for("SEND", "prompt closed"), "Enter closes /prompt");

    // Send a message, then Ctrl+P opens the last reply for editing. Cancel
    // must restore the unsent draft and leave the chat file untouched.
    type_line(&s, "small detail");
    check(
        s.wait_for("Small reply.", "small reply"),
        "small reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("Small reply.")
        }),
        "small reply persisted",
    );
    let before = last_assistant(&cfg, "Tarpi", "Tarpi01");
    s.send_settle("draft stays", Duration::from_millis(60));
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("draft stays")
        }),
        "draft is in the box before editing",
    );
    s.key("Ctrl+P");
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("Save") || s.text().contains("editing")
        }),
        "Ctrl+P opens the last reply for editing",
    );
    s.capture("chat-editing-message");
    s.key("Esc");
    check(
        s.wait_for("edit cancelled", "edit cancelled"),
        "Esc cancels the edit",
    );
    check(
        wait_for_state(&s, Duration::from_secs(5), || {
            s.text().contains("draft stays")
        }),
        "cancelling the edit restores the unsent draft",
    );
    check(
        last_assistant(&cfg, "Tarpi", "Tarpi01").get("mes") == before.get("mes"),
        "cancelling the edit leaves the chat file untouched",
    );
    s.stop();
}

/// Small persistence and picker details: unknown chat-header and message
/// fields survive a reply and /one-shot; the /chats picker keeps a file
/// when deletion is cancelled and closes on Esc.
pub fn sc_small_storage_and_pickers() {
    let mock = MockServer::start("smallstore", 10);
    mock.set_scripted(vec!["Preserved reply.".into()]);
    let (s, cfg) = launch_chat(
        "smallstore",
        Some(&mock),
        "llamacpp",
        Some(&|cfg: &Path| {
            seed_second_chat(cfg);
            if let Ok(f) = std::fs::OpenOptions::new()
                .write(true)
                .open(cfg.join("chats/Tarpi/Tarpi02.jsonl"))
            {
                let _ = f.set_modified(std::time::SystemTime::now() + Duration::from_secs(10));
            }
            let p = cfg.join("chats/Tarpi/Tarpi01.jsonl");
            let mut lines: Vec<Value> = std::fs::read_to_string(&p)
                .unwrap()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            lines[0]["chat_metadata"]["custom_meta"] = json!({"keep": 7});
            lines[0]["custom_top"] = json!("keep-top");
            lines[1]["extra"]["custom_msg"] = json!("keepme");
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
        }),
        (100, 30),
        6,
        &["Tarpi", "Tarpi01"],
        "",
    );

    type_line(&s, "preserve my fields");
    check(
        s.wait_for("Preserved reply.", "preserved reply"),
        "reply lands",
    );
    check(
        wait_until(Duration::from_secs(5), || {
            last_assistant(&cfg, "Tarpi", "Tarpi01")
                .get("mes")
                .and_then(|v| v.as_str())
                == Some("Preserved reply.")
        }),
        "reply persisted",
    );
    let h = header(&cfg, "Tarpi", "Tarpi01");
    check(
        h.pointer("/chat_metadata/custom_meta/keep") == Some(&json!(7)),
        "unknown chat metadata survives a reply",
    );
    check(
        h.get("custom_top").and_then(|v| v.as_str()) == Some("keep-top"),
        "unknown top-level header field survives a reply",
    );
    let msgs = chat_msgs(&cfg, "Tarpi", "Tarpi01");
    let first = msgs.iter().find(|m| m.get("mes").is_some()).unwrap();
    check(
        first.pointer("/extra/custom_msg").and_then(|v| v.as_str()) == Some("keepme"),
        "unknown message extra field survives a reply",
    );

    // /chats: delete asks, n cancels, Esc closes the picker.
    type_line(&s, "/chats");
    check(
        s.wait_for("Tarpi02", "chats picker"),
        "/chats lists the other chat",
    );
    s.key("Home");
    s.key("Down");
    s.key("d");
    let ask = s.wait_for_any(&["Delete", "delete"], "delete question");
    check(ask.is_some(), "d asks before deleting a chat");
    s.key("n");
    check(
        wait_until(Duration::from_secs(5), || {
            cfg.join("chats/Tarpi/Tarpi02.jsonl").exists()
        }),
        "cancelling the delete keeps the chat file",
    );
    s.key("Esc");
    check(s.wait_for("SEND", "picker closed"), "Esc closes /chats");

    // /one-shot writes a metadata flag while preserving unknown metadata.
    type_line(&s, "/one-shot");
    check(
        s.wait_for_any(&["again to confirm", "lose editing"], "armed")
            .is_some(),
        "first /one-shot arms",
    );
    type_line(&s, "/one-shot");
    check(s.wait_for("one-shot", "locked"), "second /one-shot locks");
    check(
        wait_until(Duration::from_secs(5), || {
            header(&cfg, "Tarpi", "Tarpi01").pointer("/chat_metadata/tarpi_one_shot")
                == Some(&json!(true))
        }),
        "one-shot flag persisted",
    );
    check(
        header(&cfg, "Tarpi", "Tarpi01").pointer("/chat_metadata/custom_meta/keep")
            == Some(&json!(7)),
        "unknown metadata still present after /one-shot",
    );
    s.stop();
}

pub const COMPONENTS: &[(&str, &[&str])] = &[
    (
        "cli",
        &[
            "cli_help",
            "cli_list",
            "cli_list_favorites",
            "cli_resolution",
            "cli_new",
            "cli_subcommand_help_errors",
            "cli_chat_resolution_variants",
            "config_validation_cli_errors",
            "startup_picker",
        ],
    ),
    (
        "backends",
        &[
            "backend_llama",
            "backend_openai",
            "backend_openai_nonstream",
            "backend_chat",
            "backend_tools",
            "lore_advanced",
            "preset_parity",
            "tools_ask_choices",
            "tools_ask_custom_cancel",
            "tools_unsupported_connection",
            "backend_openrouter",
            "backend_ollama",
            "backend_error",
            "backend_unreachable",
            "backend_catalog_xai",
            "backend_catalog_anthropic",
            "backend_catalog_gemini",
            "backend_catalog_cohere",
            "backend_catalog_retry",
            "backend_catalog_local",
        ],
    ),
    (
        "generation",
        &[
            "send_persist",
            "backend_tools",
            "lore_advanced",
            "preset_parity",
            "tools_ask_choices",
            "tools_ask_custom_cancel",
            "swipe_flip",
            "regen_continue",
            "undo",
            "impersonate",
            "stop_generation",
            "generation_behind_api",
            "quit_mid_generation",
            "prompt_window",
            "backend_error",
            "no_connection",
        ],
    ),
    (
        "imports",
        &[
            "import_card_tabmenu",
            "import_duplicate",
            "import_png",
            "import_lorebook",
            "import_inline_json_and_errors",
        ],
    ),
    (
        "sync",
        &[
            "sync_migrate_conflict",
            "sync_live",
            "sync_command_history",
            "sync_server_clean_api_keys",
            "git_sync_cli_storage",
            "git_sync_command_history",
            "git_sync_conflicts_and_api_optin",
            "git_connect_use_selector",
            "git_sync_live_chat",
            "git_sync_alongside_server",
        ],
    ),
    ("audit", &["audit"]),
    ("live", &["provider_probe", "provider_probe_selftest"]),
    (
        "errors",
        &["backend_error", "backend_unreachable", "no_connection"],
    ),
    (
        "files",
        &[
            "send_persist",
            "undo",
            "chats_picker",
            "new_command",
            "summarize_deletebranch",
            "summarize_custom_prompt_and_branches",
            "one_shot",
            "one_shot_blocks_commands",
            "note",
            "small_storage_pickers",
            "command_history_persistence",
            "lore_export_duplicate_delete",
        ],
    ),
    ("unit", &["unit"]),
    (
        "chat",
        &[
            "send_persist",
            "swipe_flip",
            "regen_continue",
            "undo",
            "impersonate",
            "stop_generation",
            "generation_behind_api",
            "quit_mid_generation",
            "prompt_window",
            "backend_error",
            "no_connection",
            "new_command",
            "summarize_deletebranch",
            "summarize_custom_prompt_and_branches",
            "one_shot",
            "one_shot_blocks_commands",
            "chat_edit_last_and_reply_mode_cycle",
            "chat_nudges_wire_and_not_persisted",
            "greeting_delete_and_swipes",
            "small_input_editing",
            "small_storage_pickers",
        ],
    ),
    (
        "pickers",
        &[
            "chats_picker",
            "chars_picker",
            "persona",
            "system_prompt",
            "small_storage_pickers",
            "api_provider_picker",
        ],
    ),
    (
        "managers",
        &[
            "api_manager",
            "api_provider_picker",
            "api_legacy_migration",
            "formatting_manager",
            "config_editor",
            "config_editor_validation_and_apply",
            "char_card",
            "char_card_comments_and_field_edits",
            "api_test_context_extra_body",
            "lore_export_duplicate_delete",
            "lore",
            "embedding_lore",
            "interact_embedding_controls",
            "embedding_local_chat",
            "embedding_mixed_backends",
            "embedding_local_fallback",
            "embedding_legacy_migration",
        ],
    ),
    (
        "prompt",
        &[
            "prompt_window",
            "note",
            "memory",
            "memory_settings_threshold_template",
            "lore",
            "lore_insertion_order",
            "lore_export_duplicate_delete",
            "embedding_lore",
            "embedding_memory",
            "persona",
            "system_prompt",
            "small_input_editing",
        ],
    ),
    (
        "input",
        &[
            "input_paste_vim",
            "command_menu_history",
            "command_history_persistence",
            "vim_text_objects_and_undo",
            "autopair_typing_and_config",
            "slash_aliases",
            "spellcheck",
            "mouse_scroll",
            "small_input_editing",
            "help_quit",
        ],
    ),
    ("mouse", &["mouse_scroll", "input_paste_vim"]),
    (
        "terminal",
        &[
            "resize_small",
            "lone_esc",
            "light_terminal",
            "terminal_ctrl_c",
            "help_quit",
            "startup_picker",
            "mouse_scroll",
        ],
    ),
    (
        "screens",
        &[
            "ui_forms",
            "ui_colors",
            "ui_lore",
            "ui_managers",
            "ui_startup_guide",
        ],
    ),
    (
        "embeddings",
        &[
            "lore_insertion_order",
            "embedding_lore",
            "embedding_memory",
            "interact_embedding_controls",
            "embedding_local_chat",
            "embedding_mixed_backends",
            "embedding_local_fallback",
            "embedding_legacy_migration",
            "embedding_m2v_convert",
            "embedding_m2v_convert_flags",
            "embedding_empty_selectors",
        ],
    ),
    (
        "interactions",
        &[
            "interact_api_controls",
            "interact_api_connection_crud",
            "interact_api_presets_reset",
            "interact_formatting_controls",
            "interact_formatting_presets_tabs_undo",
            "interact_note_memory_pickers",
            "interact_persona_card_forms",
            "interact_persona_crud_flow",
            "interact_system_prompt_crud_flow",
            "interact_lore_controls",
            "interact_lore_advanced_fields",
            "interact_lore_book_management",
            "interact_embedding_controls",
            "interact_prompt_window_navigation",
            "embedding_local_chat",
            "embedding_mixed_backends",
            "embedding_local_fallback",
            "embedding_legacy_migration",
            "embedding_m2v_convert",
            "embedding_m2v_convert_flags",
            "interact_chat_mouse_keys",
            "interact_search_and_button_hover",
            "interact_api_models_per_connection",
            "interact_models_command",
            "interact_models_reasoning_modal",
            "interact_models_after_api_save",
            "interact_mouse_text_selection",
            "interact_api_small_terminal",
            "interact_keybinds_all",
            "interact_default_keybinds",
            "interact_keybind_conflict_config",
        ],
    ),
];

pub fn core_registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("cli_help", sc_cli_help_version),
        ("cli_list", sc_cli_list_and_errors),
        ("cli_list_favorites", sc_cli_list_favorites),
        ("cli_resolution", sc_cli_chat_resolution),
        ("cli_new", sc_cli_new_chat),
        ("startup_picker", sc_startup_picker),
        ("backend_llama", sc_backend_llama),
        ("backend_openai", sc_backend_openai),
        ("backend_openai_nonstream", sc_backend_openai_nonstream),
        ("backend_chat", sc_backend_chat),
        ("backend_tools", sc_backend_tools),
        ("lore_advanced", sc_advanced_lorebook),
        ("preset_parity", sc_preset_parity),
        ("tools_ask_choices", sc_tools_ask_choices),
        ("tools_ask_custom_cancel", sc_tools_ask_custom_and_cancel),
        (
            "tools_unsupported_connection",
            sc_tools_unsupported_connection,
        ),
        ("backend_openrouter", sc_backend_openrouter),
        ("backend_ollama", sc_backend_ollama),
        ("backend_error", sc_backend_error_recovery),
        ("backend_unreachable", sc_backend_unreachable),
        ("backend_catalog_xai", sc_backend_catalog_xai),
        ("backend_catalog_anthropic", sc_backend_catalog_anthropic),
        ("backend_catalog_gemini", sc_backend_catalog_gemini),
        ("backend_catalog_cohere", sc_backend_catalog_cohere),
        ("backend_catalog_retry", sc_backend_catalog_retry),
        ("backend_catalog_local", sc_backend_catalog_local),
        ("api_provider_picker", sc_api_provider_picker),
        ("api_legacy_migration", sc_api_legacy_migration),
        ("provider_probe", sc_provider_probe),
        ("provider_probe_selftest", sc_provider_probe_selftest),
        ("send_persist", sc_send_persist),
        ("swipe_flip", sc_swipe_flip),
        ("regen_continue", sc_regen_continue),
        ("undo", sc_undo),
        ("impersonate", sc_impersonate),
        ("stop_generation", sc_stop_generation),
        ("generation_behind_api", sc_generation_survives_api),
        ("prompt_window", sc_prompt_window),
        ("command_menu_history", sc_command_menu_history),
        ("input_paste_vim", sc_input_paste_vim_substitute),
        ("small_input_editing", sc_small_input_editing),
        ("small_storage_pickers", sc_small_storage_and_pickers),
        ("spellcheck", sc_spellcheck),
        ("mouse_scroll", sc_mouse_scroll),
        ("resize_small", sc_resize_small),
        ("lone_esc", sc_lone_esc),
        ("light_terminal", sc_light_terminal),
        ("terminal_ctrl_c", sc_terminal_ctrl_c),
        ("slash_aliases", sc_slash_aliases),
        ("help_quit", sc_help_and_quit_paths),
        ("new_command", sc_new_chat_command),
        ("chats_picker", sc_chats_picker),
        ("chars_picker", sc_chars_picker),
        ("persona", sc_persona_switch),
        ("system_prompt", sc_system_prompt),
        ("note", sc_note),
        ("memory", sc_memory_recall),
        ("lore", sc_lore),
        ("lore_insertion_order", sc_lore_insertion_order),
        ("embedding_lore", sc_embedding_lore),
        ("embedding_memory", sc_embedding_memory),
        ("api_manager", sc_api_manager),
        ("formatting_manager", sc_formatting_manager),
        ("config_editor", sc_config_editor),
        ("char_card", sc_char_card),
        ("greetings", sc_greetings),
        ("char_img", sc_char_img_no_picture),
        ("import_card_tabmenu", sc_import_card_tabmenu),
        ("import_duplicate", sc_import_duplicate_ask),
        ("import_png", sc_import_png_card),
        ("import_lorebook", sc_import_lorebook),
        ("summarize_deletebranch", sc_summarize_deletebranch),
        ("one_shot", sc_one_shot),
        ("no_connection", sc_no_connection),
        ("sync_migrate_conflict", sc_sync_migrate_conflict),
        ("sync_live", sc_sync_live_connect),
        ("sync_command_history", sc_sync_command_history),
        ("sync_server_clean_api_keys", sc_sync_server_clean_api_keys),
        ("quit_mid_generation", sc_quit_mid_generation),
        (
            "cli_subcommand_help_errors",
            sc_cli_subcommand_help_and_errors,
        ),
        (
            "cli_chat_resolution_variants",
            sc_cli_chat_resolution_variants,
        ),
        (
            "config_validation_cli_errors",
            sc_config_validation_cli_errors,
        ),
        (
            "config_editor_validation_and_apply",
            sc_config_editor_validation_and_apply,
        ),
        (
            "command_history_persistence",
            sc_command_history_persistence,
        ),
        ("vim_text_objects_and_undo", sc_vim_text_objects_and_undo),
        ("autopair_typing_and_config", sc_autopair_typing_and_config),
        (
            "chat_edit_last_and_reply_mode_cycle",
            sc_chat_edit_last_and_reply_mode_cycle,
        ),
        (
            "chat_nudges_wire_and_not_persisted",
            sc_chat_nudges_wire_and_not_persisted,
        ),
        ("one_shot_blocks_commands", sc_one_shot_blocks_commands),
        (
            "summarize_custom_prompt_and_branches",
            sc_summarize_custom_prompt_and_branches,
        ),
        (
            "memory_settings_threshold_template",
            sc_memory_settings_threshold_template,
        ),
        (
            "lore_export_duplicate_delete",
            sc_lore_export_duplicate_delete,
        ),
        (
            "char_card_comments_and_field_edits",
            sc_char_card_comments_and_field_edits,
        ),
        ("greeting_delete_and_swipes", sc_greeting_delete_and_swipes),
        (
            "import_inline_json_and_errors",
            sc_import_inline_json_and_errors,
        ),
        (
            "api_test_context_extra_body",
            sc_api_test_context_extra_body,
        ),
        ("audit", sc_audit),
    ]
}
