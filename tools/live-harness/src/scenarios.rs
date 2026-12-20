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
                "spellcheck: true\nchars_per_token: 3.2\n",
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
    let (server_xdg, scfg) = make_xdg(tag, 6, None::<fn(&Path)>);
    std::fs::write(
        scfg.join("config.yaml"),
        format!(
            "sync:\n  items: [chat, api]\n  serve_trust_all: true\n  encrypted: false\n{}",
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
            "backend_openrouter",
            "backend_ollama",
            "backend_error",
            "backend_unreachable",
        ],
    ),
    (
        "generation",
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
        ],
    ),
    (
        "imports",
        &[
            "import_card_tabmenu",
            "import_duplicate",
            "import_png",
            "import_lorebook",
        ],
    ),
    (
        "sync",
        &[
            "sync_migrate_conflict",
            "sync_live",
            "sync_server_clean_api_keys",
            "git_sync_cli_storage",
            "git_sync_conflicts_and_api_optin",
            "git_connect_use_selector",
            "git_sync_live_chat",
            "git_sync_alongside_server",
        ],
    ),
    ("audit", &["audit"]),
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
            "one_shot",
            "note",
            "small_storage_pickers",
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
            "one_shot",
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
        ],
    ),
    (
        "managers",
        &[
            "api_manager",
            "formatting_manager",
            "config_editor",
            "char_card",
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
            "lore",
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
            "interact_formatting_controls",
            "interact_note_memory_pickers",
            "interact_persona_card_forms",
            "interact_lore_controls",
            "interact_embedding_controls",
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
            "interact_models_after_api_save",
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
        ("backend_openrouter", sc_backend_openrouter),
        ("backend_ollama", sc_backend_ollama),
        ("backend_error", sc_backend_error_recovery),
        ("backend_unreachable", sc_backend_unreachable),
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
        ("sync_server_clean_api_keys", sc_sync_server_clean_api_keys),
        ("quit_mid_generation", sc_quit_mid_generation),
        ("audit", sc_audit),
    ]
}
