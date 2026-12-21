//! Env-gated live provider probe harness.
//!
//! When `TARPI_LIVE_PROBES` is set to a comma/space-separated list of catalog
//! profile ids (or `all` / `hosted` / `local`), the `provider_probe` scenario
//! sends a tiny streaming prompt to each profile that has credentials and a
//! model configured and writes an observation report (Markdown + JSON).
//! Without `TARPI_LIVE_PROBES` the scenario is a no-op skip.
//!
//! Per-profile environment variables (ids are uppercased, non-alphanumerics
//! become `_`):
//!   TARPI_LIVE_KEY_<ID>    API key (required for hosted profiles)
//!   TARPI_LIVE_MODEL_<ID>  model name (required for all profiles)
//!   TARPI_LIVE_URL_<ID>    base URL override (needed for placeholder URLs)
//!   TARPI_LIVE_EFFORT_<ID> reasoning effort to probe (default `low`)
//! Shared:
//!   TARPI_LIVE_TIMEOUT_MS  per-request timeout in ms (default 60000)
//!   TARPI_LIVE_REPORT      report base path (default
//!                          target/live-harness/provider-probe-report.md)
//!
//! The report records only statuses, HTTP codes, request-field names/values
//! sent for reasoning, observed trace field names, usage object key paths,
//! stream-usage placement labels and the numeric preflight count. It never
//! records API keys, prompts, raw provider responses or token ids.

use reqwest::RequestBuilder;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PROBE_PROMPT: &str = "Reply with the single word: ok";
const PROBE_SYSTEM: &str = "You are a concise assistant.";
const PROBE_COUNT_TEXT: &str = "Hello";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeProtocol {
    OpenAiChat,
    Anthropic,
    Gemini,
    Cohere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeAuth {
    Bearer,
    AnthropicKey,
    GoogleKey,
    ApiKeyHeader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeReasoning {
    None,
    Flat,
    FlatThinking,
    ReasoningObject,
    ThinkingObjectEffort,
    EnableThinking,
    TemplateToggle,
    OpenRouter,
    Anthropic,
    Gemini,
    Cohere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeStreamUsage {
    Include,
    AlwaysOn,
    OptionalRetry,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeCount {
    NoCount,
    OpenAiInput,
    AnthropicMessages,
    Gemini,
    KimiEstimate,
    CohereTokenize,
    FeatherlessTokenize,
    LlamaCppTokenize,
    VllmTokenize,
    SglangTokenize,
    KoboldTokenize,
    TabbyEncode,
    LocalAiTokenize,
}

#[derive(Clone, Copy, Debug)]
pub struct ProbeProfile {
    pub id: &'static str,
    pub label: &'static str,
    pub protocol: ProbeProtocol,
    pub auth: ProbeAuth,
    pub base_url: &'static str,
    pub chat_path: &'static str,
    pub reasoning: ProbeReasoning,
    pub stream_usage: ProbeStreamUsage,
    pub count: ProbeCount,
    pub local: bool,
}

#[allow(clippy::too_many_arguments)]
const fn pp(
    id: &'static str,
    label: &'static str,
    protocol: ProbeProtocol,
    auth: ProbeAuth,
    base_url: &'static str,
    chat_path: &'static str,
    reasoning: ProbeReasoning,
    stream_usage: ProbeStreamUsage,
    count: ProbeCount,
    local: bool,
) -> ProbeProfile {
    ProbeProfile {
        id,
        label,
        protocol,
        auth,
        base_url,
        chat_path,
        reasoning,
        stream_usage,
        count,
        local,
    }
}

use ProbeAuth::{AnthropicKey, ApiKeyHeader, Bearer, GoogleKey};
use ProbeCount::*;
use ProbeProtocol::{Anthropic as PAnthropic, Cohere as PCohere, Gemini as PGemini, OpenAiChat};
use ProbeReasoning::{
    Anthropic as RAnthropic, Cohere as RCohere, EnableThinking, Flat, FlatThinking,
    Gemini as RGemini, None as RNone, OpenRouter as ROpenRouter, ReasoningObject, TemplateToggle,
    ThinkingObjectEffort,
};
use ProbeStreamUsage::{AlwaysOn, Include, Never, OptionalRetry};

/// The 54 catalog profiles (44 hosted + 10 local) mirrored for probing.
pub static PROBE_PROFILES: &[ProbeProfile] = &[
    pp(
        "openai_cloud",
        "OpenAI",
        OpenAiChat,
        Bearer,
        "https://api.openai.com",
        "/v1/chat/completions",
        Flat,
        Include,
        OpenAiInput,
        false,
    ),
    pp(
        "anthropic",
        "Anthropic",
        PAnthropic,
        AnthropicKey,
        "https://api.anthropic.com",
        "/v1/messages",
        RAnthropic,
        Never,
        AnthropicMessages,
        false,
    ),
    pp(
        "gemini",
        "Google Gemini API",
        PGemini,
        GoogleKey,
        "https://generativelanguage.googleapis.com",
        "",
        RGemini,
        Never,
        Gemini,
        false,
    ),
    pp(
        "xai",
        "xAI",
        OpenAiChat,
        Bearer,
        "https://api.x.ai",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "mistral",
        "Mistral AI",
        OpenAiChat,
        Bearer,
        "https://api.mistral.ai",
        "/v1/chat/completions",
        Flat,
        Include,
        OpenAiInput,
        false,
    ),
    pp(
        "cohere",
        "Cohere",
        PCohere,
        Bearer,
        "https://api.cohere.ai",
        "/v2/chat",
        RCohere,
        Never,
        CohereTokenize,
        false,
    ),
    pp(
        "deepseek",
        "DeepSeek",
        OpenAiChat,
        Bearer,
        "https://api.deepseek.com",
        "/v1/chat/completions",
        FlatThinking,
        AlwaysOn,
        NoCount,
        false,
    ),
    pp(
        "alibaba",
        "Alibaba Model Studio",
        OpenAiChat,
        Bearer,
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "/v1/chat/completions",
        EnableThinking,
        Include,
        NoCount,
        false,
    ),
    pp(
        "moonshot",
        "Moonshot AI / Kimi",
        OpenAiChat,
        Bearer,
        "https://api.moonshot.ai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        KimiEstimate,
        false,
    ),
    pp(
        "zai",
        "Z.ai / GLM",
        OpenAiChat,
        Bearer,
        "https://api.z.ai/api/paas/v4",
        "/chat/completions",
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
    ),
    pp(
        "minimax",
        "MiniMax",
        OpenAiChat,
        Bearer,
        "https://api.minimax.io/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "baidu",
        "Baidu Qianfan",
        OpenAiChat,
        Bearer,
        "https://api.baiduqianfan.ai/v1",
        "/v1/chat/completions",
        EnableThinking,
        Include,
        NoCount,
        false,
    ),
    pp(
        "tencent",
        "Tencent TokenHub / Hunyuan",
        OpenAiChat,
        Bearer,
        "https://tokenhub.tencentmaas.com/v1",
        "/v1/chat/completions",
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
    ),
    pp(
        "volcengine",
        "Volcengine Ark",
        OpenAiChat,
        Bearer,
        "https://ark.cn-beijing.volces.com/api/v3",
        "/chat/completions",
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
    ),
    pp(
        "azure",
        "Azure AI Foundry",
        OpenAiChat,
        ApiKeyHeader,
        "https://YOUR-RESOURCE.openai.azure.com/openai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "bedrock",
        "Amazon Bedrock",
        OpenAiChat,
        Bearer,
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "vertex",
        "Google Vertex AI",
        OpenAiChat,
        Bearer,
        "https://aiplatform.googleapis.com/v1/projects/YOUR_PROJECT/locations/YOUR_LOCATION/endpoints/openapi",
        "/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "databricks",
        "Databricks Foundation Model APIs",
        OpenAiChat,
        Bearer,
        "https://YOUR-WORKSPACE.cloud.databricks.com/serving-endpoints",
        "/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "together",
        "Together AI",
        OpenAiChat,
        Bearer,
        "https://api.together.ai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        AnthropicMessages,
        false,
    ),
    pp(
        "fireworks",
        "Fireworks AI",
        OpenAiChat,
        Bearer,
        "https://api.fireworks.ai/inference/v1",
        "/v1/chat/completions",
        Flat,
        AlwaysOn,
        NoCount,
        false,
    ),
    pp(
        "groq",
        "Groq",
        OpenAiChat,
        Bearer,
        "https://api.groq.com/openai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "cerebras",
        "Cerebras",
        OpenAiChat,
        Bearer,
        "https://api.cerebras.ai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "sambanova",
        "SambaNova Cloud",
        OpenAiChat,
        Bearer,
        "https://api.sambanova.ai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "deepinfra",
        "DeepInfra",
        OpenAiChat,
        Bearer,
        "https://api.deepinfra.com",
        "/v1/openai/chat/completions",
        ReasoningObject,
        Include,
        NoCount,
        false,
    ),
    pp(
        "nebius",
        "Nebius Token Factory",
        OpenAiChat,
        Bearer,
        "https://api.tokenfactory.nebius.com/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "novita",
        "Novita AI",
        OpenAiChat,
        Bearer,
        "https://api.novita.ai/openai",
        "/chat/completions",
        EnableThinking,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "siliconflow",
        "SiliconFlow",
        OpenAiChat,
        Bearer,
        "https://api.siliconflow.com/v1",
        "/v1/chat/completions",
        EnableThinking,
        Include,
        NoCount,
        false,
    ),
    pp(
        "nvidia_nim",
        "NVIDIA NIM",
        OpenAiChat,
        Bearer,
        "https://integrate.api.nvidia.com/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "hyperbolic",
        "Hyperbolic",
        OpenAiChat,
        Bearer,
        "https://api.hyperbolic.ai/inference/v1",
        "/v1/chat/completions",
        RNone,
        Include,
        NoCount,
        false,
    ),
    pp(
        "featherless",
        "Featherless AI",
        OpenAiChat,
        Bearer,
        "https://api.featherless.ai/v1",
        "/v1/chat/completions",
        TemplateToggle,
        Include,
        FeatherlessTokenize,
        false,
    ),
    pp(
        "perplexity",
        "Perplexity Orchestrator",
        OpenAiChat,
        Bearer,
        "https://api.perplexity.ai/orchestrator/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "openrouter_chat",
        "OpenRouter (Chat Completions)",
        OpenAiChat,
        Bearer,
        "https://openrouter.ai/api/v1",
        "/v1/chat/completions",
        ROpenRouter,
        AlwaysOn,
        NoCount,
        false,
    ),
    pp(
        "nanogpt",
        "NanoGPT",
        OpenAiChat,
        Bearer,
        "https://api.nano-gpt.com/api/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "requesty",
        "Requesty",
        OpenAiChat,
        Bearer,
        "https://router.requesty.ai/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "huggingface",
        "Hugging Face Inference Providers",
        OpenAiChat,
        Bearer,
        "https://router.huggingface.co/v1",
        "/v1/chat/completions",
        Flat,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "vercel",
        "Vercel AI Gateway",
        OpenAiChat,
        Bearer,
        "https://ai-gateway.vercel.sh/v1",
        "/v1/chat/completions",
        ReasoningObject,
        Include,
        NoCount,
        false,
    ),
    pp(
        "venice",
        "Venice AI",
        OpenAiChat,
        Bearer,
        "https://api.venice.ai/api/v1",
        "/v1/chat/completions",
        Flat,
        AlwaysOn,
        NoCount,
        false,
    ),
    pp(
        "chutes",
        "Chutes",
        OpenAiChat,
        Bearer,
        "https://llm.chutes.ai/v1",
        "/v1/chat/completions",
        TemplateToggle,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "aimlapi",
        "AI/ML API",
        OpenAiChat,
        Bearer,
        "https://api.aimlapi.com/v1",
        "/v1/chat/completions",
        ReasoningObject,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "cometapi",
        "CometAPI",
        OpenAiChat,
        Bearer,
        "https://api.cometapi.com/v1",
        "/v1/chat/completions",
        Flat,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "cloudflare",
        "Cloudflare Workers AI",
        OpenAiChat,
        Bearer,
        "https://api.cloudflare.com/client/v4/accounts/YOUR_ACCOUNT/ai/v1",
        "/v1/chat/completions",
        Flat,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "beavernet",
        "BeaverNet",
        OpenAiChat,
        Bearer,
        "https://net.beaverai.org/v1",
        "/v1/chat/completions",
        Flat,
        AlwaysOn,
        NoCount,
        false,
    ),
    pp(
        "sandbase",
        "SandBase",
        OpenAiChat,
        Bearer,
        "https://api.sandbase.ai/v1",
        "/v1/chat/completions",
        Flat,
        OptionalRetry,
        NoCount,
        false,
    ),
    pp(
        "refuseless",
        "Refuseless",
        OpenAiChat,
        Bearer,
        "https://api.refuseless.com/v1",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
    ),
    pp(
        "ollama_chat",
        "Ollama (chat compat)",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:11434",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        true,
    ),
    pp(
        "llamacpp_server",
        "llama.cpp server",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        "/v1/chat/completions",
        Flat,
        Include,
        LlamaCppTokenize,
        true,
    ),
    pp(
        "vllm",
        "vLLM",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8000",
        "/v1/chat/completions",
        Flat,
        Include,
        VllmTokenize,
        true,
    ),
    pp(
        "sglang",
        "SGLang",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:30000",
        "/v1/chat/completions",
        Flat,
        Include,
        SglangTokenize,
        true,
    ),
    pp(
        "lmstudio",
        "LM Studio",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:1234",
        "/v1/chat/completions",
        Flat,
        Include,
        NoCount,
        true,
    ),
    pp(
        "koboldcpp",
        "KoboldCpp",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:5001",
        "/v1/chat/completions",
        Flat,
        Include,
        KoboldTokenize,
        true,
    ),
    pp(
        "tabbyapi",
        "TabbyAPI",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:11437",
        "/v1/chat/completions",
        Flat,
        Include,
        TabbyEncode,
        true,
    ),
    pp(
        "localai",
        "LocalAI",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        "/v1/chat/completions",
        Flat,
        Include,
        LocalAiTokenize,
        true,
    ),
    pp(
        "mlxlm",
        "MLX-LM",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        "/v1/chat/completions",
        RNone,
        Include,
        AnthropicMessages,
        true,
    ),
    pp(
        "dockermodelrunner",
        "Docker Model Runner",
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:12434/engines",
        "/v1/chat/completions",
        TemplateToggle,
        Include,
        NoCount,
        true,
    ),
];

pub fn profile_by_id(id: &str) -> Option<&'static ProbeProfile> {
    let id = id.trim().to_ascii_lowercase();
    PROBE_PROFILES.iter().find(|p| p.id == id)
}

/// Uppercase environment-variable suffix for a profile id.
pub fn env_suffix(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Parse `TARPI_LIVE_PROBES`; `Ok(None)` means probes are disabled.
pub fn requested_profiles(
    env: &HashMap<String, String>,
) -> Result<Option<Vec<&'static ProbeProfile>>, String> {
    let Some(raw) = env.get("TARPI_LIVE_PROBES") else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty()
        || matches!(
            raw.to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "none"
        )
    {
        return Ok(None);
    }
    let mut out: Vec<&'static ProbeProfile> = Vec::new();
    let add = |p: &'static ProbeProfile, out: &mut Vec<&'static ProbeProfile>| {
        if !out.iter().any(|x| x.id == p.id) {
            out.push(p);
        }
    };
    for token in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
    {
        let key = token.to_ascii_lowercase();
        match key.as_str() {
            "all" | "*" => {
                for p in PROBE_PROFILES {
                    add(p, &mut out);
                }
            }
            "hosted" | "cloud" => {
                for p in PROBE_PROFILES.iter().filter(|p| !p.local) {
                    add(p, &mut out);
                }
            }
            "local" => {
                for p in PROBE_PROFILES.iter().filter(|p| p.local) {
                    add(p, &mut out);
                }
            }
            other => {
                let Some(p) = profile_by_id(other) else {
                    return Err(format!("unknown profile '{token}' in TARPI_LIVE_PROBES"));
                };
                add(p, &mut out);
            }
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

#[derive(Clone, Debug)]
pub struct ProbeTarget {
    pub profile: &'static ProbeProfile,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub effort: String,
    pub timeout_ms: u64,
}

impl ProbeTarget {
    pub fn new(
        profile_id: &str,
        base_url: String,
        api_key: String,
        model: String,
        effort: &str,
        timeout_ms: u64,
    ) -> Option<ProbeTarget> {
        let profile = profile_by_id(profile_id)?;
        Some(ProbeTarget {
            profile,
            base_url: normalize_base_url(&base_url),
            api_key,
            model: model.trim().to_string(),
            effort: if effort.trim().is_empty() {
                "low".to_string()
            } else {
                effort.trim().to_lowercase()
            },
            timeout_ms,
        })
    }
}

pub enum TargetResolution {
    Run(ProbeTarget),
    Skip(String),
}

fn env_value<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

pub fn resolve_target(
    profile: &'static ProbeProfile,
    env: &HashMap<String, String>,
) -> TargetResolution {
    let suffix = env_suffix(profile.id);
    let url_key = format!("TARPI_LIVE_URL_{suffix}");
    let base_url = env_value(env, &url_key)
        .map(str::to_string)
        .unwrap_or_else(|| profile.base_url.to_string());
    if base_url.contains("YOUR_") || base_url.contains("YOUR-") {
        return TargetResolution::Skip(format!(
            "set {url_key} (the default catalog URL contains a placeholder)"
        ));
    }
    let key_key = format!("TARPI_LIVE_KEY_{suffix}");
    let api_key = env_value(env, &key_key).unwrap_or("").to_string();
    if !profile.local && api_key.is_empty() {
        return TargetResolution::Skip(format!("set {key_key}"));
    }
    let model_key = format!("TARPI_LIVE_MODEL_{suffix}");
    let Some(model) = env_value(env, &model_key).map(str::to_string) else {
        return TargetResolution::Skip(format!("set {model_key}"));
    };
    let effort_key = format!("TARPI_LIVE_EFFORT_{suffix}");
    let effort = env_value(env, &effort_key)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "low".to_string());
    let timeout_ms = env
        .get("TARPI_LIVE_TIMEOUT_MS")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(60_000)
        .clamp(1_000, 600_000);
    TargetResolution::Run(ProbeTarget {
        profile,
        base_url: normalize_base_url(&base_url),
        api_key,
        model,
        effort,
        timeout_ms,
    })
}

fn normalize_base_url(url: &str) -> String {
    let b = url.trim().trim_end_matches('/');
    let b = b.strip_suffix("/v1").unwrap_or(b).trim_end_matches('/');
    b.to_string()
}

fn apply_auth(rb: RequestBuilder, auth: ProbeAuth, api_key: &str) -> RequestBuilder {
    match auth {
        Bearer => {
            if api_key.is_empty() {
                rb
            } else {
                rb.bearer_auth(api_key)
            }
        }
        AnthropicKey => {
            let rb = if api_key.is_empty() {
                rb
            } else {
                rb.header("x-api-key", api_key)
            };
            rb.header("anthropic-version", "2023-06-01")
        }
        GoogleKey => {
            if api_key.is_empty() {
                rb
            } else {
                rb.header("x-goog-api-key", api_key)
            }
        }
        ApiKeyHeader => {
            if api_key.is_empty() {
                rb
            } else {
                rb.header("api-key", api_key)
            }
        }
    }
}

fn is_off(effort: &str) -> bool {
    matches!(effort, "off" | "disabled" | "none")
}

fn record_field(fields: &mut Vec<String>, path: &str, value: &Value) {
    let shown = match value {
        Value::String(s) => format!("{path}={s:?}"),
        other => format!("{path}={other}"),
    };
    fields.push(shown);
}

fn apply_openai_reasoning(
    profile: &ProbeProfile,
    m: &mut Map<String, Value>,
    effort: &str,
    fields: &mut Vec<String>,
) {
    match profile.reasoning {
        RNone => {}
        Flat => {
            let wire = if effort == "off" { "none" } else { effort };
            m.insert("reasoning_effort".to_string(), json!(wire));
            record_field(fields, "reasoning_effort", &json!(wire));
        }
        FlatThinking => {
            if is_off(effort) {
                let t = json!({"type": "disabled"});
                m.insert("thinking".to_string(), t.clone());
                record_field(fields, "thinking.type", &json!("disabled"));
            } else {
                m.insert("thinking".to_string(), json!({"type": "enabled"}));
                m.insert("reasoning_effort".to_string(), json!(effort));
                record_field(fields, "thinking.type", &json!("enabled"));
                record_field(fields, "reasoning_effort", &json!(effort));
            }
        }
        ReasoningObject => {
            let wire = if effort == "off" { "none" } else { effort };
            m.insert("reasoning".to_string(), json!({"effort": wire}));
            record_field(fields, "reasoning.effort", &json!(wire));
        }
        ThinkingObjectEffort => {
            if is_off(effort) {
                m.insert("thinking".to_string(), json!({"type": "disabled"}));
                record_field(fields, "thinking.type", &json!("disabled"));
            } else {
                m.insert("thinking".to_string(), json!({"type": "enabled"}));
                m.insert("reasoning_effort".to_string(), json!(effort));
                record_field(fields, "thinking.type", &json!("enabled"));
                record_field(fields, "reasoning_effort", &json!(effort));
            }
        }
        EnableThinking => {
            let off = is_off(effort);
            m.insert("enable_thinking".to_string(), json!(!off));
            record_field(fields, "enable_thinking", &json!(!off));
            if let Ok(n) = effort.parse::<u64>() {
                m.insert("thinking_budget".to_string(), json!(n));
                record_field(fields, "thinking_budget", &json!(n));
            }
        }
        TemplateToggle => {
            let off = is_off(effort);
            let mut kwargs = Map::new();
            kwargs.insert("enable_thinking".to_string(), json!(!off));
            record_field(fields, "chat_template_kwargs.enable_thinking", &json!(!off));
            if let Ok(n) = effort.parse::<u64>() {
                kwargs.insert("thinking_budget".to_string(), json!(n));
                record_field(fields, "chat_template_kwargs.thinking_budget", &json!(n));
            }
            m.insert("chat_template_kwargs".to_string(), Value::Object(kwargs));
        }
        ROpenRouter => {
            let wire = if effort == "off" { "none" } else { effort };
            m.insert("reasoning".to_string(), json!({"effort": wire}));
            record_field(fields, "reasoning.effort", &json!(wire));
        }
        RAnthropic | RGemini | RCohere => {}
    }
}

fn build_generation_body(
    target: &ProbeTarget,
    include_reasoning: bool,
    fields: &mut Vec<String>,
) -> Value {
    let profile = target.profile;
    let model = target.model.as_str();
    let effort = if include_reasoning {
        target.effort.as_str()
    } else {
        ""
    };
    match profile.protocol {
        OpenAiChat => {
            let mut m = Map::new();
            m.insert("model".to_string(), json!(model));
            m.insert(
                "messages".to_string(),
                json!([{"role": "user", "content": PROBE_PROMPT}]),
            );
            m.insert("stream".to_string(), json!(true));
            m.insert("max_tokens".to_string(), json!(1024));
            if matches!(profile.stream_usage, Include | OptionalRetry) {
                m.insert("stream_options".to_string(), json!({"include_usage": true}));
            }
            if include_reasoning {
                apply_openai_reasoning(profile, &mut m, effort, fields);
            }
            Value::Object(m)
        }
        PAnthropic => {
            let mut m = Map::new();
            m.insert("model".to_string(), json!(model));
            m.insert(
                "messages".to_string(),
                json!([{"role": "user", "content": PROBE_PROMPT}]),
            );
            m.insert("stream".to_string(), json!(true));
            let mut max_tokens = 1024u64;
            if include_reasoning && profile.reasoning == RAnthropic {
                if is_off(effort) {
                    m.insert("thinking".to_string(), json!({"type": "disabled"}));
                    record_field(fields, "thinking.type", &json!("disabled"));
                } else if let Ok(n) = effort.parse::<u64>() {
                    max_tokens = max_tokens.max(n + 1024);
                    m.insert(
                        "thinking".to_string(),
                        json!({"type": "enabled", "budget_tokens": n}),
                    );
                    record_field(fields, "thinking.type", &json!("enabled"));
                    record_field(fields, "thinking.budget_tokens", &json!(n));
                } else {
                    m.insert("thinking".to_string(), json!({"type": "adaptive"}));
                    m.insert("output_config".to_string(), json!({"effort": effort}));
                    record_field(fields, "thinking.type", &json!("adaptive"));
                    record_field(fields, "output_config.effort", &json!(effort));
                }
            }
            m.insert("max_tokens".to_string(), json!(max_tokens));
            Value::Object(m)
        }
        PGemini => {
            let mut gen = Map::new();
            gen.insert("maxOutputTokens".to_string(), json!(1024));
            if include_reasoning && profile.reasoning == RGemini {
                let mut thinking = Map::new();
                thinking.insert("includeThoughts".to_string(), json!(true));
                if is_off(effort) {
                    thinking.insert("thinkingBudget".to_string(), json!(0));
                    record_field(
                        fields,
                        "generationConfig.thinkingConfig.thinkingBudget",
                        &json!(0),
                    );
                } else if let Ok(n) = effort.parse::<u64>() {
                    thinking.insert("thinkingBudget".to_string(), json!(n));
                    record_field(
                        fields,
                        "generationConfig.thinkingConfig.thinkingBudget",
                        &json!(n),
                    );
                } else {
                    thinking.insert("thinkingLevel".to_string(), json!(effort));
                    record_field(
                        fields,
                        "generationConfig.thinkingConfig.thinkingLevel",
                        &json!(effort),
                    );
                }
                gen.insert("thinkingConfig".to_string(), Value::Object(thinking));
            }
            let mut m = Map::new();
            m.insert(
                "contents".to_string(),
                json!([{"role": "user", "parts": [{"text": PROBE_PROMPT}]}]),
            );
            m.insert("generationConfig".to_string(), Value::Object(gen));
            Value::Object(m)
        }
        PCohere => {
            let mut m = Map::new();
            m.insert("model".to_string(), json!(model));
            m.insert(
                "messages".to_string(),
                json!([{"role": "user", "content": PROBE_PROMPT}]),
            );
            m.insert("stream".to_string(), json!(true));
            m.insert("max_tokens".to_string(), json!(1024));
            if include_reasoning && profile.reasoning == RCohere {
                if is_off(effort) {
                    m.insert("thinking".to_string(), json!({"type": "disabled"}));
                    record_field(fields, "thinking.type", &json!("disabled"));
                } else if let Ok(n) = effort.parse::<u64>() {
                    let budget = n.min(1024u64.saturating_sub(1_024).max(1));
                    m.insert(
                        "thinking".to_string(),
                        json!({"type": "enabled", "token_budget": budget}),
                    );
                    record_field(fields, "thinking.type", &json!("enabled"));
                    record_field(fields, "thinking.token_budget", &json!(budget));
                } else {
                    m.insert("thinking".to_string(), json!({"type": "enabled"}));
                    record_field(fields, "thinking.type", &json!("enabled"));
                }
            }
            Value::Object(m)
        }
    }
}

fn generation_url(target: &ProbeTarget) -> String {
    match target.profile.protocol {
        PGemini => format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            target.base_url, target.model
        ),
        _ => format!("{}{}", target.base_url, target.profile.chat_path),
    }
}

struct HttpOutcome {
    status: u16,
    success: bool,
    text: String,
    retried_stream_options: bool,
    network_error: Option<String>,
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[redacted]")
    }
}

fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn network_error_text(e: &reqwest::Error, secret: &str) -> String {
    let mut s = if e.is_timeout() {
        "request timed out".to_string()
    } else if e.is_connect() {
        "could not connect".to_string()
    } else if e.is_request() {
        "request failed".to_string()
    } else if e.is_decode() {
        "could not decode response".to_string()
    } else {
        format!("{e}")
    };
    s = redact_secret(&s, secret);
    clip(&s, 160)
}

async fn send_generation(
    client: &reqwest::Client,
    target: &ProbeTarget,
    body: &Value,
) -> HttpOutcome {
    let url = generation_url(target);
    let mut current = body.clone();
    let mut retried = false;
    loop {
        let rb = client
            .post(&url)
            .timeout(Duration::from_millis(target.timeout_ms))
            .json(&current);
        let rb = apply_auth(rb, target.profile.auth, &target.api_key);
        match rb.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.as_u16() == 400
                    && !retried
                    && target.profile.stream_usage == OptionalRetry
                    && current
                        .as_object()
                        .map(|m| m.contains_key("stream_options"))
                        .unwrap_or(false)
                {
                    retried = true;
                    if let Some(m) = current.as_object_mut() {
                        m.remove("stream_options");
                    }
                    continue;
                }
                let text = resp.text().await.unwrap_or_default();
                return HttpOutcome {
                    status: status.as_u16(),
                    success: status.is_success(),
                    text,
                    retried_stream_options: retried,
                    network_error: None,
                };
            }
            Err(e) => {
                return HttpOutcome {
                    status: 0,
                    success: false,
                    text: String::new(),
                    retried_stream_options: retried,
                    network_error: Some(network_error_text(&e, &target.api_key)),
                };
            }
        }
    }
}

// ------------------------------------------------------------- stream observation

#[derive(Default)]
struct StreamObservation {
    chunk_count: usize,
    trace_fields: BTreeSet<&'static str>,
    usage_keys: BTreeSet<String>,
    placements: BTreeSet<&'static str>,
    stream_error: bool,
}

fn nonempty_str(v: &Value, key: &str) -> bool {
    v.get(key)
        .and_then(|x| x.as_str())
        .is_some_and(|s| !s.trim().is_empty())
}

fn collect_shape_keys(prefix: &str, value: &Value, out: &mut BTreeSet<String>, depth: usize) {
    if depth > 4 {
        return;
    }
    if let Some(obj) = value.as_object() {
        for (k, v) in obj {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            if let Some(inner) = v.as_object() {
                if inner.is_empty() {
                    out.insert(path);
                } else {
                    collect_shape_keys(&path, v, out, depth + 1);
                }
            } else if v.is_array() {
                out.insert(format!("{path}[]"));
            } else {
                out.insert(path);
            }
        }
    }
}

fn detect_openai_container(h: &Value, out: &mut BTreeSet<&'static str>) {
    if nonempty_str(h, "reasoning_content") {
        out.insert("reasoning_content");
    }
    if nonempty_str(h, "reasoning") {
        out.insert("reasoning");
    }
    if h.get("reasoning_details")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty())
    {
        out.insert("reasoning_details");
    }
    if let Some(thinking) = h.get("thinking") {
        let present = thinking
            .as_str()
            .map(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                thinking.as_array().is_some_and(|a| !a.is_empty())
                    || thinking.as_object().is_some_and(|o| !o.is_empty())
            });
        if present {
            out.insert("thinking");
        }
    }
    if let Some(parts) = h.get("content").and_then(|v| v.as_array()) {
        for part in parts {
            let ty = part.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if matches!(ty, "thinking" | "reasoning") {
                let has = nonempty_str(part, "text")
                    || nonempty_str(part, "thinking")
                    || part
                        .get("thinking")
                        .and_then(|v| v.as_array())
                        .is_some_and(|a| !a.is_empty());
                if has {
                    out.insert("content[].thinking");
                }
            }
            if part.get("thought").and_then(|v| v.as_bool()) == Some(true)
                && nonempty_str(part, "text")
            {
                out.insert("parts[].thought");
            }
        }
    }
}

fn detect_trace(v: &Value, out: &mut BTreeSet<&'static str>) {
    if nonempty_str(v, "reasoning_content") {
        out.insert("reasoning_content");
    }
    if nonempty_str(v, "reasoning") {
        out.insert("reasoning");
    }
    if v.get("reasoning_details")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty())
    {
        out.insert("reasoning_details");
    }
    if nonempty_str(v, "thinking") {
        out.insert("thinking");
    }
    if let Some(choices) = v.get("choices").and_then(|v| v.as_array()) {
        for c in choices {
            for h in [c.get("delta"), c.get("message")].into_iter().flatten() {
                detect_openai_container(h, out);
            }
        }
    }
    if let Some(delta) = v.get("delta") {
        if delta.get("type").and_then(|t| t.as_str()) == Some("thinking_delta")
            && nonempty_str(delta, "thinking")
        {
            out.insert("delta.thinking");
        }
    }
    if let Some(blocks) = v.get("content").and_then(|v| v.as_array()) {
        for b in blocks {
            let ty = b.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if matches!(ty, "thinking" | "reasoning")
                && (nonempty_str(b, "thinking") || nonempty_str(b, "text"))
            {
                out.insert("content[].thinking");
            }
        }
    }
    if let Some(cands) = v.get("candidates").and_then(|v| v.as_array()) {
        for c in cands {
            if let Some(parts) = c.pointer("/content/parts").and_then(|v| v.as_array()) {
                for part in parts {
                    if part.get("thought").and_then(|v| v.as_bool()) == Some(true)
                        && nonempty_str(part, "text")
                    {
                        out.insert("parts[].thought");
                    }
                }
            }
        }
    }
    if v.pointer("/delta/message/content/thinking")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        out.insert("delta.message.content.thinking");
    }
    if let Some(blocks) = v.pointer("/message/content").and_then(|v| v.as_array()) {
        for b in blocks {
            let ty = b.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if matches!(ty, "thinking" | "reasoning")
                && (nonempty_str(b, "thinking") || nonempty_str(b, "text"))
            {
                out.insert("content[].thinking");
            }
        }
    }
}

fn observe_value(v: &Value, out: &mut StreamObservation) {
    let is_error = v.get("error").is_some_and(|e| {
        !e.is_null()
            && e.as_str() != Some("")
            && e.as_bool() != Some(false)
            && !(e.is_object() && e.as_object().is_some_and(|o| o.is_empty()))
    }) || v.get("type").and_then(|t| t.as_str()) == Some("error");
    if is_error {
        out.stream_error = true;
    }
    detect_trace(v, &mut out.trace_fields);
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        if v.get("type").and_then(|t| t.as_str()) == Some("message_delta") {
            out.placements.insert("message_delta.usage");
        } else {
            let empty_choices = v
                .get("choices")
                .and_then(|c| c.as_array())
                .is_some_and(|a| a.is_empty());
            if empty_choices {
                out.placements.insert("usage-only-chunk(empty choices)");
            } else {
                out.placements.insert("final-chunk");
            }
        }
        collect_shape_keys("", u, &mut out.usage_keys, 0);
    }
    if let Some(u) = v.pointer("/message/usage").filter(|u| u.is_object()) {
        out.placements.insert("message_start.message.usage");
        collect_shape_keys("", u, &mut out.usage_keys, 0);
    }
    if let Some(u) = v.pointer("/delta/usage").filter(|u| u.is_object()) {
        let placement = if v.get("type").and_then(|t| t.as_str()) == Some("message-end") {
            "message-end.delta.usage"
        } else {
            "delta.usage"
        };
        out.placements.insert(placement);
        collect_shape_keys("", u, &mut out.usage_keys, 0);
    }
    if let Some(u) = v.get("usageMetadata").filter(|u| u.is_object()) {
        out.placements.insert("chunk.usageMetadata");
        collect_shape_keys("", u, &mut out.usage_keys, 0);
    }
}

fn observe_response_text(text: &str) -> StreamObservation {
    let mut values: Vec<Value> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(':') || line.starts_with("event:") {
            continue;
        }
        let payload = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        if payload.starts_with('{') || payload.starts_with('[') {
            if let Ok(v) = serde_json::from_str::<Value>(payload) {
                values.push(v);
            }
        }
    }
    if values.is_empty() {
        if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
            values.push(v);
        }
    }
    let mut out = StreamObservation {
        chunk_count: values.len(),
        ..StreamObservation::default()
    };
    for v in &values {
        observe_value(v, &mut out);
    }
    out
}

// ------------------------------------------------------------- count probe

#[derive(Clone, Debug, Default)]
pub struct CountObservation {
    pub status: String,
    pub path: Option<String>,
    pub http_status: Option<u16>,
    pub count: Option<u64>,
    pub keys: Vec<String>,
    pub error: Option<String>,
}

fn count_probe_spec(profile: &ProbeProfile, model: &str) -> Option<(String, Value, ProbeCount)> {
    match profile.count {
        NoCount => None,
        OpenAiInput => Some((
            "/v1/responses/input_tokens".to_string(),
            json!({"model": model, "input": [{"role": "user", "content": PROBE_COUNT_TEXT}]}),
            profile.count,
        )),
        AnthropicMessages => Some((
            "/v1/messages/count_tokens".to_string(),
            json!({
                "model": model,
                "system": PROBE_SYSTEM,
                "messages": [{"role": "user", "content": PROBE_COUNT_TEXT}]
            }),
            profile.count,
        )),
        Gemini => Some((
            format!("/v1beta/models/{model}:countTokens"),
            json!({"contents": [{"role": "user", "parts": [{"text": PROBE_COUNT_TEXT}]}]}),
            profile.count,
        )),
        KimiEstimate => Some((
            "/v1/tokenizers/estimate-token-count".to_string(),
            json!({"model": model, "messages": [{"role": "user", "content": PROBE_COUNT_TEXT}]}),
            profile.count,
        )),
        CohereTokenize | FeatherlessTokenize => Some((
            "/v1/tokenize".to_string(),
            json!({"model": model, "text": PROBE_COUNT_TEXT}),
            profile.count,
        )),
        LlamaCppTokenize => Some((
            "/tokenize".to_string(),
            json!({"content": PROBE_COUNT_TEXT}),
            profile.count,
        )),
        VllmTokenize => Some((
            "/tokenize".to_string(),
            json!({"model": model, "prompt": PROBE_COUNT_TEXT}),
            profile.count,
        )),
        SglangTokenize => Some((
            "/tokenize".to_string(),
            json!({"model": model, "messages": [{"role": "user", "content": PROBE_COUNT_TEXT}]}),
            profile.count,
        )),
        KoboldTokenize => Some((
            "/api/extra/tokencount".to_string(),
            json!({"prompt": PROBE_COUNT_TEXT}),
            profile.count,
        )),
        TabbyEncode => Some((
            "/v1/token/encode".to_string(),
            json!({"text": PROBE_COUNT_TEXT}),
            profile.count,
        )),
        LocalAiTokenize => Some((
            "/v1/tokenize".to_string(),
            json!({"model": model, "content": PROBE_COUNT_TEXT}),
            profile.count,
        )),
    }
}

fn extract_count(kind: ProbeCount, body: &Value) -> Option<u64> {
    let u = |v: Option<&Value>| v.and_then(|x| x.as_u64());
    match kind {
        OpenAiInput | AnthropicMessages => u(body.get("input_tokens")),
        Gemini => u(body.get("totalTokens")),
        KimiEstimate => u(body.pointer("/data/total_tokens")),
        TabbyEncode => u(body.get("length")),
        KoboldTokenize => u(body.get("value")),
        _ => u(body.get("count"))
            .or_else(|| {
                body.get("tokens")
                    .and_then(|t| t.as_array())
                    .map(|a| a.len() as u64)
            })
            .or_else(|| u(body.get("total_tokens"))),
    }
}

async fn probe_count(client: &reqwest::Client, target: &ProbeTarget) -> CountObservation {
    let Some((path, body, kind)) = count_probe_spec(target.profile, &target.model) else {
        return CountObservation {
            status: "not_supported".to_string(),
            ..CountObservation::default()
        };
    };
    let url = format!("{}{}", target.base_url, path);
    let timeout = Duration::from_millis(target.timeout_ms.min(30_000));
    let rb = client.post(&url).timeout(timeout).json(&body);
    let rb = apply_auth(rb, target.profile.auth, &target.api_key);
    match rb.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let success = resp.status().is_success();
            let text = resp.text().await.unwrap_or_default();
            let mut obs = CountObservation {
                status: String::new(),
                path: Some(path),
                http_status: Some(status),
                ..CountObservation::default()
            };
            if !success {
                obs.status = "http_error".to_string();
                obs.error = Some(format!("HTTP {status}"));
                return obs;
            }
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                obs.status = "unparsed".to_string();
                obs.error = Some("response was not JSON".to_string());
                return obs;
            };
            let mut keys = BTreeSet::new();
            collect_shape_keys("", &v, &mut keys, 0);
            obs.keys = keys.into_iter().collect();
            obs.count = extract_count(kind, &v);
            if obs.count.is_some() {
                obs.status = "ok".to_string();
            } else {
                obs.status = "missing_count".to_string();
                obs.error = Some("no count field found in response".to_string());
            }
            obs
        }
        Err(e) => CountObservation {
            status: "error".to_string(),
            path: Some(path),
            error: Some(network_error_text(&e, &target.api_key)),
            ..CountObservation::default()
        },
    }
}

// ------------------------------------------------------------- observations/report

#[derive(Clone, Debug)]
pub struct ProbeObservation {
    pub profile: String,
    pub label: String,
    pub model: String,
    pub status: String,
    pub http_status: Option<u16>,
    pub reasoning_attempt: String,
    pub reasoning_http_status: Option<u16>,
    pub reasoning_fields: Vec<String>,
    pub trace_fields: Vec<String>,
    pub usage_keys: Vec<String>,
    pub stream_usage_placement: Vec<String>,
    pub stream_options_retried: bool,
    pub count: CountObservation,
    pub error: Option<String>,
    pub note: Option<String>,
}

impl ProbeObservation {
    pub fn skipped(profile: &ProbeProfile, model: &str, reason: &str) -> ProbeObservation {
        ProbeObservation {
            profile: profile.id.to_string(),
            label: profile.label.to_string(),
            model: model.to_string(),
            status: "skipped".to_string(),
            http_status: None,
            reasoning_attempt: "not_tested".to_string(),
            reasoning_http_status: None,
            reasoning_fields: Vec::new(),
            trace_fields: Vec::new(),
            usage_keys: Vec::new(),
            stream_usage_placement: Vec::new(),
            stream_options_retried: false,
            count: CountObservation {
                status: "not_run".to_string(),
                ..CountObservation::default()
            },
            error: None,
            note: Some(reason.to_string()),
        }
    }

    fn base(target: &ProbeTarget) -> ProbeObservation {
        ProbeObservation {
            profile: target.profile.id.to_string(),
            label: target.profile.label.to_string(),
            model: target.model.clone(),
            status: String::new(),
            http_status: None,
            reasoning_attempt: "not_tested".to_string(),
            reasoning_http_status: None,
            reasoning_fields: Vec::new(),
            trace_fields: Vec::new(),
            usage_keys: Vec::new(),
            stream_usage_placement: Vec::new(),
            stream_options_retried: false,
            count: CountObservation::default(),
            error: None,
            note: None,
        }
    }
}

async fn run_probe(client: &reqwest::Client, target: &ProbeTarget) -> ProbeObservation {
    let mut obs = ProbeObservation::base(target);
    let wants_reasoning = target.profile.reasoning != RNone;
    let mut reasoning_fields: Vec<String> = Vec::new();
    let reasoning_body = build_generation_body(target, wants_reasoning, &mut reasoning_fields);
    let first = send_generation(client, target, &reasoning_body).await;
    let outcome = if wants_reasoning {
        if first.network_error.is_some() {
            obs.reasoning_attempt = "network_error".to_string();
            first
        } else if first.success {
            obs.reasoning_attempt = "accepted".to_string();
            first
        } else if first.status == 400 || first.status == 422 {
            obs.reasoning_attempt = "rejected".to_string();
            obs.reasoning_http_status = Some(first.status);
            let mut baseline_fields: Vec<String> = Vec::new();
            let baseline_body = build_generation_body(target, false, &mut baseline_fields);
            send_generation(client, target, &baseline_body).await
        } else {
            obs.reasoning_attempt = "failed_http".to_string();
            obs.reasoning_http_status = Some(first.status);
            first
        }
    } else {
        obs.reasoning_attempt = "not_tested".to_string();
        first
    };
    obs.reasoning_fields = reasoning_fields;
    obs.http_status = Some(outcome.status).filter(|s| *s != 0);
    obs.stream_options_retried = outcome.retried_stream_options;
    if let Some(err) = outcome.network_error {
        obs.status = "error".to_string();
        obs.error = Some(redact_secret(&err, &target.api_key));
    } else if !outcome.success {
        obs.status = "error".to_string();
        obs.error = Some(format!("HTTP {}", outcome.status));
    } else if outcome.text.trim().is_empty() {
        obs.status = "error".to_string();
        obs.error = Some("empty response body".to_string());
    } else {
        let parsed = observe_response_text(&outcome.text);
        if parsed.chunk_count == 0 {
            obs.status = "error".to_string();
            obs.error = Some("response contained no JSON events".to_string());
        } else if parsed.stream_error {
            obs.status = "error".to_string();
            obs.error = Some("provider error event in stream".to_string());
        } else {
            obs.status = "ok".to_string();
        }
        obs.trace_fields = parsed
            .trace_fields
            .into_iter()
            .map(str::to_string)
            .collect();
        obs.usage_keys = parsed.usage_keys.into_iter().collect();
        obs.stream_usage_placement = parsed.placements.into_iter().map(str::to_string).collect();
    }

    obs.count = probe_count(client, target).await;
    obs
}

pub async fn probe_targets(targets: &[ProbeTarget]) -> Vec<ProbeObservation> {
    let client = match reqwest::Client::builder()
        .user_agent("tarpi-live-provider-probe/1")
        .connect_timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return targets
                .iter()
                .map(|t| {
                    let mut o = ProbeObservation::base(t);
                    o.status = "error".to_string();
                    o.error = Some(format!("could not build HTTP client: {e}"));
                    o.count = CountObservation {
                        status: "not_run".to_string(),
                        ..CountObservation::default()
                    };
                    o
                })
                .collect();
        }
    };
    let mut out = Vec::with_capacity(targets.len());
    for target in targets {
        out.push(run_probe(&client, target).await);
    }
    out
}

fn utc_date_from_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn today_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc_date_from_secs(secs)
}

fn esc_cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace(['\n', '\r'], " ")
        .trim()
        .to_string()
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn count_markdown(c: &CountObservation) -> String {
    match c.status.as_str() {
        "not_supported" => "not supported".to_string(),
        "not_run" => "not run".to_string(),
        "ok" => format!(
            "{} tokens (HTTP {}; keys: {})",
            c.count.unwrap_or(0),
            c.http_status.unwrap_or(0),
            c.keys.join(", ")
        ),
        _ => format!(
            "{}{}",
            c.status,
            c.http_status
                .map(|s| format!(" (HTTP {s})"))
                .unwrap_or_default()
        ),
    }
}

pub fn markdown_report(date: &str, observations: &[ProbeObservation]) -> String {
    let mut s = String::new();
    s.push_str("# Live provider probe observations\n\n");
    s.push_str(&format!("Date: {date}\n\n"));
    s.push_str("Env-gated probe report. API keys, prompts, raw provider responses and token ids are never recorded; only statuses, HTTP codes, reasoning request fields, trace field names, usage key paths, stream-usage placement labels and numeric counts appear here.\n\n");
    s.push_str("| Profile | Model | Status | HTTP | Reasoning fields (attempt) | Trace field | Usage keys | Stream usage placement | Count response |\n");
    s.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for o in observations {
        let reasoning = if o.reasoning_fields.is_empty() {
            "none".to_string()
        } else {
            format!(
                "{} ({})",
                o.reasoning_fields.join(", "),
                o.reasoning_attempt
            )
        };
        let status = if o.status == "ok" && o.stream_options_retried {
            "ok (stream_options retried without field)".to_string()
        } else {
            o.status.clone()
        };
        s.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            o.profile,
            esc_cell(&o.model),
            esc_cell(&status),
            o.http_status.map(|n| n.to_string()).unwrap_or_default(),
            esc_cell(&reasoning),
            esc_cell(&list_or_none(&o.trace_fields)),
            esc_cell(&list_or_none(&o.usage_keys)),
            esc_cell(&list_or_none(&o.stream_usage_placement)),
            esc_cell(&count_markdown(&o.count)),
        ));
    }
    let notes: Vec<String> = observations
        .iter()
        .filter_map(|o| {
            if let Some(e) = &o.error {
                Some(format!("- `{}`: {}", o.profile, esc_cell(e)))
            } else {
                o.note
                    .as_ref()
                    .map(|n| format!("- `{}`: skipped — {}", o.profile, esc_cell(n)))
            }
        })
        .collect();
    s.push_str("\n## Notes\n\n");
    if notes.is_empty() {
        s.push_str("- none\n");
    } else {
        for n in notes {
            s.push_str(&n);
            s.push('\n');
        }
    }
    s
}

pub fn json_report(date: &str, observations: &[ProbeObservation]) -> Value {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let items: Vec<Value> = observations
        .iter()
        .map(|o| {
            json!({
                "profile": o.profile,
                "label": o.label,
                "model": o.model,
                "status": o.status,
                "http_status": o.http_status,
                "reasoning_attempt": o.reasoning_attempt,
                "reasoning_http_status": o.reasoning_http_status,
                "reasoning_fields_sent": o.reasoning_fields,
                "trace_fields": o.trace_fields,
                "usage_keys": o.usage_keys,
                "stream_usage_placement": o.stream_usage_placement,
                "stream_options_retried": o.stream_options_retried,
                "count": {
                    "status": o.count.status,
                    "path": o.count.path,
                    "http_status": o.count.http_status,
                    "count": o.count.count,
                    "keys": o.count.keys,
                    "error": o.count.error,
                },
                "error": o.error,
                "note": o.note,
            })
        })
        .collect();
    json!({
        "date": date,
        "generated_at_unix": secs,
        "profiles": items,
    })
}

/// Write the Markdown and JSON reports from a base path (`foo.md` or
/// `foo.json`; any other path gets `.md` appended).
pub fn write_reports(
    base_path: &Path,
    markdown: &str,
    json_value: &Value,
) -> std::io::Result<(PathBuf, PathBuf)> {
    let md_path = match base_path.extension().and_then(|e| e.to_str()) {
        Some("md") => base_path.to_path_buf(),
        Some("json") => base_path.with_extension("md"),
        _ => {
            let mut s = base_path.as_os_str().to_os_string();
            s.push(".md");
            PathBuf::from(s)
        }
    };
    let json_path = md_path.with_extension("json");
    if let Some(parent) = md_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&md_path, markdown)?;
    let json_text = serde_json::to_string_pretty(json_value).map_err(std::io::Error::other)?;
    std::fs::write(&json_path, json_text + "\n")?;
    Ok((md_path, json_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockServer;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn profile_table_has_54_unique_profiles_44_hosted_10_local() {
        assert_eq!(PROBE_PROFILES.len(), 54);
        let mut ids: Vec<&str> = PROBE_PROFILES.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 54);
        assert_eq!(PROBE_PROFILES.iter().filter(|p| !p.local).count(), 44);
        assert_eq!(PROBE_PROFILES.iter().filter(|p| p.local).count(), 10);
        // The profile table stays in sync with the catalog's default URLs and
        // paths for a few anchor profiles plus every protocol shape.
        assert_eq!(
            profile_by_id("xai").unwrap().chat_path,
            "/v1/chat/completions"
        );
        assert_eq!(
            profile_by_id("anthropic").unwrap().chat_path,
            "/v1/messages"
        );
        assert_eq!(profile_by_id("cohere").unwrap().chat_path, "/v2/chat");
        assert_eq!(
            profile_by_id("beavernet").unwrap().base_url,
            "https://net.beaverai.org/v1"
        );
        assert_eq!(profile_by_id("mlxlm").unwrap().count, AnthropicMessages);
        assert_eq!(profile_by_id("openai_cloud").unwrap().count, OpenAiInput);
    }

    #[test]
    fn env_gating_requires_explicit_selection_and_lists_missing_vars() {
        assert!(requested_profiles(&env(&[])).unwrap().is_none());
        assert!(requested_profiles(&env(&[("TARPI_LIVE_PROBES", "")]))
            .unwrap()
            .is_none());
        assert!(requested_profiles(&env(&[("TARPI_LIVE_PROBES", "off")]))
            .unwrap()
            .is_none());
        let ids: Vec<&str> = requested_profiles(&env(&[("TARPI_LIVE_PROBES", "xai, anthropic")]))
            .unwrap()
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, ["xai", "anthropic"]);
        let all = requested_profiles(&env(&[("TARPI_LIVE_PROBES", "all")]))
            .unwrap()
            .unwrap();
        assert_eq!(all.len(), 54);
        let local = requested_profiles(&env(&[("TARPI_LIVE_PROBES", "local")]))
            .unwrap()
            .unwrap();
        assert_eq!(local.len(), 10);
        let err = requested_profiles(&env(&[("TARPI_LIVE_PROBES", "nope")])).unwrap_err();
        assert!(err.contains("unknown profile"));

        let p = profile_by_id("xai").unwrap();
        match resolve_target(p, &env(&[])) {
            TargetResolution::Skip(reason) => {
                assert!(reason.contains("TARPI_LIVE_KEY_XAI"), "{reason}");
            }
            _ => panic!("missing key must skip"),
        }
        match resolve_target(p, &env(&[("TARPI_LIVE_KEY_XAI", "k")])) {
            TargetResolution::Skip(reason) => {
                assert!(reason.contains("TARPI_LIVE_MODEL_XAI"), "{reason}");
            }
            _ => panic!("missing model must skip"),
        }
        match resolve_target(
            p,
            &env(&[
                ("TARPI_LIVE_KEY_XAI", "k"),
                ("TARPI_LIVE_MODEL_XAI", "grok-test"),
                ("TARPI_LIVE_URL_XAI", "https://example.test/v1/"),
                ("TARPI_LIVE_EFFORT_XAI", "high"),
            ]),
        ) {
            TargetResolution::Run(t) => {
                assert_eq!(t.base_url, "https://example.test");
                assert_eq!(t.model, "grok-test");
                assert_eq!(t.effort, "high");
            }
            _ => panic!("key + model should run"),
        }
        // Placeholder URLs require an explicit override.
        let cf = profile_by_id("cloudflare").unwrap();
        match resolve_target(
            cf,
            &env(&[
                ("TARPI_LIVE_KEY_CLOUDFLARE", "k"),
                ("TARPI_LIVE_MODEL_CLOUDFLARE", "m"),
            ]),
        ) {
            TargetResolution::Skip(reason) => {
                assert!(reason.contains("TARPI_LIVE_URL_CLOUDFLARE"), "{reason}");
            }
            _ => panic!("placeholder URL must skip"),
        }
        // Local profiles need no key, only a model (and base override if not localhost).
        let local = profile_by_id("llamacpp_server").unwrap();
        match resolve_target(local, &env(&[("TARPI_LIVE_MODEL_LLAMACPP_SERVER", "m")])) {
            TargetResolution::Run(t) => assert_eq!(t.api_key, ""),
            _ => panic!("local probe runs without key"),
        }
    }

    #[test]
    fn stream_observation_records_only_field_names_and_placements() {
        let openai = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"secret trace\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5,\"completion_tokens_details\":{\"reasoning_tokens\":1}}}\n\n",
            "data: [DONE]\n\n",
        );
        let obs = observe_response_text(openai);
        assert_eq!(obs.chunk_count, 3);
        assert!(obs.trace_fields.contains("reasoning"));
        assert!(obs.usage_keys.contains("prompt_tokens"));
        assert!(obs.usage_keys.contains("total_tokens"));
        assert!(obs
            .usage_keys
            .contains("completion_tokens_details.reasoning_tokens"));
        assert!(obs.placements.contains("usage-only-chunk(empty choices)"));
        assert!(!format!("{:?}", obs.trace_fields).contains("secret trace"));

        let anthropic = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":2}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"why\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4,\"output_tokens_details\":{\"thinking_tokens\":2}}}\n\n",
        );
        let obs = observe_response_text(anthropic);
        assert!(obs.trace_fields.contains("delta.thinking"));
        assert!(obs.usage_keys.contains("input_tokens"));
        assert!(obs
            .usage_keys
            .contains("output_tokens_details.thinking_tokens"));
        assert!(obs.placements.contains("message_start.message.usage"));
        assert!(obs.placements.contains("message_delta.usage"));

        let gemini = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"thought\",\"thought\":true},{\"text\":\"ok\"}]}}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":2,\"thoughtsTokenCount\":3,\"totalTokenCount\":6}}\n\n";
        let obs = observe_response_text(gemini);
        assert!(obs.trace_fields.contains("parts[].thought"));
        assert!(obs.usage_keys.contains("thoughtsTokenCount"));
        assert!(obs.placements.contains("chunk.usageMetadata"));

        let cohere = concat!(
            "data: {\"type\":\"content-delta\",\"delta\":{\"message\":{\"content\":{\"thinking\":\"plan\"}}}}\n\n",
            "data: {\"type\":\"message-end\",\"delta\":{\"usage\":{\"tokens\":{\"input_tokens\":2,\"output_tokens\":1}}}}\n\n",
        );
        let obs = observe_response_text(cohere);
        assert!(obs.trace_fields.contains("delta.message.content.thinking"));
        assert!(obs.usage_keys.contains("tokens.input_tokens"));
        assert!(obs.placements.contains("message-end.delta.usage"));

        let mistral = "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"thinking\",\"thinking\":[{\"type\":\"text\",\"text\":\"step\"}]}]}}]}\n\n";
        let obs = observe_response_text(mistral);
        assert!(obs.trace_fields.contains("content[].thinking"));
    }

    #[test]
    fn report_format_contains_required_columns_and_no_secret_values() {
        let date = utc_date_from_secs(0);
        assert_eq!(date, "1970-01-01");
        let secret = "sk-secret-probe-key";
        let obs = ProbeObservation {
            profile: "xai".into(),
            label: "xAI".into(),
            model: "grok-test".into(),
            status: "ok".into(),
            http_status: Some(200),
            reasoning_attempt: "accepted".into(),
            reasoning_http_status: None,
            reasoning_fields: vec!["reasoning_effort=\"high\"".into()],
            trace_fields: vec!["reasoning".into()],
            usage_keys: vec!["prompt_tokens".into(), "total_tokens".into()],
            stream_usage_placement: vec!["usage-only-chunk(empty choices)".into()],
            stream_options_retried: false,
            count: CountObservation {
                status: "not_supported".into(),
                ..CountObservation::default()
            },
            error: Some(redact_secret(&format!("failed using {secret}"), secret)),
            note: None,
        };
        let md = markdown_report(&date, std::slice::from_ref(&obs));
        for heading in [
            "| Profile | Model | Status | HTTP | Reasoning fields (attempt) | Trace field | Usage keys | Stream usage placement | Count response |",
            "`xai`",
            "reasoning_effort=\"high\" (accepted)",
            "not supported",
        ] {
            assert!(md.contains(heading), "markdown missing {heading}: {md}");
        }
        assert!(!md.contains(secret));
        assert!(md.contains("[redacted]"));
        let js = json_report(&date, &[obs]);
        assert_eq!(js["profiles"][0]["profile"], "xai");
        assert_eq!(js["profiles"][0]["trace_fields"][0], "reasoning");
        assert!(!js.to_string().contains(secret));
    }

    #[test]
    fn probe_against_mock_catalog_records_fields_usage_trace_and_counts() {
        let xai = MockServer::start("catalog-openai", 0);
        xai.set_scripted(vec!["probe ok".into()]);
        xai.set_reasons(vec!["probe thought".into()]);
        xai.set_reasoning_field("reasoning");
        let anthropic = MockServer::start("catalog-anthropic", 0);
        anthropic.set_scripted(vec!["probe ok".into()]);
        anthropic.set_reasons(vec!["probe thought".into()]);

        let targets = vec![
            ProbeTarget::new(
                "xai",
                format!("http://127.0.0.1:{}", xai.port()),
                "sk-test-xai-secret".into(),
                "grok-test".into(),
                "high",
                5000,
            )
            .unwrap(),
            ProbeTarget::new(
                "anthropic",
                format!("http://127.0.0.1:{}", anthropic.port()),
                "sk-test-ant-secret".into(),
                "claude-test".into(),
                "high",
                5000,
            )
            .unwrap(),
        ];
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let obs = rt.block_on(probe_targets(&targets));
        assert_eq!(obs.len(), 2);
        let ox = obs.iter().find(|o| o.profile == "xai").unwrap();
        assert_eq!(ox.status, "ok");
        assert_eq!(ox.reasoning_attempt, "accepted");
        assert_eq!(ox.reasoning_fields, ["reasoning_effort=\"high\""]);
        assert!(ox.trace_fields.contains(&"reasoning".to_string()));
        assert!(ox.usage_keys.contains(&"prompt_tokens".to_string()));
        assert_eq!(
            ox.stream_usage_placement,
            ["usage-only-chunk(empty choices)"]
        );
        assert_eq!(ox.count.status, "not_supported");

        let oa = obs.iter().find(|o| o.profile == "anthropic").unwrap();
        assert_eq!(oa.status, "ok");
        assert_eq!(oa.reasoning_attempt, "accepted");
        assert!(oa
            .reasoning_fields
            .iter()
            .any(|f| f.contains("thinking.type")));
        assert!(oa.trace_fields.contains(&"delta.thinking".to_string()));
        assert!(oa
            .stream_usage_placement
            .iter()
            .any(|p| p == "message_start.message.usage"));
        assert!(oa.usage_keys.contains(&"input_tokens".to_string()));
        assert_eq!(oa.count.status, "ok");
        assert_eq!(oa.count.count, Some(321));
        assert_eq!(oa.count.path.as_deref(), Some("/v1/messages/count_tokens"));

        let date = today_utc();
        let md = markdown_report(&date, &obs);
        let js = json_report(&date, &obs);
        for base in ["sk-test-xai-secret", "sk-test-ant-secret"] {
            assert!(!md.contains(base));
            assert!(!js.to_string().contains(base));
        }
    }
}
