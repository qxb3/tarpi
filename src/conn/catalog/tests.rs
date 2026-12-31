use super::*;
use crate::conn::{efforts_for_model, efforts_of, reasoning_of_entry};
use std::time::Duration;

fn conn(id: &str) -> Connection {
    let mut c = Connection::new(id, "test").expect("known catalog profile");
    c.url = profile(id).unwrap().base_url.to_string();
    c.set("model", json!("test-model"));
    c
}

fn messages() -> Vec<ChatMsg> {
    vec![
        ChatMsg {
            role: "system".into(),
            content: "Stay in character.".into(),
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
            content: "Hello".into(),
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
fn media_attachments_become_provider_specific_content_parts() {
    let att = crate::media::MediaAttachment {
        mime: "image/png".into(),
        data: "QUJD".into(),
        alt: "dot".into(),
    };
    let msgs = vec![ChatMsg {
        role: "user".into(),
        content: "look [image: dot]".into(),
        name: None,
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_error: false,
        attachments: vec![att],
        local_media_trusted: false,
    }];
    // OpenAI-compatible chat: image_url content part (via ChatMsg Serialize).
    let mut c = conn("openai_cloud");
    c.set("stream", json!(false));
    let req = crate::conn::build_request_with_tools(&c, "", &msgs, &[], &[]).unwrap();
    let openai = &req.body["messages"][0]["content"];
    assert!(openai.is_array(), "{openai}");
    assert_eq!(openai[0]["type"], "text");
    assert_eq!(openai[1]["type"], "image_url");
    assert_eq!(openai[1]["image_url"]["url"], "data:image/png;base64,QUJD");
    // Anthropic: image block with base64 source.
    let mut c = conn("anthropic");
    c.set("stream", json!(false));
    let req = crate::conn::build_request_with_tools(&c, "", &msgs, &[], &[]).unwrap();
    let blocks = &req.body["messages"][0]["content"];
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["source"]["type"], "base64");
    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    assert_eq!(blocks[1]["source"]["data"], "QUJD");
    // Gemini: inlineData part.
    let mut c = conn("gemini");
    c.set("stream", json!(false));
    let req = crate::conn::build_request_with_tools(&c, "", &msgs, &[], &[]).unwrap();
    let parts = &req.body["contents"][0]["parts"];
    assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
    assert_eq!(parts[1]["inlineData"]["data"], "QUJD");
}

#[test]
fn catalog_vision_capability_gates_cohere_and_honours_the_vision_toggle() {
    let mut o = conn("openai_cloud");
    assert!(!o.supports_image_input());
    o.set("vision", json!(true));
    assert!(o.supports_image_input());
    o.set("vision", json!(false));
    assert!(!o.supports_image_input());
    let mut a = conn("anthropic");
    assert!(!a.supports_image_input());
    a.set("vision", json!(true));
    assert!(a.supports_image_input());
    let mut c = conn("cohere");
    c.params.insert("vision".into(), json!(true));
    assert!(!c.supports_image_input());
}

// ------------------------------------------------------------ catalog table

#[test]
fn catalog_has_54_unique_profiles_with_at_least_40_documented_hosted() {
    assert_eq!(PROFILES.len(), 54, "44 hosted + 10 local");
    let hosted: Vec<&Profile> = PROFILES.iter().filter(|p| p.category != Local).collect();
    let local: Vec<&Profile> = PROFILES.iter().filter(|p| p.category == Local).collect();
    assert_eq!(hosted.len(), 44);
    assert_eq!(local.len(), 10);
    let documented = hosted
        .iter()
        .filter(|p| matches!(p.confidence, A | B))
        .count();
    assert!(
        documented >= 40,
        "at least 40 hosted A/B profiles required, got {documented}"
    );
    assert!(
        hosted
            .iter()
            .any(|p| p.id == "beavernet" && p.confidence == C),
        "BeaverNet is the documented pass-through (C) profile"
    );
    let mut ids: Vec<&str> = PROFILES.iter().map(|p| p.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), PROFILES.len(), "profile ids must be unique");
    for p in PROFILES {
        assert!(p.docs_url.starts_with("https://"), "{} docs url", p.id);
        assert!(!p.label.is_empty(), "{} label", p.id);
        assert!(!p.base_url.is_empty(), "{} base url", p.id);
        assert_eq!(conn(p.id).provider().unwrap().kind(), p.id);
    }
    // The registered catalog providers all resolve through conn::provider.
    for p in PROFILES {
        assert_eq!(
            super::super::provider(p.id).map(|x| x.label()),
            Some(p.label),
            "provider({}) registered",
            p.id
        );
    }
}

#[test]
fn generic_kinds_sit_in_front_of_the_catalog() {
    let all = super::super::providers();
    let kinds: Vec<&str> = all.iter().take(2).map(|p| p.kind()).collect();
    assert_eq!(kinds, ["openai", "chat"]);
    assert_eq!(all.len(), 3 + PROFILES.len());
    assert_eq!(all[0].label(), "Generic text completion");
    assert_eq!(all[1].label(), "Generic chat completion");
    for gone in ["llamacpp", "openrouter", "ollama"] {
        assert!(!all.iter().any(|p| p.kind() == gone), "{gone} still listed");
        assert!(super::super::provider(gone).is_none(), "{gone} must not resolve");
    }
    for k in ["openai", "chat", "plugin"] {
        assert!(super::super::provider(k).is_some(), "generic {k}");
    }
}

#[test]
fn local_count_routes_default_on_while_hosted_ones_are_opt_in() {
    let local = conn("llamacpp_server");
    let p = local.provider().unwrap();
    assert!(p.tokenizes(&local.resolved()), "local count default on");
    assert!(p
        .count_request(&local, &local.resolved(), "hi", &[])
        .is_some());

    let hosted = conn("openai_cloud");
    let p = hosted.provider().unwrap();
    assert!(!p.tokenizes(&hosted.resolved()), "hosted count default off");
    assert!(p
        .count_request(&hosted, &hosted.resolved(), "hi", &[])
        .is_none());
    let mut enabled = hosted.clone();
    enabled.set("use_tokenizer", json!(true));
    assert!(p.tokenizes(&enabled.resolved()));
    assert!(p
        .count_request(&enabled, &enabled.resolved(), "hi", &[])
        .is_some());

    let no_route = conn("beavernet");
    let p = no_route.provider().unwrap();
    let mut enabled = no_route.clone();
    enabled.set("use_tokenizer", json!(true));
    assert!(!p.tokenizes(&enabled.resolved()));
    assert!(p
        .count_request(&enabled, &enabled.resolved(), "hi", &[])
        .is_none());
}

// ------------------------------------------------------- request dialects

#[test]
fn reasoning_request_dialects_map_canonical_effort_to_wire_fields() {
    // Flat.
    let b = |id: &str, effort: &str| {
        let mut c = conn(id);
        c.set("reasoning_effort", json!(effort));
        c.provider()
            .unwrap()
            .build_chat_body(&c.resolved(), &messages(), &[])
    };
    assert_eq!(b("openai_cloud", "high")["reasoning_effort"], "high");
    assert_eq!(b("openai_cloud", "off")["reasoning_effort"], "none");
    assert!(b("openai_cloud", "auto").get("reasoning_effort").is_none());

    // DeepSeek: thinking object + effort.
    let d = b("deepseek", "high");
    assert_eq!(d["thinking"]["type"], "enabled");
    assert_eq!(d["reasoning_effort"], "high");
    let d = b("deepseek", "off");
    assert_eq!(d["thinking"]["type"], "disabled");
    assert!(d.get("reasoning_effort").is_none());
    // Docs say the final chunk carries usage even without include_usage.
    assert!(d.get("stream_options").is_none());

    // OpenRouter: reasoning object; off becomes none; no stream_options.
    let o = b("openrouter_chat", "high");
    assert_eq!(o["reasoning"]["effort"], "high");
    assert!(o.get("reasoning_effort").is_none());
    assert_eq!(b("openrouter_chat", "off")["reasoning"]["effort"], "none");
    assert!(o.get("stream_options").is_none());

    // Nested reasoning object (Vercel / DeepInfra / AI-ML API).
    assert_eq!(b("vercel", "medium")["reasoning"]["effort"], "medium");
    assert_eq!(b("deepinfra", "low")["reasoning"]["effort"], "low");
    assert!(b("deepinfra", "auto").get("reasoning").is_none());

    // thinking.type + effort (Z.ai / Tencent / Ark).
    let z = b("zai", "max");
    assert_eq!(z["thinking"]["type"], "enabled");
    assert_eq!(z["reasoning_effort"], "max");
    let z = b("zai", "none");
    assert_eq!(z["thinking"]["type"], "disabled");
    assert!(z.get("reasoning_effort").is_none());

    // enable_thinking toggles and numeric budgets.
    assert_eq!(b("alibaba", "high")["enable_thinking"], true);
    assert_eq!(b("alibaba", "off")["enable_thinking"], false);
    let q = b("alibaba", "4096");
    assert_eq!(q["enable_thinking"], true);
    assert_eq!(q["thinking_budget"], 4096);

    // Template kwargs.
    let f = b("featherless", "high");
    assert_eq!(f["chat_template_kwargs"]["enable_thinking"], true);
    assert_eq!(
        b("featherless", "off")["chat_template_kwargs"]["enable_thinking"],
        false
    );
    let dmr = b("dockermodelrunner", "off");
    assert_eq!(dmr["chat_template_kwargs"]["enable_thinking"], false);

    // Provider-wide quirks.
    assert_eq!(b("beavernet", "high")["reasoning_effort"], "high");
    assert_eq!(b("nanogpt", "low")["reasoning_effort"], "low");
    assert_eq!(b("minimax", "high")["separate_reasoning"], true);
    assert_eq!(b("novita", "high")["separate_reasoning"], true);
    // DeepSeek thinking mode omits sampling controls; extra_body can re-add.
    let ds = b("deepseek", "high");
    assert!(ds.get("temperature").is_none());
    assert!(ds.get("top_p").is_none());
    assert!(b("deepseek", "off").get("temperature").is_some());
    // Perplexity's strict subset never receives advanced sampler fields.
    let p = b("perplexity", "high");
    for k in ["top_k", "min_p", "typical_p", "seed", "frequency_penalty"] {
        assert!(p.get(k).is_none(), "perplexity drops {k}");
    }
    assert!(p.get("temperature").is_some());
}

#[test]
fn extra_body_wins_over_the_profile_reasoning_transform() {
    let mut c = conn("openai_cloud");
    c.set("reasoning_effort", json!("high"));
    c.set(
        "extra_body",
        json!(r#"{"reasoning_effort":"low","temperature":2.0}"#),
    );
    let b = c
        .provider()
        .unwrap()
        .build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["reasoning_effort"], "low", "user extra field wins");
    assert_eq!(b["temperature"], 2.0);
    assert_eq!(b["messages"].as_array().unwrap().len(), 2);
}

#[test]
fn stream_usage_policies_shape_the_request() {
    let stream_body = |id: &str| {
        let c = conn(id);
        c.provider()
            .unwrap()
            .build_chat_body(&c.resolved(), &messages(), &[])
    };
    assert_eq!(
        stream_body("openai_cloud")["stream_options"],
        json!({"include_usage": true})
    );
    assert!(stream_body("deepseek").get("stream_options").is_none());
    assert!(stream_body("openrouter_chat")
        .get("stream_options")
        .is_none());
    assert!(stream_body("fireworks").get("stream_options").is_none());
    assert!(stream_body("venice").get("stream_options").is_none());
    assert!(stream_body("beavernet").get("stream_options").is_none());
    assert_eq!(
        stream_body("huggingface")["stream_options"],
        json!({"include_usage": true})
    );
    assert!(!stream_body("huggingface").get("stream_options").is_none());
    // Never policy: native streams do not carry stream_options.
    assert!(stream_body("anthropic").get("stream_options").is_none());

    let c = conn("huggingface");
    let p = c.provider().unwrap();
    assert!(p.retry_without_stream_usage(&c.resolved()));
    assert!(!conn("openai_cloud")
        .provider()
        .unwrap()
        .retry_without_stream_usage(&conn("openai_cloud").resolved()));
}

#[test]
fn native_request_builders_shape_messages_and_auth() {
    // Anthropic: system is top-level, thinking adaptive + output_config.
    let mut c = conn("anthropic");
    c.set("reasoning_effort", json!("high"));
    let p = c.provider().unwrap();
    let b = p.build_chat_body(&c.resolved(), &messages(), &["STOP".into()]);
    assert_eq!(b["system"], "Stay in character.");
    assert_eq!(b["messages"].as_array().unwrap().len(), 1);
    assert_eq!(b["messages"][0]["role"], "user");
    assert_eq!(b["thinking"], json!({"type": "adaptive"}));
    assert_eq!(b["output_config"], json!({"effort": "high"}));
    assert_eq!(b["stop_sequences"], json!(["STOP"]));
    // Numeric effort is the legacy budget path; max_tokens must exceed it.
    c.set("reasoning_effort", json!("4096"));
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(
        b["thinking"],
        json!({"type": "enabled", "budget_tokens": 4096})
    );
    assert!(b["max_tokens"].as_u64().unwrap() > 4096);
    // off disables thinking.
    c.set("reasoning_effort", json!("off"));
    assert_eq!(
        p.build_chat_body(&c.resolved(), &messages(), &[])["thinking"]["type"],
        "disabled"
    );
    // URL + auth.
    assert_eq!(
        p.generate_url(&c, &b, false),
        "https://api.anthropic.com/v1/messages"
    );

    // Gemini: contents roles, systemInstruction, thinkingConfig, model in URL.
    let mut c = conn("gemini");
    c.set("model", json!("gemini-helium"));
    c.set("reasoning_effort", json!("high"));
    let p = c.provider().unwrap();
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["contents"][0]["role"], "user");
    assert_eq!(
        b["systemInstruction"]["parts"][0]["text"],
        "Stay in character."
    );
    assert_eq!(
        b["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts": true, "thinkingLevel": "high"})
    );
    assert_eq!(
        p.generate_url(&c, &b, true),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-helium:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        p.generate_url(&c, &b, false),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-helium:generateContent"
    );
    c.set("reasoning_effort", json!("2048"));
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(
        b["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts": true, "thinkingBudget": 2048})
    );

    // Cohere native: thinking + token_budget (leaves room for the answer).
    let mut c = conn("cohere");
    c.set("reasoning_effort", json!("4096"));
    let p = c.provider().unwrap();
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["thinking"]["type"], "enabled");
    let budget = b["thinking"]["token_budget"].as_u64().unwrap();
    let max = b["max_tokens"].as_u64().unwrap();
    assert!(budget < max, "budget {budget} leaves room below max {max}");
    c.set("reasoning_effort", json!("off"));
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["thinking"], json!({"type": "disabled"}));
    assert_eq!(
        p.generate_url(&c, &b, true),
        "https://api.cohere.ai/v2/chat"
    );
}

#[test]
fn provider_urls_respect_custom_base_paths() {
    let url = |id: &str| {
        let c = conn(id);
        c.provider().unwrap().generate_url(&c, &Value::Null, true)
    };
    assert_eq!(
        url("openai_cloud"),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(url("zai"), "https://api.z.ai/api/paas/v4/chat/completions");
    assert_eq!(
        url("deepinfra"),
        "https://api.deepinfra.com/v1/openai/chat/completions"
    );
    assert_eq!(
        url("groq"),
        "https://api.groq.com/openai/v1/chat/completions"
    );
    assert_eq!(
        url("openrouter_chat"),
        "https://openrouter.ai/api/v1/chat/completions"
    );
    assert_eq!(
        url("databricks"),
        "https://YOUR-WORKSPACE.cloud.databricks.com/serving-endpoints/chat/completions"
    );
    assert_eq!(url("localai"), "http://127.0.0.1:8080/v1/chat/completions");
    assert_eq!(
        url("sandbase"),
        "https://api.sandbase.ai/v1/chat/completions"
    );
    assert_eq!(
        url("refuseless"),
        "https://api.refuseless.com/v1/chat/completions"
    );
    // Vertex's OpenAI-compatible endpoint is project/location-scoped and
    // takes `/chat/completions` directly under `.../endpoints/openapi`.
    assert_eq!(
        url("vertex"),
        "https://aiplatform.googleapis.com/v1/projects/YOUR_PROJECT/locations/YOUR_LOCATION/endpoints/openapi/chat/completions"
    );
}

#[test]
fn only_placeholder_profiles_carry_unusable_default_urls() {
    // Azure (resource), Cloudflare (account), Databricks (workspace) and
    // Vertex (project/location) need a user-edited address; their
    // placeholders must be detected everywhere placeholder logic lives
    // (address locking, live probes).
    let placeholders: Vec<&str> = PROFILES
        .iter()
        .filter(|p| base_url_has_placeholder(p.base_url))
        .map(|p| p.id)
        .collect();
    assert_eq!(
        placeholders,
        ["azure", "vertex", "databricks", "cloudflare"],
        "placeholder profiles changed; update the lock/probe handling"
    );
}

#[test]
fn databricks_models_come_from_the_serving_endpoints_list() {
    let p = conn("databricks").provider().unwrap();
    // The base already ends at the list route.
    assert_eq!(
        p.model_source().unwrap().path,
        "",
        "databricks lists at its base URL"
    );
    let body = json!({"endpoints": [
        {"name": "databricks-meta-llama-3-1-70b-instruct", "state": {"ready": true}},
        {"name": "my-endpoint"},
        {"state": {"ready": true}},
        {"name": "  "}
    ]});
    let list = p.parse_models(&body);
    let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        ["databricks-meta-llama-3-1-70b-instruct", "my-endpoint"]
    );

    // merged: model_source_paths_for_paginated_and_scoped_profiles

    let path = |id: &str| conn(id).provider().unwrap().model_source().unwrap().path;
    assert_eq!(path("vertex"), "/models");
    assert_eq!(path("anthropic"), "/v1/models?limit=1000");
    assert_eq!(path("gemini"), "/v1beta/models?pageSize=1000");
    assert_eq!(path("deepseek"), "/models");
}

#[test]
fn refuseless_models_carry_per_model_reasoning_efforts() {
    let p = conn("refuseless").provider().unwrap();
    // `/v1/models` lists each model's accepted levels (only some offer
    // `off`); the generic OpenAI parser must surface them for the
    // reasoning selector and the `/models` modal.
    let body = json!({"data": [
        {"id": "glm-5.3-abliterated", "object": "model",
         "reasoning_efforts": ["low", "high", "max"], "reasoning_default": "high"},
        {"id": "deepseek-v4.1-flash-abliterated", "object": "model",
         "reasoning_efforts": ["off", "low", "high", "max"]}
    ]});
    let list = p.parse_models(&body);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].efforts, ["low", "high", "max"]);
    assert_eq!(list[0].reasoning, Some(true));
    assert_eq!(list[1].efforts, ["off", "low", "high", "max"]);
    // Flat dialect: levels pass through; off is sent as none (accepted).
    let mut c = conn("refuseless");
    c.set("reasoning_effort", json!("off"));
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["reasoning_effort"], "none");
    c.set("reasoning_effort", json!("high"));
    let b = p.build_chat_body(&c.resolved(), &messages(), &[]);
    assert_eq!(b["reasoning_effort"], "high");
}

// --------------------------------------------------------- response parsers

#[test]
fn openai_chat_reasoning_extractors_cover_aliases_chunks_and_details() {
    // reasoning_content + content in one delta.
    let p = CatalogProvider {
        profile: profile("deepseek").unwrap(),
    };
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"reasoning_content":"think","content":"say"},"finish_reason":null}]}"#,
    );
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "think"));
    assert!(matches!(&ps[1], Piece::Text(t) if t == "say"));

    // `reasoning` field (Groq / Cerebras / vLLM recent).
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"reasoning":"groq-think"},"finish_reason":null}]}"#,
    );
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "groq-think"));

    // Mistral nested thinking chunks followed by text.
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"content":[{"type":"thinking","thinking":[{"type":"text","text":"step 1"},{"type":"text","text":" step 2"}]},{"type":"text","text":"answer"}]},"finish_reason":null}]}"#,
    );
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "step 1 step 2"));
    assert!(matches!(&ps[1], Piece::Text(t) if t == "answer"));

    // reasoning_details is a fallback only when no plain text field exists.
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"detail"}],"reasoning":"plain"},"finish_reason":null}]}"#,
    );
    assert_eq!(ps.len(), 1);
    assert!(
        matches!(&ps[0], Piece::Reason(r) if r == "plain"),
        "no double trace"
    );
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"detail"}]},"finish_reason":null}]}"#,
    );
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "detail"));

    // finish_reason emits Done even when the same chunk has content.
    let ps = p.parse_stream_line_pieces(
        r#"data: {"choices":[{"delta":{"content":"last"},"finish_reason":"stop"}]}"#,
    );
    assert!(matches!(&ps[0], Piece::Text(t) if t == "last"));
    assert!(matches!(ps.last(), Some(Piece::Done)));
    // A finish_reason-only chunk (no delta) still reports truncation.
    let ps = p.parse_stream_line_pieces(r#"data: {"choices":[{"finish_reason":"length"}]}"#);
    assert!(matches!(&ps[0], Piece::Truncated(r) if r == "length"));
    assert!(matches!(ps.last(), Some(Piece::Done)));
}

#[test]
fn stream_usage_expected_tracks_the_request_for_optional_profiles() {
    let p = CatalogProvider {
        profile: profile("huggingface").unwrap(),
    };
    let params = Map::new();
    assert!(p.stream_usage_expected(&params, &json!({"stream_options": {"include_usage": true}})));
    assert!(!p.stream_usage_expected(&params, &json!({})));
    let always = CatalogProvider {
        profile: profile("deepseek").unwrap(),
    };
    assert!(always.stream_usage_expected(&params, &json!({})));
    let never = CatalogProvider {
        profile: profile("anthropic").unwrap(),
    };
    assert!(
        !never.stream_usage_expected(&params, &json!({"stream_options": {"include_usage": true}}))
    );
}

#[tokio::test]
async fn non_streamed_reasoning_with_a_tool_call_is_not_dropped() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "reasoning_content": "why",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "roll_dice", "arguments": "{}"}
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })
    .to_string();
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.starts_with("POST /v1/chat/completions"), "{req}");
        write_response(&mut sock, "200 OK", &body).await;
    };
    let mut c = Connection::new("openai_cloud", "x").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("test-model"));
    c.set("stream", json!(false));
    let req = request_for(&c);
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 1, tx, http, None).await;
        let (mut reason, mut calls) = (String::new(), 0usize);
        while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await
        {
            match ev {
                crate::gen::GenEvent::Reason(r) => reason.push_str(&r),
                crate::gen::GenEvent::ToolCall(_) => calls += 1,
                crate::gen::GenEvent::Done => break,
                crate::gen::GenEvent::Error(e) => panic!("generation failed: {e}"),
                _ => {}
            }
        }
        (reason, calls)
    };
    let (_, (reason, calls)) = tokio::join!(server, client);
    assert_eq!(reason, "why");
    assert_eq!(calls, 1);
}

#[test]
fn partial_usage_with_cache_fields_keeps_the_full_prompt_total() {
    let p = CatalogProvider {
        profile: profile("anthropic").unwrap(),
    };
    let start = json!({
        "type": "message_start",
        "message": {"usage": {
            "input_tokens": 100, "cache_read_input_tokens": 50,
            "cache_creation_input_tokens": 10
        }}
    });
    let delta = json!({
        "type": "message_delta",
        "usage": {"output_tokens": 20, "cache_read_input_tokens": 50}
    });
    let mut acc = p.usage_delta_in(&start).expect("message_start usage");
    assert_eq!(acc.prompt_tokens, 160);
    acc.merge(p.usage_delta_in(&delta).expect("message_delta usage"));
    assert_eq!(acc.prompt_tokens, 160);
    assert_eq!(acc.completion_tokens, 20);
}

#[test]
fn huge_numeric_thinking_effort_does_not_overflow() {
    let mut c = conn("anthropic");
    c.set("reasoning_effort", json!(u64::MAX.to_string()));
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &[]).unwrap();
    assert_eq!(req.body["thinking"]["type"], "enabled");
    assert_eq!(req.body["thinking"]["budget_tokens"], json!(u64::MAX));
    assert_eq!(req.body["max_tokens"], json!(u64::MAX));
}

#[test]
fn anthropic_stream_and_full_parsers_handle_thinking_and_partial_usage() {
    let p = CatalogProvider {
        profile: profile("anthropic").unwrap(),
    };
    let start = json!({
        "type": "message_start",
        "message": {"usage": {"input_tokens": 100, "output_tokens": 1,
                             "cache_read_input_tokens": 50, "cache_creation_input_tokens": 10}}
    });
    let delta = json!({
        "type": "message_delta",
        "delta": {"stop_reason": "end_turn"},
        "usage": {"output_tokens": 80, "output_tokens_details": {"thinking_tokens": 30}}
    });
    let mut acc = p.usage_delta_in(&start).expect("message_start usage");
    assert_eq!(acc.prompt_tokens, 160, "input + cache read + cache write");
    assert_eq!(acc.cached_tokens, Some(50));
    assert_eq!(acc.cache_write_tokens, Some(10));
    acc.merge(p.usage_delta_in(&delta).expect("message_delta usage"));
    assert_eq!(acc.completion_tokens, 80);
    assert_eq!(acc.reasoning_tokens, Some(30));
    assert_eq!(acc.accounted_total(), 240, "prompt 160 + completion 80");

    let ps = p.parse_stream_line_pieces(
        r#"data: {"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"deep"}}"#,
    );
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "deep"));
    let ps = p.parse_stream_line_pieces(
        r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}"#,
    );
    assert!(matches!(&ps[0], Piece::Text(t) if t == "hello"));
    let ps = p.parse_stream_line_pieces(r#"data: {"type":"message_stop"}"#);
    assert!(matches!(&ps[0], Piece::Done));
    let ps = p.parse_stream_line_pieces(
        r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
    );
    assert!(matches!(&ps[0], Piece::Error(e) if e.contains("Overloaded")));

    let full = json!({
        "content": [
            {"type": "thinking", "thinking": "because"},
            {"type": "text", "text": "Hello "},
            {"type": "text", "text": "there"}
        ],
        "usage": {"input_tokens": 12, "output_tokens": 9,
                  "output_tokens_details": {"thinking_tokens": 4}}
    });
    assert_eq!(p.parse_reason_full(&full), "because");
    assert_eq!(p.parse_full(&full).as_deref(), Some("Hello there"));
    let u = p.usage_in(&full).unwrap();
    assert_eq!(u.prompt_tokens, 12);
    assert_eq!(u.reasoning_tokens, Some(4));
}

#[test]
fn gemini_stream_and_full_parsers_separate_thoughts_and_usage() {
    let p = CatalogProvider {
        profile: profile("gemini").unwrap(),
    };
    let line = r#"data: {"candidates":[{"content":{"parts":[{"text":"summary","thought":true},{"text":"answer"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"thoughtsTokenCount":7,"cachedContentTokenCount":2,"totalTokenCount":22}}"#;
    let ps = p.parse_stream_line_pieces(line);
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "summary"));
    assert!(matches!(&ps[1], Piece::Text(t) if t == "answer"));
    assert!(matches!(ps.last(), Some(Piece::Done)));
    let v: Value = serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap();
    let u = p.usage_delta_in(&v).unwrap();
    assert_eq!(u.prompt_tokens, 10);
    assert_eq!(u.completion_tokens, 5);
    assert_eq!(u.reasoning_tokens, Some(7));
    assert_eq!(u.cached_tokens, Some(2));
    assert_eq!(u.accounted_total(), 22, "totalTokenCount includes thoughts");
    assert_eq!(p.parse_full(&v).as_deref(), Some("answer"));
    assert_eq!(p.parse_reason_full(&v), "summary");
}

#[test]
fn cohere_stream_and_full_parsers_handle_thinking_and_usage() {
    let p = CatalogProvider {
        profile: profile("cohere").unwrap(),
    };
    let line =
        r#"data: {"type":"content-delta","delta":{"message":{"content":{"thinking":"plan"}}}}"#;
    let ps = p.parse_stream_line_pieces(line);
    assert!(matches!(&ps[0], Piece::Reason(r) if r == "plan"));
    let line = r#"data: {"type":"content-delta","delta":{"message":{"content":{"text":"done"}}}}"#;
    let ps = p.parse_stream_line_pieces(line);
    assert!(matches!(&ps[0], Piece::Text(t) if t == "done"));
    let ps = p.parse_stream_line_pieces(r#"data: {"type":"message-end"}"#);
    assert!(matches!(&ps[0], Piece::Done));
    let v =
        json!({"usage": {"tokens": {"input_tokens": 20, "output_tokens": 5}, "cached_tokens": 3}});
    let u = p.usage_delta_in(&v).unwrap();
    assert_eq!(u.accounted_total(), 25);
    assert_eq!(u.cached_tokens, Some(3));
    let full = json!({"message": {"content": [
        {"type": "thinking", "thinking": "why"},
        {"type": "text", "text": "ok"}
    ]}});
    assert_eq!(p.parse_reason_full(&full), "why");
    assert_eq!(p.parse_full(&full).as_deref(), Some("ok"));
}

// ------------------------------------------------------------- usage arithmetic

#[test]
fn usage_arithmetic_handles_xai_total_and_subset_reasoning() {
    let plain = Usage::new(10, 5);
    assert_eq!(plain.accounted_total(), 15);

    let openai = Usage {
        prompt_tokens: 10,
        completion_tokens: 105,
        total_tokens: Some(115),
        reasoning_tokens: Some(90),
        ..Usage::default()
    };
    assert_eq!(
        openai.accounted_total(),
        115,
        "reasoning is inside completion"
    );

    // xAI: total_tokens includes separately-reported reasoning.
    let p = CatalogProvider {
        profile: profile("xai").unwrap(),
    };
    let v = json!({"usage": {
        "prompt_tokens": 1269,
        "completion_tokens": 70,
        "total_tokens": 1476,
        "completion_tokens_details": {"reasoning_tokens": 137},
        "prompt_tokens_details": {"cached_tokens": 1152}
    }});
    let u = p.usage_in(&v).unwrap();
    assert_eq!(u.accounted_total(), 1476);
    assert_ne!(u.accounted_total(), 1269 + 70);
    assert_eq!(u.reasoning_tokens, Some(137));
    assert_eq!(u.cached_tokens, Some(1152));

    // Without total_tokens, only the outside-completion profile adds reasoning.
    let mut no_total = u;
    no_total.total_tokens = None;
    assert_eq!(no_total.accounted_total(), 1269 + 70 + 137);
    let mut openai_no_total = openai;
    openai_no_total.total_tokens = None;
    assert_eq!(openai_no_total.accounted_total(), 115);

    // merged: usage_merge_keeps_later_scalars_and_optional_breakdowns

    let mut a = Usage {
        prompt_tokens: 10,
        completion_tokens: 0,
        cached_tokens: Some(4),
        ..Usage::default()
    };
    a.merge(Usage {
        prompt_tokens: 0,
        completion_tokens: 20,
        reasoning_tokens: Some(8),
        total_tokens: Some(30),
        ..Usage::default()
    });
    assert_eq!(a.prompt_tokens, 10);
    assert_eq!(a.completion_tokens, 20);
    assert_eq!(a.cached_tokens, Some(4));
    assert_eq!(a.reasoning_tokens, Some(8));
    assert_eq!(a.total_tokens, Some(30));
    assert_eq!(a.accounted_total(), 30);
}

// --------------------------------------------------------------- count routes

#[test]
fn count_requests_have_the_documented_shapes_and_parsers() {
    let enabled = |id: &str| {
        let mut c = conn(id);
        c.set("use_tokenizer", json!(true));
        (c.clone(), c.provider().unwrap())
    };
    let msgs = messages();

    // OpenAI / Mistral: Responses-shaped input_tokens.
    let (c, p) = enabled("openai_cloud");
    let req = p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .unwrap();
    assert_eq!(req.path, "/v1/responses/input_tokens");
    assert_eq!(req.body["model"], "test-model");
    assert_eq!(req.body["input"][1]["content"], "Hello");
    assert_eq!(
        p.parse_count_response(&json!({"input_tokens": 17})),
        Some(17)
    );
    assert!(p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .is_some());
    let (c, p) = enabled("mistral");
    assert_eq!(
        p.count_request(&c, &c.resolved(), "x", &msgs).unwrap().path,
        "/v1/responses/input_tokens"
    );

    // Anthropic / Together: messages count with top-level system.
    for id in ["anthropic", "together"] {
        let (c, p) = enabled(id);
        let req = p
            .count_request(&c, &c.resolved(), "fallback", &msgs)
            .unwrap();
        assert_eq!(req.path, "/v1/messages/count_tokens");
        assert_eq!(req.body["system"], "Stay in character.");
        assert_eq!(req.body["messages"][0]["content"], "Hello");
        assert_eq!(
            p.parse_count_response(&json!({"input_tokens": 21})),
            Some(21)
        );
    }

    // Gemini: model in the path, contents + systemInstruction.
    let (c, p) = enabled("gemini");
    let req = p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .unwrap();
    assert_eq!(req.path, "/v1beta/models/test-model:countTokens");
    assert_eq!(req.body["contents"][0]["parts"][0]["text"], "Hello");
    assert_eq!(
        req.body["systemInstruction"]["parts"][0]["text"],
        "Stay in character."
    );
    assert_eq!(
        p.parse_count_response(&json!({"totalTokens": 16})),
        Some(16)
    );

    // Kimi: estimate-token-count.
    let (c, p) = enabled("moonshot");
    let req = p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .unwrap();
    assert_eq!(req.path, "/v1/tokenizers/estimate-token-count");
    assert_eq!(
        p.parse_count_response(&json!({"data": {"total_tokens": 80}})),
        Some(80)
    );

    // Text-only counts.
    let (c, p) = enabled("cohere");
    let req = p.count_request(&c, &c.resolved(), "hello", &msgs).unwrap();
    assert_eq!(
        (req.path.as_str(), req.body["text"].as_str()),
        ("/v1/tokenize", Some("hello"))
    );
    assert_eq!(
        p.parse_count_response(&json!({"tokens": [1, 2, 3]})),
        Some(3)
    );

    let (c, p) = enabled("featherless");
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(req.path, "/v1/tokenize");
    assert_eq!(p.parse_count_response(&json!({"tokens": [1, 2]})), Some(2));

    let (c, p) = enabled("llamacpp_server");
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(req.path, "/tokenize");
    assert_eq!(req.body["content"], "hello");
    assert_eq!(
        p.parse_count_response(&json!({"tokens": [1, 2, 3, 4]})),
        Some(4)
    );

    let (c, p) = enabled("vllm");
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(
        (req.path.as_str(), req.body["prompt"].as_str()),
        ("/tokenize", Some("hello"))
    );

    // SGLang accepts structured messages; text remains the fallback.
    let (c, p) = enabled("sglang");
    let req = p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .unwrap();
    assert_eq!(req.path, "/tokenize");
    assert_eq!(req.body["messages"][1]["content"], "Hello");
    assert!(req.body.get("prompt").is_none());
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(req.body["prompt"], "hello");
    assert_eq!(p.parse_count_response(&json!({"count": 13})), Some(13));

    // MLX-LM server_v2 exposes the Anthropic count route as a local route.
    let (c, p) = enabled("mlxlm");
    let req = p
        .count_request(&c, &c.resolved(), "fallback", &msgs)
        .unwrap();
    assert_eq!(req.path, "/v1/messages/count_tokens");
    assert_eq!(req.body["system"], "Stay in character.");

    let (c, p) = enabled("koboldcpp");
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(req.path, "/api/extra/tokencount");
    assert_eq!(
        p.parse_count_response(&json!({"value": 9, "ids": [1]})),
        Some(9)
    );

    let (c, p) = enabled("tabbyapi");
    let req = p.count_request(&c, &c.resolved(), "hello", &msgs).unwrap();
    assert_eq!(req.path, "/v1/token/encode");
    assert!(
        req.body["text"].is_array(),
        "Tabby accepts structured messages"
    );
    assert_eq!(
        p.parse_count_response(&json!({"tokens": [1, 2], "length": 2})),
        Some(2)
    );

    let (c, p) = enabled("localai");
    let req = p.count_request(&c, &c.resolved(), "hello", &[]).unwrap();
    assert_eq!(
        (req.path.as_str(), req.body["content"].as_str()),
        ("/v1/tokenize", Some("hello"))
    );
}

// -------------------------------------------------------- model metadata

#[test]
fn model_metadata_dialects_feed_efforts_and_reasoning_flags() {
    // Requesty live shape: top-level supports_reasoning + reasoning.supported_efforts.
    let requesty = json!({"id": "r", "supports_reasoning": true,
        "reasoning": {"supported_efforts": ["min", "Low", "high", "low"]}});
    assert_eq!(efforts_of(&requesty), ["min", "low", "high"]);
    assert_eq!(reasoning_of_entry(&requesty), Some(true));
    let requesty_plain = json!({"id": "x", "supports_reasoning": false, "reasoning": null});
    assert_eq!(reasoning_of_entry(&requesty_plain), Some(false));

    // NanoGPT live detailed model list: reasoning_efforts + capabilities.
    let np = CatalogProvider {
        profile: profile("nanogpt").unwrap(),
    };
    assert_eq!(np.model_source().unwrap().path, "/v1/models?detailed=true");
    let detailed = np.parse_models(&json!({"data": [{
        "id": "dealignai/qwen4-35b-a3b-abliterated",
        "name": "Qwen4 35B A3B Abliterated",
        "context_length": 262144,
        "max_output_tokens": 128000,
        "capabilities": {"reasoning": true, "vision": false},
        "reasoning_efforts": ["none", "low", "medium", "high", "max"],
        "reasoning": {"supported_efforts": ["none", "low", "medium", "high", "max"],
                      "default_enabled": true, "toggleable": true},
        "supported_parameters": ["include_reasoning", "reasoning", "reasoning_effort"]
    }]}));
    assert_eq!(detailed.len(), 1);
    assert_eq!(detailed[0].context, Some(262144));
    assert_eq!(detailed[0].max_output, Some(128000));
    assert_eq!(
        detailed[0].efforts,
        ["none", "low", "medium", "high", "max"]
    );
    assert_eq!(detailed[0].reasoning, Some(true));

    // OpenRouter live shape: reasoning.supported_efforts + supported_parameters.
    let openrouter = json!({"id": "prime-intellect/intellect-4",
        "reasoning": {"mandatory": true, "supported_efforts": ["max", "high", "low"]},
        "supported_parameters": ["include_reasoning", "reasoning", "reasoning_effort"]});
    assert_eq!(efforts_of(&openrouter), ["max", "high", "low"]);
    assert_eq!(reasoning_of_entry(&openrouter), Some(true));

    // Venice: reasoningEffortOptions.
    let venice = json!({"id": "v", "model_spec": {"capabilities": {
        "supportsReasoning": true, "supportsReasoningEffort": true,
        "reasoningEffortOptions": ["none", "low", "medium", "high"]
    }}});
    assert_eq!(efforts_of(&venice), ["none", "low", "medium", "high"]);
    assert_eq!(reasoning_of_entry(&venice), Some(true));

    // Vercel: reasoning_options[] with an effort entry and a toggle entry.
    let vercel = json!({"id": "g", "reasoning_options": [
        {"type": "effort", "values": ["low", "medium", "high"]},
        {"type": "toggle"}
    ]});
    assert_eq!(efforts_of(&vercel), ["low", "medium", "high"]);
    assert_eq!(reasoning_of_entry(&vercel), Some(true));

    // HF router: reasoning.supported_efforts + mandatory.
    let hf = json!({"id": "zai-org/GLM-5.3", "reasoning": {"supported_efforts": ["low", "high"], "mandatory": true}});
    assert_eq!(efforts_of(&hf), ["low", "high"]);
    assert_eq!(reasoning_of_entry(&hf), Some(true));
    assert_eq!(
        efforts_for_model("zai-org/GLM-5.3", None),
        Vec::<String>::new()
    );

    // LM Studio live shape: key/display_name/max_context_length, non-LLM
    // entries skipped, reasoning nested under capabilities.reasoning.
    let lp = CatalogProvider {
        profile: profile("lmstudio").unwrap(),
    };
    let lm = lp.parse_models(&json!({"models": [
        {"type": "llm", "key": "google/gemma-4-26b-a4b", "display_name": "Gemma 4 26B A4B",
         "max_context_length": 262144,
         "loaded_instances": [{"id": "google/gemma-4-26b-a4b", "config": {"context_length": 4096}}],
         "capabilities": {"reasoning": {"allowed_options": ["off", "on"], "default": "on"}}},
        {"type": "embedding", "key": "text-embedding-nomic", "display_name": "Nomic Embed",
         "max_context_length": 2048}
    ]}));
    assert_eq!(lm.len(), 1);
    assert_eq!(lm[0].id, "google/gemma-4-26b-a4b");
    assert_eq!(lm[0].name, "Gemma 4 26B A4B");
    assert_eq!(lm[0].context, Some(262144));
    assert_eq!(lm[0].efforts, ["off", "on"]);
    assert_eq!(lm[0].reasoning, Some(true));
    let lm_nested = json!({"key": "m", "type": "llm",
        "capabilities": {"reasoning": {"allowed_options": ["off", "low", "high"]}}});
    assert_eq!(efforts_of(&lm_nested), ["off", "low", "high"]);
    assert_eq!(reasoning_of_entry(&lm_nested), Some(true));

    // Ollama chat-compat profile enriches /v1/models entries via /api/show.
    let op = CatalogProvider {
        profile: profile("ollama_chat").unwrap(),
    };
    assert_eq!(
        op.model_detail_request("qwen3:32b"),
        Some(("/api/show", json!({"model": "qwen3:32b"})))
    );
    let mut oe = ModelEntry {
        id: "qwen3:32b".into(),
        ..ModelEntry::default()
    };
    op.apply_model_detail(
        &mut oe,
        &json!({"capabilities": ["completion", "thinking"],
                "thinking": {"values": ["low", "high"], "default": "high"}}),
    );
    assert_eq!(oe.efforts, ["low", "high"]);
    assert_eq!(oe.reasoning, Some(true));
    let xp = CatalogProvider {
        profile: profile("xai").unwrap(),
    };
    assert_eq!(xp.model_detail_request("grok"), None);

    // OpenRouter style supported_parameters still gates non-reasoning models.
    let plain = json!({"id": "p", "supported_parameters": ["temperature"]});
    assert_eq!(reasoning_of_entry(&plain), Some(false));
    let why = json!({"id": "w", "supported_parameters": ["reasoning"]});
    assert_eq!(reasoning_of_entry(&why), Some(true));

    // Native model lists parse Gemini's models[] and Anthropic's data[].
    let gp = CatalogProvider {
        profile: profile("gemini").unwrap(),
    };
    let g = gp.parse_models(&json!({"models": [
        {"name": "models/gemini-helium", "displayName": "Gemini Helium", "inputTokenLimit": 1048576, "outputTokenLimit": 65536}
    ]}));
    assert_eq!(g[0].id, "gemini-helium");
    assert_eq!(g[0].name, "Gemini Helium");
    assert_eq!(g[0].context, Some(1048576));
    let ap = CatalogProvider {
        profile: profile("anthropic").unwrap(),
    };
    let a = ap.parse_models(
        &json!({"data": [{"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5"}]}),
    );
    assert_eq!(a[0].id, "claude-opus-5-5");
    assert_eq!(a[0].name, "Claude Opus 5.5");
    // LM Studio lists via /api/v1/models with reasoning.allowed_options.
    let lp = CatalogProvider {
        profile: profile("lmstudio").unwrap(),
    };
    assert_eq!(lp.model_source().unwrap().path, "/api/v1/models");
    let lm = lp.parse_models(&json!({"models": [
        {"id": "qwen", "reasoning": {"allowed_options": ["off", "low", "high"]}}
    ]}));
    assert_eq!(lm[0].id, "qwen");
    assert_eq!(lm[0].efforts, ["off", "low", "high"]);
    assert_eq!(lm[0].reasoning, Some(true));
}

#[test]
fn provider_model_lists_parse_documented_reasoning_metadata_and_paths() {
    // xAI `/v1/models`: capabilities.reasoning_effort is the accepted list.
    let xp = CatalogProvider {
        profile: profile("xai").unwrap(),
    };
    let xs = xp.parse_models(&json!({"object": "list", "data": [
        {"id": "grok-4.7", "name": "Grok 4.7", "context_length": 500000,
         "capabilities": {"reasoning_effort": ["low", "medium", "high", "xhigh"],
                          "default_reasoning_effort": "high"}},
        {"id": "grok-plain", "capabilities": {"reasoning_effort": []}}
    ]}));
    assert_eq!(xs[0].efforts, ["low", "medium", "high", "xhigh"]);
    assert_eq!(xs[0].reasoning, Some(true));
    assert_eq!(xs[0].context, Some(500000));
    assert!(xs[1].efforts.is_empty());
    assert_eq!(xs[1].reasoning, Some(false));

    // Anthropic `/v1/models`: capabilities.effort per-level flags + thinking.
    let ap = CatalogProvider {
        profile: profile("anthropic").unwrap(),
    };
    let a = ap.parse_models(&json!({"data": [{
        "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5",
        "max_input_tokens": 200000, "max_tokens": 64000,
        "capabilities": {
            "thinking": {"supported": true, "types": {"adaptive": {"supported": true}}},
            "effort": {
                "low": {"supported": true}, "medium": {"supported": true},
                "high": {"supported": true}, "max": {"supported": true},
                "xhigh": null, "supported": true
            }
        }
    }]}));
    assert_eq!(a[0].efforts, ["low", "medium", "high", "max"]);
    assert_eq!(a[0].reasoning, Some(true));
    assert_eq!(a[0].context, Some(200000));
    assert_eq!(a[0].max_output, Some(64000));
    // Extended thinking without effort levels still declares reasoning.
    let a2 = ap.parse_models(&json!({"data": [{
        "id": "claude-haiku", "capabilities": {
            "thinking": {"supported": true},
            "effort": {"low": {"supported": false}, "medium": {"supported": false},
                       "high": {"supported": false}, "max": {"supported": false},
                       "xhigh": null, "supported": false}
        }
    }]}));
    assert!(a2[0].efforts.is_empty());
    assert_eq!(a2[0].reasoning, Some(true));

    // DeepSeek: `/models` (not `/v1/models`) with effort.supported_levels.
    let dp = CatalogProvider {
        profile: profile("deepseek").unwrap(),
    };
    assert_eq!(dp.model_source().unwrap().path, "/models");
    let ds = dp.parse_models(&json!({"object": "list", "data": [{
        "id": "deepseek-flash", "name": "DeepSeek-V4.1-Flash",
        "context_window": 1048576, "max_output_tokens": 393216,
        "effort": {"supported_levels": ["low", "high", "max"], "default_level": "high"}
    }]}));
    assert_eq!(ds[0].efforts, ["low", "high", "max"]);
    assert_eq!(ds[0].reasoning, Some(true));
    assert_eq!(ds[0].context, Some(1048576));
    assert_eq!(ds[0].max_output, Some(393216));

    // Volcengine Ark: base /api/v3 -> `/models`, with effort.supported_levels.
    let vp = CatalogProvider {
        profile: profile("volcengine").unwrap(),
    };
    assert_eq!(vp.model_source().unwrap().path, "/models");
    let vs = vp.parse_models(&json!({"object": "list", "data": [{
        "id": "doubao-seed-2-1-pro-260915", "name": "doubao-seed-2-1-pro",
        "context_window": 1048576, "max_output_tokens": 262144,
        "effort": {"supported_levels": ["none", "low", "medium", "high", "max"]},
        "features": {"thinking": {"type": "enabled"}}
    }]}));
    assert_eq!(vs[0].efforts, ["none", "low", "medium", "high", "max"]);
    assert_eq!(vs[0].reasoning, Some(true));
    assert_eq!(vs[0].context, Some(1048576));
    assert_eq!(vs[0].max_output, Some(262144));

    // Z.ai: `/api/paas/v4/models` lists ids; `/api/v1/models` has details.
    let zp = CatalogProvider {
        profile: profile("zai").unwrap(),
    };
    assert_eq!(zp.model_source().unwrap().path, "/models");
    assert_eq!(zp.model_extra_source(), Some("/api/v1/models"));
    let zs = zp.parse_extra_models(&json!({"models": [{
        "slug": "glm-5.3", "display_name": "GLM-5.3", "context_window": 1048576,
        "supported_reasoning_levels": [
            {"effort": "low", "description": "Light"},
            {"effort": "high", "description": "Enhanced"},
            {"effort": "max", "description": "Deep"}
        ]
    }]}));
    assert_eq!(zs[0].id, "glm-5.3");
    assert_eq!(zs[0].name, "GLM-5.3");
    assert_eq!(zs[0].context, Some(1048576));
    assert_eq!(zs[0].efforts, ["low", "high", "max"]);
    assert_eq!(zs[0].reasoning, Some(true));

    // Cohere `/v1/models`: {"models":[{"name", "context_length", "features"}]}.
    let cp = CatalogProvider {
        profile: profile("cohere").unwrap(),
    };
    assert_eq!(cp.model_source().unwrap().path, "/v1/models?page_size=1000");
    let cs = cp.parse_models(&json!({"models": [
        {"name": "command-a-reasoning", "context_length": 256000,
         "features": ["json_mode", "tools", "reasoning"]},
        {"name": "command-a", "context_length": 128000, "features": ["json_mode"]}
    ]}));
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0].id, "command-a-reasoning");
    assert_eq!(cs[0].context, Some(256000));
    assert_eq!(cs[0].reasoning, Some(true));
    assert!(cs[0].efforts.is_empty());
    assert_eq!(cs[1].id, "command-a");
    assert!(cs[1].reasoning.is_none());

    // Gemini models[].thinking boolean; Together returns a top-level array.
    let gp = CatalogProvider {
        profile: profile("gemini").unwrap(),
    };
    let gs = gp.parse_models(&json!({"models": [{
        "name": "models/gemini-helium", "displayName": "Gemini Helium",
        "inputTokenLimit": 1048576, "outputTokenLimit": 65536, "thinking": true
    }]}));
    assert_eq!(gs[0].reasoning, Some(true));
    assert!(gs[0].efforts.is_empty());
    let tp = CatalogProvider {
        profile: profile("together").unwrap(),
    };
    assert_eq!(tp.model_source().unwrap().path, "/v1/models");
    let ts = tp.parse_models(&json!([{
        "id": "deepseek-ai/DeepSeek-V4.1-Flash", "display_name": "DeepSeek V4.1 Flash",
        "type": "chat", "context_length": 1000000
    }]));
    assert_eq!(ts[0].id, "deepseek-ai/DeepSeek-V4.1-Flash");
    assert_eq!(ts[0].context, Some(1000000));

    // Provider-specific catalog paths and metadata fields.
    let cp = CatalogProvider {
        profile: profile("cometapi").unwrap(),
    };
    assert_eq!(cp.model_source().unwrap().path, "/api/models");
    let cl = CatalogProvider {
        profile: profile("cloudflare").unwrap(),
    };
    assert_eq!(
        cl.model_source().unwrap().path,
        "/models/search?format=openrouter"
    );
    let fp = CatalogProvider {
        profile: profile("featherless").unwrap(),
    };
    assert_eq!(fp.model_source().unwrap().path, "/v1/models?all=true");
    let np = CatalogProvider {
        profile: profile("nebius").unwrap(),
    };
    assert_eq!(np.model_source().unwrap().path, "/v1/models?verbose=true");
    let ns = np.parse_models(&json!({"data": [{
        "id": "deepseek-ai/DeepSeek-V4-Pro", "name": "DeepSeek V4 Pro",
        "context_length": 131072, "supported_features": ["tools", "reasoning"]
    }]}));
    assert_eq!(ns[0].context, Some(131072));
    assert_eq!(ns[0].reasoning, Some(true));

    // DeepInfra metadata.* tags/limits, Novita features/context_size,
    // Baidu/Chutes supported_features and max_output_length, AIMLAPI info.*.
    let di = json!({"id": "deepseek-ai/DeepSeek-V4-Flash", "metadata": {
        "context_length": 1048576, "max_tokens": 1048576,
        "tags": ["chat", "reasoning_effort", "reasoning"]}});
    assert_eq!(efforts_of(&di), Vec::<String>::new());
    assert_eq!(reasoning_of_entry(&di), Some(true));
    assert_eq!(super::super::openai_compat::context_of(&di), Some(1048576));
    assert_eq!(
        super::super::openai_compat::max_output_of(&di),
        Some(1048576)
    );
    let novita = json!({"id": "deepseek/deepseek-v4.1-flash",
        "context_size": 1048576, "max_output_tokens": 393216,
        "features": ["serverless", "reasoning"]});
    assert_eq!(reasoning_of_entry(&novita), Some(true));
    assert_eq!(
        super::super::openai_compat::context_of(&novita),
        Some(1048576)
    );
    assert_eq!(
        super::super::openai_compat::max_output_of(&novita),
        Some(393216)
    );
    let chutes = json!({"id": "Qwen/Qwen3.8-27B-TEE",
        "context_length": 262144, "max_output_length": 65536,
        "supported_features": ["tools", "reasoning"]});
    assert_eq!(reasoning_of_entry(&chutes), Some(true));
    assert_eq!(
        super::super::openai_compat::max_output_of(&chutes),
        Some(65536)
    );
    let aiml = json!({"id": "aimlapi/muse", "info": {
        "contextLength": 262144, "outputMax": 32768}, "tags": []});
    assert_eq!(super::super::openai_compat::context_of(&aiml), Some(262144));
    assert_eq!(
        super::super::openai_compat::max_output_of(&aiml),
        Some(32768)
    );
    assert_eq!(
        reasoning_of_entry(&json!({"id": "moon", "supports_thinking": true})),
        Some(true)
    );
    assert_eq!(
        reasoning_of_entry(&json!({"id": "cerebras", "capabilities": {"reasoning": true}})),
        Some(true)
    );
    assert_eq!(
        reasoning_of_entry(&json!({"id": "f", "features": {"reasoning": true}})),
        Some(true)
    );
}

// -------------------------------------------------- end-to-end mock HTTP tests

async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = sock.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(pos) = text.find("\r\n\r\n") {
            let len: usize = text[..pos]
                .lines()
                .find_map(|l| {
                    l.strip_prefix("content-length:")
                        .or_else(|| l.strip_prefix("Content-Length:"))
                })
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            if buf.len() >= pos + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

async fn write_response(sock: &mut tokio::net::TcpStream, status: &str, body: &str) {
    use tokio::io::AsyncWriteExt;
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    sock.write_all(resp.as_bytes()).await.unwrap();
    let _ = sock.shutdown().await;
}

async fn collect_events(
    rx: &mut tokio::sync::mpsc::Receiver<crate::gen::GenMsg>,
) -> (String, String, Vec<Usage>) {
    use crate::gen::GenEvent;
    let (mut text, mut reason) = (String::new(), String::new());
    let mut usage = Vec::new();
    while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
        match ev {
            GenEvent::Chunk(t, _) => text.push_str(&t),
            GenEvent::Reason(r) => reason.push_str(&r),
            GenEvent::Usage(u) => usage.push(u),
            GenEvent::ToolCall(_) => {}
            GenEvent::Done => break,
            GenEvent::Error(e) => panic!("generation failed: {e}"),
        }
    }
    (text, reason, usage)
}

fn request_for(c: &Connection) -> crate::conn::DirectRequest {
    crate::conn::build_request(c, "ignored", &messages(), &[]).unwrap()
}

#[tokio::test]
async fn openai_catalog_stream_emits_reasoning_text_and_one_normalized_usage() {
    use std::sync::Arc;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"reasoning\":\"think \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1269,\"completion_tokens\":70,\"total_tokens\":1476,\"completion_tokens_details\":{\"reasoning_tokens\":137},\"prompt_tokens_details\":{\"cached_tokens\":1152}}}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.starts_with("POST /v1/chat/completions"), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = Connection::new("xai", "x").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("grok-test"));
    c.set("reasoning_effort", json!("high"));
    let req = request_for(&c);
    assert_eq!(req.body["reasoning_effort"], "high");
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 1, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, reason, usage)) = tokio::join!(server, client);
    assert_eq!(text, "Hello");
    assert_eq!(reason, "think ");
    assert_eq!(usage.len(), 1, "one merged usage event, not one per chunk");
    assert_eq!(usage[0].accounted_total(), 1476);
    assert_eq!(usage[0].reasoning_tokens, Some(137));
    let _ = Arc::new(0);
}

#[tokio::test]
async fn anthropic_native_stream_merges_partial_usage_and_thinking() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":1,\"cache_read_input_tokens\":50}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"why\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"answer\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":20,\"output_tokens_details\":{\"thinking_tokens\":5}}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.starts_with("POST /v1/messages"), "{req}");
        assert!(req.to_lowercase().contains("x-api-key: sk-ant"), "{req}");
        assert!(req.to_lowercase().contains("anthropic-version:"), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = Connection::new("anthropic", "a").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "sk-ant-test".into();
    c.set("model", json!("claude-test"));
    c.set("reasoning_effort", json!("high"));
    let req = request_for(&c);
    assert_eq!(req.body["thinking"]["type"], "adaptive");
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 2, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, reason, usage)) = tokio::join!(server, client);
    assert_eq!(text, "answer");
    assert_eq!(reason, "why");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].prompt_tokens, 150);
    assert_eq!(usage[0].completion_tokens, 20);
    assert_eq!(usage[0].reasoning_tokens, Some(5));
    assert_eq!(usage[0].accounted_total(), 170);
}

#[tokio::test]
async fn aborted_stream_options_retries_once_without_it_before_bytes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":1,\"total_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        // First request with stream_options -> HTTP 400 before streaming.
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(
            req.contains("stream_options"),
            "first attempt has it: {req}"
        );
        write_response(
            &mut sock,
            "400 Bad Request",
            r#"{"error":{"message":"stream_options unsupported"}}"#,
        )
        .await;
        // Retry must omit it and succeed.
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(!req.contains("stream_options"), "retry omits it: {req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = Connection::new("huggingface", "hf").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "hf_test".into();
    c.set("model", json!("test-model"));
    let req = request_for(&c);
    assert!(req.body.get("stream_options").is_some());
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 3, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, _, usage)) = tokio::join!(server, client);
    assert_eq!(text, "ok");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].accounted_total(), 5);
}

#[tokio::test]
async fn nonstream_reasoning_is_emitted_without_extract_think() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = r#"{"choices":[{"message":{"role":"assistant","content":"visible","reasoning_content":"hidden reason"}}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _ = read_request(&mut sock).await;
        write_response(&mut sock, "200 OK", body).await;
    };
    let mut c = conn("deepseek");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("stream", json!(false));
    let req = request_for(&c);
    assert!(!req.extract_think);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 4, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, reason, usage)) = tokio::join!(server, client);
    assert_eq!(text, "visible");
    assert_eq!(
        reason, "hidden reason",
        "provider reasoning is not preset-gated"
    );
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].accounted_total(), 5);
}

#[tokio::test]
async fn gemini_native_stream_and_cohere_native_stream_end_to_end() {
    // Gemini native SSE.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"thought\",\"thought\":true}]},\"finishReason\":null}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2,\"thoughtsTokenCount\":4,\"totalTokenCount\":9}}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.contains(":streamGenerateContent?alt=sse"), "{req}");
        assert!(
            req.to_lowercase().contains("x-goog-api-key: g-key"),
            "{req}"
        );
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = Connection::new("gemini", "g").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "g-key".into();
    c.set("model", json!("gemini-helium"));
    let req = request_for(&c);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 5, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, reason, usage)) = tokio::join!(server, client);
    assert_eq!(text, "hi");
    assert_eq!(reason, "thought");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].accounted_total(), 9);

    // Cohere native SSE.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"type\":\"content-delta\",\"delta\":{\"message\":{\"content\":{\"thinking\":\"plan\"}}}}\n\n",
        "data: {\"type\":\"content-delta\",\"delta\":{\"message\":{\"content\":{\"text\":\"ok\"}}}}\n\n",
        "data: {\"type\":\"message-end\",\"delta\":{\"usage\":{\"tokens\":{\"input_tokens\":7,\"output_tokens\":3}}}}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.starts_with("POST /v2/chat"), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = Connection::new("cohere", "c").unwrap();
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "co-key".into();
    c.set("model", json!("command-a-reasoning"));
    let req = request_for(&c);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 6, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, reason, usage)) = tokio::join!(server, client);
    assert_eq!(text, "ok");
    assert_eq!(reason, "plan");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].accounted_total(), 10);
}

/// A usage-less stream must not fabricate an exact report.
#[tokio::test]
async fn missing_stream_usage_emits_no_usage_event() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"only text\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _ = read_request(&mut sock).await;
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("chutes");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    let req = request_for(&c);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 7, tx, http, None).await;
        collect_events(&mut rx).await
    };
    let (_, (text, _, usage)) = tokio::join!(server, client);
    assert_eq!(text, "only text");
    assert!(
        usage.is_empty(),
        "no usage report arrived, so none is emitted"
    );
}

#[test]
fn stream_errors_usage_nulls_and_system_only_count_requests() {
    // Gemini SSE error payload is an error piece, not skipped.
    let p = CatalogProvider {
        profile: profile("gemini").unwrap(),
    };
    assert!(matches!(
        gemini_step(r#"data: {"error":{"code":429,"message":"quota exceeded"}}"#).as_slice(),
        [Piece::Error(e)] if e.contains("quota exceeded")
    ));
    // Null detail fields do not shadow a later non-null fallback.
    let u = parse_usage_obj(
        &json!({
            "prompt_tokens": 10,
            "completion_tokens": 5,
            "completion_tokens_details": {"reasoning_tokens": null},
            "output_tokens_details": {"reasoning_tokens": 7},
            "prompt_tokens_details": {"cached_tokens": null},
            "input_tokens_details": {"cached_tokens": 4}
        }),
        false,
    )
    .unwrap();
    assert_eq!(u.reasoning_tokens, Some(7));
    assert_eq!(u.cached_tokens, Some(4));
    // Anthropic count with only a system message sends the fallback text as
    // a user turn, never a system role inside `messages`.
    let msgs = vec![ChatMsg {
        role: "system".into(),
        content: "Stay in character.".into(),
        name: None,
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_error: false,
        attachments: Vec::new(),
        local_media_trusted: false,
    }];
    let mut params = Map::new();
    params.insert("model".into(), json!("claude-test"));
    let req = count_body(&profile("anthropic").unwrap(), &params, "Hi", &msgs).unwrap();
    assert_eq!(req.body["system"], "Stay in character.");
    assert_eq!(req.body["messages"][0]["role"], "user");
    assert_eq!(req.body["messages"][0]["content"], "Hi");
    let _ = p;
}

// ------------------------------------------------------- tool calling

fn tool_history() -> Vec<ChatMsg> {
    let call =
        crate::tools::ToolCall::new("call_1", crate::tools::ROLL_DICE, r#"{"formula":"2d6+1"}"#);
    vec![
        ChatMsg {
            role: "system".into(),
            content: "Stay in character.".into(),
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
            content: "Roll for me".into(),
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
            content: String::new(),
            name: None,
            tool_calls: vec![call],
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
        ChatMsg {
            role: "tool".into(),
            content: r#"{"formula":"2d6+1","rolls":[2,5],"total":8}"#.into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: Some("call_1".into()),
            tool_name: Some(crate::tools::ROLL_DICE.into()),
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
    ]
}

#[test]
fn tool_definitions_and_history_are_encoded_for_each_protocol() {
    let tools = crate::tools::specs();

    // OpenAI Chat (catalog) and the generic Chat provider share the shape.
    for c in [conn("openai_cloud"), Connection::new("chat", "t").unwrap()] {
        let req =
            crate::conn::build_request_with_tools(&c, "", &tool_history(), &[], &tools).unwrap();
        let body = &req.body;
        assert!(req.tools_offered);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "roll_dice");
        assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");
        let msgs = body["messages"].as_array().unwrap();
        let acall = msgs
            .iter()
            .find(|m| m.get("tool_calls").is_some())
            .expect("assistant tool call");
        assert!(acall["content"].is_null());
        assert_eq!(acall["tool_calls"][0]["id"], "call_1");
        assert_eq!(acall["tool_calls"][0]["function"]["name"], "roll_dice");
        let tres = msgs
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool result");
        assert_eq!(tres["tool_call_id"], "call_1");
        assert!(tres["content"].as_str().unwrap().contains("\"total\":8"));
    }

    // Anthropic Messages: input_schema tools, tool_use / tool_result blocks.
    let mut a = conn("anthropic");
    a.api_key = "k".into();
    let req = crate::conn::build_request_with_tools(&a, "", &tool_history(), &[], &tools).unwrap();
    let body = &req.body;
    assert!(req.tools_offered);
    assert_eq!(body["tool_choice"], json!({"type": "auto"}));
    assert_eq!(body["tools"][0]["name"], "roll_dice");
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(body["system"], "Stay in character.");
    let msgs = body["messages"].as_array().unwrap();
    let acall = msgs
        .iter()
        .find(|m| m["role"] == "assistant" && m["content"].is_array())
        .expect("assistant content blocks");
    let tool_use = acall["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("tool_use block");
    assert_eq!(tool_use["id"], "call_1");
    assert_eq!(tool_use["name"], "roll_dice");
    assert_eq!(tool_use["input"]["formula"], "2d6+1");
    let tres = msgs
        .iter()
        .find(|m| m["role"] == "user" && m["content"].is_array())
        .expect("tool result user block");
    let result = tres["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_result")
        .expect("tool_result block");
    assert_eq!(result["tool_use_id"], "call_1");
    assert!(result["content"].as_str().unwrap().contains("\"total\":8"));

    // Gemini: functionDeclarations, functionCall / functionResponse parts.
    let mut g = conn("gemini");
    g.api_key = "k".into();
    let req = crate::conn::build_request_with_tools(&g, "", &tool_history(), &[], &tools).unwrap();
    let body = &req.body;
    assert!(req.tools_offered);
    assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");
    assert_eq!(
        body["tools"][0]["functionDeclarations"][0]["name"],
        "roll_dice"
    );
    let contents = body["contents"].as_array().unwrap();
    let model = contents
        .iter()
        .find(|c| c["role"] == "model")
        .expect("model content");
    let fc = model["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p.get("functionCall").is_some())
        .expect("functionCall part");
    assert_eq!(fc["functionCall"]["name"], "roll_dice");
    assert_eq!(fc["functionCall"]["args"]["formula"], "2d6+1");
    let result_content = contents
        .iter()
        .rev()
        .find(|c| {
            c["parts"]
                .as_array()
                .is_some_and(|p| p.iter().any(|x| x.get("functionResponse").is_some()))
        })
        .expect("functionResponse content");
    let fr = result_content["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p.get("functionResponse").is_some())
        .unwrap();
    assert_eq!(fr["functionResponse"]["name"], "roll_dice");
    assert_eq!(fr["functionResponse"]["response"]["total"], 8);
}

#[test]
fn complete_tool_call_bodies_parse_for_each_protocol() {
    let openai = json!({"choices":[{"message":{"role":"assistant","content":null,
        "tool_calls":[{"id":"c1","type":"function","function":{"name":"roll_dice","arguments":"{\"formula\":\"d20\"}"}}]}}]});
    let calls = conn("openai_cloud")
        .provider()
        .unwrap()
        .parse_tool_calls_full(&openai);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "roll_dice");

    let anthropic = json!({"content":[{"type":"tool_use","id":"u1","name":"get_time","input":{}}]});
    let calls = conn("anthropic")
        .provider()
        .unwrap()
        .parse_tool_calls_full(&anthropic);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "u1");
    assert_eq!(calls[0].name, "get_time");

    let gemini = json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"search_chat","args":{"query":"dragon"}}}]}}]});
    let calls = conn("gemini")
        .provider()
        .unwrap()
        .parse_tool_calls_full(&gemini);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "search_chat");
    assert_eq!(calls[0].parsed_arguments().unwrap()["query"], "dragon");
}

async fn collect_tool_events(
    rx: &mut tokio::sync::mpsc::Receiver<crate::gen::GenMsg>,
) -> (String, Vec<crate::tools::ToolCall>) {
    use crate::gen::GenEvent;
    let (mut text, mut calls) = (String::new(), Vec::new());
    while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
        match ev {
            GenEvent::Chunk(t, _) => text.push_str(&t),
            GenEvent::Reason(_) | GenEvent::Usage(_) => {}
            GenEvent::ToolCall(c) => calls.push(c),
            GenEvent::Done => break,
            GenEvent::Error(e) => panic!("generation failed: {e}"),
        }
    }
    (text, calls)
}

#[tokio::test]
async fn openai_native_stream_accumulates_fragmented_tool_calls() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"roll_dice\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"formula\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"2d6\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.contains("\"tools\""), "{req}");
        assert!(req.contains("\"function\""), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("openai_cloud");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("test-model"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 21, tx, http, None).await;
        collect_tool_events(&mut rx).await
    };
    let (_, (text, calls)) = tokio::join!(server, client);
    assert_eq!(text, "");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_a");
    assert_eq!(calls[0].name, "roll_dice");
    assert_eq!(calls[0].arguments, r#"{"formula":"2d6"}"#);
}

#[tokio::test]
async fn anthropic_native_stream_accumulates_tool_use_input_deltas() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"roll_dice\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"formula\\\":\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"d20\\\"}\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.contains("\"input_schema\""), "{req}");
        assert!(req.contains("\"tool_choice\""), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("anthropic");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "sk-ant-test".into();
    c.set("model", json!("claude-test"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 22, tx, http, None).await;
        collect_tool_events(&mut rx).await
    };
    let (_, (text, calls)) = tokio::join!(server, client);
    assert_eq!(text, "");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "toolu_1");
    assert_eq!(calls[0].name, "roll_dice");
    assert_eq!(calls[0].arguments, r#"{"formula":"d20"}"#);
}

#[tokio::test]
async fn gemini_native_stream_emits_function_call_parts() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"search_chat\",\"args\":{\"query\":\"dragon\"}}}]},\"finishReason\":\"STOP\"}]}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(req.contains("\"functionDeclarations\""), "{req}");
        assert!(req.contains("\"toolConfig\""), "{req}");
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("gemini");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "g-key".into();
    c.set("model", json!("gemini-helium"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 23, tx, http, None).await;
        collect_tool_events(&mut rx).await
    };
    let (_, (text, calls)) = tokio::join!(server, client);
    assert_eq!(text, "");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "search_chat");
    assert_eq!(calls[0].parsed_arguments().unwrap()["query"], "dragon");
}

#[tokio::test]
async fn a_backend_that_rejects_tools_surfaces_error_without_silent_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        assert!(
            req.contains("\"tools\""),
            "first attempt offers tools: {req}"
        );
        write_response(
            &mut sock,
            "400 Bad Request",
            r#"{"error":{"message":"tools are not supported"}}"#,
        )
        .await;
        // No silent retry without tools may be sent.
        assert!(
            tokio::time::timeout(Duration::from_millis(250), listener.accept())
                .await
                .is_err(),
            "must not retry without tools"
        );
    };
    let mut c = conn("openai_cloud");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("test-model"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    assert!(req.tools_offered);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 24, tx, http, None).await;
        let mut err = None;
        while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await
        {
            if let crate::gen::GenEvent::Error(e) = ev {
                err = Some(e);
                break;
            }
        }
        err
    };
    let (_, err) = tokio::join!(server, client);
    let err = err.expect("backend error surfaced");
    assert!(err.contains("tools are not supported"), "{err}");
    assert!(err.contains("/tools off"), "error suggests /tools: {err}");
}

#[test]
fn tools_are_rejected_before_sending_on_unsupported_connections() {
    let tools = crate::tools::specs();
    let mut cases: Vec<Connection> = vec![
        Connection::new("openai", "text").unwrap(),
        conn("cohere"),
    ];
    for c in &mut cases {
        if c.url.trim().is_empty() {
            c.url = "http://127.0.0.1:9".into();
        }
        let err = match crate::conn::build_request_with_tools(c, "hi", &messages(), &[], &tools) {
            Ok(_) => panic!("expected unsupported-tools error"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("does not support tool calling"), "{err}");
        assert!(err.contains("/tools off"), "suggestion missing: {err}");
        // Without tools the same request still builds normally.
        assert!(crate::conn::build_request(c, "hi", &messages(), &[]).is_ok());
    }
    // Supported chat protocols still accept tools.
    for id in ["openai_cloud", "anthropic", "gemini"] {
        let c = conn(id);
        assert!(
            crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).is_ok(),
            "{id}"
        );
    }
}

#[test]
fn malformed_tool_arguments_are_not_replayed_as_empty_objects() {
    let tools = crate::tools::specs();
    let call = crate::tools::ToolCall::new("c1", crate::tools::ROLL_DICE, "not json");
    let history = vec![
        ChatMsg {
            role: "user".into(),
            content: "Roll".into(),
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
            content: String::new(),
            name: None,
            tool_calls: vec![call],
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
        ChatMsg {
            role: "tool".into(),
            content: "error: invalid JSON arguments".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: Some("c1".into()),
            tool_name: Some(crate::tools::ROLL_DICE.into()),
            tool_error: true,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
    ];
    for id in ["anthropic", "gemini"] {
        let c = conn(id);
        let err = match crate::conn::build_request_with_tools(&c, "", &history, &[], &tools) {
            Ok(_) => panic!("expected malformed-arguments error"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("malformed JSON arguments"), "{id}: {err}");
    }
    // OpenAI-compatible chat can replay the raw string verbatim, never `{}`.
    let c = conn("openai_cloud");
    let req = crate::conn::build_request_with_tools(&c, "", &history, &[], &tools).unwrap();
    let acall = req.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m.get("tool_calls").is_some())
        .expect("assistant tool call");
    assert_eq!(acall["tool_calls"][0]["function"]["arguments"], "not json");
    assert_ne!(acall["tool_calls"][0]["function"]["arguments"], json!("{}"));
}

#[test]
fn anthropic_and_gemini_replay_signature_metadata() {
    // Anthropic thinking block with signature before tool_use.
    let mut call = crate::tools::ToolCall::new("toolu_1", crate::tools::ROLL_DICE, "{}");
    call.thinking_blocks = vec![crate::tools::ThinkingBlock {
        thinking: "deep thought".into(),
        signature: "sig-anth".into(),
    }];
    let msgs = vec![
        ChatMsg {
            role: "user".into(),
            content: "Roll".into(),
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
            content: String::new(),
            name: None,
            tool_calls: vec![call],
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
    ];
    let a = conn("anthropic");
    let req = crate::conn::build_request(&a, "", &msgs, &[]).unwrap();
    let blocks = req.body["messages"][1]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["thinking"], "deep thought");
    assert_eq!(blocks[0]["signature"], "sig-anth");
    assert_eq!(blocks[1]["type"], "tool_use");

    // Gemini signed functionCall part (synthetic id omitted) and response id.
    let mut gcall = crate::tools::ToolCall::new("call_syn", crate::tools::GET_TIME, "{}");
    gcall.synthetic_id = true;
    gcall.thought_signature = Some("sig-gem".into());
    let gmsgs = vec![
        ChatMsg {
            role: "user".into(),
            content: "Time?".into(),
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
            content: String::new(),
            name: None,
            tool_calls: vec![gcall],
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
        ChatMsg {
            role: "tool".into(),
            content: "{\"utc\":\"now\"}".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: Some("call_syn".into()),
            tool_name: Some(crate::tools::GET_TIME.into()),
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        },
    ];
    let g = conn("gemini");
    let req = crate::conn::build_request(&g, "", &gmsgs, &[]).unwrap();
    let model = req.body["contents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["role"] == "model")
        .expect("model turn");
    let part = model["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p.get("functionCall").is_some())
        .unwrap();
    assert_eq!(part["functionCall"]["name"], "get_time");
    assert!(
        part["functionCall"].get("id").is_none(),
        "synthetic id omitted"
    );
    assert_eq!(part["thoughtSignature"], "sig-gem");
    let result = req.body["contents"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|c| {
            c["parts"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p.get("functionResponse").is_some()))
        })
        .expect("functionResponse");
    assert!(result["functionResponse"].get("id").is_none());
}

#[test]
fn truncated_stream_and_message_finish_reasons_are_detected() {
    let a = conn("anthropic");
    let p = a.provider().unwrap();
    let ps = p.parse_stream_line_pieces(
        r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
    );
    assert!(
        ps.iter()
            .any(|x| matches!(x, Piece::Truncated(r) if r == "max_tokens")),
        "anthropic max_tokens is truncation"
    );
    let g = conn("gemini");
    let ps = g.provider().unwrap().parse_stream_line_pieces(
        r#"data: {"candidates":[{"content":{"parts":[{"text":"part"}]},"finishReason":"MAX_TOKENS"}]}"#,
    );
    assert!(ps
        .iter()
        .any(|x| matches!(x, Piece::Truncated(r) if r == "MAX_TOKENS")));
    // Anthropic full body stop_reason too.
    assert_eq!(
        g.provider()
            .unwrap()
            .truncation_reason_full(&json!({"candidates": [{"finishReason": "SAFETY"}]})),
        Some("SAFETY".to_string())
    );
}

#[tokio::test]
async fn parallel_tool_calls_without_index_are_not_merged() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c_a\",\"type\":\"function\",\"function\":{\"name\":\"roll_dice\",\"arguments\":\"{\\\"formula\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"\\\"d6\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c_b\",\"type\":\"function\",\"function\":{\"name\":\"get_time\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _req = read_request(&mut sock).await;
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("openai_cloud");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("test-model"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 51, tx, http, None).await;
        collect_tool_events(&mut rx).await
    };
    let (_, (_, calls)) = tokio::join!(server, client);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].id, "c_a");
    assert_eq!(calls[0].name, "roll_dice");
    assert_eq!(calls[0].arguments, r#"{"formula":"d6"}"#);
    assert_eq!(calls[1].id, "c_b");
    assert_eq!(calls[1].name, "get_time");
}

#[tokio::test]
async fn truncated_stream_neither_emits_nor_executes_partial_tool_calls() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"roll_dice\",\"arguments\":\"{\\\"formula\\\":\\\"d6\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _req = read_request(&mut sock).await;
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("openai_cloud");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "k".into();
    c.set("model", json!("test-model"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 52, tx, http, None).await;
        let (mut calls, mut err) = (Vec::new(), None);
        while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await
        {
            match ev {
                crate::gen::GenEvent::ToolCall(c) => calls.push(c),
                crate::gen::GenEvent::Error(e) => {
                    err = Some(e);
                    break;
                }
                crate::gen::GenEvent::Done => break,
                _ => {}
            }
        }
        (calls, err)
    };
    let (_, (calls, err)) = tokio::join!(server, client);
    assert!(calls.is_empty(), "partial call must not be emitted");
    let err = err.expect("truncation surfaces as an error");
    assert!(err.contains("cut off") && err.contains("length"), "{err}");
}

#[tokio::test]
async fn anthropic_stream_keeps_thinking_signature_with_tool_call() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse = concat!(
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig-stream\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"roll_dice\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"formula\\\":\\\"d20\\\"}\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let server = async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _req = read_request(&mut sock).await;
        write_response(&mut sock, "200 OK", sse).await;
    };
    let mut c = conn("anthropic");
    c.url = format!("http://127.0.0.1:{port}");
    c.api_key = "sk-ant-test".into();
    c.set("model", json!("claude-test"));
    c.set("stream", json!(true));
    let tools = crate::tools::specs();
    let req = crate::conn::build_request_with_tools(&c, "", &messages(), &[], &tools).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let http = crate::conn::build_client().unwrap();
    let client = async move {
        crate::conn::run(req, 53, tx, http, None).await;
        let mut calls = Vec::new();
        while let Ok(Some((_, ev))) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await
        {
            match ev {
                crate::gen::GenEvent::ToolCall(c) => calls.push(c),
                crate::gen::GenEvent::Done => break,
                crate::gen::GenEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        calls
    };
    let (_, calls) = tokio::join!(server, client);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "roll_dice");
    assert_eq!(calls[0].thinking_blocks.len(), 1);
    assert_eq!(calls[0].thinking_blocks[0].thinking, "plan");
    assert_eq!(calls[0].thinking_blocks[0].signature, "sig-stream");
}


#[test]
fn all_eight_legacy_tool_definitions_and_results_match_each_provider_format() {
    let tools = crate::tools::specs();
    assert_eq!(tools.len(), 8, "all eight legacy tools");
    let cases: Vec<(&str, Value)> = vec![
        ("roll_dice", json!({"formula":"1d1"})),
        ("random_choice", json!({"options":["only"],"count":1})),
        ("tarot_draw", json!({"count":1,"allow_reversed":false})),
        ("search_chat", json!({"query":"dragon","limit":2})),
        ("search_lorebook", json!({"query":"gold","limit":2})),
        ("character_info", json!({"field":"name"})),
        ("get_time", json!({})),
        ("ask", json!({"title":"Pick","question":"Which?","choices":["A"],"allow_custom":true})),
    ];
    let mut character = crate::character::Character::default();
    character.name = "Tarpi".into();
    character.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
        "character_book": {"entries": [{"keys": ["dragon"], "content": "Dragons hoard gold.", "comment": "Lore"}]}
    }));
    let history = vec![
        crate::chat::user_message("Bob", "Tell me about the dragon"),
        crate::chat::assistant_message("Tarpi", "It guards gold", "m", "t", "t"),
    ];
    let ctx = crate::tools::ToolContext::with_books("Bob", &character, &history, Vec::new());
    let mut c_openai = conn("openai_cloud");
    c_openai.api_key = "k".into();
    let mut c_anthropic = conn("anthropic");
    c_anthropic.api_key = "k".into();
    let mut c_gemini = conn("gemini");
    c_gemini.api_key = "k".into();
    let profile = conn("openai_cloud");
    let names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();

    // Definitions: every tool appears with matching name/description/schema in all formats.
    let req = crate::conn::build_request_with_tools(&c_openai, "", &messages(), &[], &tools).unwrap();
    let open_defs = req.body["tools"].as_array().unwrap();
    assert_eq!(open_defs.len(), 8);
    for (i, t) in tools.iter().enumerate() {
        assert_eq!(open_defs[i]["function"]["name"], t.name);
        assert_eq!(open_defs[i]["function"]["description"], t.description);
        assert_eq!(open_defs[i]["function"]["parameters"], t.parameters);
    }
    let req = crate::conn::build_request_with_tools(&c_anthropic, "", &messages(), &[], &tools).unwrap();
    let anth_defs = req.body["tools"].as_array().unwrap();
    assert_eq!(anth_defs.len(), 8);
    for (i, t) in tools.iter().enumerate() {
        assert_eq!(anth_defs[i]["name"], t.name);
        assert_eq!(anth_defs[i]["description"], t.description);
        assert_eq!(anth_defs[i]["input_schema"], t.parameters);
    }
    let req = crate::conn::build_request_with_tools(&c_gemini, "", &messages(), &[], &tools).unwrap();
    let gem_defs = req.body["tools"][0]["functionDeclarations"].as_array().unwrap();
    assert_eq!(gem_defs.len(), 8);
    for (i, t) in tools.iter().enumerate() {
        assert_eq!(gem_defs[i]["name"], t.name);
        assert_eq!(gem_defs[i]["description"], t.description);
        assert!(gem_defs[i]["parameters"].is_object());
    }

    // Results: execute every legacy tool and encode the call/result through all
    // three provider request builders; parse calls back from provider-shaped bodies.
    for (name, args) in &cases {
        let call = crate::tools::ToolCall::new("call_x", *name, args.to_string());
        let result = crate::tools::execute(&call, &ctx);
        let msgs = vec![
            ChatMsg {
                role: "user".into(), content: "go".into(), name: None,
                tool_calls: Vec::new(), tool_call_id: None, tool_name: None,
                tool_error: false, attachments: Vec::new(), local_media_trusted: false,
            },
            ChatMsg {
                role: "assistant".into(), content: String::new(), name: None,
                tool_calls: vec![call.clone()], tool_call_id: None, tool_name: None,
                tool_error: false, attachments: Vec::new(), local_media_trusted: false,
            },
            ChatMsg {
                role: "tool".into(), content: result.content.clone(), name: None,
                tool_calls: Vec::new(), tool_call_id: Some("call_x".into()),
                tool_name: Some((*name).into()), tool_error: result.is_error,
                attachments: Vec::new(), local_media_trusted: false,
            },
        ];
        // OpenAI history has tool_calls and tool role result.
        let req = crate::conn::build_request_with_tools(&c_openai, "", &msgs, &[], &tools).unwrap();
        let body = &req.body;
        let o_msgs = body["messages"].as_array().unwrap();
        let assistant = o_msgs.iter().find(|m| m.get("tool_calls").is_some()).unwrap();
        assert_eq!(assistant["tool_calls"][0]["function"]["name"], *name);
        let tool = o_msgs.iter().find(|m| m["role"] == "tool").unwrap();
        assert_eq!(tool["content"], result.content);
        let parsed = profile.provider().unwrap().parse_tool_calls_full(&json!({
            "choices":[{"message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"call_x","type":"function","function":{
                    "name": name, "arguments": args.to_string()
                }}]}}]
        }));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, *name);
        assert_eq!(parsed[0].parsed_arguments().unwrap(), *args);

        // Anthropic tool_use / tool_result blocks.
        let req = crate::conn::build_request_with_tools(&c_anthropic, "", &msgs, &[], &tools).unwrap();
        let a_msgs = req.body["messages"].as_array().unwrap();
        let tool_use = a_msgs.iter().flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
            .find(|b| b["type"] == "tool_use").unwrap();
        assert_eq!(tool_use["name"], *name);
        let tool_result = a_msgs.iter().flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
            .find(|b| b["type"] == "tool_result").unwrap();
        assert_eq!(tool_result["content"], result.content);
        let parsed = c_anthropic.provider().unwrap().parse_tool_calls_full(&json!({
            "content":[{"type":"tool_use","id":"call_x","name": name, "input": args}]
        }));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, *name);

        // Gemini functionCall / functionResponse parts.
        let req = crate::conn::build_request_with_tools(&c_gemini, "", &msgs, &[], &tools).unwrap();
        let contents = req.body["contents"].as_array().unwrap();
        let fc = contents.iter().flat_map(|c| c["parts"].as_array().cloned().unwrap_or_default())
            .find(|p| p.get("functionCall").is_some()).unwrap();
        assert_eq!(fc["functionCall"]["name"], *name);
        let fr = contents.iter().flat_map(|c| c["parts"].as_array().cloned().unwrap_or_default())
            .find(|p| p.get("functionResponse").is_some()).unwrap();
        assert_eq!(fr["functionResponse"]["name"], *name);
        let parsed = c_gemini.provider().unwrap().parse_tool_calls_full(&json!({
            "candidates":[{"content":{"parts":[{"functionCall":{"name": name, "args": args}}]}}]
        }));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, *name);
    }
    assert_eq!(names.len(), 8);
}
