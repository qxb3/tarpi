//! Helpers shared by the OpenAI-compatible providers (`openai`,
//! `chatcompletion` and `openrouter`): SSE stream parsing, reply content and
//! reasoning extraction, error messages and model-list entries.

use super::{ModelEntry, Piece};
use crate::prompt::ChatMsg;
use serde_json::Value;

/// The result of reading one SSE line.
pub(crate) enum Sse {
    Skip,
    Done,
    Error(String),
    Json(Value),
}

/// Classify one SSE line: `data: <json>`, `[DONE]`, a bare JSON error, or a
/// keep-alive/comment/metadata line to skip.
pub(crate) fn parse_sse(line: &str) -> Sse {
    let payload = match line.strip_prefix("data:") {
        Some(p) => p.trim(),
        None => {
            if line.starts_with('{') {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    if let Some(e) = error_message(&v) {
                        return Sse::Error(e);
                    }
                }
            }
            return Sse::Skip;
        }
    };
    if payload.is_empty() {
        return Sse::Skip;
    }
    if payload == "[DONE]" {
        return Sse::Done;
    }
    let v: Value = match serde_json::from_str(payload) {
        Ok(v) => v,
        Err(_) => return Sse::Skip,
    };
    if let Some(e) = error_message(&v) {
        return Sse::Error(e);
    }
    Sse::Json(v)
}

/// The error message in an OpenAI-shaped error body: `{"object":"error",
/// "message":...}`, FastAPI's `{"detail":...}`, or the usual `error` field
/// (string or object with `message`).
pub(crate) fn error_message(body: &Value) -> Option<String> {
    if body.get("object").and_then(|o| o.as_str()) == Some("error") {
        if let Some(m) = body.get("message").and_then(|m| m.as_str()) {
            return Some(m.to_string());
        }
    }
    if let Some(d) = body.get("detail").and_then(|d| d.as_str()) {
        return Some(d.to_string());
    }
    match body.get("error")? {
        Value::Null | Value::Bool(false) => None,
        Value::String(s) => Some(s.clone()),
        e => Some(
            e.get("message")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| e.to_string()),
        ),
    }
}

/// The text of a reply `content`: a string, or the list of content parts
/// hosted APIs fronting Anthropic-style models answer with.
pub(crate) fn content_text(v: &Value) -> String {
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

/// The reasoning in one streamed delta or full message: a
/// `reasoning_content`/`reasoning` string, or thinking/reasoning content parts.
pub(crate) fn reasoning_of(container: &Value) -> String {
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
            let thought = part.get("thought").and_then(|v| v.as_bool()) == Some(true);
            if ty == "thinking" || ty == "reasoning" || thought {
                let before = out.len();
                match part.get("thinking") {
                    Some(Value::String(s)) => out.push_str(s),
                    Some(Value::Array(inner)) => {
                        // Mistral: {"type":"thinking","thinking":[{"type":"text","text":"..."}]}
                        for chunk in inner {
                            if let Some(s) = chunk
                                .get("text")
                                .or_else(|| chunk.get("thinking"))
                                .and_then(|v| v.as_str())
                            {
                                out.push_str(s);
                            }
                        }
                    }
                    _ => {}
                }
                if out.len() == before {
                    for key in ["text", "content", "reasoning"] {
                        if let Some(s) = part.get(key).and_then(|v| v.as_str()) {
                            out.push_str(s);
                            break;
                        }
                    }
                }
            }
        }
    }
    if !out.is_empty() {
        return out;
    }
    // OpenRouter / interleaved-thinking gateways: structured reasoning blocks
    // are a fallback only when no plain display string was present, so a
    // response carrying both does not render twice.
    if let Some(details) = container
        .get("reasoning_details")
        .and_then(|v| v.as_array())
    {
        for d in details {
            if let Some(s) = d
                .get("text")
                .or_else(|| d.get("summary"))
                .and_then(|v| v.as_str())
            {
                out.push_str(s);
            }
        }
    }
    out
}

/// The messages as an OpenAI server accepts them: no blank content, known
/// roles only, legal `name` values; an empty list becomes one minimal user
/// message so the request is still well-formed.
pub(crate) fn sendable_messages(messages: &[ChatMsg]) -> Vec<ChatMsg> {
    let mut out: Vec<ChatMsg> = Vec::new();
    for m in messages {
        let is_tool = m.role == "tool" || m.tool_call_id.is_some();
        let has_calls = !m.tool_calls.is_empty();
        if !is_tool && !has_calls && m.content.trim().is_empty() && m.attachments.is_empty() {
            continue;
        }
        let role = if is_tool {
            "tool".to_string()
        } else {
            match m.role.as_str() {
                "system" | "user" | "assistant" => m.role.clone(),
                _ => "user".to_string(),
            }
        };
        let name = m.name.clone().filter(|n| {
            !n.is_empty()
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        let content = if is_tool && m.content.trim().is_empty() {
            " ".to_string()
        } else {
            m.content.clone()
        };
        out.push(ChatMsg {
            role,
            content,
            name,
            tool_calls: m.tool_calls.clone(),
            tool_call_id: m.tool_call_id.clone(),
            tool_name: m.tool_name.clone(),
            tool_error: m.tool_error,
            attachments: m.attachments.clone(),
            local_media_trusted: m.local_media_trusted,
        });
    }
    if out.is_empty() {
        out.push(ChatMsg {
            role: "user".to_string(),
            content: " ".to_string(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        });
    }
    out
}

/// Full reply text from a text-completion response (`choices[0].text`).
pub(crate) fn completion_text(body: &Value) -> Option<String> {
    body.pointer("/choices/0/text")
        .and_then(|c| c.as_str())
        .map(|s| s.to_string())
}

/// Full reply text from a chat-completion response
/// (`choices[0].message.content`, string or content parts).
pub(crate) fn chat_completion_text(body: &Value) -> Option<String> {
    body.pointer("/choices/0/message/content").map(content_text)
}

/// Full reasoning from a chat-completion response.
pub(crate) fn chat_completion_reasoning(body: &Value) -> String {
    body.pointer("/choices/0/message")
        .map(reasoning_of)
        .unwrap_or_default()
}

/// The `[reason, text]` pieces of one chat stream delta, plus whether the
/// chunk carries a non-null finish reason.
pub(crate) fn chat_delta(delta: &Value, body: &Value) -> (Vec<Piece>, bool) {
    let mut pieces: Vec<Piece> = Vec::new();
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
    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for tc in calls {
            // Missing indices are handled by the accumulator: it starts a new
            // slot when a new id/name arrives instead of merging into 0.
            let index = tc.get("index").and_then(Value::as_u64).map(|i| i as usize);
            let id = tc
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let name = tc
                .pointer("/function/name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let arguments = tc
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .map(str::to_string);
            if id.is_some() || name.is_some() || arguments.is_some() {
                pieces.push(Piece::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                });
            }
        }
    } else if let Some(fc) = delta.get("function_call") {
        // Deprecated single function_call delta.
        let name = fc
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let arguments = fc
            .get("arguments")
            .and_then(Value::as_str)
            .map(str::to_string);
        if name.is_some() || arguments.is_some() {
            pieces.push(Piece::ToolCallDelta {
                index: Some(0),
                id: None,
                name,
                arguments,
            });
        }
    }
    let raw_finish = body.pointer("/choices/0/finish_reason");
    let finished = raw_finish.map(|r| !r.is_null()).unwrap_or(false);
    if let Some(f) = raw_finish.and_then(Value::as_str) {
        if let Some(reason) = super::truncation_reason_for(f) {
            pieces.push(Piece::Truncated(reason));
        }
    }
    (pieces, finished)
}

fn positive_count(v: &Value) -> Option<i64> {
    let n = match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (n > 0).then_some(n)
}

/// The context window a model-list entry declares, under the spellings
/// OpenAI-compatible servers use.
pub(crate) fn context_of(m: &Value) -> Option<i64> {
    for ptr in [
        "/context_length",
        "/max_model_len",
        "/max_context_length",
        "/context_window",
        "/context_size",
        "/max_sequence_length",
        "/max_context",
        "/top_provider/context_length",
        "/meta/n_ctx_train",
        "/meta/n_ctx",
        "/details/context_length",
        "/context_size",
        "/metadata/context_length",
        "/info/contextLength",
        "/model_spec/availableContextTokens",
        "/limits/max_context_length",
        "/dmr/context_window",
    ] {
        if let Some(n) = m.pointer(ptr).and_then(positive_count) {
            return Some(n);
        }
    }
    None
}

/// The maximum reply tokens a model-list entry declares, under the spellings
/// used by OpenAI-compatible, OpenRouter and other hosted model lists.
pub(crate) fn max_output_of(m: &Value) -> Option<i64> {
    for ptr in [
        "/max_output_tokens",
        "/max_completion_tokens",
        "/max_output_len",
        "/max_reply_tokens",
        "/max_new_tokens",
        "/top_provider/max_completion_tokens",
        "/top_provider/max_output_tokens",
        "/limits/max_output_tokens",
        "/limits/max_completion_tokens",
        "/capabilities/max_output_tokens",
        "/max_output_length",
        "/metadata/max_tokens",
        "/info/outputMax",
        "/model_spec/maxCompletionTokens",
        "/max_tokens",
        "/limits/max_tokens",
        "/capabilities/max_tokens",
    ] {
        if let Some(n) = m.pointer(ptr).and_then(positive_count) {
            return Some(n);
        }
    }
    None
}

/// Model-list entries shared by the OpenAI-shaped providers. `accept` filters
/// entries (e.g. image-only models); `context` reads the context length in
/// the provider's spelling; `price` formats an optional price label.
pub(crate) fn model_entries(
    body: &Value,
    accept: impl Fn(&Value) -> bool,
    context: impl Fn(&Value) -> Option<i64>,
    price: impl Fn(&Value) -> String,
) -> Vec<ModelEntry> {
    // Most OpenAI-compatible lists wrap entries in `data`; a few (Together's
    // `/v1/models`) return the array directly.
    let Some(list) = body
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| body.as_array())
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?.trim();
            if id.is_empty() || !accept(m) {
                return None;
            }
            Some(ModelEntry {
                id: id.to_string(),
                name: m
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                context: context(m).filter(|n| *n > 0),
                max_output: max_output_of(m),
                price: price(m),
                efforts: super::efforts_of(m),
                reasoning: super::reasoning_of_entry(m),
            })
        })
        .collect()
}
