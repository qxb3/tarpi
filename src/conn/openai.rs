//! Any server that speaks the OpenAI *text completions* API: `POST
//! /v1/completions`, with `GET /v1/models` to see whether it is up. vLLM,
//! LM Studio, KoboldCpp, TabbyAPI, text-generation-webui, llama.cpp's
//! `/v1` routes, OpenRouter and the like all answer it.
//!
//! tarpi builds the whole prompt itself (context template, instruct template,
//! examples, history), so it is sent as one text `prompt`, not as chat
//! `messages`: the chat completions endpoint is not used here (see
//! `chatcompletion.rs` for a model that is only offered there).
//!
//! The standard settings (temperature, top P, penalties, ...) are always
//! sent. The ones only some servers know (top K, min P, typical P, the
//! repetition penalty, seed, ignore EOS) are left out while they hold their
//! "off" value, so a strict server never sees a field it would refuse. Anything
//! else a server takes can be added with *Extra request fields*.

use super::{
    configured_model, int_setting, json_strings, p, slider, streaming_setting, text_of, value_of,
    Info, ParamDef, ParamKind, Piece, Preset, Provider,
};
use serde_json::{json, Map, Value};

pub struct OpenAi;

impl OpenAi {
    /// The reasoning-effort setting of the kinds that expose it (Chat
    /// completions and OpenRouter): a text value the `/api` screen
    /// turns into a selector over the levels the current model takes
    /// (see `conn::efforts_for_model`): exactly the levels the current
    /// model is known to take, `off` among them only when the model
    /// declares it. Enter types a custom level when the fetched list
    /// declares none.
    /// Image-input toggle for chat-completion providers that accept
    /// multimodal content parts (OpenAI `image_url`, Anthropic `image`,
    /// Gemini `inlineData`).
    pub(crate) fn vision_param() -> ParamDef {
        ParamDef {
            key: "vision",
            label: "Image input (vision)",
            group: G_ADV,
            help: "Send inlined images as multimodal content parts. On by default for chat-completion connections; turn it off for text-only models so images stay as markdown text.",
            kind: ParamKind::Toggle { default: true },
        }
    }

    pub(crate) fn reasoning_effort_param() -> ParamDef {
        Self::reasoning_effort_param_with_help(
            "How much thinking the model may do. \u{2190}/\u{2192} (or Home/End) steps through the levels the current model itself declares; `off` appears only when the model offers it, and sends `off`. Unset sends nothing, so the model's own default applies. Enter types a custom level.",
        )
    }

    /// Same setting with provider-profile help text (the reasoning wire shape
    /// differs between provider families).
    pub(crate) fn reasoning_effort_param_with_help(help: &'static str) -> ParamDef {
        p(
            "reasoning_effort",
            "Reasoning effort",
            G_ADV,
            help,
            ParamKind::Text { default: "" },
        )
    }

    /// The request body both OpenAI-shaped kinds send: `field` (`prompt` for
    /// text completion, `messages` for chat completions) holds `payload`, the
    /// sampler settings go around it, and the *Extra request fields* are
    /// merged last. An extra field wins over the samplers, but never over
    /// `field` itself or over `stream` (whether the reply is streamed is
    /// decided by `conn::run` from the settings, so a body that disagreed
    /// with it could not be read back). `{"stream_options": null}` removes
    /// the usage request, for a server that refuses it.
    pub(crate) fn body_with(
        &self,
        params: &Map<String, Value>,
        field: &str,
        payload: Value,
        stop: &[String],
    ) -> Value {
        let defs = self.params();
        let val = |key: &str| -> Value {
            defs.iter()
                .find(|d| d.key == key)
                .map(|d| value_of(params, d))
                .unwrap_or(Value::Null)
        };
        let num = |key: &str| -> f64 { val(key).as_f64().unwrap_or(0.0) };

        let mut m: Map<String, Value> = Map::new();
        m.insert(field.to_string(), payload);
        let model = text_of(&val("model"));
        if !model.trim().is_empty() {
            m.insert("model".to_string(), json!(model.trim()));
        }
        // Reasoning effort (the kinds that expose the setting): sent as
        // the OpenAI chat-completions field. Read straight from the
        // stored params, since only some kinds carry the definition.
        // OpenRouter translates it to its `reasoning: {effort}` object
        // in its own `build_body`.
        let effort = params
            .get("reasoning_effort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        // `auto` is omission, exactly as in ST presets. A literal `off`
        // is a real level some models declare (refuseless lists it per
        // model): sent as-is, and the server turns thinking off. Only
        // offer it via the selector when the model declares it — a
        // model that cannot disable reasoning rejects `off` outright.
        let effort = if effort.eq_ignore_ascii_case("auto") {
            ""
        } else {
            effort
        };
        if !effort.is_empty() {
            m.insert("reasoning_effort".to_string(), json!(effort));
        }
        // Standard fields: always sent.
        m.insert("max_tokens".to_string(), val("max_tokens"));
        m.insert("stream".to_string(), val("stream"));
        // Ask for the token counts of a streamed reply too (OpenAI, OpenRouter,
        // vLLM...): the last chunk then carries `usage`, which keeps the token
        // count in the status row exact. Servers that do not know the field
        // ignore it; `extra_body` can switch it off with {"stream_options": null}.
        if val("stream").as_bool().unwrap_or(true) {
            m.insert(
                "stream_options".to_string(),
                json!({ "include_usage": true }),
            );
        }
        m.insert("temperature".to_string(), val("temperature"));
        m.insert("top_p".to_string(), val("top_p"));
        // Fields only some servers know: sent once they are switched on.
        if num("top_k") > 0.0 {
            m.insert("top_k".to_string(), val("top_k"));
        }
        if num("min_p") > 0.0 {
            m.insert("min_p".to_string(), val("min_p"));
        }
        if num("typical_p") < 1.0 {
            m.insert("typical_p".to_string(), val("typical_p"));
        }
        if num("top_a") > 0.0 {
            m.insert("top_a".to_string(), val("top_a"));
        }
        let rep = num("repetition_penalty");
        if (rep - 1.0).abs() > 1e-9 {
            m.insert("repetition_penalty".to_string(), val("repetition_penalty"));
            // llama.cpp's own name for it.
            m.insert("repeat_penalty".to_string(), val("repetition_penalty"));
        }
        if num("frequency_penalty") != 0.0 {
            m.insert("frequency_penalty".to_string(), val("frequency_penalty"));
        }
        if num("presence_penalty") != 0.0 {
            m.insert("presence_penalty".to_string(), val("presence_penalty"));
        }
        if num("seed") >= 0.0 {
            m.insert("seed".to_string(), val("seed"));
        }
        if val("ignore_eos").as_bool().unwrap_or(false) {
            m.insert("ignore_eos".to_string(), json!(true));
        }

        let mut stops: Vec<String> = stop.to_vec();
        for s in json_strings(&text_of(&val("stop_strings"))) {
            if !s.is_empty() && !stops.contains(&s) {
                stops.push(s);
            }
        }
        if !stops.is_empty() {
            m.insert("stop".to_string(), json!(stops));
        }

        // Whatever else the person wants sent; it wins over the fields above,
        // except the payload field and `stream` (see above).
        if let Ok(Value::Object(extra)) =
            serde_json::from_str::<Value>(text_of(&val("extra_body")).trim())
        {
            for (k, v) in extra {
                if k == "stream_options" && v.is_null() {
                    m.remove("stream_options");
                } else if k == "max_completion_tokens" {
                    // The name newer OpenAI models insist on instead of
                    // `max_tokens` (they refuse the older field outright):
                    // sending both would be refused too.
                    m.remove("max_tokens");
                    m.insert(k, v);
                } else if k != field && k != "stream" {
                    m.insert(k, v);
                }
            }
        }
        Value::Object(m)
    }
}

const G_GEN: &str = "Generation";
const G_SAMPLING: &str = "Sampling";
const G_REPEAT: &str = "Repetition";
const G_ADV: &str = "Advanced";

impl Provider for OpenAi {
    fn kind(&self) -> &'static str {
        "openai"
    }

    fn label(&self) -> &'static str {
        "Generic text completion"
    }

    fn default_url(&self) -> &'static str {
        "http://127.0.0.1:8000"
    }

    /// SillyTavern's name for "Generic (OpenAI-compatible)".
    fn textgen_type(&self) -> &'static str {
        "generic"
    }

    fn params(&self) -> Vec<ParamDef> {
        vec![
            // ---- Generation
            p("max_tokens", "Max reply tokens", G_GEN,
              "Longest reply the model may write.",
              slider(1.0, 32768.0, 1.0, 350.0)),
            p("max_context", "Context size", G_GEN,
              "Tokens of chat history sent. Keep at or below the model's context length.",
              slider(512.0, 262144.0, 256.0, 8192.0)),
            p("stream", "Stream reply", G_GEN,
              "Show the reply as it is written.",
              ParamKind::Toggle { default: true }),
            p("seed", "Seed", G_GEN,
              "-1 = random each time (not sent).",
              ParamKind::Number { default: -1 }),
            p("ignore_eos", "Ban EOS token", G_GEN,
              "Never let the model end its reply by itself. Sent only when on, and only some servers know it.",
              ParamKind::Toggle { default: false }),
            p("stop_strings", "Extra stop strings", G_GEN,
              "JSON list, e.g. [\"\\n\\n\", \"OOC:\"]. Added to the stops of the instruct template.",
              ParamKind::Text { default: "[]" }),
            // ---- Sampling
            p("temperature", "Temperature", G_SAMPLING,
              "Higher = more random, lower = more predictable.",
              slider(0.0, 5.0, 0.01, 0.8)),
            p("top_p", "Top P", G_SAMPLING,
              "Keep the smallest set of tokens whose probabilities add up to P. 1 = off.",
              slider(0.0, 1.0, 0.01, 1.0)),
            p("top_k", "Top K", G_SAMPLING,
              "Only the K likeliest tokens are considered. 0 = off (not sent).",
              slider(0.0, 200.0, 1.0, 0.0)),
            p("min_p", "Min P", G_SAMPLING,
              "Drop tokens below P times the likeliest one's probability. 0 = off (not sent).",
              slider(0.0, 1.0, 0.01, 0.0)),
            p("typical_p", "Typical P", G_SAMPLING,
              "Locally typical sampling. 1 = off (not sent).",
              slider(0.0, 1.0, 0.01, 1.0)),
            p("top_a", "Top A", G_SAMPLING,
              "Keep tokens whose probability is at least A times the likeliest one's. 0 = off (not sent).",
              slider(0.0, 1.0, 0.01, 0.0)),
            // ---- Repetition
            p("repetition_penalty", "Repetition penalty", G_REPEAT,
              "Above 1 discourages repeating recent tokens. 1 = off (not sent). Sent as repetition_penalty and repeat_penalty.",
              slider(1.0, 2.0, 0.01, 1.0)),
            p("frequency_penalty", "Frequency penalty", G_REPEAT,
              "Punishes tokens by how often they were already used. 0 = off (not sent).",
              slider(-2.0, 2.0, 0.01, 0.0)),
            p("presence_penalty", "Presence penalty", G_REPEAT,
              "Punishes tokens that were already used at all. 0 = off (not sent).",
              slider(-2.0, 2.0, 0.01, 0.0)),
            // ---- Advanced
            p("model", "Model name", G_ADV,
              "Sent as `model` with every request. OpenAI, vLLM, OpenRouter and LM Studio want it; many local servers ignore it. Empty = not sent.",
              ParamKind::Text { default: "" }),
            p("extra_body", "Extra request fields", G_ADV,
              "A JSON object merged into every request, e.g. {\"xtc_probability\": 0.5}. For settings this list does not have.",
              ParamKind::Text { default: "" }),
            p("use_tokenizer", "Count tokens on the server", G_ADV,
              "Ask POST /tokenize for exact token counts (vLLM and llama.cpp have it; OpenAI does not). Off = estimated from the text length.",
              ParamKind::Toggle { default: false }),
        ]
    }

    fn presets(&self) -> Vec<Preset> {
        // A preset sets every sampler setting (Sampling and Repetition): what
        // it does not name goes back to its default, so switching between
        // presets never leaves anything behind. Generation and Advanced
        // settings are not touched.
        let sampler_groups = [G_SAMPLING, G_REPEAT];
        let make = |name: &'static str, help: &'static str, set: &[(&'static str, f64)]| {
            let values = self
                .params()
                .iter()
                .filter(|d| sampler_groups.contains(&d.group))
                .map(|d| match set.iter().find(|(k, _)| *k == d.key) {
                    Some((_, x)) => (d.key, d.snap(*x)),
                    None => (d.key, d.default_value()),
                })
                .collect();
            Preset { name, help, values }
        };
        vec![
            make(
                "Normal",
                "balanced and reliable",
                &[
                    ("temperature", 0.8),
                    ("top_p", 0.95),
                    ("top_k", 40.0),
                    ("min_p", 0.05),
                    ("repetition_penalty", 1.05),
                ],
            ),
            make(
                "Creative",
                "more varied wording",
                &[
                    ("temperature", 1.15),
                    ("top_p", 0.98),
                    ("top_k", 80.0),
                    ("min_p", 0.04),
                    ("repetition_penalty", 1.05),
                ],
            ),
            make(
                "Crazy",
                "wild and unpredictable (high temperature)",
                &[
                    ("temperature", 1.8),
                    ("top_p", 1.0),
                    ("top_k", 0.0),
                    ("min_p", 0.02),
                    ("repetition_penalty", 1.1),
                ],
            ),
        ]
    }

    fn limits(&self, params: &Map<String, Value>) -> (i64, i64) {
        let defs = self.params();
        (
            int_setting(&defs, params, "max_context", 8192),
            int_setting(&defs, params, "max_tokens", 350),
        )
    }

    fn streaming(&self, params: &Map<String, Value>) -> bool {
        streaming_setting(&self.params(), params)
    }

    fn tokenizes(&self, params: &Map<String, Value>) -> bool {
        self.params()
            .iter()
            .find(|d| d.key == "use_tokenizer")
            .map(|d| value_of(params, d).as_bool().unwrap_or(false))
            .unwrap_or(false)
    }

    fn validate_text(&self, key: &str, text: &str) -> Result<(), String> {
        let t = text.trim();
        match key {
            "stop_strings" => {
                if t.is_empty() {
                    return Ok(());
                }
                serde_json::from_str::<Vec<String>>(t)
                    .map(|_| ())
                    .map_err(|_| "must be a JSON list of strings, e.g. [\"a\", \"b\"]".to_string())
            }
            "extra_body" => {
                if t.is_empty() {
                    return Ok(());
                }
                match serde_json::from_str::<Value>(t) {
                    Ok(Value::Object(_)) => Ok(()),
                    _ => Err("must be a JSON object, e.g. {\"top_a\": 0.1}".to_string()),
                }
            }
            _ => Ok(()),
        }
    }

    fn generate_path(&self) -> &'static str {
        "/v1/completions"
    }

    fn build_body(&self, params: &Map<String, Value>, prompt: &str, stop: &[String]) -> Value {
        self.body_with(params, "prompt", json!(prompt), stop)
    }

    fn parse_stream_line(&self, line: &str) -> Piece {
        use super::openai_compat::{parse_sse, Sse};
        match parse_sse(line) {
            Sse::Skip => Piece::Skip,
            Sse::Done => Piece::Done,
            Sse::Error(e) => Piece::Error(e),
            Sse::Json(v) => {
                let text = v
                    .pointer("/choices/0/text")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                if !text.is_empty() {
                    return Piece::Text(text.to_string());
                }
                let finish = v.pointer("/choices/0/finish_reason");
                if let Some(r) = finish
                    .and_then(|x| x.as_str())
                    .and_then(super::truncation_reason_for)
                {
                    return Piece::Truncated(r);
                }
                let finished = finish.map(|r| !r.is_null()).unwrap_or(false);
                if finished {
                    Piece::Done
                } else {
                    Piece::Skip
                }
            }
        }
    }

    fn parse_stream_line_pieces(&self, line: &str) -> Vec<Piece> {
        use super::openai_compat::{parse_sse, Sse};
        match parse_sse(line) {
            Sse::Skip => vec![Piece::Skip],
            Sse::Done => vec![Piece::Done],
            Sse::Error(e) => vec![Piece::Error(e)],
            Sse::Json(v) => {
                let mut pieces = Vec::new();
                if let Some(text) = v
                    .pointer("/choices/0/text")
                    .and_then(|c| c.as_str())
                    .filter(|t| !t.is_empty())
                {
                    pieces.push(Piece::Text(text.to_string()));
                }
                let finish = v.pointer("/choices/0/finish_reason");
                if let Some(r) = finish
                    .and_then(|x| x.as_str())
                    .and_then(super::truncation_reason_for)
                {
                    pieces.push(Piece::Truncated(r));
                }
                if finish.map(|r| !r.is_null()).unwrap_or(false) {
                    pieces.push(Piece::Done);
                }
                if pieces.is_empty() {
                    pieces.push(Piece::Skip);
                }
                pieces
            }
        }
    }

    fn parse_full(&self, body: &Value) -> Option<String> {
        super::openai_compat::completion_text(body)
    }

    fn error_in(&self, body: &Value) -> Option<String> {
        super::openai_compat::error_message(body)
    }

    fn info_paths(&self) -> &'static [&'static str] {
        &["/v1/models", "/health"]
    }

    fn parse_info(&self, body: &Value, params: &Map<String, Value>) -> Info {
        let wanted = configured_model(&self.params(), params);
        let list = body.get("data").and_then(|d| d.as_array());
        // A hosted server lists every model it offers: its first entry is
        // not the one chats use, so only that entry may lend its context
        // length when it is the configured model. With nothing configured,
        // the first entry is all the server can say (a single-model server
        // lists just that one).
        let entry = list.and_then(|l| {
            if wanted.is_empty() {
                l.first()
            } else {
                l.iter()
                    .find(|m| m.get("id").and_then(|s| s.as_str()) == Some(wanted.as_str()))
            }
        });
        let model = if !wanted.is_empty() {
            wanted
        } else {
            entry
                .and_then(|m| m.get("id"))
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string()
        };
        // vLLM reports the context length it serves; other servers use
        // `context_length` or a related spelling in their model list.
        let n_ctx = entry.and_then(super::openai_compat::context_of);
        Info { model, n_ctx }
    }

    fn tokenize_request(&self, text: &str) -> (&'static str, Value) {
        // llama.cpp reads `content`, vLLM reads `prompt`.
        ("/tokenize", json!({ "content": text, "prompt": text }))
    }

    fn parse_token_count(&self, body: &Value) -> Option<usize> {
        body.get("count")
            .and_then(|n| n.as_u64())
            .map(|n| n as usize)
            .or_else(|| {
                body.get("tokens")
                    .and_then(|t| t.as_array())
                    .map(|a| a.len())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Map<String, Value> {
        Map::new()
    }

    #[test]
    fn reasoning_effort_auto_is_omitted_but_levels_are_sent() {
        let body = |effort: &str| {
            let mut params = serde_json::Map::new();
            params.insert("model".to_string(), json!("m"));
            params.insert("reasoning_effort".to_string(), json!(effort));
            OpenAi.build_body(&params, "hi", &[])
        };
        for unset in ["", "auto", "AUTO"] {
            assert!(
                body(unset).get("reasoning_effort").is_none(),
                "{unset:?} must omit the field (the model's default applies)"
            );
        }
        // `off` is a real level some models declare: sent as-is, never
        // silently turned into omission (which would mean the default).
        assert_eq!(body("off")["reasoning_effort"], json!("off"));
        assert_eq!(body("high")["reasoning_effort"], json!("high"));
        assert_eq!(body("none")["reasoning_effort"], json!("none"));
    }

    #[test]
    fn body_sends_the_standard_fields_and_leaves_the_rest_out() {
        let b = OpenAi.build_body(&defaults(), "hello", &["\nYou:".to_string()]);
        assert_eq!(b["prompt"], "hello");
        assert_eq!(b["max_tokens"], 350);
        assert_eq!(b["temperature"], 0.8);
        assert_eq!(b["top_p"], 1.0);
        assert_eq!(b["stream"], true);
        assert_eq!(b["stop"], json!(["\nYou:"]));
        for k in [
            "model",
            "top_k",
            "min_p",
            "typical_p",
            "top_a",
            "repetition_penalty",
            "repeat_penalty",
            "frequency_penalty",
            "presence_penalty",
            "seed",
            "ignore_eos",
            "max_context",
            "extra_body",
            "use_tokenizer",
        ] {
            assert!(b.get(k).is_none(), "{} should not be sent", k);
        }
    }

    #[test]
    fn switched_on_fields_are_sent() {
        let mut p = Map::new();
        p.insert("model".into(), json!("  my-model "));
        p.insert("top_k".into(), json!(40));
        p.insert("min_p".into(), json!(0.05));
        p.insert("typical_p".into(), json!(0.9));
        p.insert("top_a".into(), json!(0.2));
        p.insert("repetition_penalty".into(), json!(1.1));
        p.insert("frequency_penalty".into(), json!(0.3));
        p.insert("presence_penalty".into(), json!(-0.2));
        p.insert("seed".into(), json!(42));
        p.insert("ignore_eos".into(), json!(true));
        let b = OpenAi.build_body(&p, "x", &[]);
        assert_eq!(b["model"], "my-model");
        assert_eq!(b["top_k"], 40);
        assert_eq!(b["min_p"], 0.05);
        assert_eq!(b["typical_p"], 0.9);
        assert_eq!(b["repetition_penalty"], 1.1);
        assert_eq!(b["repeat_penalty"], 1.1);
        assert_eq!(b["frequency_penalty"], 0.3);
        assert_eq!(b["presence_penalty"], -0.2);
        assert_eq!(b["seed"], 42);
        assert_eq!(b["ignore_eos"], true);
    }

    #[test]
    fn stop_strings_are_added_once() {
        let mut p = Map::new();
        p.insert("stop_strings".into(), json!("[\"OOC:\", \"\\nYou:\"]"));
        let b = OpenAi.build_body(&p, "x", &["\nYou:".to_string()]);
        assert_eq!(b["stop"], json!(["\nYou:", "OOC:"]));

        // merged: no_stops_means_no_stop_field

        let b = OpenAi.build_body(&defaults(), "x", &[]);
        assert!(b.get("stop").is_none());
    }

    #[test]
    fn extra_fields_are_merged_and_win_but_not_over_the_prompt() {
        let mut p = Map::new();
        p.insert(
            "extra_body".into(),
            json!("{\"xtc_probability\": 0.5, \"temperature\": 2.0, \"prompt\": \"evil\"}"),
        );
        let b = OpenAi.build_body(&p, "real", &[]);
        assert_eq!(b["xtc_probability"], 0.5);
        assert_eq!(b["temperature"], 2.0);
        assert_eq!(b["prompt"], "real");
        // Not an object: ignored.
        p.insert("extra_body".into(), json!("[1, 2]"));
        let b = OpenAi.build_body(&p, "real", &[]);
        assert!(b.get("xtc_probability").is_none());

        // merged: extra_fields_cannot_flip_the_stream_or_duplicate_the_length_cap

        let mut p = Map::new();
        // conn::run reads the reply as streamed (the setting says so): an
        // extra "stream": false would leave a body the reader cannot parse.
        p.insert("extra_body".into(), json!("{\"stream\": false}"));
        let b = OpenAi.build_body(&p, "real", &[]);
        assert_eq!(b["stream"], true);
        p.insert("stream".into(), json!(false));
        p.insert("extra_body".into(), json!("{\"stream\": true}"));
        let b = OpenAi.build_body(&p, "real", &[]);
        assert_eq!(b["stream"], false);
        // Models that only accept max_completion_tokens refuse max_tokens
        // outright, so the extra field replaces it instead of joining it.
        p.insert(
            "extra_body".into(),
            json!("{\"max_completion_tokens\": 123}"),
        );
        let b = OpenAi.build_body(&p, "real", &[]);
        assert_eq!(b["max_completion_tokens"], 123);
        assert!(b.get("max_tokens").is_none());
    }

    #[test]
    fn streamed_requests_ask_for_usage_unless_switched_off() {
        let mut p = Map::new();
        let b = OpenAi.build_body(&p, "x", &[]);
        assert_eq!(b["stream_options"], json!({"include_usage": true}));
        // not streamed: the usage comes with the reply anyway
        p.insert("stream".into(), json!(false));
        assert!(OpenAi
            .build_body(&p, "x", &[])
            .get("stream_options")
            .is_none());
        // the person can remove it for a server that rejects it
        p.insert("stream".into(), json!(true));
        p.insert("extra_body".into(), json!("{\"stream_options\": null}"));
        assert!(OpenAi
            .build_body(&p, "x", &[])
            .get("stream_options")
            .is_none());
    }

    #[test]
    fn usage_is_read_from_a_chunk_or_a_reply() {
        let u = OpenAi
            .usage_in(&json!({"choices": [], "usage": {"prompt_tokens": 812, "completion_tokens": 40, "total_tokens": 852}}))
            .unwrap();
        assert_eq!((u.prompt_tokens, u.completion_tokens), (812, 40));
        // no report, an empty one, or one without a prompt count
        assert!(OpenAi.usage_in(&json!({"choices": []})).is_none());
        assert!(OpenAi.usage_in(&json!({"usage": {}})).is_none());
        assert!(OpenAi.usage_in(&json!({"usage": null})).is_none());
        assert!(OpenAi
            .usage_in(&json!({"usage": {"prompt_tokens": 0}}))
            .is_none());
        // the input / output spelling (OpenRouter, responses-style APIs)
        let u = OpenAi
            .usage_in(&json!({"usage": {"input_tokens": 900, "output_tokens": 55}}))
            .unwrap();
        assert_eq!((u.prompt_tokens, u.completion_tokens), (900, 55));
        // the completion count is optional
        assert_eq!(
            OpenAi
                .usage_in(&json!({"usage": {"prompt_tokens": 5}}))
                .unwrap()
                .completion_tokens,
            0
        );
    }

    #[test]
    fn text_settings_are_checked() {
        assert!(OpenAi.validate_text("stop_strings", "").is_ok());
        assert!(OpenAi.validate_text("stop_strings", "[\"a\"]").is_ok());
        assert!(OpenAi.validate_text("stop_strings", "a").is_err());
        assert!(OpenAi.validate_text("extra_body", "").is_ok());
        assert!(OpenAi.validate_text("extra_body", "{\"a\": 1}").is_ok());
        assert!(OpenAi.validate_text("extra_body", "[1]").is_err());
        assert!(OpenAi.validate_text("extra_body", "nope").is_err());
        assert!(OpenAi.validate_text("model", "anything").is_ok());
    }

    #[test]
    fn limits_streaming_and_tokenizer_switch() {
        let mut p = Map::new();
        assert_eq!(OpenAi.limits(&p), (8192, 350));
        assert!(OpenAi.streaming(&p));
        assert!(!OpenAi.tokenizes(&p));
        p.insert("max_context".into(), json!(16384));
        p.insert("max_tokens".into(), json!(500));
        p.insert("stream".into(), json!(false));
        p.insert("use_tokenizer".into(), json!(true));
        assert_eq!(OpenAi.limits(&p), (16384, 500));
        assert!(!OpenAi.streaming(&p));
        assert!(OpenAi.tokenizes(&p));
    }

    #[test]
    fn stream_lines() {
        let l = OpenAi;
        assert!(matches!(l.parse_stream_line(""), Piece::Skip));
        assert!(matches!(l.parse_stream_line(": keep-alive"), Piece::Skip));
        assert!(matches!(
            l.parse_stream_line("data: {\"choices\":[{\"text\":\"Hi\",\"finish_reason\":null}]}"),
            Piece::Text(t) if t == "Hi"
        ));
        // text and the reason to stop in the same chunk: the text counts
        assert!(matches!(
            l.parse_stream_line("data: {\"choices\":[{\"text\":\".\",\"finish_reason\":\"stop\"}]}"),
            Piece::Text(t) if t == "."
        ));
        assert!(matches!(
            l.parse_stream_line(
                "data: {\"choices\":[{\"text\":\"\",\"finish_reason\":\"length\"}]}"
            ),
            Piece::Truncated(r) if r == "length"
        ));
        // a usage-only chunk has no choices
        assert!(matches!(
            l.parse_stream_line("data: {\"choices\":[],\"usage\":{}}"),
            Piece::Skip
        ));
        assert!(matches!(
            l.parse_stream_line("data: {\"error\":{\"message\":\"boom\"}}"),
            Piece::Error(e) if e == "boom"
        ));
        assert!(matches!(l.parse_stream_line("data: [DONE]"), Piece::Done));
        assert!(matches!(l.parse_stream_line("event: x"), Piece::Skip));
        assert!(matches!(
            l.parse_stream_line("{\"object\":\"error\",\"message\":\"bad\",\"code\":400}"),
            Piece::Error(e) if e == "bad"
        ));
    }

    #[test]
    fn full_reply_and_errors() {
        let v = json!({"choices": [{"text": "Hello there", "finish_reason": "stop"}]});
        assert_eq!(OpenAi.parse_full(&v).as_deref(), Some("Hello there"));
        assert_eq!(OpenAi.parse_full(&json!({})), None);
        assert_eq!(OpenAi.error_in(&v), None);
        assert_eq!(
            OpenAi.error_in(&json!({"error": "nope"})).as_deref(),
            Some("nope")
        );
        assert_eq!(
            OpenAi
                .error_in(&json!({"error": {"message": "bad key", "type": "x"}}))
                .as_deref(),
            Some("bad key")
        );
        assert_eq!(
            OpenAi.error_in(&json!({"detail": "Not Found"})).as_deref(),
            Some("Not Found")
        );
        assert_eq!(OpenAi.error_in(&json!({"error": null})), None);
    }

    #[test]
    fn info_from_models() {
        let v = json!({"object": "list", "data": [{"id": "foo-7b", "max_model_len": 4096}]});
        let i = OpenAi.parse_info(&v, &defaults());
        assert_eq!(i.model, "foo-7b");
        assert_eq!(i.n_ctx, Some(4096));
        let i = OpenAi.parse_info(&json!({"data": [{"id": "bar"}]}), &defaults());
        assert_eq!(i.model, "bar");
        assert_eq!(i.n_ctx, None);
        // /health answers with nothing useful
        let i = OpenAi.parse_info(&Value::Null, &defaults());
        assert_eq!(i.model, "");
        assert_eq!(i.n_ctx, None);
        // A server listing many models: the configured one is reported, with
        // its own context length — never the first entry's.
        let v = json!({"data": [
            {"id": "glm-5.3-abliterated", "max_model_len": 131072},
            {"id": "qwen4-35b-abliterated", "max_model_len": 262144},
        ]});
        let mut p = defaults();
        p.insert("model".into(), json!("qwen4-35b-abliterated"));
        let i = OpenAi.parse_info(&v, &p);
        assert_eq!(i.model, "qwen4-35b-abliterated");
        assert_eq!(i.n_ctx, Some(262144));
        // Configured but not in the list: still the configured name, and no
        // borrowed context length from some other model.
        p.insert("model".into(), json!("  no-such-model "));
        let i = OpenAi.parse_info(&v, &p);
        assert_eq!(i.model, "no-such-model");
        assert_eq!(i.n_ctx, None);
    }

    #[test]
    fn token_count_from_either_shape() {
        assert_eq!(
            OpenAi.parse_token_count(&json!({"count": 12, "tokens": [1, 2]})),
            Some(12)
        );
        assert_eq!(
            OpenAi.parse_token_count(&json!({"tokens": [1, 2, 3]})),
            Some(3)
        );
        assert_eq!(OpenAi.parse_token_count(&json!({"x": 1})), None);
    }

    #[test]
    fn presets_cover_every_sampler_and_are_on_the_grid() {
        let presets = OpenAi.presets();
        let names: Vec<&str> = presets.iter().map(|p| p.name).collect();
        assert_eq!(names, ["Normal", "Creative", "Crazy"]);
        let n = presets[0].values.len();
        assert_eq!(n, 9);
        for p in &presets {
            assert_eq!(p.values.len(), n);
            for (k, v) in &p.values {
                let d = OpenAi.params().into_iter().find(|d| d.key == *k).unwrap();
                if let Some(x) = v.as_f64() {
                    assert_eq!(&d.snap(x), v, "{} {}", p.name, k);
                }
            }
        }
        let get = |p: &Preset, k: &str| p.values.iter().find(|(x, _)| *x == k).unwrap().1.clone();
        assert_eq!(get(&presets[1], "temperature"), json!(1.15));
        assert_eq!(get(&presets[2], "top_k"), json!(0));
        assert_eq!(get(&presets[0], "frequency_penalty"), json!(0.0));
    }

    #[test]
    fn a_summary_gets_its_own_reply_length() {
        let c = super::super::Connection::new("openai", "x").unwrap();
        let s = super::super::for_summary(&c, 777);
        assert_eq!(s.params["max_tokens"], 777);
        assert_eq!(s.params["repetition_penalty"], 1.0);
        let b = OpenAi.build_body(&s.resolved(), "x", &[]);
        assert_eq!(b["max_tokens"], 777);
        assert_eq!(b["temperature"], 0.5);
    }

    #[test]
    fn keys_are_unique() {
        let defs = OpenAi.params();
        for (i, a) in defs.iter().enumerate() {
            for b in &defs[i + 1..] {
                assert_ne!(a.key, b.key);
            }
        }

        // merged: defaults_are_valid_for_their_controls

        for d in OpenAi.params() {
            if let ParamKind::Slider {
                min, max, default, ..
            } = d.kind
            {
                assert!(default >= min && default <= max, "{}", d.key);
            }
        }

        // merged: max_tokens_accepts_the_rp_preset_range

        // Voyage ships openai_max_tokens 16384: the slider must hold it
        // without snapping, and still clamp absurd values to its ceiling.
        let d = OpenAi
            .params()
            .into_iter()
            .find(|d| d.key == "max_tokens")
            .unwrap();
        assert_eq!(d.snap(16384.0), json!(16384));
        assert_eq!(d.snap(1_000_000.0), json!(32768));
        assert_eq!(d.default_value(), json!(350));
    }
}
