//! Recording mock backends, ported from both Python harnesses
//! (core `BackendMock` kinds + the preset suite's LlamaMock/ChatMock).
//! One std-only HTTP server: JSON routes, SSE/NDJSON streaming with
//! per-piece delay or hold-until-release, scripted reply/reason
//! queues, request recording.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

struct State {
    last_gen_body: Mutex<Value>,
    st_preset: Mutex<Value>,
    requests: Mutex<Vec<Request>>,
    scripted: Mutex<VecDeque<String>>,
    reasons: Mutex<VecDeque<String>>,
    delay_ms: Mutex<u64>,
    error: AtomicBool,
    embedding_error: AtomicBool,
    embedding_hold: AtomicBool,
    hold: AtomicBool,
    release: AtomicBool,
    model_list: Mutex<Option<Vec<Value>>>,
    usage: Mutex<Option<Value>>,
    reasoning_field: Mutex<Option<String>>,
    fail_stream_options_once: AtomicBool,
    reject_reasoning: AtomicBool,
}

pub struct MockServer {
    kind: String,
    port: u16,
    state: Arc<State>,
}

fn pieces(text: &str, n: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    text.chars()
        .collect::<Vec<_>>()
        .chunks(n)
        .map(|c| c.iter().collect())
        .filter(|s: &String| !s.is_empty())
        .collect()
}

impl MockServer {
    /// kind: "llamacpp" | "ollama" | "chat" | "openai" | "openrouter"
    /// (core behaviours) or "preset-llamacpp" | "preset-chat"
    /// (preset-suite behaviours).
    pub fn start(kind: &str, delay_ms: u64) -> Arc<MockServer> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = Arc::new(MockServer {
            kind: kind.to_string(),
            port,
            state: Arc::new(State {
                last_gen_body: Mutex::new(Value::Null),
                st_preset: Mutex::new(Value::Null),
                requests: Mutex::new(Vec::new()),
                scripted: Mutex::new(VecDeque::new()),
                reasons: Mutex::new(VecDeque::new()),
                delay_ms: Mutex::new(delay_ms),
                error: AtomicBool::new(false),
                embedding_error: AtomicBool::new(false),
                embedding_hold: AtomicBool::new(false),
                hold: AtomicBool::new(false),
                release: AtomicBool::new(false),
                model_list: Mutex::new(None),
                usage: Mutex::new(None),
                reasoning_field: Mutex::new(None),
                fail_stream_options_once: AtomicBool::new(false),
                reject_reasoning: AtomicBool::new(false),
            }),
        });
        let accept_srv = srv.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { continue };
                let s = accept_srv.clone();
                std::thread::spawn(move || s.handle(stream));
            }
        });
        srv
    }

    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn set_st_preset(&self, v: Value) {
        *self.state.st_preset.lock().unwrap() = v;
    }
    pub fn set_scripted(&self, v: Vec<String>) {
        *self.state.scripted.lock().unwrap() = v.into_iter().collect();
    }
    pub fn set_reasons(&self, v: Vec<String>) {
        *self.state.reasons.lock().unwrap() = v.into_iter().collect();
    }
    /// Override the OpenAI-shaped `/v1/models` list this mock answers with.
    pub fn set_models(&self, ids: &[&str]) {
        let list = ids
            .iter()
            .map(|id| json!({"id": id, "context_length": 4096}))
            .collect();
        self.set_model_list(list);
    }
    /// Override `/v1/models` with full model objects (id, context, limits).
    pub fn set_model_list(&self, entries: Vec<Value>) {
        *self.state.model_list.lock().unwrap() = Some(entries);
    }
    pub fn set_error(&self, on: bool) {
        self.state.error.store(on, Ordering::SeqCst);
    }
    /// Override the `usage` object returned by the catalog mock kinds.
    pub fn set_usage(&self, usage: Value) {
        *self.state.usage.lock().unwrap() = Some(usage);
    }
    /// Stream reasoning under a provider-specific delta/message key
    /// (default `reasoning_content`; xAI/NanoGPT/Vercel use `reasoning`).
    pub fn set_reasoning_field(&self, field: &str) {
        *self.state.reasoning_field.lock().unwrap() = Some(field.to_string());
    }
    /// Fail the first streamed catalog chat request that includes
    /// `stream_options` with a pre-stream HTTP 400, so one retry without it
    /// can succeed (OptionalRetry profiles such as Hugging Face).
    pub fn fail_first_stream_options(&self) {
        self.state
            .fail_stream_options_once
            .store(true, Ordering::SeqCst);
    }
    /// Answer a pre-stream HTTP 400 when a catalog chat request includes a
    /// reasoning/thinking control field (for probing the rejected-field path).
    pub fn reject_reasoning(&self, on: bool) {
        self.state.reject_reasoning.store(on, Ordering::SeqCst);
    }
    /// Make `/v1/embeddings` return an API error without affecting chat.
    pub fn set_embedding_error(&self, on: bool) {
        self.state.embedding_error.store(on, Ordering::SeqCst);
    }
    /// Hold `/v1/embeddings` responses until released (for responsive-UI checks).
    pub fn set_embedding_hold(&self, on: bool) {
        self.state.embedding_hold.store(on, Ordering::SeqCst);
    }
    pub fn set_hold(&self, on: bool) {
        if on {
            self.state.release.store(false, Ordering::SeqCst);
        }
        self.state.hold.store(on, Ordering::SeqCst);
    }
    pub fn release(&self) {
        self.state.release.store(true, Ordering::SeqCst);
    }
    pub fn requests(&self) -> Vec<Request> {
        self.state.requests.lock().unwrap().clone()
    }
    pub fn paths(&self) -> Vec<String> {
        self.requests().iter().map(|r| r.path.clone()).collect()
    }
    pub fn gen_bodies(&self, path: &str) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == path)
            .map(|r| r.body)
            .collect()
    }
    pub fn last_body(&self) -> Value {
        self.state.last_gen_body.lock().unwrap().clone()
    }

    fn reply(&self) -> String {
        self.state
            .scripted
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| format!("Mock {} reply.", self.kind.trim_start_matches("preset-")))
    }
    fn reason(&self) -> String {
        self.state
            .reasons
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default()
    }
    fn delay(&self) -> u64 {
        *self.state.delay_ms.lock().unwrap()
    }
    fn usage_value(&self) -> Value {
        self.state.usage.lock().unwrap().clone().unwrap_or_else(
            || json!({"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}),
        )
    }
    fn reasoning_key(&self) -> String {
        self.state
            .reasoning_field
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "reasoning_content".to_string())
    }

    fn norm(path: &str) -> String {
        let p = path.split('?').next().unwrap_or(path);
        p.to_string()
    }

    fn handle(&self, mut stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        // Read headers.
        let header_end = loop {
            if let Some(pos) = find(&buf, b"\r\n\r\n") {
                break pos + 4;
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            if buf.len() > 1 << 20 {
                return;
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.lines();
        let req_line = lines.next().unwrap_or("").to_string();
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let raw_path = parts.next().unwrap_or("/").to_string();
        let mut headers: HashMap<String, String> = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
        let clen: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut body_bytes = buf[header_end..].to_vec();
        while body_bytes.len() < clen {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => body_bytes.extend_from_slice(&chunk[..n]),
            }
        }
        body_bytes.truncate(clen);
        let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
        let path = Self::norm(&raw_path);
        let path = if self.kind == "openrouter" && path.starts_with("/api/v1/") {
            path["/api".len()..].to_string()
        } else {
            path
        };
        if method == "POST" && path != "/tokenize" {
            *self.state.last_gen_body.lock().unwrap() = body.clone();
        }
        self.state.requests.lock().unwrap().push(Request {
            method: method.clone(),
            path: path.clone(),
            headers,
            body: body.clone(),
        });

        if method == "GET" {
            self.handle_get(&mut stream, &path);
        } else {
            self.handle_post(&mut stream, &path, &body);
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }

    fn send_json(&self, stream: &mut TcpStream, code: u16, obj: &Value) {
        let data = serde_json::to_string(obj).unwrap();
        let _ = write!(
            stream,
            "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            data.len(),
            data
        );
        let _ = stream.flush();
    }

    fn pace(&self, _stream: &mut TcpStream) {
        if self.state.hold.load(Ordering::SeqCst) {
            // Stream hangs until released (bounded at 60 s like Python).
            // Only sleep and re-check the flag: a blocking peek() would park
            // this handler until the client disconnects, so release() could
            // never let a held stream finish.
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while std::time::Instant::now() < deadline && !self.state.release.load(Ordering::SeqCst)
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        } else if self.delay() > 0 {
            std::thread::sleep(Duration::from_millis(self.delay()));
        }
    }

    fn send_sse(&self, stream: &mut TcpStream, lines: &[String]) {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
        );
        for line in lines {
            if write!(stream, "data: {line}\n\n").is_err() {
                return;
            }
            let _ = stream.flush();
            self.pace(stream);
        }
    }

    fn handle_get(&self, stream: &mut TcpStream, path: &str) {
        match self.kind.as_str() {
            "st" => match path {
                "/csrf-token" => self.send_json(stream, 200, &json!({"token": "test-token"})),
                "/api/presets/openai" => self.send_json(stream, 200, &json!(["VoyageMini"])),
                "/api/presets/openai/VoyageMini" => {
                    let v = self.state.st_preset.lock().unwrap().clone();
                    self.send_json(stream, 200, &v);
                }
                _ => self.send_json(stream, 404, &json!({})),
            },
            "preset-llamacpp" => {
                self.send_json(
                    stream,
                    200,
                    &json!({"model_alias": "mock-llama", "default_generation_settings": {"n_ctx": 32768}}),
                );
            }
            "preset-chat" => {
                self.send_json(
                    stream,
                    200,
                    &json!({"data": [
                        {"id": "mock-model", "max_model_len": 131072},
                        {"id": "alpha-7b", "context_length": 8192},
                        {"id": "beta-chat", "max_model_len": 32768, "reasoning_efforts": ["low", "medium", "high"]},
                        {"id": "gamma"},
                    ]}),
                );
            }
            "catalog-anthropic" => match path {
                "/v1/models" => self.send_json(
                    stream,
                    200,
                    &json!({"data": [{"id": "mock-claude", "display_name": "Mock Claude"}]}),
                ),
                _ => self.send_json(stream, 404, &json!({"error": "nope"})),
            },
            "catalog-gemini" => match path {
                "/v1beta/models" => self.send_json(
                    stream,
                    200,
                    &json!({"models": [{"name": "models/gemini-test", "displayName": "Mock Gemini",
                                        "inputTokenLimit": 1048576, "outputTokenLimit": 65536}]}),
                ),
                _ => self.send_json(stream, 404, &json!({"error": "nope"})),
            },
            "catalog-cohere" => match path {
                "/v1/models" => self.send_json(
                    stream,
                    200,
                    &json!({"models": [{"name": "mock-command", "context_length": 128000}]}),
                ),
                _ => self.send_json(stream, 404, &json!({"error": "nope"})),
            },
            _ => match path {
                "/props" => self.send_json(
                    stream,
                    200,
                    &json!({"model_alias": "mock-llama", "default_generation_settings": {"n_ctx": 32768}}),
                ),
                "/health" => self.send_json(stream, 200, &json!({})),
                "/v1/key" => self.send_json(
                    stream,
                    200,
                    &json!({"data": {"usage": 0, "is_free_tier": true}}),
                ),
                "/v1/models" => {
                    let custom = self.state.model_list.lock().unwrap().clone();
                    if let Some(list) = custom {
                        self.send_json(stream, 200, &json!({"data": list}));
                    } else if self.kind == "openrouter" {
                        self.send_json(
                            stream,
                            200,
                            &json!({"data": [
                                {"id": "mock-or/model", "name": "Mock OR Model", "context_length": 65536,
                                 "architecture": {"output_modalities": ["text"]},
                                 "pricing": {"prompt": "0.00000015", "completion": "0.0000006"}},
                                {"id": "mock-or/image", "architecture": {"output_modalities": ["image"]}},
                            ]}),
                        );
                    } else {
                        self.send_json(
                            stream,
                            200,
                            &json!({"data": [
                                {"id": "mock-model", "context_length": 131072, "max_model_len": 131072},
                                {"id": "mock-text", "context_length": 8192},
                            ]}),
                        );
                    }
                }
                "/api/ps" => self.send_json(
                    stream,
                    200,
                    &json!({"models": [{"name": "mock-ollama:latest"}]}),
                ),
                "/api/tags" => self.send_json(
                    stream,
                    200,
                    &json!({"models": [{"name": "mock-ollama:latest", "size": 1234}]}),
                ),
                _ => self.send_json(stream, 404, &json!({"error": "nope"})),
            },
        }
    }

    fn handle_post(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if path.ends_with("/embeddings") {
            self.embeddings(stream, body);
            return;
        }
        match self.kind.as_str() {
            "st" => match path {
                "/api/settings/get" => {
                    let preset = self.state.st_preset.lock().unwrap().clone();
                    let settings = json!({
                        "oai_settings": preset,
                        "preset_settings_openai": "VoyageMini",
                        "power_user": {},
                    });
                    self.send_json(
                        stream,
                        200,
                        &json!({"settings": serde_json::to_string(&settings).unwrap(), "sysprompt": []}),
                    );
                }
                "/api/characters/all" => self.send_json(stream, 200, &json!([])),
                "/api/characters/chats" => self.send_json(stream, 200, &json!({})),
                _ => self.send_json(stream, 404, &json!({})),
            },
            "preset-llamacpp" => {
                if path == "/tokenize" {
                    self.send_json(
                        stream,
                        200,
                        &json!({"tokens": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]}),
                    );
                    return;
                }
                if path != "/completion" {
                    self.send_json(stream, 404, &json!({"error": "nope"}));
                    return;
                }
                let reply = self.reply();
                if body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true) {
                    let mut lines: Vec<String> = pieces(&reply, 7)
                        .iter()
                        .map(|pc| json!({"content": pc, "stop": false}).to_string())
                        .collect();
                    lines.push(r#"{"content":"","stop":true}"#.to_string());
                    self.send_sse(stream, &lines);
                } else {
                    self.send_json(stream, 200, &json!({"content": reply, "stop": true}));
                }
            }
            "preset-chat" => {
                if path != "/v1/chat/completions" {
                    self.send_json(stream, 404, &json!({"error": "nope"}));
                    return;
                }
                let reply = self.reply();
                let reason = self.reason();
                let mut lines: Vec<String> = Vec::new();
                for pc in pieces(&reason, 5) {
                    if reason.is_empty() {
                        break;
                    }
                    lines.push(
                        json!({"choices": [{"delta": {"reasoning_content": pc}, "finish_reason": null}]})
                            .to_string(),
                    );
                }
                for pc in pieces(&reply, 7) {
                    lines.push(
                        json!({"choices": [{"delta": {"content": pc}, "finish_reason": null}]})
                            .to_string(),
                    );
                }
                lines.push(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#.to_string());
                lines.push(
                    r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#
                        .to_string(),
                );
                lines.push("[DONE]".to_string());
                self.send_sse(stream, &lines);
            }
            "catalog-openai" => self.catalog_openai(stream, path, body),
            "catalog-anthropic" => self.catalog_anthropic(stream, path, body),
            "catalog-gemini" => self.catalog_gemini(stream, path, body),
            "catalog-cohere" => self.catalog_cohere(stream, path, body),
            "chat-tools" => self.chat_tools(stream, path, body),
            _ => {
                if path == "/tokenize" {
                    self.send_json(
                        stream,
                        200,
                        &json!({"tokens": (0..42).collect::<Vec<_>>() }),
                    );
                    return;
                }
                if path == "/api/show" {
                    let model = body
                        .get("model")
                        .or_else(|| body.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    self.send_json(
                        stream,
                        200,
                        &json!({
                            "model_info": {"general.name": model},
                            "capabilities": ["completion", "thinking"],
                            "thinking": {"values": ["low", "medium", "high"], "default": "medium"}
                        }),
                    );
                    return;
                }
                if self.state.error.load(Ordering::SeqCst) {
                    self.send_json(stream, 500, &json!({"error": "mock boom 500"}));
                    return;
                }
                let reply = self.reply();
                let stream_flag = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true);
                match self.kind.as_str() {
                    "ollama" => self.ollama(stream, &reply, stream_flag),
                    "chat" => self.chat(stream, &reply, stream_flag),
                    "llamacpp" => {
                        if stream_flag {
                            let mut lines: Vec<String> = pieces(&reply, 5)
                                .iter()
                                .map(|pc| json!({"content": pc, "stop": false}).to_string())
                                .collect();
                            lines.push(
                                json!({"content": "", "stop": true, "timings": {"prompt_n": 11, "predicted_n": 7}})
                                    .to_string(),
                            );
                            self.send_sse(stream, &lines);
                        } else {
                            self.send_json(
                                stream,
                                200,
                                &json!({"content": reply, "stop": true, "timings": {"prompt_n": 11, "predicted_n": 7}}),
                            );
                        }
                    }
                    _ => {
                        if stream_flag {
                            let mut lines: Vec<String> = pieces(&reply, 5)
                                .iter()
                                .map(|pc| {
                                    json!({"choices": [{"text": pc, "finish_reason": null}]})
                                        .to_string()
                                })
                                .collect();
                            lines.push(
                                json!({"choices": [{"text": "", "finish_reason": "stop"}]})
                                    .to_string(),
                            );
                            lines.push(
                                json!({"choices": [], "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}})
                                    .to_string(),
                            );
                            lines.push("[DONE]".to_string());
                            self.send_sse(stream, &lines);
                        } else {
                            self.send_json(
                                stream,
                                200,
                                &json!({"choices": [{"text": reply, "finish_reason": "stop"}],
                                       "usage": {"prompt_tokens": 11, "completion_tokens": 7}}),
                            );
                        }
                    }
                }
            }
        }
    }

    /// OpenAI chat-completions mock with tool calling: when tools are offered
    /// and the latest user message asks to "roll", emits one tool_call for
    /// roll_dice; follow-up requests with a tool result receive the next
    /// scripted prose reply. Requests without tools get normal scripted prose.
    fn chat_tools(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if !path.ends_with("/chat/completions") {
            self.send_json(stream, 404, &json!({"error": "nope"}));
            return;
        }
        let msgs = body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let offers_tools = body.get("tools").is_some();
        let has_tool_result = msgs
            .iter()
            .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));
        let last_user = msgs
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let tool_call = if offers_tools && !has_tool_result {
            if last_user.contains("ask custom") {
                Some((
                    "call_ask_live",
                    "ask",
                    json!({
                        "title": "Choose a drink",
                        "question": "Tea or coffee?",
                        "choices": ["Tea", "Coffee"],
                        "allow_custom": true
                    }),
                ))
            } else if last_user.contains("ask") {
                Some((
                    "call_ask_live",
                    "ask",
                    json!({
                        "title": "Pick a path",
                        "question": "Which way?",
                        "choices": ["Left", "Right"]
                    }),
                ))
            } else if last_user.contains("roll") {
                Some(("call_live", "roll_dice", json!({"formula": "2d6+1"})))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((id, name, args)) = tool_call {
            let lines = vec![
                json!({"choices": [{"delta": {"role": "assistant", "content": "", "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]}, "finish_reason": null}]})
                .to_string(),
                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
                json!({"choices": [], "usage": self.usage_value()}).to_string(),
                "[DONE]".to_string(),
            ];
            self.send_sse(stream, &lines);
            return;
        }
        let reply = self.reply();
        let mut lines: Vec<String> = Vec::new();
        for pc in pieces(&reply, 5) {
            lines.push(
                json!({"choices": [{"delta": {"content": pc}, "finish_reason": null}]}).to_string(),
            );
        }
        lines.push(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}).to_string());
        lines.push(json!({"choices": [], "usage": self.usage_value()}).to_string());
        lines.push("[DONE]".to_string());
        self.send_sse(stream, &lines);
    }

    /// OpenAI Chat Completions catalog mock: records the policy-shaped
    /// request body, streams reasoning + text and finishes with one usage
    /// chunk. Used by xAI/Hugging Face/DeepSeek/local-profile scenarios.
    fn catalog_openai(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if path == "/tokenize" {
            self.send_json(
                stream,
                200,
                &json!({"tokens": (0..42).collect::<Vec<_>>() }),
            );
            return;
        }
        if path == "/v1/responses/input_tokens" || path.ends_with("/responses/input_tokens") {
            self.send_json(stream, 200, &json!({"input_tokens": 123}));
            return;
        }
        if !path.ends_with("/chat/completions") {
            self.send_json(stream, 404, &json!({"error": "nope"}));
            return;
        }
        if self.state.error.load(Ordering::SeqCst) {
            self.send_json(stream, 500, &json!({"error": "mock boom 500"}));
            return;
        }
        if self.state.fail_stream_options_once.load(Ordering::SeqCst)
            && body.get("stream_options").is_some()
        {
            self.state
                .fail_stream_options_once
                .store(false, Ordering::SeqCst);
            self.send_json(
                stream,
                400,
                &json!({"error": {"message": "stream_options unsupported"}}),
            );
            return;
        }
        if self.state.reject_reasoning.load(Ordering::SeqCst)
            && body.as_object().is_some_and(|m| {
                [
                    "reasoning_effort",
                    "reasoning",
                    "thinking",
                    "enable_thinking",
                    "chat_template_kwargs",
                ]
                .iter()
                .any(|k| m.contains_key(*k))
            })
        {
            self.send_json(
                stream,
                400,
                &json!({"error": {"message": "reasoning control unsupported for probe"}}),
            );
            return;
        }
        let reply = self.reply();
        let reason = self.reason();
        let stream_flag = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true);
        let usage = self.usage_value();
        let key = self.reasoning_key();
        if !stream_flag {
            let mut msg = json!({"role": "assistant", "content": reply});
            if !reason.is_empty() {
                msg[key] = json!(reason);
            }
            self.send_json(
                stream,
                200,
                &json!({"choices": [{"message": msg, "finish_reason": "stop"}], "usage": usage}),
            );
            return;
        }
        let mut lines: Vec<String> = Vec::new();
        if !reason.is_empty() {
            for pc in pieces(&reason, 4) {
                let mut delta = serde_json::Map::new();
                delta.insert(key.clone(), json!(pc));
                lines.push(
                    json!({"choices": [{"delta": Value::Object(delta), "finish_reason": null}]})
                        .to_string(),
                );
            }
        }
        for pc in pieces(&reply, 5) {
            lines.push(
                json!({"choices": [{"delta": {"content": pc}, "finish_reason": null}]}).to_string(),
            );
        }
        lines.push(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#.to_string());
        lines.push(json!({"choices": [], "usage": usage}).to_string());
        lines.push("[DONE]".to_string());
        self.send_sse(stream, &lines);
    }

    fn catalog_anthropic(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if path == "/v1/messages/count_tokens" {
            self.send_json(stream, 200, &json!({"input_tokens": 321}));
            return;
        }
        if path != "/v1/messages" {
            self.send_json(stream, 404, &json!({"error": "nope"}));
            return;
        }
        let reply = self.reply();
        let reason = self.reason();
        let stream_flag = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true);
        if !stream_flag {
            self.send_json(
                stream,
                200,
                &json!({
                    "content": [{"type": "thinking", "thinking": reason}, {"type": "text", "text": reply}],
                    "usage": {"input_tokens": 150, "output_tokens": 20},
                }),
            );
            return;
        }
        let mut lines: Vec<String> = Vec::new();
        lines.push(json!({
            "type": "message_start",
            "message": {"usage": {"input_tokens": 100, "output_tokens": 1,
                                   "cache_read_input_tokens": 50, "cache_creation_input_tokens": 10}}
        }).to_string());
        if !reason.is_empty() {
            for pc in pieces(&reason, 4) {
                lines.push(
                    json!({
                        "type": "content_block_delta",
                        "delta": {"type": "thinking_delta", "thinking": pc}
                    })
                    .to_string(),
                );
            }
        }
        for pc in pieces(&reply, 5) {
            lines.push(
                json!({
                    "type": "content_block_delta",
                    "delta": {"type": "text_delta", "text": pc}
                })
                .to_string(),
            );
        }
        lines.push(
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 20, "output_tokens_details": {"thinking_tokens": 5}}
            })
            .to_string(),
        );
        lines.push(r#"{"type":"message_stop"}"#.to_string());
        self.send_sse(stream, &lines);
    }

    fn catalog_gemini(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if path.contains(":countTokens") {
            self.send_json(stream, 200, &json!({"totalTokens": 222}));
            return;
        }
        let stream_flag = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true);
        let reply = self.reply();
        let reason = self.reason();
        let mut parts: Vec<Value> = Vec::new();
        if !reason.is_empty() {
            parts.push(json!({"text": reason, "thought": true}));
        }
        parts.push(json!({"text": reply}));
        let usage = json!({
            "promptTokenCount": 3, "candidatesTokenCount": 2,
            "thoughtsTokenCount": 4, "totalTokenCount": 9
        });
        if !stream_flag {
            self.send_json(
                stream,
                200,
                &json!({"candidates": [{"content": {"parts": parts}, "finishReason": "STOP"}],
                        "usageMetadata": usage}),
            );
            return;
        }
        let mut lines: Vec<String> = Vec::new();
        if !reason.is_empty() {
            lines.push(
                json!({
                    "candidates": [{"content": {"parts": [{"text": reason, "thought": true}]},
                                    "finishReason": null}]
                })
                .to_string(),
            );
        }
        lines.push(
            json!({
                "candidates": [{"content": {"parts": [{"text": reply}]}, "finishReason": "STOP"}],
                "usageMetadata": usage
            })
            .to_string(),
        );
        self.send_sse(stream, &lines);
    }

    fn catalog_cohere(&self, stream: &mut TcpStream, path: &str, body: &Value) {
        if path == "/v1/tokenize" {
            self.send_json(stream, 200, &json!({"tokens": [1, 2, 3, 4, 5]}));
            return;
        }
        if path != "/v2/chat" {
            self.send_json(stream, 404, &json!({"error": "nope"}));
            return;
        }
        let reply = self.reply();
        let reason = self.reason();
        let stream_flag = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(true);
        if !stream_flag {
            self.send_json(
                stream,
                200,
                &json!({
                    "message": {"content": [{"type": "thinking", "thinking": reason}, {"type": "text", "text": reply}]},
                    "usage": {"tokens": {"input_tokens": 7, "output_tokens": 3}, "cached_tokens": 2},
                }),
            );
            return;
        }
        let mut lines: Vec<String> = Vec::new();
        if !reason.is_empty() {
            for pc in pieces(&reason, 4) {
                lines.push(
                    json!({
                        "type": "content-delta",
                        "delta": {"message": {"content": {"thinking": pc}}}
                    })
                    .to_string(),
                );
            }
        }
        for pc in pieces(&reply, 5) {
            lines.push(
                json!({
                    "type": "content-delta",
                    "delta": {"message": {"content": {"text": pc}}}
                })
                .to_string(),
            );
        }
        lines.push(json!({
            "type": "message-end",
            "delta": {"finish_reason": "COMPLETE",
                      "usage": {"tokens": {"input_tokens": 7, "output_tokens": 3}, "cached_tokens": 2}}
        }).to_string());
        self.send_sse(stream, &lines);
    }

    /// Deterministic OpenAI-shaped embedding response for harness scenarios.
    /// A tiny topic vocabulary gives predictable cosine similarity: unrelated
    /// text lands on separate axes, while shared topics line up.
    fn embeddings(&self, stream: &mut TcpStream, body: &Value) {
        if self.state.embedding_error.load(Ordering::SeqCst) {
            self.send_json(
                stream,
                500,
                &json!({"error": {"message": "mock embedding failure"}}),
            );
            return;
        }
        while self.state.embedding_hold.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let inputs = body
            .get("input")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let data: Vec<Value> = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                let text = match input {
                    Value::String(s) => s.as_str(),
                    other => {
                        return json!({
                            "object": "embedding",
                            "index": i,
                            "embedding": mock_embedding(&other.to_string()),
                        })
                    }
                };
                json!({
                    "object": "embedding",
                    "index": i,
                    "embedding": mock_embedding(text),
                })
            })
            .collect();
        self.send_json(
            stream,
            200,
            &json!({
                "object": "list",
                "model": body.get("model").cloned().unwrap_or_else(|| json!("mock-embed")),
                "data": data,
            }),
        );
    }

    fn chat(&self, stream: &mut TcpStream, reply: &str, stream_flag: bool) {
        let reason = self.reason();
        if !stream_flag {
            let mut msg = json!({"role": "assistant", "content": reply});
            if !reason.is_empty() {
                msg["reasoning_content"] = json!(reason);
            }
            self.send_json(
                stream,
                200,
                &json!({"choices": [{"message": msg, "finish_reason": "stop"}],
                       "usage": {"prompt_tokens": 10, "completion_tokens": 5}}),
            );
            return;
        }
        let mut lines: Vec<String> = Vec::new();
        if !reason.is_empty() {
            for pc in pieces(&reason, 4) {
                lines.push(
                    json!({"choices": [{"delta": {"reasoning_content": pc}, "finish_reason": null}]})
                        .to_string(),
                );
            }
        }
        for pc in pieces(reply, 5) {
            lines.push(
                json!({"choices": [{"delta": {"content": pc}, "finish_reason": null}]}).to_string(),
            );
        }
        lines.push(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#.to_string());
        lines.push(
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#.to_string(),
        );
        lines.push("[DONE]".to_string());
        self.send_sse(stream, &lines);
    }

    fn ollama(&self, stream: &mut TcpStream, reply: &str, stream_flag: bool) {
        if !stream_flag {
            self.send_json(
                stream,
                200,
                &json!({"response": reply, "done": true, "prompt_eval_count": 9, "eval_count": 4}),
            );
            return;
        }
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n"
        );
        for pc in pieces(reply, 5) {
            if writeln!(stream, "{}", json!({"response": pc, "done": false})).is_err() {
                return;
            }
            let _ = stream.flush();
            self.pace(stream);
        }
        let _ = writeln!(
            stream,
            "{}",
            json!({"response": "", "done": true, "done_reason": "stop", "prompt_eval_count": 9, "eval_count": 4})
        );
        let _ = stream.flush();
    }
}

fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Small deterministic bag-of-topics vector used only by the live harness's
/// embedding mock. Known chat/lore topics share axes; unknown text falls into
/// one of the last four hash buckets so it stays orthogonal to those axes.
fn mock_embedding(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    let mut v = vec![0.0f32; 8];
    for (axis, word) in ["noodle", "rain", "sister", "dragon"].iter().enumerate() {
        if lower.contains(word) {
            v[axis] += 1.0;
        }
    }
    if v[..4].iter().all(|x| *x == 0.0) {
        let bucket = 4 + (fnv1a(&lower) as usize % 4);
        v[bucket] = 1.0;
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_unblocks_a_held_stream() {
        let mock = MockServer::start("llamacpp", 0);
        mock.set_hold(true);
        let body = r#"{"stream":true}"#;
        let req = format!(
            "POST /completion HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let port = mock.port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            stream.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = stream.read_to_string(&mut out);
            let _ = tx.send(out);
        });
        std::thread::sleep(Duration::from_millis(120));
        assert!(
            rx.try_recv().is_err(),
            "stream should still be held before release()"
        );
        mock.release();
        let out = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("released stream finished");
        assert!(
            out.contains("\"content\":\"Mock \"") && out.contains("eply."),
            "{out:?}"
        );
    }
}
