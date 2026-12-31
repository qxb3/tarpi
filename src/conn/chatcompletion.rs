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
pub struct Chat;

impl Provider for Chat {
    fn kind(&self) -> &'static str {
        "chat"
    }

    fn label(&self) -> &'static str {
        "Generic chat completion"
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
        defs.push(OpenAi::vision_param());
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

    fn supports_image_input(&self, params: &Map<String, Value>) -> bool {
        params
            .get("vision")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Unused: `build_chat_body` is what sends a generation. It is kept so a
    /// call with no messages still asks the backend something sensible.
    fn build_body(&self, params: &Map<String, Value>, prompt: &str, stop: &[String]) -> Value {
        let messages = [ChatMsg {
            role: "user".to_string(),
            content: prompt.to_string(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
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
        OpenAi.body_with(
            params,
            "messages",
            json!(super::openai_compat::sendable_messages(messages)),
            stop,
        )
    }

    fn parse_stream_line(&self, line: &str) -> Piece {
        use super::openai_compat::{chat_delta, parse_sse, Sse};
        match parse_sse(line) {
            Sse::Skip => Piece::Skip,
            Sse::Done => Piece::Done,
            Sse::Error(e) => Piece::Error(e),
            Sse::Json(v) => {
                let delta = v.pointer("/choices/0/delta");
                let text = delta
                    .and_then(|d| d.pointer("/content"))
                    .map(super::openai_compat::content_text)
                    .unwrap_or_default();
                if !text.is_empty() {
                    return Piece::Text(text);
                }
                let (pieces, finished) = chat_delta(delta.unwrap_or(&Value::Null), &v);
                if let Some(Piece::Truncated(r)) = pieces
                    .into_iter()
                    .find(|p| matches!(p, Piece::Truncated(_)))
                {
                    return Piece::Truncated(r);
                }
                if finished {
                    Piece::Done
                } else {
                    Piece::Skip
                }
            }
        }
    }

    fn parse_stream_line_pieces(&self, line: &str) -> Vec<Piece> {
        use super::openai_compat::{chat_delta, parse_sse, Sse};
        match parse_sse(line) {
            Sse::Skip => vec![Piece::Skip],
            Sse::Done => vec![Piece::Done],
            Sse::Error(e) => vec![Piece::Error(e)],
            Sse::Json(v) => {
                let mut pieces = Vec::new();
                let (p, finished) =
                    chat_delta(v.pointer("/choices/0/delta").unwrap_or(&Value::Null), &v);
                pieces.extend(p);
                if finished {
                    pieces.push(Piece::Done);
                }
                if pieces.is_empty() {
                    pieces.push(Piece::Skip);
                }
                pieces
            }
        }
    }

    fn parse_reason_full(&self, body: &Value) -> String {
        super::openai_compat::chat_completion_reasoning(body)
    }

    fn parse_full(&self, body: &Value) -> Option<String> {
        super::openai_compat::chat_completion_text(body)
    }

    fn error_in(&self, body: &Value) -> Option<String> {
        super::openai_compat::error_message(body)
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
        super::openai_compat::model_entries(
            body,
            |_| true,
            super::openai_compat::context_of,
            |_| String::new(),
        )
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
                content: "You are Tarpi.".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            },
            ChatMsg {
                role: "user".into(),
                content: "Hi".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            },
        ]
    }

    #[test]
    fn the_body_carries_the_messages_and_the_standard_samplers() {
        let b = Chat.build_chat_body(&defaults(), &messages(), &["\nBob:".to_string()]);
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][0]["content"], "You are Tarpi.");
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

        // merged: extra_fields_cannot_flip_the_stream_for_a_chat_request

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
    fn vision_capability_is_opt_in_for_chat_connections() {
        let mut c = crate::conn::Connection::new("chat", "c").unwrap();
        assert!(!c.supports_image_input());
        assert!(!Chat.supports_image_input(&c.resolved()));
        c.set("vision", json!(true));
        assert!(c.supports_image_input());
        assert!(Chat.supports_image_input(&c.resolved()));
        c.set("vision", json!(false));
        assert!(!c.supports_image_input());
        // Text-completion kinds never carry image content parts.
        let l = crate::conn::Connection::new("llamacpp_server", "l").unwrap();
        assert!(!l.supports_image_input());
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
            {"id": "llama-3.1", "context_length": 131072, "max_output_tokens": 16384},
            {"id": "qwen2", "max_model_len": 32768, "top_provider": {"max_completion_tokens": 8192}},
            {"name": "no id"},
            {"id": "  "},
            {"id": "named", "name": "Named Model"}
        ]});
        let l = Chat.parse_models(&body);
        let ids: Vec<&str> = l.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["llama-3.1", "qwen2", "named"]);
        assert_eq!(l[0].context, Some(131072));
        assert_eq!(l[0].max_output, Some(16384));
        assert_eq!(l[1].context, Some(32768));
        assert_eq!(l[1].max_output, Some(8192));
        assert_eq!(l[2].name, "Named Model");
        assert!(Chat.parse_models(&json!({"nope": []})).is_empty());

        // merged: it_is_a_chat_kind_on_the_chat_route

        assert!(Chat.uses_chat_messages());
        assert_eq!(Chat.generate_path(), "/v1/chat/completions");
        assert_eq!(Chat.textgen_type(), crate::textgen::CHAT_TYPE);
        // The settings are the OpenAI-compatible ones, plus the
        // reasoning-effort selector (Chat/OpenRouter only).
        assert_eq!(Chat.params().len(), OpenAi.params().len() + 2);
        assert!(Chat.params().iter().any(|d| d.key == "reasoning_effort"));
        assert!(!OpenAi.params().iter().any(|d| d.key == "reasoning_effort"));
        assert_eq!(Chat.presets().len(), OpenAi.presets().len());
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
        assert_eq!(
            mk(Some("high")).body["reasoning_effort"],
            serde_json::json!("high")
        );
        assert!(
            mk(None).body.get("reasoning_effort").is_none(),
            "unset sends no field"
        );
        assert_eq!(
            mk(Some("off")).body["reasoning_effort"],
            serde_json::json!("off"),
            "a literal off is sent as-is (models declaring it disable thinking)"
        );
    }

    #[test]
    fn effort_levels_come_only_from_api_model_metadata() {
        use super::super::{efforts_for_model, ModelEntry};
        // Declared API levels win; there are no hardcoded family guesses.
        let declared = ModelEntry {
            id: "x".into(),
            efforts: vec!["low".into(), "high".into()],
            ..Default::default()
        };
        assert_eq!(efforts_for_model("gpt-5", Some(&declared)), ["low", "high"]);
        for model in [
            "openai/gpt-5",
            "openai/gpt-5.1-chat",
            "anthropic/claude-sonnet-4",
            "qwen4-35b-a3b-abliterated",
            "openai/o3-mini",
            "some/local-model",
        ] {
            assert!(
                efforts_for_model(model, None).is_empty(),
                "{model} must not get guessed levels without API metadata"
            );
        }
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
        // `reasoning` enables it; with no declared levels it still offers
        // no guessed ladder (manual typing only).
        let body = json!({"data": [
            {"id": "r1", "supported_parameters": ["temperature", "reasoning"]},
            {"id": "plain", "supported_parameters": ["temperature", "top_p"]}
        ]});
        let l = Chat.parse_models(&body);
        assert_eq!(l[0].reasoning, Some(true));
        assert_eq!(l[1].reasoning, Some(false));
        assert!(
            efforts_for_model("r1", Some(&l[0])).is_empty(),
            "reasoning declared but no levels: manual typing only"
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

        // merged: a_whole_reply_is_read_from_the_message

        let v = json!({"choices": [{"message": {"role": "assistant", "content": "Hello there"}}]});
        assert_eq!(Chat.parse_full(&v).as_deref(), Some("Hello there"));
        assert_eq!(Chat.parse_full(&json!({"choices": [{"text": "no"}]})), None);
    }

    #[test]
    fn unusable_messages_are_sanitized_not_sent() {
        let bad = vec![
            ChatMsg {
                role: "narrator".into(),
                content: "once upon a time".into(),
                name: Some("Mary Jane".into()),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            },
            ChatMsg {
                role: "user".into(),
                content: "   ".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            },
            ChatMsg {
                role: "assistant".into(),
                content: "hi".into(),
                name: Some("so_fia-2".into()),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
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
                    crate::gen::GenEvent::ToolCall(_) => {}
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
        assert!(request.contains("You are Tarpi."), "{}", request);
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
        assert!(pieces
            .iter()
            .any(|p| matches!(p, Piece::Reason(r) if r == "deep")));
        assert!(pieces
            .iter()
            .any(|p| matches!(p, Piece::Text(t) if t == "hi")));
        // A final delta carrying text and finish_reason still emits Done.
        let pieces = Chat.parse_stream_line_pieces(
            "data: {\"choices\":[{\"delta\":{\"content\":\"last\"},\"finish_reason\":\"stop\"}]}",
        );
        assert!(matches!(&pieces[0], Piece::Text(t) if t == "last"));
        assert!(matches!(pieces.last(), Some(Piece::Done)));
        // A finish_reason-only chunk still reports truncation without a delta.
        let pieces =
            Chat.parse_stream_line_pieces("data: {\"choices\":[{\"finish_reason\":\"length\"}]}");
        assert!(matches!(
            pieces.first(),
            Some(Piece::Truncated(r)) if r == "length"
        ));
        assert!(matches!(pieces.last(), Some(Piece::Done)));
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
