//! Any server that speaks the OpenAI *chat completions* API: `POST
//! /v1/chat/completions`, with `GET /v1/models` to see whether it is up.
//!
//! Unlike the other kinds, nothing is sent as one text `prompt`: tarpi builds
//! the chat as `messages` (a system message with the story string, the example
//! dialogue as turns, then the history with its roles), and the server writes
//! the model's own chat template around them. That is the way to reach a model
//! that is only offered as a chat model.
//!
//! The settings are the OpenAI-compatible ones (see `openai.rs`), and the
//! token counts come from the `usage` object of the reply.

use super::openai::OpenAi;
use super::{Info, ModelEntry, ModelSource, ParamDef, Piece, Preset, Provider};
use crate::prompt::ChatMsg;
use serde_json::{json, Map, Value};

/// The messages as a server accepts them: no blank content (strict servers
/// refuse an empty `content`, and an empty `messages` list outright), a role
/// it knows, and a `name` inside the character set the OpenAI API allows
/// (`A-Za-z0-9_-`; a speaker called "Mary Jane" would be refused with hers).
/// Anything unusable degrades to a plain user message rather than failing
/// the whole request; if nothing usable is left, one minimal user message
/// keeps the request well-formed.
fn sendable(messages: &[ChatMsg]) -> Vec<ChatMsg> {
    let mut out: Vec<ChatMsg> = messages
        .iter()
        .filter(|m| !m.content.trim().is_empty())
        .map(|m| {
            let role = match m.role.as_str() {
                "system" | "user" | "assistant" => m.role.clone(),
                _ => "user".to_string(),
            };
            let name = m.name.clone().filter(|n| {
                !n.is_empty()
                    && n.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            });
            ChatMsg {
                role,
                content: m.content.clone(),
                name,
            }
        })
        .collect();
    if out.is_empty() {
        out.push(ChatMsg {
            role: "user".to_string(),
            content: " ".to_string(),
            name: None,
        });
    }
    out
}

/// The text of a reply `content`: a plain string, or the list of content
/// parts some servers (and hosted APIs fronting Anthropic-style models)
/// answer with, `[{"type": "text", "text": "..."}]`. Anything else (a
/// refusal, an image part) contributes nothing.
fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p.get("type").and_then(|t| t.as_str()) {
                Some("text") | Some("output_text") | None => p
                    .get("text")
                    .and_then(|t| t.as_str())
                    .or_else(|| p.get("content").and_then(|c| c.as_str())),
                _ => None,
            })
            .collect(),
        _ => String::new(),
    }
}

/// The reasoning in one streamed delta: a `reasoning_content`/`reasoning`
/// string field, or `thinking`/`reasoning` content parts.
fn reasoning_of(container: &Value) -> String {
    for key in ["reasoning_content", "reasoning"] {
        if let Some(s) = container.get(key).and_then(|v| v.as_str()) {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    let mut out = String::new();
    if let Some(parts) = container.get("content").and_then(|c| c.as_array()) {
        for part in parts {
            let ty = part.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if ty == "thinking" || ty == "reasoning" {
                for key in ["thinking", "text", "content", "reasoning"] {
                    if let Some(s) = part.get(key).and_then(|v| v.as_str()) {
                        out.push_str(s);
                        break;
                    }
                }
            }
        }
    }
    out
}

pub struct Chat;

impl Provider for Chat {
    fn kind(&self) -> &'static str {
        "chat"
    }

    fn label(&self) -> &'static str {
        "Chat completions"
    }

    fn default_url(&self) -> &'static str {
        "http://127.0.0.1:8000"
    }

    /// SillyTavern's name for the chat-completion API type.
    fn textgen_type(&self) -> &'static str {
        crate::textgen::CHAT_TYPE
    }

    // The samplers and their defaults are the OpenAI-compatible ones,
    // except `model`: here it is just **Model**, picked from the server's
    // own list (see `model_source`).
    fn params(&self) -> Vec<ParamDef> {
        let mut defs: Vec<ParamDef> = OpenAi.params()
            .into_iter()
            .map(|d| {
                if d.key == "model" {
                    ParamDef {
                        label: "Model",
                        help: "Press Enter to pick from the server's model list (type to filter). Sent as `model` with every request; empty = not sent. A server with no list still takes a typed name.",
                        ..d
                    }
                } else {
                    d
                }
            })
            .collect();
        if let Some(i) = defs.iter().position(|d| d.key == "model") {
            defs.insert(i + 1, OpenAi::reasoning_effort_param());
        }
        defs
    }

    fn presets(&self) -> Vec<Preset> {
        OpenAi.presets()
    }

    fn limits(&self, params: &Map<String, Value>) -> (i64, i64) {
        OpenAi.limits(params)
    }

    fn streaming(&self, params: &Map<String, Value>) -> bool {
        OpenAi.streaming(params)
    }

    fn tokenizes(&self, params: &Map<String, Value>) -> bool {
        OpenAi.tokenizes(params)
    }

    fn validate_text(&self, key: &str, text: &str) -> Result<(), String> {
        OpenAi.validate_text(key, text)
    }

    fn generate_path(&self) -> &'static str {
        "/v1/chat/completions"
    }

    /// Whether a generation is sent as `messages`.
    fn uses_chat_messages(&self) -> bool {
        true
    }

    /// Unused: `build_chat_body` is what sends a generation. It is kept so a
    /// call with no messages still asks the backend something sensible.
    fn build_body(&self, params: &Map<String, Value>, prompt: &str, stop: &[String]) -> Value {
        let messages = [ChatMsg {
            role: "user".to_string(),
            content: prompt.to_string(),
            name: None,
        }];
        self.build_chat_body(params, &messages, stop)
    }

    fn build_chat_body(
        &self,
        params: &Map<String, Value>,
        messages: &[ChatMsg],
        stop: &[String],
    ) -> Value {
        // The OpenAI-compatible samplers and merging, with the messages in
        // the payload field (and protected from *Extra request fields*).
        OpenAi.body_with(params, "messages", json!(sendable(messages)), stop)
    }

    fn parse_stream_line(&self, line: &str) -> Piece {
        let payload = match line.strip_prefix("data:") {
            Some(p) => p.trim(),
            // Not an SSE data line: only a bare JSON error is of interest.
            None => {
                if line.starts_with('{') {
                    if let Ok(v) = serde_json::from_str::<Value>(line) {
                        if let Some(e) = self.error_in(&v) {
                            return Piece::Error(e);
                        }
                    }
                }
                return Piece::Skip;
            }
        };
        if payload.is_empty() {
            return Piece::Skip;
        }
        if payload == "[DONE]" {
            return Piece::Done;
        }
        let v: Value = match serde_json::from_str(payload) {
            Ok(v) => v,
            Err(_) => return Piece::Skip,
        };
        if let Some(e) = self.error_in(&v) {
            return Piece::Error(e);
        }
        let text = v
            .pointer("/choices/0/delta/content")
            .map(content_text)
            .unwrap_or_default();
        let text = text.as_str();
        if !text.is_empty() {
            return Piece::Text(text.to_string());
        }
        // The last chunk: no more text, a reason for stopping.
        let finished = v
            .pointer("/choices/0/finish_reason")
            .map(|r| !r.is_null())
            .unwrap_or(false);
        if finished {
            return Piece::Done;
        }
        Piece::Skip
    }

    fn parse_stream_line_pieces(&self, line: &str) -> Vec<Piece> {
        let payload = match line.strip_prefix("data:") {
            Some(p) => p.trim(),
            None => {
                if line.starts_with('{') {
                    if let Ok(v) = serde_json::from_str::<Value>(line) {
                        if let Some(e) = self.error_in(&v) {
                            return vec![Piece::Error(e)];
                        }
                    }
                }
                return vec![Piece::Skip];
            }
        };
        if payload.is_empty() {
            return vec![Piece::Skip];
        }
        if payload == "[DONE]" {
            return vec![Piece::Done];
        }
        let v: Value = match serde_json::from_str(payload) {
            Ok(v) => v,
            Err(_) => return vec![Piece::Skip],
        };
        if let Some(e) = self.error_in(&v) {
            return vec![Piece::Error(e)];
        }
        let mut pieces: Vec<Piece> = Vec::new();
        if let Some(delta) = v.pointer("/choices/0/delta") {
            let reason = reasoning_of(delta);
            if !reason.is_empty() {
                pieces.push(Piece::Reason(reason));
            }
            let text = delta
                .pointer("/content")
                .map(content_text)
                .unwrap_or_default();
            if !text.is_empty() {
                pieces.push(Piece::Text(text));
            }
        }
        let finished = v
            .pointer("/choices/0/finish_reason")
            .map(|r| !r.is_null())
            .unwrap_or(false);
        if finished && pieces.is_empty() {
            pieces.push(Piece::Done);
        }
        if pieces.is_empty() {
            pieces.push(Piece::Skip);
        }
        pieces
    }

    fn parse_reason_full(&self, body: &Value) -> String {
        body.pointer("/choices/0/message")
            .map(reasoning_of)
            .unwrap_or_default()
    }

    fn parse_full(&self, body: &Value) -> Option<String> {
        body.pointer("/choices/0/message/content").map(content_text)
    }

    fn error_in(&self, body: &Value) -> Option<String> {
        OpenAi.error_in(body)
    }

    fn model_source(&self) -> Option<ModelSource> {
        // Most chat-completions servers list their models at `GET
        // /v1/models` (the same route the test uses). Hosted ones want
        // the key sent along; `authed` adds it only when one is set, so
        // a keyless local server is unaffected.
        Some(ModelSource {
            param: "model",
            path: "/v1/models",
            needs_key: true,
        })
    }

    fn parse_models(&self, body: &Value) -> Vec<ModelEntry> {
        let Some(list) = body.get("data").and_then(|d| d.as_array()) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.trim();
                if id.is_empty() {
                    return None;
                }
                // OpenAI-style lists carry `context_length`; vLLM spells
                // it `max_model_len`.
                let context = m
                    .get("context_length")
                    .and_then(|n| n.as_f64())
                    .or_else(|| m.get("max_model_len").and_then(|n| n.as_f64()))
                    .map(|n| n as i64)
                    .filter(|n| *n > 0);
                Some(ModelEntry {
                    id: id.to_string(),
                    name: m
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    context,
                    price: String::new(),
                    efforts: super::efforts_of(m),
                    reasoning: super::reasoning_of_entry(m),
                })
            })
            .collect()
    }

    fn info_paths(&self) -> &'static [&'static str] {
        &["/v1/models", "/health"]
    }

    fn parse_info(&self, body: &Value, params: &Map<String, Value>) -> Info {
        OpenAi.parse_info(body, params)
    }

    fn tokenize_request(&self, text: &str) -> (&'static str, Value) {
        OpenAi.tokenize_request(text)
    }

    fn parse_token_count(&self, body: &Value) -> Option<usize> {
        OpenAi.parse_token_count(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Map<String, Value> {
        Map::new()
    }

    fn messages() -> Vec<ChatMsg> {
        vec![
            ChatMsg {
                role: "system".into(),
                content: "You are Sofia.".into(),
                name: None,
            },
            ChatMsg {
                role: "user".into(),
                content: "Hi".into(),
                name: None,
            },
        ]
    }

    #[test]
    fn the_body_carries_the_messages_and_the_standard_samplers() {
        let b = Chat.build_chat_body(&defaults(), &messages(), &["\nBob:".to_string()]);
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][0]["content"], "You are Sofia.");
        assert_eq!(b["messages"][1]["role"], "user");
        assert_eq!(b["max_tokens"], 350);
        assert_eq!(b["stream"], true);
        assert_eq!(b["stream_options"], json!({"include_usage": true}));
        assert_eq!(b["temperature"], 0.8);
        assert_eq!(b["stop"], json!(["\nBob:"]));
        assert!(b.get("prompt").is_none());
        for k in ["model", "top_k", "min_p", "seed"] {
            assert!(b.get(k).is_none(), "{} should not be sent", k);
        }
    }

    #[test]
    fn extra_fields_win_but_cannot_replace_the_messages() {
        let mut p = Map::new();
        p.insert("model".into(), json!("  llama-3.1 "));
        p.insert(
            "extra_body".into(),
            json!("{\"messages\": [], \"top_a\": 0.1, \"temperature\": 2.0}"),
        );
        let b = Chat.build_chat_body(&p, &messages(), &[]);
        assert_eq!(b["model"], "llama-3.1");
        assert_eq!(b["top_a"], 0.1);
        assert_eq!(b["temperature"], 2.0);
        assert_eq!(b["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn stream_deltas_and_the_finished_chunk() {
        let c = Chat;
        assert!(matches!(
            c.parse_stream_line(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"},\"finish_reason\":null}]}"
            ),
            Piece::Text(t) if t == "Hi"
        ));
        assert!(matches!(
            c.parse_stream_line("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}"),
            Piece::Done
        ));
        // a usage-only chunk has no choices
        assert!(matches!(
            c.parse_stream_line("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5}}"),
            Piece::Skip
        ));
        assert!(matches!(c.parse_stream_line("data: [DONE]"), Piece::Done));
        assert!(matches!(
            c.parse_stream_line("data: {\"error\":{\"message\":\"boom\"}}"),
            Piece::Error(e) if e == "boom"
        ));
        assert!(matches!(c.parse_stream_line(": keep-alive"), Piece::Skip));
    }

    #[test]
    fn a_whole_reply_is_read_from_the_message() {
        let v = json!({"choices": [{"message": {"role": "assistant", "content": "Hello there"}}]});
        assert_eq!(Chat.parse_full(&v).as_deref(), Some("Hello there"));
        assert_eq!(Chat.parse_full(&json!({"choices": [{"text": "no"}]})), None);
    }

    #[test]
    fn it_is_a_chat_kind_on_the_chat_route() {
        assert!(Chat.uses_chat_messages());
        assert_eq!(Chat.generate_path(), "/v1/chat/completions");
        assert_eq!(Chat.textgen_type(), crate::textgen::CHAT_TYPE);
        // The settings are the OpenAI-compatible ones, plus the
        // reasoning-effort selector (Chat/OpenRouter only).
        assert_eq!(Chat.params().len(), OpenAi.params().len() + 1);
        assert!(Chat.params().iter().any(|d| d.key == "reasoning_effort"));
        assert!(!OpenAi.params().iter().any(|d| d.key == "reasoning_effort"));
        assert_eq!(Chat.presets().len(), OpenAi.presets().len());
    }

    #[test]
    fn model_is_just_model_with_a_server_list() {
        // The /api row is `Model` (not `Model name`), and Enter on it
        // opens the filterable picker over `GET /v1/models`.
        let d = Chat
            .params()
            .into_iter()
            .find(|d| d.key == "model")
            .expect("a model setting");
        assert_eq!(d.label, "Model");
        let src = Chat.model_source().expect("a model list source");
        assert_eq!(src.param, "model");
        assert_eq!(src.path, "/v1/models");
        // OpenAI spelling, vLLM spelling, and entries without an id.
        let body = json!({"data": [
            {"id": "llama-3.1", "context_length": 131072},
            {"id": "qwen2", "max_model_len": 32768},
            {"name": "no id"},
            {"id": "  "},
            {"id": "named", "name": "Named Model"}
        ]});
        let l = Chat.parse_models(&body);
        let ids: Vec<&str> = l.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["llama-3.1", "qwen2", "named"]);
        assert_eq!(l[0].context, Some(131072));
        assert_eq!(l[1].context, Some(32768));
        assert_eq!(l[2].name, "Named Model");
        assert!(Chat.parse_models(&json!({"nope": []})).is_empty());
    }

    #[test]
    fn reasoning_effort_reaches_the_wire_body() {
        use super::super::Connection;
        let mk = |effort: Option<&str>| {
            let mut c = Connection::new("chat", "x").unwrap();
            c.url = "http://127.0.0.1:9".to_string();
            c.set("model", serde_json::json!("some-model"));
            if let Some(e) = effort {
                c.set("reasoning_effort", serde_json::json!(e));
            }
            super::super::build_request(&c, "hi", &[], &[]).unwrap()
        };
        assert_eq!(mk(Some("high")).body["reasoning_effort"], serde_json::json!("high"));
        assert!(mk(None).body.get("reasoning_effort").is_none(), "unset sends no field");
        assert_eq!(
            mk(Some("off")).body["reasoning_effort"],
            serde_json::json!("off"),
            "a literal off is sent as-is (models declaring it disable thinking)"
        );
    }

    #[test]
    fn effort_levels_follow_the_model() {
        use super::super::{efforts_for_model, ModelEntry};
        // Declared levels win over heuristics.
        let declared = ModelEntry {
            id: "x".into(),
            efforts: vec!["low".into(), "high".into()],
            ..Default::default()
        };
        assert_eq!(
            efforts_for_model("gpt-5", Some(&declared)),
            ["low", "high"]
        );
        // Known families by id.
        assert_eq!(
            efforts_for_model("openai/gpt-5", None),
            ["minimal", "low", "medium", "high"]
        );
        assert_eq!(
            efforts_for_model("openai/gpt-5.1-chat", None),
            ["none", "minimal", "low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            efforts_for_model("anthropic/claude-sonnet-4", None),
            ["low", "medium", "high", "max"]
        );
        // Unknown models offer no guessed levels (manual typing in
        // /api covers them); the o-series keeps its documented three.
        assert!(
            efforts_for_model("some/local-model", None).is_empty(),
            "an unknown model gets no offered levels"
        );
        assert_eq!(
            efforts_for_model("openai/o3-mini", None),
            ["low", "medium", "high"]
        );
        // The list parsers pick up declared levels where servers spell them.
        let body = json!({"data": [
            {"id": "a", "reasoning_efforts": ["Low", "HIGH", "low"]},
            {"id": "b", "reasoning": {"efforts": ["minimal", "low"]}},
            {"id": "c", "capabilities": {"reasoning_efforts": ["Max"]}},
            {"id": "d", "thinking_levels": [{"effort": "low"}, {"name": "high"}, {"level": "max"}]}
        ]});
        let l = Chat.parse_models(&body);
        assert_eq!(l[0].efforts, ["low", "high"]);
        assert_eq!(l[1].efforts, ["minimal", "low"]);
        assert_eq!(l[2].efforts, ["max"]);
        assert_eq!(l[3].efforts, ["low", "high", "max"]);
        // Fetched `supported_parameters` gates the selector: naming
        // `reasoning` enables it (levels by id heuristic when none are
        // declared), omitting it means the model takes no effort at all.
        let body = json!({"data": [
            {"id": "r1", "supported_parameters": ["temperature", "reasoning"]},
            {"id": "plain", "supported_parameters": ["temperature", "top_p"]}
        ]});
        let l = Chat.parse_models(&body);
        assert_eq!(l[0].reasoning, Some(true));
        assert_eq!(l[1].reasoning, Some(false));
        assert!(
            efforts_for_model("r1", Some(&l[0])).is_empty(),
            "reasoning declared but no levels and no known family: manual typing only"
        );
        assert!(
            efforts_for_model("plain", Some(&l[1])).is_empty(),
            "a model whose fetched entry names no reasoning takes no effort"
        );
    }

    #[test]
    fn content_parts_are_read_from_a_reply_and_from_a_stream() {
        // Hosted servers fronting Anthropic-style models answer with a list
        // of parts instead of one string.
        let v = json!({"choices": [{"message": {"role": "assistant", "content": [
            {"type": "text", "text": "Hello "},
            {"type": "text", "text": "there"},
            {"type": "refusal", "refusal": "no"}
        ]}}]});
        assert_eq!(Chat.parse_full(&v).as_deref(), Some("Hello there"));
        assert!(matches!(
            Chat.parse_stream_line(
                "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]},\"finish_reason\":null}]}"
            ),
            Piece::Text(t) if t == "Hi"
        ));
    }

    #[test]
    fn unusable_messages_are_sanitized_not_sent() {
        let bad = vec![
            ChatMsg {
                role: "narrator".into(),
                content: "once upon a time".into(),
                name: Some("Mary Jane".into()),
            },
            ChatMsg {
                role: "user".into(),
                content: "   ".into(),
                name: None,
            },
            ChatMsg {
                role: "assistant".into(),
                content: "hi".into(),
                name: Some("so_fia-2".into()),
            },
        ];
        let b = Chat.build_chat_body(&defaults(), &bad, &[]);
        let ms = b["messages"].as_array().unwrap();
        assert_eq!(ms.len(), 2, "the blank message is dropped: {}", b);
        // An unknown role becomes user, and a name with a space is dropped
        // (the OpenAI API refuses it); a legal name is kept.
        assert_eq!(ms[0]["role"], "user");
        assert!(ms[0].get("name").is_none());
        assert_eq!(ms[1]["name"], "so_fia-2");
        // Nothing usable at all still sends one well-formed message.
        let b = Chat.build_chat_body(&defaults(), &[], &[]);
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["messages"][0]["role"], "user");
        assert!(!b["messages"][0]["content"].as_str().unwrap().is_empty());
    }

    #[test]
    fn extra_fields_cannot_flip_the_stream_for_a_chat_request() {
        let mut p = Map::new();
        p.insert(
            "extra_body".into(),
            json!("{\"stream\": false, \"max_completion_tokens\": 9}"),
        );
        let b = Chat.build_chat_body(&p, &messages(), &[]);
        assert_eq!(b["stream"], true);
        assert_eq!(b["max_completion_tokens"], 9);
        assert!(b.get("max_tokens").is_none());
    }

    /// The whole streaming path (`conn::run`) against a local server that
    /// answers like a chat-completions backend: deltas, a finish chunk, the
    /// usage-only chunk, then `[DONE]`.
    #[tokio::test]
    async fn a_streamed_reply_arrives_as_text_usage_and_done() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read the request headers and body (by Content-Length).
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            let want = loop {
                let n = sock.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break 0;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_lowercase();
                if let Some(pos) = text.find("\r\n\r\n") {
                    let len: usize = text[..pos]
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break pos + 4 + len;
                    }
                }
            };
            let request = String::from_utf8_lossy(&buf[..want]).to_string();
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"there\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":2,\"total_tokens\":11}}\n\n",
                "data: [DONE]\n\n",
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            request
        };

        let mut c = super::super::Connection::new("chat", "t").unwrap();
        c.url = format!("http://127.0.0.1:{}", port);
        let req = super::super::build_request(&c, "", &messages(), &[]).unwrap();
        assert!(req.stream);
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let http = super::super::build_client().unwrap();
        let client = async move {
            super::super::run(req, 7, tx, http, None).await;

            let mut text = String::new();
            let mut usage = None;
            let mut done = false;
            while let Ok(Some((id, ev))) =
                tokio::time::timeout(Duration::from_secs(10), rx.recv()).await
            {
                assert_eq!(id, 7);
                match ev {
                    crate::gen::GenEvent::Chunk(t, _) => text.push_str(&t),
                    crate::gen::GenEvent::Reason(_) => {}
                    crate::gen::GenEvent::Usage(u) => {
                        usage = Some((u.prompt_tokens, u.completion_tokens))
                    }
                    crate::gen::GenEvent::Done => {
                        done = true;
                        break;
                    }
                    crate::gen::GenEvent::Error(e) => panic!("generation failed: {}", e),
                }
            }
            (text, usage, done)
        };
        let (request, (text, usage, done)) = tokio::join!(server, client);
        assert!(done, "stream never finished; text so far: {:?}", text);
        assert_eq!(text, "Hello there");
        assert_eq!(usage, Some((9, 2)));

        assert!(
            request.starts_with("POST /v1/chat/completions"),
            "{}",
            request
        );
        assert!(request.contains("\"messages\""), "{}", request);
        assert!(request.contains("You are Sofia."), "{}", request);
        assert!(request.contains("\"stream_options\""), "{}", request);
    }

    #[test]
    fn reasoning_deltas_and_thinking_parts_become_reason_pieces() {
        let pieces = Chat.parse_stream_line_pieces(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm \",\"content\":\"\"},\"finish_reason\":null}]}",
        );
        assert!(matches!(pieces.first(), Some(Piece::Reason(r)) if r == "hmm "));
        // Reasoning and content in one delta both survive.
        let pieces = Chat.parse_stream_line_pieces(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"think\",\"content\":\"say\"},\"finish_reason\":null}]}",
        );
        assert_eq!(pieces.len(), 2);
        assert!(matches!(&pieces[0], Piece::Reason(r) if r == "think"));
        assert!(matches!(&pieces[1], Piece::Text(t) if t == "say"));
        // Thinking content parts.
        let pieces = Chat.parse_stream_line_pieces(
            "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"thinking\",\"thinking\":\"deep\"},{\"type\":\"text\",\"text\":\"hi\"}]},\"finish_reason\":null}]}",
        );
        assert!(pieces.iter().any(|p| matches!(p, Piece::Reason(r) if r == "deep")));
        assert!(pieces.iter().any(|p| matches!(p, Piece::Text(t) if t == "hi")));
        // A whole reply's reasoning.
        let v = json!({"choices":[{"message":{"content":"hi","reasoning_content":"because"}}]});
        assert_eq!(Chat.parse_reason_full(&v), "because");
        assert_eq!(Chat.parse_full(&v), Some("hi".to_string()));
    }

    #[test]
    fn a_summary_gets_its_own_reply_length() {
        let c = super::super::Connection::new("chat", "x").unwrap();
        let s = super::super::for_summary(&c, 777);
        assert_eq!(s.params["max_tokens"], 777);
        let b = Chat.build_chat_body(&s.resolved(), &messages(), &[]);
        assert_eq!(b["max_tokens"], 777);
        assert_eq!(b["temperature"], 0.5);
    }
}
