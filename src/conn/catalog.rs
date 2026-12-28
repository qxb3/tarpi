//! Data-driven provider catalog.
//!
//! A single [`CatalogProvider`] type serves every profile in [`PROFILES`].
//! The profile table records the wire protocol, default URL, auth style,
//! reasoning dialect, streaming-usage policy and preflight token-count route.
//! The chat loop, token actor and TUI only see the shared [`Provider`] trait,
//! [`Piece`] and [`Usage`] types.
//!
//! Most hosted providers speak OpenAI Chat Completions with profile quirks;
//! Anthropic Messages, Gemini generateContent and Cohere v2 have small native
//! builders/parsers below. Every profile is covered by unit fixtures in this
//! module so adding a provider never means changing the generation loop.

use super::openai::OpenAi;
use super::openai_compat::{
    chat_completion_reasoning, chat_completion_text, chat_delta, error_message, model_entries,
    parse_sse, sendable_messages, Sse,
};
use super::{
    configured_model, json_strings, streaming_setting, value_of, Connection, CountRequest, Info,
    ModelEntry, ModelSource, ParamDef, ParamKind, Piece, Preset, Provider, Usage,
};
use crate::prompt::ChatMsg;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

// ---------------------------------------------------------------- profile model

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Frontier,
    Cloud,
    Gateway,
    Local,
}

impl Category {
    pub fn title(self) -> &'static str {
        match self {
            Category::Frontier => "Frontier cloud APIs",
            Category::Cloud => "Cloud inference",
            Category::Gateway => "Gateways and routers",
            Category::Local => "Local / self-hosted",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    OpenAiChat,
    Anthropic,
    Gemini,
    Cohere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthKind {
    Bearer,
    AnthropicKey,
    GoogleKey,
    ApiKeyHeader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasoningDialect {
    /// No portable effort field; leave everything to the user's extra fields.
    None,
    /// Flat `reasoning_effort` (OpenAI-style).
    Flat,
    /// DeepSeek: `thinking.type` toggle plus `reasoning_effort`.
    FlatThinking,
    /// `reasoning: {effort}` object.
    ReasoningObject,
    /// `thinking: {type}` object plus `reasoning_effort` (Z.ai/Tencent/Ark).
    ThinkingObjectEffort,
    /// `enable_thinking: bool` (with optional numeric `thinking_budget`).
    EnableThinking,
    /// `chat_template_kwargs: {enable_thinking: bool, ...}`.
    TemplateToggle,
    /// OpenRouter's `reasoning: {effort}` with `off` → `none`.
    OpenRouter,
    /// Native Anthropic Messages thinking + output_config.
    Anthropic,
    /// Native Gemini generationConfig.thinkingConfig.
    Gemini,
    /// Native Cohere v2 `thinking`.
    Cohere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamUsage {
    /// Send `stream_options.include_usage` and wait for the report.
    Include,
    /// The provider/gateway sends usage automatically; do not send the field.
    AlwaysOn,
    /// Send the field, but retry once without it on a pre-stream HTTP 400.
    OptionalRetry,
    /// Native event streams or providers without a stream usage request.
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountKind {
    NoCount,
    /// OpenAI Responses input-token count (`/v1/responses/input_tokens`).
    OpenAiInput,
    /// Anthropic Messages `/v1/messages/count_tokens` (+ Together / MLX v2).
    AnthropicMessages,
    /// Gemini `models/{model}:countTokens`.
    Gemini,
    /// Kimi `/v1/tokenizers/estimate-token-count`.
    KimiEstimate,
    /// Cohere `/v1/tokenize` (text only).
    CohereTokenize,
    /// Featherless `/v1/tokenize` (text only).
    FeatherlessTokenize,
    /// llama.cpp `/tokenize` (`content`).
    LlamaCppTokenize,
    /// vLLM `/tokenize` (`prompt`).
    VllmTokenize,
    /// SGLang `/tokenize` (`prompt`, also accepts structured messages natively).
    SglangTokenize,
    /// KoboldCpp `/api/extra/tokencount` (`prompt`, returns `value`).
    KoboldTokenize,
    /// TabbyAPI `/v1/token/encode` (`text` string or message list, returns `length`).
    TabbyEncode,
    /// LocalAI `/v1/tokenize` (`content`, returns token ids).
    LocalAiTokenize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    A,
    B,
    C,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub id: &'static str,
    pub label: &'static str,
    pub category: Category,
    pub protocol: Protocol,
    pub auth: AuthKind,
    pub base_url: &'static str,
    pub chat_path: &'static str,
    pub reasoning: ReasoningDialect,
    pub stream_usage: StreamUsage,
    pub count: CountKind,
    /// xAI Chat Completions reports reasoning outside completion_tokens while
    /// its total_tokens includes it.
    pub reasoning_outside_completion: bool,
    #[allow(dead_code)] // kept for catalog invariants and future UI/help
    pub confidence: Confidence,
    #[allow(dead_code)] // shown by catalog tests and docs links
    pub docs_url: &'static str,
}

/// Helper so the profile table stays readable and is compile-time checked.
#[allow(clippy::too_many_arguments)]
const fn prof(
    id: &'static str,
    label: &'static str,
    category: Category,
    protocol: Protocol,
    auth: AuthKind,
    base_url: &'static str,
    chat_path: &'static str,
    reasoning: ReasoningDialect,
    stream_usage: StreamUsage,
    count: CountKind,
    reasoning_outside_completion: bool,
    confidence: Confidence,
    docs_url: &'static str,
) -> Profile {
    Profile {
        id,
        label,
        category,
        protocol,
        auth,
        base_url,
        chat_path,
        reasoning,
        stream_usage,
        count,
        reasoning_outside_completion,
        confidence,
        docs_url,
    }
}

use AuthKind::{AnthropicKey, ApiKeyHeader, Bearer, GoogleKey};
use Category::{Cloud, Frontier, Gateway, Local};
use Confidence::{A, B, C};
use CountKind::*;
use Protocol::{Anthropic, Cohere, Gemini, OpenAiChat};
use ReasoningDialect::{
    Anthropic as RAnthropic, Cohere as RCohere, EnableThinking, Flat, FlatThinking,
    Gemini as RGemini, None as RNone, OpenRouter as ROpenRouter, ReasoningObject, TemplateToggle,
    ThinkingObjectEffort,
};
use StreamUsage::{AlwaysOn, Include, Never, OptionalRetry};

const CHAT: &str = "/v1/chat/completions";

/// The 54 documented profiles: 44 hosted + 10 local/self-hosted.
pub static PROFILES: &[Profile] = &[
    // ---- First-party cloud APIs (18)
    prof(
        "openai_cloud",
        "OpenAI",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.openai.com",
        CHAT,
        Flat,
        Include,
        OpenAiInput,
        false,
        A,
        "https://developers.openai.com/api/docs/guides/reasoning",
    ),
    prof(
        "anthropic",
        "Anthropic",
        Frontier,
        Anthropic,
        AnthropicKey,
        "https://api.anthropic.com",
        "/v1/messages",
        RAnthropic,
        Never,
        AnthropicMessages,
        false,
        A,
        "https://platform.claude.com/docs/en/build-with-claude/thinking/adaptive",
    ),
    prof(
        "gemini",
        "Google Gemini API",
        Frontier,
        Gemini,
        GoogleKey,
        "https://generativelanguage.googleapis.com",
        "",
        RGemini,
        Never,
        CountKind::Gemini,
        false,
        A,
        "https://ai.google.dev/gemini-api/docs/generate-content/thinking",
    ),
    prof(
        "xai",
        "xAI",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.x.ai",
        CHAT,
        Flat,
        Include,
        NoCount,
        true,
        A,
        "https://docs.x.ai/developers/model-capabilities/text/reasoning",
    ),
    prof(
        "mistral",
        "Mistral AI",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.mistral.ai",
        CHAT,
        Flat,
        Include,
        OpenAiInput,
        false,
        A,
        "https://docs.mistral.ai/inference/conversations/reasoning",
    ),
    prof(
        "cohere",
        "Cohere",
        Frontier,
        Cohere,
        Bearer,
        "https://api.cohere.ai",
        "/v2/chat",
        RCohere,
        Never,
        CohereTokenize,
        false,
        A,
        "https://docs.cohere.com/v2/docs/reasoning",
    ),
    prof(
        "deepseek",
        "DeepSeek",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.deepseek.com",
        CHAT,
        FlatThinking,
        AlwaysOn,
        NoCount,
        false,
        A,
        "https://api-docs.deepseek.com/guides/thinking_mode",
    ),
    prof(
        "alibaba",
        "Alibaba Model Studio",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        CHAT,
        EnableThinking,
        Include,
        NoCount,
        false,
        A,
        "https://www.alibabacloud.com/help/en/model-studio/deep-thinking",
    ),
    prof(
        "moonshot",
        "Moonshot AI / Kimi",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.moonshot.ai/v1",
        CHAT,
        Flat,
        Include,
        KimiEstimate,
        false,
        A,
        "https://platform.moonshot.ai/docs/guide/kimi-k3-quickstart",
    ),
    prof(
        "zai",
        "Z.ai / GLM",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.z.ai/api/paas/v4",
        "/chat/completions",
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
        B,
        "https://docs.z.ai/guides/capabilities/thinking-mode",
    ),
    prof(
        "minimax",
        "MiniMax",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.minimax.io/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://platform.minimax.io/docs/guides/text-generation",
    ),
    prof(
        "baidu",
        "Baidu Qianfan",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://api.baiduqianfan.ai/v1",
        CHAT,
        EnableThinking,
        Include,
        NoCount,
        false,
        A,
        "https://intl.cloud.baidu.com/en/doc/qianfan/s/Wm95lyynv-intl-en",
    ),
    prof(
        "tencent",
        "Tencent TokenHub / Hunyuan",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://tokenhub.tencentmaas.com/v1",
        CHAT,
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
        A,
        "https://cloud.tencent.com/document/product/1823/131208",
    ),
    prof(
        "volcengine",
        "Volcengine Ark",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://ark.cn-beijing.volces.com/api/v3",
        "/chat/completions",
        ThinkingObjectEffort,
        Include,
        NoCount,
        false,
        B,
        "https://docs.volcengine.com/docs/ark/deep-thinking?lang=zh",
    ),
    prof(
        "azure",
        "Azure AI Foundry",
        Frontier,
        OpenAiChat,
        ApiKeyHeader,
        "https://YOUR-RESOURCE.openai.azure.com/openai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://learn.microsoft.com/en-us/azure/foundry/openai/how-to/reasoning",
    ),
    prof(
        "bedrock",
        "Amazon Bedrock",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://docs.aws.amazon.com/bedrock/latest/userguide/inference-chat-completions.html",
    ),
    prof(
        "vertex",
        "Google Vertex AI",
        Frontier,
        OpenAiChat,
        Bearer,
        // The OpenAI-compatible endpoint is project/location-scoped; the
        // placeholders keep the address editable (see `address_locked`).
        "https://aiplatform.googleapis.com/v1/projects/YOUR_PROJECT/locations/YOUR_LOCATION/endpoints/openapi",
        "/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://docs.cloud.google.com/vertex-ai/generative-ai/docs/start/openai",
    ),
    prof(
        "databricks",
        "Databricks Foundation Model APIs",
        Frontier,
        OpenAiChat,
        Bearer,
        "https://YOUR-WORKSPACE.cloud.databricks.com/serving-endpoints",
        "/chat/completions",
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://docs.databricks.com/aws/en/machine-learning/model-serving/query-reason-models",
    ),
    // ---- Inference platforms, routers and gateways (24)
    prof(
        "together",
        "Together AI",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.together.ai/v1",
        CHAT,
        Flat,
        Include,
        AnthropicMessages,
        false,
        A,
        "https://docs.together.ai/docs/inference/chat/reasoning",
    ),
    prof(
        "fireworks",
        "Fireworks AI",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.fireworks.ai/inference/v1",
        CHAT,
        Flat,
        AlwaysOn,
        NoCount,
        false,
        A,
        "https://docs.fireworks.ai/guides/reasoning",
    ),
    prof(
        "groq",
        "Groq",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.groq.com/openai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://console.groq.com/docs/reasoning",
    ),
    prof(
        "cerebras",
        "Cerebras",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.cerebras.ai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://inference-docs.cerebras.ai/capabilities/reasoning",
    ),
    prof(
        "sambanova",
        "SambaNova Cloud",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.sambanova.ai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.sambanova.ai/docs/en/features/text-generation",
    ),
    prof(
        "deepinfra",
        "DeepInfra",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.deepinfra.com",
        "/v1/openai/chat/completions",
        ReasoningObject,
        Include,
        NoCount,
        false,
        B,
        "https://docs.deepinfra.com/chat/reasoning",
    ),
    prof(
        "nebius",
        "Nebius Token Factory",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.tokenfactory.nebius.com/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.tokenfactory.nebius.com/api-reference/inference/create-chat-completion",
    ),
    prof(
        "novita",
        "Novita AI",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.novita.ai/openai",
        "/chat/completions",
        EnableThinking,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://docs.novita.ai/guides/llm-reasoning",
    ),
    prof(
        "siliconflow",
        "SiliconFlow",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.siliconflow.com/v1",
        CHAT,
        EnableThinking,
        Include,
        NoCount,
        false,
        A,
        "https://docs.siliconflow.com/en/userguide/capabilities/reasoning",
    ),
    prof(
        "nvidia_nim",
        "NVIDIA NIM",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://integrate.api.nvidia.com/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://docs.nvidia.com/nim/large-language-models/latest/reasoning-model.html",
    ),
    prof(
        "hyperbolic",
        "Hyperbolic",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.hyperbolic.ai/inference/v1",
        CHAT,
        RNone,
        Include,
        NoCount,
        false,
        B,
        "https://www.hyperbolic.ai/docs/inference/text-apis",
    ),
    prof(
        "featherless",
        "Featherless AI",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.featherless.ai/v1",
        CHAT,
        TemplateToggle,
        Include,
        FeatherlessTokenize,
        false,
        B,
        "https://featherless.ai/docs/chat-template-kwargs",
    ),
    prof(
        "perplexity",
        "Perplexity Orchestrator",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.perplexity.ai/orchestrator/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.perplexity.ai/api-reference/gateway-chat-completions-post",
    ),
    prof(
        "openrouter_chat",
        "OpenRouter (Chat Completions)",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://openrouter.ai/api/v1",
        CHAT,
        ROpenRouter,
        AlwaysOn,
        NoCount,
        false,
        A,
        "https://openrouter.ai/docs/guides/best-practices/reasoning-tokens",
    ),
    prof(
        "nanogpt",
        "NanoGPT",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.nano-gpt.com/api/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.nano-gpt.com/api-reference/endpoint/chat-completion",
    ),
    prof(
        "requesty",
        "Requesty",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://router.requesty.ai/v1",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.requesty.ai/features/reasoning",
    ),
    prof(
        "huggingface",
        "Hugging Face Inference Providers",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://router.huggingface.co/v1",
        CHAT,
        Flat,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://huggingface.co/docs/inference-providers/guides/reasoning-controls",
    ),
    prof(
        "vercel",
        "Vercel AI Gateway",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://ai-gateway.vercel.sh/v1",
        CHAT,
        ReasoningObject,
        Include,
        NoCount,
        false,
        B,
        "https://vercel.com/docs/ai-gateway/models-and-providers/reasoning",
    ),
    prof(
        "venice",
        "Venice AI",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.venice.ai/api/v1",
        CHAT,
        Flat,
        AlwaysOn,
        NoCount,
        false,
        A,
        "https://docs.venice.ai/guides/features/reasoning-models",
    ),
    prof(
        "chutes",
        "Chutes",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://llm.chutes.ai/v1",
        CHAT,
        TemplateToggle,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://chutes.ai/docs/inference/reasoning",
    ),
    prof(
        "aimlapi",
        "AI/ML API",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.aimlapi.com/v1",
        CHAT,
        ReasoningObject,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://docs.aimlapi.com/api-references/text-models-llm",
    ),
    prof(
        "cometapi",
        "CometAPI",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.cometapi.com/v1",
        CHAT,
        Flat,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://apidoc.cometapi.com/api/text/chat",
    ),
    prof(
        "cloudflare",
        "Cloudflare Workers AI",
        Cloud,
        OpenAiChat,
        Bearer,
        "https://api.cloudflare.com/client/v4/accounts/YOUR_ACCOUNT/ai/v1",
        CHAT,
        Flat,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://developers.cloudflare.com/workers-ai/configuration/open-ai-compatibility/",
    ),
    prof(
        "beavernet",
        "BeaverNet",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://net.beaverai.org/v1",
        CHAT,
        Flat,
        AlwaysOn,
        NoCount,
        false,
        C,
        "https://net.beaverai.org/docs/consumers/completions",
    ),
    prof(
        "sandbase",
        "SandBase",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.sandbase.ai/v1",
        CHAT,
        // SandBase preserves provider-compatible reasoning fields per
        // route; the flat `reasoning_effort` is its documented field.
        Flat,
        OptionalRetry,
        NoCount,
        false,
        B,
        "https://sandbase.ai/docs/guides/chat-completions",
    ),
    prof(
        "refuseless",
        "Refuseless",
        Gateway,
        OpenAiChat,
        Bearer,
        "https://api.refuseless.com/v1",
        CHAT,
        // Documented levels are off/low/high/max per model (off or none
        // disables); the flat dialect maps off -> none, which Refuseless
        // accepts. `/v1/models` lists each model's `reasoning_efforts`.
        Flat,
        Include,
        NoCount,
        false,
        A,
        "https://docs.refuseless.com/guides/reasoning",
    ),
    // ---- Local / self-hosted (10)
    prof(
        "ollama_chat",
        "Ollama (chat compat)",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:11434",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://docs.ollama.com/api/openai-compatibility",
    ),
    prof(
        "llamacpp_server",
        "llama.cpp server",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        CHAT,
        Flat,
        Include,
        LlamaCppTokenize,
        false,
        A,
        "https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md",
    ),
    prof(
        "vllm",
        "vLLM",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8000",
        CHAT,
        Flat,
        Include,
        VllmTokenize,
        false,
        A,
        "https://docs.vllm.ai/en/latest/features/reasoning_outputs",
    ),
    prof(
        "sglang",
        "SGLang",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:30000",
        CHAT,
        Flat,
        Include,
        SglangTokenize,
        false,
        A,
        "https://docs.sglang.io/docs/advanced_features/separate_reasoning",
    ),
    prof(
        "lmstudio",
        "LM Studio",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:1234",
        CHAT,
        Flat,
        Include,
        NoCount,
        false,
        B,
        "https://lmstudio.ai/docs/developer/openai-compat/chat-completions",
    ),
    prof(
        "koboldcpp",
        "KoboldCpp",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:5001",
        CHAT,
        Flat,
        Include,
        KoboldTokenize,
        false,
        A,
        "https://koboldcpp.net/docs/api/endpoints",
    ),
    prof(
        "tabbyapi",
        "TabbyAPI",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:11437",
        CHAT,
        Flat,
        Include,
        TabbyEncode,
        false,
        A,
        "https://github.com/theroyallab/tabbyAPI/blob/main/docs/03.-Usage.md",
    ),
    prof(
        "localai",
        "LocalAI",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        CHAT,
        Flat,
        Include,
        LocalAiTokenize,
        false,
        B,
        "https://localai.io/docs/features/text-generation",
    ),
    prof(
        "mlxlm",
        "MLX-LM",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:8080",
        CHAT,
        RNone,
        Include,
        AnthropicMessages,
        false,
        B,
        "https://github.com/ml-explore/mlx-lm/blob/main/mlx_lm/SERVER_V2.md",
    ),
    prof(
        "dockermodelrunner",
        "Docker Model Runner",
        Local,
        OpenAiChat,
        Bearer,
        "http://127.0.0.1:12434/engines",
        "/v1/chat/completions",
        TemplateToggle,
        Include,
        NoCount,
        false,
        B,
        "https://docs.docker.com/ai/model-runner/api-reference.md",
    ),
];

pub fn profile(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

/// Whether a profile's default URL still contains a placeholder the user
/// must fill in (Azure resource, Cloudflare account, Databricks workspace,
/// Vertex project/location). Such addresses stay editable even though
/// hosted catalog addresses are otherwise fixed.
pub fn base_url_has_placeholder(base_url: &str) -> bool {
    base_url.contains("YOUR_") || base_url.contains("YOUR-")
}

/// The unique OpenAI-Chat catalog profile whose default base URL matches
/// `url` (used to migrate old generic `chat` connections once). Ambiguous
/// local URLs return `None` instead of guessing.
pub fn migrate_chat_kind_for_url(url: &str) -> Option<&'static str> {
    fn norm(u: &str) -> String {
        let b = u.trim().trim_end_matches('/');
        let b = b.strip_suffix("/v1").unwrap_or(b).trim_end_matches('/');
        b.to_ascii_lowercase()
    }
    let target = norm(url);
    if target.is_empty() {
        return None;
    }
    let mut hit: Option<&'static str> = None;
    for p in PROFILES
        .iter()
        .filter(|p| p.protocol == Protocol::OpenAiChat && !base_url_has_placeholder(p.base_url))
    {
        if norm(p.base_url) == target {
            if hit.is_some() {
                return None;
            }
            hit = Some(p.id);
        }
    }
    hit
}

/// All catalog providers as trait objects (one leaked `CatalogProvider` per
/// profile; the table is static and small).
pub fn providers() -> &'static [&'static dyn Provider] {
    static PROVIDERS: OnceLock<Vec<&'static dyn Provider>> = OnceLock::new();
    PROVIDERS
        .get_or_init(|| {
            PROFILES
                .iter()
                .map(|p| {
                    let leaked: &'static CatalogProvider =
                        Box::leak(Box::new(CatalogProvider { profile: p }));
                    leaked as &'static dyn Provider
                })
                .collect()
        })
        .as_slice()
}

// ---------------------------------------------------------------- provider impl

pub struct CatalogProvider {
    pub profile: &'static Profile,
}

impl CatalogProvider {
    fn p(&self) -> &'static Profile {
        self.profile
    }

    fn local_count_default(&self) -> bool {
        self.p().category == Local && self.p().count != CountKind::NoCount
    }
}

fn extra_body(params: &Map<String, Value>) -> Option<Map<String, Value>> {
    let raw = params
        .get("extra_body")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match serde_json::from_str::<Value>(raw.trim()) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// Merge user `extra_body` fields last, preserving the tarpi-owned payload
/// and stream switch. `stream_options: null` removes the usage request.
fn merge_extra_last(m: &mut Map<String, Value>, params: &Map<String, Value>, payload: &str) {
    let Some(extra) = extra_body(params) else {
        return;
    };
    for (k, v) in extra {
        if k == payload || k == "stream" {
            continue;
        }
        if k == "stream_options" && v.is_null() {
            m.remove("stream_options");
        } else if k == "max_completion_tokens" {
            m.remove("max_tokens");
            m.insert(k, v);
        } else {
            m.insert(k, v);
        }
    }
}

fn all_stops(params: &Map<String, Value>, stop: &[String]) -> Vec<String> {
    let mut stops = stop.to_vec();
    let extra = params
        .get("stop_strings")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    for s in json_strings(extra) {
        if !s.is_empty() && !stops.contains(&s) {
            stops.push(s);
        }
    }
    stops
}

fn model_of(params: &Map<String, Value>) -> String {
    params
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Canonical reasoning effort from stored params: `None` when unset/auto.
fn effort_of(params: &Map<String, Value>) -> Option<String> {
    let raw = params
        .get("reasoning_effort")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if raw.is_empty() || raw == "auto" {
        None
    } else {
        Some(raw)
    }
}

fn is_off(effort: &str) -> bool {
    matches!(effort, "off" | "disabled")
}

fn stream_of(params: &Map<String, Value>) -> bool {
    params
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

fn max_tokens_of(params: &Map<String, Value>) -> u64 {
    params
        .get("max_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(350)
}

fn apply_reasoning_openai(profile: &Profile, body: &mut Map<String, Value>, effort: Option<&str>) {
    // OpenAi::body_with already inserted a flat reasoning_effort when the
    // stored text setting was non-empty. Rewrite it through the profile
    // dialect so only the provider's documented shape is sent.
    body.remove("reasoning_effort");
    body.remove("reasoning");
    body.remove("thinking");
    body.remove("enable_thinking");

    // Provider-wide request quirks that are independent of the effort level.
    if matches!(profile.id, "minimax" | "novita") {
        body.insert("separate_reasoning".to_string(), json!(true));
    }
    // DeepSeek's thinking mode rejects sampling controls: omit them while
    // thinking is on (the default when no effort is stored). `extra_body`
    // is merged after this, so a user can still put a field back.
    if profile.id == "deepseek"
        && effort
            .map(|e| !matches!(e, "off" | "disabled" | "none"))
            .unwrap_or(true)
    {
        for k in [
            "temperature",
            "top_p",
            "frequency_penalty",
            "presence_penalty",
        ] {
            body.remove(k);
        }
    }

    let Some(effort) = effort else {
        return;
    };
    match profile.reasoning {
        Flat => {
            let wire = if effort == "off" { "none" } else { effort };
            body.insert("reasoning_effort".to_string(), json!(wire));
        }
        FlatThinking => {
            if effort == "off" || effort == "none" {
                body.insert("thinking".to_string(), json!({"type": "disabled"}));
            } else {
                body.insert("thinking".to_string(), json!({"type": "enabled"}));
                body.insert("reasoning_effort".to_string(), json!(effort));
            }
        }
        ReasoningObject => {
            let wire = if effort == "off" { "none" } else { effort };
            body.insert("reasoning".to_string(), json!({"effort": wire}));
        }
        ThinkingObjectEffort => {
            if is_off(effort) || effort == "none" {
                body.insert("thinking".to_string(), json!({"type": "disabled"}));
            } else {
                body.insert("thinking".to_string(), json!({"type": "enabled"}));
                body.insert("reasoning_effort".to_string(), json!(effort));
            }
        }
        EnableThinking => {
            let off = is_off(effort) || effort == "none";
            body.insert("enable_thinking".to_string(), json!(!off));
            if let Ok(n) = effort.parse::<u64>() {
                body.insert("thinking_budget".to_string(), json!(n));
            }
        }
        TemplateToggle => {
            let off = is_off(effort) || effort == "none";
            let kwargs = body
                .entry("chat_template_kwargs".to_string())
                .or_insert_with(|| json!({}));
            if let Some(obj) = kwargs.as_object_mut() {
                obj.insert("enable_thinking".to_string(), json!(!off));
                if let Ok(n) = effort.parse::<u64>() {
                    obj.insert("thinking_budget".to_string(), json!(n));
                }
            }
        }
        ROpenRouter => {
            let wire = if effort == "off" { "none" } else { effort };
            body.insert("reasoning".to_string(), json!({"effort": wire}));
        }
        RNone | RAnthropic | RGemini | RCohere => {}
    }
}

fn build_openai_chat(
    profile: &Profile,
    params: &Map<String, Value>,
    messages: &[ChatMsg],
    stop: &[String],
) -> Value {
    let mut body = OpenAi.body_with(params, "messages", json!(sendable_messages(messages)), stop);
    if let Some(m) = body.as_object_mut() {
        if matches!(profile.stream_usage, AlwaysOn | Never) {
            m.remove("stream_options");
        }
        let effort = effort_of(params);
        apply_reasoning_openai(profile, m, effort.as_deref());
        // Perplexity Orchestrator uses a strict parameter subset: never send
        // the optional sampler fields it would refuse. `extra_body` below can
        // still add anything the user explicitly wants.
        if profile.id == "perplexity" {
            for k in [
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
            ] {
                m.remove(k);
            }
        }
        merge_extra_last(m, params, "messages");
    }
    body
}

fn anthropic_blocks(m: &ChatMsg) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::new();
    if !m.content.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": m.content}));
    }
    for a in &m.attachments {
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": a.mime,
                "data": a.data,
            }
        }));
    }
    blocks
}

fn anthropic_body(
    profile: &Profile,
    params: &Map<String, Value>,
    messages: &[ChatMsg],
    stop: &[String],
) -> Value {
    let clean = sendable_messages(messages);
    let mut system: Vec<String> = Vec::new();
    let mut msgs: Vec<Value> = Vec::new();
    let mut i = 0usize;
    while i < clean.len() {
        let m = &clean[i];
        if m.role == "system" {
            if !m.content.trim().is_empty() {
                system.push(m.content.clone());
            }
            i += 1;
            continue;
        }
        if m.role == "tool" {
            let mut blocks: Vec<Value> = Vec::new();
            while i < clean.len() && clean[i].role == "tool" {
                let t = &clean[i];
                let mut b = json!({
                    "type": "tool_result",
                    "tool_use_id": t.tool_call_id.clone().unwrap_or_default(),
                    "content": t.content,
                });
                if t.tool_error {
                    b["is_error"] = json!(true);
                }
                blocks.push(b);
                i += 1;
            }
            msgs.push(json!({"role": "user", "content": blocks}));
            continue;
        }
        if m.role == "assistant" && !m.tool_calls.is_empty() {
            let mut blocks: Vec<Value> = Vec::new();
            // Extended thinking blocks with signatures must be returned before
            // the tool_use blocks of the same assistant turn.
            if let Some(first) = m.tool_calls.first() {
                for b in &first.thinking_blocks {
                    if !b.signature.is_empty() {
                        blocks.push(json!({
                            "type": "thinking",
                            "thinking": b.thinking,
                            "signature": b.signature,
                        }));
                    }
                }
            }
            if !m.content.trim().is_empty() {
                blocks.push(json!({"type": "text", "text": m.content}));
            }
            for a in &m.attachments {
                blocks.push(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": a.mime, "data": a.data}
                }));
            }
            for c in &m.tool_calls {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": c.id,
                    "name": c.name,
                    "input": crate::tools::args_wire_value(c),
                }));
            }
            msgs.push(json!({"role": "assistant", "content": blocks}));
            i += 1;
            continue;
        }
        let role = if m.role == "assistant" {
            "assistant"
        } else {
            "user"
        };
        if m.attachments.is_empty() {
            msgs.push(json!({"role": role, "content": m.content}));
        } else {
            msgs.push(json!({"role": role, "content": anthropic_blocks(m)}));
        }
        i += 1;
    }
    if msgs.is_empty() {
        msgs.push(json!({"role": "user", "content": " "}));
    }
    let mut m = Map::new();
    let model = model_of(params);
    if !model.is_empty() {
        m.insert("model".to_string(), json!(model));
    }
    let mut max_tokens = max_tokens_of(params);
    m.insert("messages".to_string(), json!(msgs));
    m.insert("stream".to_string(), json!(stream_of(params)));
    if !system.is_empty() {
        m.insert("system".to_string(), json!(system.join("\n\n")));
    }
    let temperature = params
        .get("temperature")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.8);
    m.insert("temperature".to_string(), json!(temperature.min(1.0)));
    let top_p = params.get("top_p").and_then(|v| v.as_f64()).unwrap_or(1.0);
    if top_p < 1.0 {
        m.insert("top_p".to_string(), json!(top_p));
    }
    let stops = all_stops(params, stop);
    if !stops.is_empty() {
        m.insert("stop_sequences".to_string(), json!(stops));
    }
    if let Some(effort) = effort_of(params) {
        if is_off(&effort) || effort == "none" {
            m.insert("thinking".to_string(), json!({"type": "disabled"}));
        } else if let Ok(n) = effort.parse::<u64>() {
            // Legacy extended-thinking budget; max_tokens must exceed it.
            max_tokens = max_tokens.max(n.saturating_add(1024));
            m.insert(
                "thinking".to_string(),
                json!({"type": "enabled", "budget_tokens": n}),
            );
        } else {
            m.insert("thinking".to_string(), json!({"type": "adaptive"}));
            m.insert("output_config".to_string(), json!({"effort": effort}));
        }
    }
    m.insert("max_tokens".to_string(), json!(max_tokens));
    if m.get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(|t| t.as_str())
        .is_some_and(|t| t != "disabled")
    {
        m.remove("temperature");
    }
    merge_extra_last(&mut m, params, "messages");
    let _ = profile;
    Value::Object(m)
}

fn gemini_parts_text(content: &str) -> Value {
    json!([{"text": content}])
}

fn gemini_parts_for(content: &str, attachments: &[crate::media::MediaAttachment]) -> Value {
    if attachments.is_empty() {
        return gemini_parts_text(content);
    }
    let mut parts: Vec<Value> = Vec::new();
    if !content.trim().is_empty() {
        parts.push(json!({"text": content}));
    }
    for a in attachments {
        parts.push(json!({
            "inlineData": {
                "mimeType": a.mime,
                "data": a.data,
            }
        }));
    }
    json!(parts)
}

fn gemini_role(role: &str) -> &'static str {
    match role {
        "assistant" => "model",
        _ => "user",
    }
}

fn gemini_body(
    _profile: &Profile,
    params: &Map<String, Value>,
    messages: &[ChatMsg],
    stop: &[String],
) -> Value {
    let clean = sendable_messages(messages);
    let mut system: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let mut call_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut synthetic_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut i = 0usize;
    while i < clean.len() {
        let m = &clean[i];
        if m.role == "system" {
            if !m.content.trim().is_empty() {
                system.push(m.content.clone());
            }
            i += 1;
            continue;
        }
        if m.role == "tool" {
            let mut parts: Vec<Value> = Vec::new();
            while i < clean.len() && clean[i].role == "tool" {
                let t = &clean[i];
                let name = t
                    .tool_name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        t.tool_call_id
                            .as_ref()
                            .and_then(|id| call_names.get(id).cloned())
                    })
                    .unwrap_or_default();
                let response = crate::tools::response_object(&t.content, t.tool_error);
                let mut fr = json!({"name": name, "response": response});
                if let Some(id) = t
                    .tool_call_id
                    .as_ref()
                    .filter(|s| !s.is_empty() && !synthetic_ids.contains(*s))
                {
                    fr["id"] = json!(id);
                }
                parts.push(json!({"functionResponse": fr}));
                i += 1;
            }
            contents.push(json!({"role": "user", "parts": parts}));
            continue;
        }
        if m.role == "assistant" && !m.tool_calls.is_empty() {
            let mut parts: Vec<Value> = Vec::new();
            if !m.content.trim().is_empty() {
                parts.push(json!({"text": m.content}));
            }
            for c in &m.tool_calls {
                call_names.insert(c.id.clone(), c.name.clone());
                if c.synthetic_id {
                    synthetic_ids.insert(c.id.clone());
                }
                let mut fc = json!({"name": c.name, "args": crate::tools::args_wire_value(c)});
                if !c.id.is_empty() && !c.synthetic_id {
                    fc["id"] = json!(c.id);
                }
                let mut part = json!({"functionCall": fc});
                if let Some(sig) = &c.thought_signature {
                    part["thoughtSignature"] = json!(sig);
                }
                parts.push(part);
            }
            contents.push(json!({"role": "model", "parts": parts}));
            i += 1;
            continue;
        }
        contents.push(json!({
            "role": gemini_role(&m.role),
            "parts": gemini_parts_for(&m.content, &m.attachments),
        }));
        i += 1;
    }
    if contents.is_empty() {
        contents.push(json!({"role": "user", "parts": [{"text": " "}]}));
    }
    let mut gen = Map::new();
    gen.insert("maxOutputTokens".to_string(), json!(max_tokens_of(params)));
    if let Some(t) = params.get("temperature") {
        gen.insert("temperature".to_string(), t.clone());
    }
    let top_p = params.get("top_p").and_then(|v| v.as_f64()).unwrap_or(1.0);
    if top_p < 1.0 {
        gen.insert("topP".to_string(), json!(top_p));
    }
    let stops = all_stops(params, stop);
    if !stops.is_empty() {
        gen.insert("stopSequences".to_string(), json!(stops));
    }
    let mut thinking = Map::new();
    thinking.insert("includeThoughts".to_string(), json!(true));
    if let Some(effort) = effort_of(params) {
        if is_off(&effort) || effort == "none" {
            thinking.insert("thinkingBudget".to_string(), json!(0));
        } else if let Ok(n) = effort.parse::<u64>() {
            thinking.insert("thinkingBudget".to_string(), json!(n));
        } else {
            thinking.insert("thinkingLevel".to_string(), json!(effort));
        }
    }
    gen.insert("thinkingConfig".to_string(), Value::Object(thinking));
    let mut m = Map::new();
    m.insert("contents".to_string(), json!(contents));
    if !system.is_empty() {
        m.insert(
            "systemInstruction".to_string(),
            json!({"parts": [{"text": system.join("\n\n")}]}),
        );
    }
    m.insert("generationConfig".to_string(), Value::Object(gen));
    merge_extra_last(&mut m, params, "contents");
    Value::Object(m)
}

fn cohere_body(
    _profile: &Profile,
    params: &Map<String, Value>,
    messages: &[ChatMsg],
    stop: &[String],
) -> Value {
    let msgs: Vec<Value> = sendable_messages(messages)
        .into_iter()
        .map(|m| json!({"role": m.role, "content": m.content}))
        .collect();
    let mut m = Map::new();
    let model = model_of(params);
    if !model.is_empty() {
        m.insert("model".to_string(), json!(model));
    }
    m.insert("messages".to_string(), json!(msgs));
    m.insert("stream".to_string(), json!(stream_of(params)));
    let mut max_tokens = max_tokens_of(params);
    if let Some(effort) = effort_of(params) {
        if is_off(&effort) || effort == "none" {
            m.insert("thinking".to_string(), json!({"type": "disabled"}));
        } else if let Ok(n) = effort.parse::<u64>() {
            let budget = n.min(max_tokens.saturating_sub(1_024).max(1));
            m.insert(
                "thinking".to_string(),
                json!({"type": "enabled", "token_budget": budget}),
            );
        } else {
            m.insert("thinking".to_string(), json!({"type": "enabled"}));
        }
    }
    if params
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
    {
        // ensure max tokens variable is used
        max_tokens = max_tokens.max(1);
    }
    m.insert("max_tokens".to_string(), json!(max_tokens));
    if let Some(t) = params.get("temperature") {
        m.insert("temperature".to_string(), t.clone());
    }
    let top_p = params.get("top_p").and_then(|v| v.as_f64()).unwrap_or(1.0);
    if top_p < 1.0 {
        m.insert("top_p".to_string(), json!(top_p));
    }
    let stops = all_stops(params, stop);
    if !stops.is_empty() {
        m.insert("stop_sequences".to_string(), json!(stops));
    }
    merge_extra_last(&mut m, params, "messages");
    Value::Object(m)
}

// ------------------------------------------------------------------ usage

fn parse_usage_obj(u: &Value, outside_default: bool) -> Option<Usage> {
    // Cohere v2: usage.tokens {input_tokens, output_tokens} and optionally
    // billed_units. Prefer processed token counts; fall back to billed units.
    if let Some(tokens) = u.get("tokens") {
        if let (Some(i), Some(o)) = (
            tokens.get("input_tokens").and_then(|v| v.as_u64()),
            tokens.get("output_tokens").and_then(|v| v.as_u64()),
        ) {
            return Some(Usage {
                prompt_tokens: i as usize,
                completion_tokens: o as usize,
                total_tokens: None,
                cached_tokens: u
                    .get("cached_tokens")
                    .and_then(|v| v.as_u64())
                    .map(|x| x as usize),
                ..Usage::default()
            });
        }
    }
    if let Some(billed) = u.get("billed_units") {
        if let (Some(i), Some(o)) = (
            billed.get("input_tokens").and_then(|v| v.as_u64()),
            billed.get("output_tokens").and_then(|v| v.as_u64()),
        ) {
            return Some(Usage {
                prompt_tokens: i as usize,
                completion_tokens: o as usize,
                cached_tokens: u
                    .get("cached_tokens")
                    .and_then(|v| v.as_u64())
                    .map(|x| x as usize),
                ..Usage::default()
            });
        }
    }
    let prompt_raw = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(|v| v.as_u64());
    let completion = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total = u
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .map(|x| x as usize);
    if prompt_raw.is_none() && completion == 0 && total.is_none() {
        return None;
    }
    let mut prompt = prompt_raw.unwrap_or(0) as usize;
    // Anthropic native reports input_tokens excluding cache reads/writes.
    // Fold those into the prompt total while keeping the breakdown fields.
    let cache_read = u
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_u64())
        .map(|x| x as usize);
    let cache_write = u
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
        .map(|x| x as usize);
    let anthropic_shape = cache_read.is_some() || cache_write.is_some();
    // A partial report (e.g. Anthropic's `message_delta` with only output
    // counts) may repeat cache fields without the base input count; folding
    // them in then would replace the full prompt total during `merge`.
    if anthropic_shape && prompt_raw.is_some() {
        prompt = prompt
            .saturating_add(cache_read.unwrap_or(0))
            .saturating_add(cache_write.unwrap_or(0));
    }
    let first_u64 = |values: &[Option<&Value>]| -> Option<usize> {
        values
            .iter()
            .flatten()
            .find_map(|v| v.as_u64())
            .map(|x| x as usize)
    };
    let reasoning = first_u64(&[
        u.pointer("/completion_tokens_details/reasoning_tokens"),
        u.pointer("/output_tokens_details/reasoning_tokens"),
        u.pointer("/output_tokens_details/thinking_tokens"),
        u.get("reasoning_tokens"),
        u.get("thinking_tokens"),
    ]);
    let cached = first_u64(&[
        u.pointer("/prompt_tokens_details/cached_tokens"),
        u.pointer("/input_tokens_details/cached_tokens"),
        u.get("prompt_cache_hit_tokens"),
        u.get("cached_tokens"),
    ])
    .or(cache_read);
    let cache_write_tokens = first_u64(&[
        u.pointer("/prompt_tokens_details/cache_write_tokens"),
        u.get("cache_creation_input_tokens"),
    ])
    .or(cache_write);
    Some(Usage {
        prompt_tokens: prompt,
        completion_tokens: completion as usize,
        total_tokens: total,
        reasoning_tokens: reasoning,
        cached_tokens: cached,
        cache_write_tokens,
        reasoning_outside_completion: outside_default,
    })
}

fn gemini_usage(body: &Value) -> Option<Usage> {
    let u = body
        .get("usageMetadata")
        .or_else(|| body.get("usage_metadata"))?;
    let prompt = u
        .get("promptTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let completion = u
        .get("candidatesTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let thoughts = u
        .get("thoughtsTokenCount")
        .and_then(|v| v.as_u64())
        .map(|x| x as usize);
    let total = u
        .get("totalTokenCount")
        .and_then(|v| v.as_u64())
        .map(|x| x as usize);
    if prompt == 0 && completion == 0 && total.is_none() {
        return None;
    }
    Some(Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        reasoning_tokens: thoughts,
        cached_tokens: u
            .get("cachedContentTokenCount")
            .and_then(|v| v.as_u64())
            .map(|x| x as usize),
        cache_write_tokens: None,
        // If totalTokenCount is absent, accounted_total must include thoughts.
        reasoning_outside_completion: true,
    })
}

/// Extract one usage report (possibly partial) from a whole response or one
/// stream event. Handles OpenAI, Anthropic, Gemini and Cohere envelopes.
fn extract_usage_delta(profile: &Profile, body: &Value) -> Option<Usage> {
    // Gemini native – usageMetadata may sit beside candidates on any chunk.
    if let Some(u) = gemini_usage(body) {
        return Some(u);
    }
    // Anthropic message_start: {"type":"message_start","message":{"usage":{...}}}
    if let Some(u) = body
        .pointer("/message/usage")
        .and_then(|v| parse_usage_obj(v, false))
    {
        return Some(u);
    }
    // OpenAI / Anthropic message_delta / Cohere / direct response `usage`.
    // Cohere v2 streams report usage inside `message-end.delta.usage`.
    if let Some(u) = body
        .get("usage")
        .or_else(|| body.pointer("/delta/usage"))
        .and_then(|v| parse_usage_obj(v, profile.reasoning_outside_completion))
    {
        return Some(u);
    }
    // Responses-style events sometimes nest usage under `response.usage`.
    if let Some(u) = body
        .pointer("/response/usage")
        .and_then(|v| parse_usage_obj(v, profile.reasoning_outside_completion))
    {
        return Some(u);
    }
    None
}

// ------------------------------------------------------------- stream parsing

fn parse_sse_json(line: &str) -> Option<Result<Value, Piece>> {
    match parse_sse(line) {
        Sse::Skip | Sse::Done => None,
        Sse::Error(e) => Some(Err(Piece::Error(e))),
        Sse::Json(v) => Some(Ok(v)),
    }
}

fn openai_chat_step(line: &str) -> Vec<Piece> {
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

fn anthropic_step(line: &str) -> Vec<Piece> {
    let Some(v) = (match parse_sse_json(line) {
        Some(Ok(v)) => Some(v),
        Some(Err(e)) => return vec![e],
        None => None,
    }) else {
        // parse_sse skips non-data lines and [DONE]; Anthropic doesn't use
        // [DONE], but bare JSON errors still surface.
        if line.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(e) = error_message(&v) {
                    return vec![Piece::Error(e)];
                }
            }
        }
        return vec![Piece::Skip];
    };
    let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    match ty {
        "content_block_start" => {
            let index = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
            let block = v.get("content_block").cloned().unwrap_or(Value::Null);
            match block.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                "tool_use" => vec![Piece::ToolCallDelta {
                    index: Some(index),
                    id: block.get("id").and_then(|x| x.as_str()).map(str::to_string),
                    name: block
                        .get("name")
                        .and_then(|x| x.as_str())
                        .map(str::to_string),
                    arguments: None,
                }],
                "thinking" => {
                    let text = block
                        .get("thinking")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let sig = block
                        .get("signature")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let mut out = Vec::new();
                    if let Some(t) = &text {
                        out.push(Piece::Reason(t.clone()));
                    }
                    if text.is_some() || sig.is_some() {
                        out.push(Piece::ThinkingMeta {
                            index,
                            thinking: text,
                            signature: sig,
                        });
                    }
                    if out.is_empty() {
                        out.push(Piece::Skip);
                    }
                    out
                }
                "text" => block
                    .get("text")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![Piece::Text(s.to_string())])
                    .unwrap_or_else(|| vec![Piece::Skip]),
                _ => vec![Piece::Skip],
            }
        }
        "content_block_delta" => {
            let index = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
            let delta = v.get("delta").cloned().unwrap_or(Value::Null);
            match delta.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                "thinking_delta" => delta
                    .get("thinking")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        vec![
                            Piece::Reason(s.to_string()),
                            Piece::ThinkingMeta {
                                index,
                                thinking: Some(s.to_string()),
                                signature: None,
                            },
                        ]
                    })
                    .unwrap_or_else(|| vec![Piece::Skip]),
                "signature_delta" => delta
                    .get("signature")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        vec![Piece::ThinkingMeta {
                            index,
                            thinking: None,
                            signature: Some(s.to_string()),
                        }]
                    })
                    .unwrap_or_else(|| vec![Piece::Skip]),
                "text_delta" => delta
                    .get("text")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![Piece::Text(s.to_string())])
                    .unwrap_or_else(|| vec![Piece::Skip]),
                "input_json_delta" => delta
                    .get("partial_json")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        vec![Piece::ToolCallDelta {
                            index: Some(index),
                            id: None,
                            name: None,
                            arguments: Some(s.to_string()),
                        }]
                    })
                    .unwrap_or_else(|| vec![Piece::Skip]),
                _ => vec![Piece::Skip],
            }
        }
        "message_delta" => v
            .pointer("/delta/stop_reason")
            .and_then(Value::as_str)
            .and_then(super::truncation_reason_for)
            .map(|r| vec![Piece::Truncated(r)])
            .unwrap_or_else(|| vec![Piece::Skip]),
        "message_stop" => vec![Piece::Done],
        "error" => vec![Piece::Error(
            error_message(&v).unwrap_or_else(|| "Anthropic stream error".to_string()),
        )],
        _ => vec![Piece::Skip],
    }
}

fn gemini_parts(body: &Value) -> Vec<Piece> {
    let mut out = Vec::new();
    let Some(parts) = body
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
    else {
        return out;
    };
    for part in parts {
        if let Some(call) = crate::tools::parse_gemini_part(part) {
            out.push(Piece::ToolCall(call));
            continue;
        }
        let text = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
        if text.is_empty() {
            continue;
        }
        if part.get("thought").and_then(|b| b.as_bool()) == Some(true) {
            out.push(Piece::Reason(text.to_string()));
        } else {
            out.push(Piece::Text(text.to_string()));
        }
    }
    out
}

fn gemini_step(line: &str) -> Vec<Piece> {
    let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
        if line.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(e) = error_message(&v) {
                    return vec![Piece::Error(e)];
                }
            }
        }
        return vec![Piece::Skip];
    };
    if payload.is_empty() {
        return vec![Piece::Skip];
    }
    if payload == "[DONE]" {
        return vec![Piece::Done];
    }
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return vec![Piece::Skip];
    };
    if let Some(e) = error_message(&v) {
        return vec![Piece::Error(e)];
    }
    let mut pieces = gemini_parts(&v);
    let finish = v.pointer("/candidates/0/finishReason");
    let finished = finish.map(|r| !r.is_null()).unwrap_or(false);
    if let Some(r) = finish
        .and_then(Value::as_str)
        .and_then(super::truncation_reason_for)
    {
        pieces.push(Piece::Truncated(r));
    }
    if finished {
        pieces.push(Piece::Done);
    }
    if pieces.is_empty() {
        pieces.push(Piece::Skip);
    }
    pieces
}

fn cohere_step(line: &str) -> Vec<Piece> {
    let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
        if line.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(e) = error_message(&v) {
                    return vec![Piece::Error(e)];
                }
            }
        }
        return vec![Piece::Skip];
    };
    if payload.is_empty() {
        return vec![Piece::Skip];
    }
    if payload == "[DONE]" {
        return vec![Piece::Done];
    }
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return vec![Piece::Skip];
    };
    match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "content-delta" => {
            let content = v
                .pointer("/delta/message/content")
                .cloned()
                .unwrap_or(Value::Null);
            let mut pieces = Vec::new();
            if let Some(t) = content.get("thinking").and_then(|x| x.as_str()) {
                if !t.is_empty() {
                    pieces.push(Piece::Reason(t.to_string()));
                }
            }
            if let Some(t) = content.get("text").and_then(|x| x.as_str()) {
                if !t.is_empty() {
                    pieces.push(Piece::Text(t.to_string()));
                }
            }
            if pieces.is_empty() {
                pieces.push(Piece::Skip);
            }
            pieces
        }
        "message-end" => vec![Piece::Done],
        "error" => vec![Piece::Error(
            error_message(&v).unwrap_or_else(|| "Cohere stream error".to_string()),
        )],
        _ => vec![Piece::Skip],
    }
}

fn anthropic_full(body: &Value) -> (Option<String>, String) {
    let mut text = String::new();
    let mut reason = String::new();
    if let Some(blocks) = body.get("content").and_then(|c| c.as_array()) {
        for b in blocks {
            match b.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                "text" => {
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                        text.push_str(t);
                    }
                }
                "thinking" => {
                    if let Some(t) = b.get("thinking").and_then(|t| t.as_str()) {
                        reason.push_str(t);
                    }
                }
                _ => {}
            }
        }
    }
    (Some(text), reason)
}

fn cohere_full(body: &Value) -> (Option<String>, String) {
    let mut text = String::new();
    let mut reason = String::new();
    if let Some(blocks) = body.pointer("/message/content").and_then(|c| c.as_array()) {
        for b in blocks {
            match b.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                "text" => {
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                        text.push_str(t);
                    }
                }
                "thinking" => {
                    if let Some(t) = b.get("thinking").and_then(|t| t.as_str()) {
                        reason.push_str(t);
                    }
                }
                _ => {}
            }
        }
    }
    (Some(text), reason)
}

fn gemini_full(body: &Value) -> (Option<String>, String) {
    let mut text = String::new();
    let mut reason = String::new();
    for p in gemini_parts(body) {
        match p {
            Piece::Text(t) => text.push_str(&t),
            Piece::Reason(r) => reason.push_str(&r),
            _ => {}
        }
    }
    (Some(text), reason)
}

fn openai_full(body: &Value) -> (Option<String>, String) {
    (chat_completion_text(body), chat_completion_reasoning(body))
}

// --------------------------------------------------------------- count helpers

fn split_system(messages: &[ChatMsg]) -> (String, Vec<Value>) {
    let mut system: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for m in messages {
        if m.content.trim().is_empty() {
            continue;
        }
        if m.role == "system" {
            system.push(m.content.clone());
        } else {
            out.push(json!({"role": m.role, "content": m.content}));
        }
    }
    (system.join("\n\n"), out)
}

fn messages_or_text(messages: &[ChatMsg], text: &str) -> Vec<Value> {
    if messages.is_empty() {
        vec![json!({"role": "user", "content": text})]
    } else {
        messages
            .iter()
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect()
    }
}

fn count_body(
    profile: &Profile,
    params: &Map<String, Value>,
    text: &str,
    messages: &[ChatMsg],
) -> Option<CountRequest> {
    let model = model_of(params);
    let (path, body) = match profile.count {
        CountKind::NoCount => return None,
        OpenAiInput => (
            "/v1/responses/input_tokens".to_string(),
            if messages.is_empty() {
                json!({"model": model, "input": text})
            } else {
                json!({"model": model, "input": messages_or_text(messages, text)})
            },
        ),
        AnthropicMessages => {
            let (system, msgs) = split_system(messages);
            let body = if msgs.is_empty() {
                let mut body = json!({
                    "model": model,
                    "messages": [{"role": "user", "content": text}],
                });
                if !system.is_empty() {
                    body["system"] = json!(system);
                }
                body
            } else if system.is_empty() {
                json!({"model": model, "messages": msgs})
            } else {
                json!({"model": model, "system": system, "messages": msgs})
            };
            ("/v1/messages/count_tokens".to_string(), body)
        }
        CountKind::Gemini => {
            let mut contents: Vec<Value> = Vec::new();
            let (system, msgs) = split_system(messages);
            if msgs.is_empty() {
                contents.push(json!({"role": "user", "parts": [{"text": text}]}));
            } else {
                for m in msgs {
                    let role = if m.get("role").and_then(|r| r.as_str()) == Some("assistant") {
                        "model"
                    } else {
                        "user"
                    };
                    contents.push(json!({"role": role, "parts": [{"text": m.get("content").and_then(|c| c.as_str()).unwrap_or("")}]}));
                }
            }
            let mut b = json!({"contents": contents});
            if !system.is_empty() {
                b["systemInstruction"] = json!({"parts": [{"text": system}]});
            }
            (format!("/v1beta/models/{}:countTokens", model), b)
        }
        KimiEstimate => (
            "/v1/tokenizers/estimate-token-count".to_string(),
            json!({"model": model, "messages": messages_or_text(messages, text)}),
        ),
        CohereTokenize => (
            "/v1/tokenize".to_string(),
            json!({"model": model, "text": text}),
        ),
        FeatherlessTokenize => (
            "/v1/tokenize".to_string(),
            json!({"model": model, "text": text}),
        ),
        LlamaCppTokenize => ("/tokenize".to_string(), json!({"content": text})),
        VllmTokenize => (
            "/tokenize".to_string(),
            json!({"model": model, "prompt": text}),
        ),
        SglangTokenize => (
            "/tokenize".to_string(),
            if messages.is_empty() {
                json!({"model": model, "prompt": text})
            } else {
                json!({"model": model, "messages": messages_or_text(messages, text)})
            },
        ),
        KoboldTokenize => ("/api/extra/tokencount".to_string(), json!({"prompt": text})),
        TabbyEncode => (
            "/v1/token/encode".to_string(),
            if messages.is_empty() {
                json!({"text": text})
            } else {
                json!({"text": messages})
            },
        ),
        LocalAiTokenize => (
            "/v1/tokenize".to_string(),
            json!({"model": model, "content": text}),
        ),
    };
    Some(CountRequest { path, body })
}

fn parse_count_response(profile: &Profile, body: &Value) -> Option<usize> {
    match profile.count {
        KimiEstimate => body
            .pointer("/data/total_tokens")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        CountKind::Gemini => body
            .get("totalTokens")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        TabbyEncode => body
            .get("length")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        KoboldTokenize => body
            .get("value")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        OpenAiInput => body
            .get("input_tokens")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        AnthropicMessages => body
            .get("input_tokens")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        _ => body
            .get("count")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .or_else(|| {
                body.get("tokens")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
            })
            .or_else(|| {
                body.pointer("/usage/total_tokens")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
            }),
    }
}

// ------------------------------------------------------------ Provider impl

impl Provider for CatalogProvider {
    fn kind(&self) -> &'static str {
        self.p().id
    }

    fn label(&self) -> &'static str {
        self.p().label
    }

    fn default_url(&self) -> &'static str {
        self.p().base_url
    }

    fn textgen_type(&self) -> &'static str {
        crate::textgen::CHAT_TYPE
    }

    fn params(&self) -> Vec<ParamDef> {
        let mut defs: Vec<ParamDef> = OpenAi
            .params()
            .into_iter()
            .map(|d| match d.key {
                "model" => ParamDef {
                    label: "Model",
                    help: "Press Enter to pick from the provider's model list (type to filter). Sent as `model`; empty = not sent.",
                    ..d
                },
                "use_tokenizer" => ParamDef {
                    label: "Count tokens before reply",
                    help: "Ask the provider's count endpoint for exact prompt tokens. Local servers with a count route default on; hosted profiles are opt-in.",
                    kind: ParamKind::Toggle {
                        default: self.local_count_default(),
                    },
                    ..d
                },
                _ => d,
            })
            .collect();
        if self.p().protocol != Cohere {
            defs.push(OpenAi::vision_param());
        }
        if self.p().reasoning != RNone {
            if let Some(i) = defs.iter().position(|d| d.key == "model") {
                let help = match self.p().reasoning {
                    Flat | ROpenRouter | ReasoningObject => "Reasoning effort level. Mapped to the provider's reasoning_effort / reasoning object; auto = send nothing.",
                    FlatThinking | ThinkingObjectEffort => "Reasoning depth. Sent with the provider's thinking toggle and effort field; auto = send nothing.",
                    EnableThinking | TemplateToggle => "Reasoning toggle/budget. Sent as the provider's enable_thinking / template control; auto = send nothing.",
                    RAnthropic => "Reasoning effort: adaptive thinking + effort, or a numeric legacy budget; auto = send nothing.",
                    RGemini => "Reasoning effort: Gemini thinkingLevel, or a numeric thinkingBudget; auto = provider default.",
                    RCohere => "Reasoning control: native thinking with optional numeric token budget; auto = provider default.",
                    RNone => "",
                };
                defs.insert(i + 1, OpenAi::reasoning_effort_param_with_help(help));
            }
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
        streaming_setting(&self.params(), params)
    }

    fn tokenizes(&self, params: &Map<String, Value>) -> bool {
        if self.p().count == CountKind::NoCount {
            return false;
        }
        self.params()
            .iter()
            .find(|d| d.key == "use_tokenizer")
            .map(|d| value_of(params, d).as_bool().unwrap_or(false))
            .unwrap_or(false)
    }

    fn validate_text(&self, key: &str, text: &str) -> Result<(), String> {
        OpenAi.validate_text(key, text)
    }

    fn generate_path(&self) -> &'static str {
        match self.p().protocol {
            OpenAiChat => self.p().chat_path,
            Anthropic => "/v1/messages",
            Gemini => "/v1beta/models",
            Cohere => "/v2/chat",
        }
    }

    fn generate_url(&self, conn: &Connection, body: &Value, stream: bool) -> String {
        match self.p().protocol {
            Gemini => {
                let model = body
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| configured_model(&self.params(), &conn.resolved()));
                if stream {
                    format!(
                        "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
                        conn.base(),
                        model
                    )
                } else {
                    format!("{}/v1beta/models/{}:generateContent", conn.base(), model)
                }
            }
            _ => format!("{}{}", conn.base(), self.generate_path()),
        }
    }

    fn auth(&self, rb: reqwest::RequestBuilder, conn: &Connection) -> reqwest::RequestBuilder {
        let key = conn.api_key.trim();
        match self.p().auth {
            Bearer => super::authed(rb, conn),
            AnthropicKey => {
                let rb = if key.is_empty() {
                    rb
                } else {
                    rb.header("x-api-key", key)
                };
                rb.header("anthropic-version", "2023-06-01")
            }
            GoogleKey => {
                if key.is_empty() {
                    rb
                } else {
                    rb.header("x-goog-api-key", key)
                }
            }
            ApiKeyHeader => {
                if key.is_empty() {
                    rb
                } else {
                    rb.header("api-key", key)
                }
            }
        }
    }

    fn stream_usage_expected(&self, _params: &Map<String, Value>, body: &Value) -> bool {
        match self.p().stream_usage {
            Never => false,
            AlwaysOn => true,
            Include | OptionalRetry => body
                .pointer("/stream_options/include_usage")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn retry_without_stream_usage(&self, _params: &Map<String, Value>) -> bool {
        self.p().stream_usage == OptionalRetry
    }

    fn uses_chat_messages(&self) -> bool {
        true
    }

    fn supports_image_input(&self, params: &Map<String, Value>) -> bool {
        if self.p().protocol == Cohere {
            return false;
        }
        params
            .get("vision")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    fn supports_tools(&self) -> bool {
        !matches!(self.p().protocol, Cohere)
    }

    fn validate_tool_arguments(&self, messages: &[ChatMsg]) -> std::result::Result<(), String> {
        if !matches!(self.p().protocol, Anthropic | Gemini) {
            return Ok(());
        }
        for m in messages {
            if m.role != "assistant" || m.tool_calls.is_empty() {
                continue;
            }
            for c in &m.tool_calls {
                crate::tools::args_object(c).map_err(|e| {
                    format!(
                        "tool call '{}' ({}) has malformed JSON arguments and cannot be replayed to {}: {e}",
                        c.name,
                        c.id,
                        self.p().label
                    )
                })?;
            }
        }
        Ok(())
    }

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
        match self.p().protocol {
            OpenAiChat => build_openai_chat(self.p(), params, messages, stop),
            Anthropic => anthropic_body(self.p(), params, messages, stop),
            Gemini => gemini_body(self.p(), params, messages, stop),
            Cohere => cohere_body(self.p(), params, messages, stop),
        }
    }

    fn add_tools(
        &self,
        body: &mut Value,
        _params: &Map<String, Value>,
        tools: &[crate::tools::ToolSpec],
    ) {
        if tools.is_empty() {
            return;
        }
        let Some(m) = body.as_object_mut() else {
            return;
        };
        match self.p().protocol {
            OpenAiChat => {
                m.insert("tools".to_string(), crate::tools::openai_tools(tools));
                m.insert("tool_choice".to_string(), json!("auto"));
            }
            Cohere => {}
            Anthropic => {
                m.insert("tools".to_string(), crate::tools::anthropic_tools(tools));
                m.insert("tool_choice".to_string(), json!({"type": "auto"}));
            }
            Gemini => {
                m.insert("tools".to_string(), crate::tools::gemini_tools(tools));
                m.insert(
                    "toolConfig".to_string(),
                    json!({"functionCallingConfig": {"mode": "AUTO"}}),
                );
            }
        }
    }

    fn parse_tool_calls_full(&self, body: &Value) -> Vec<crate::tools::ToolCall> {
        match self.p().protocol {
            OpenAiChat => crate::tools::parse_openai_tool_calls(body),
            Anthropic => crate::tools::parse_anthropic_tool_calls(body),
            Gemini => crate::tools::parse_gemini_tool_calls(body),
            Cohere => Vec::new(),
        }
    }

    fn parse_stream_line(&self, line: &str) -> Piece {
        self.parse_stream_line_pieces(line)
            .into_iter()
            .next()
            .unwrap_or(Piece::Skip)
    }

    fn parse_stream_line_pieces(&self, line: &str) -> Vec<Piece> {
        match self.p().protocol {
            OpenAiChat => openai_chat_step(line),
            Anthropic => anthropic_step(line),
            Gemini => gemini_step(line),
            Cohere => cohere_step(line),
        }
    }

    fn parse_full(&self, body: &Value) -> Option<String> {
        match self.p().protocol {
            OpenAiChat => openai_full(body).0,
            Anthropic => anthropic_full(body).0,
            Gemini => gemini_full(body).0,
            Cohere => cohere_full(body).0,
        }
    }

    fn parse_reason_full(&self, body: &Value) -> String {
        match self.p().protocol {
            OpenAiChat => openai_full(body).1,
            Anthropic => anthropic_full(body).1,
            Gemini => gemini_full(body).1,
            Cohere => cohere_full(body).1,
        }
    }

    fn error_in(&self, body: &Value) -> Option<String> {
        error_message(body)
    }

    fn info_paths(&self) -> &'static [&'static str] {
        // Profiles whose models route isn't `/v1/models` under their base
        // (same exceptions as `model_source`).
        match self.p().id {
            "databricks" => &[""],
            "deepseek" | "volcengine" | "zai" | "vertex" => &["/models", "/health"],
            _ => match self.p().protocol {
                OpenAiChat => &["/v1/models", "/health"],
                Anthropic => &["/v1/models"],
                Gemini => &["/v1beta/models"],
                Cohere => &["/v1/models"],
            },
        }
    }

    fn parse_info(&self, body: &Value, params: &Map<String, Value>) -> Info {
        match self.p().protocol {
            OpenAiChat => <OpenAi as Provider>::parse_info(&OpenAi, body, params),
            _ => Info {
                model: configured_model(&self.params(), params),
                n_ctx: None,
            },
        }
    }

    fn tokenize_request(&self, text: &str) -> (&'static str, Value) {
        match self.p().count {
            LlamaCppTokenize => ("/tokenize", json!({"content": text})),
            VllmTokenize | SglangTokenize => ("/tokenize", json!({"prompt": text})),
            KoboldTokenize => ("/api/extra/tokencount", json!({"prompt": text})),
            FeatherlessTokenize => ("/v1/tokenize", json!({"text": text})),
            _ => (self.generate_path(), json!({})),
        }
    }

    fn parse_token_count(&self, body: &Value) -> Option<usize> {
        parse_count_response(self.p(), body)
    }

    fn usage_in(&self, body: &Value) -> Option<Usage> {
        extract_usage_delta(self.p(), body)
            .filter(|u| u.prompt_tokens > 0 || u.total_tokens.is_some())
    }

    fn usage_delta_in(&self, body: &Value) -> Option<Usage> {
        extract_usage_delta(self.p(), body)
    }

    fn count_request(
        &self,
        _conn: &Connection,
        params: &Map<String, Value>,
        text: &str,
        messages: &[ChatMsg],
    ) -> Option<CountRequest> {
        if self.p().count == CountKind::NoCount {
            return None;
        }
        // Respect the per-connection toggle. Local count profiles default on,
        // hosted profiles are opt-in; a false value disables the count route
        // and leaves the estimate in place.
        let toggle = self
            .params()
            .into_iter()
            .find(|d| d.key == "use_tokenizer")?;
        if !value_of(params, &toggle).as_bool().unwrap_or(false) {
            return None;
        }
        count_body(self.p(), params, text, messages)
    }

    fn parse_count_response(&self, body: &Value) -> Option<usize> {
        parse_count_response(self.p(), body)
    }

    fn model_extra_source(&self) -> Option<&'static str> {
        // Z.ai's OpenAI-compatible `/models` lists ids only; its detail
        // catalog at `/api/v1/models` carries the Codex-style metadata with
        // `supported_reasoning_levels` and context windows.
        if self.p().id == "zai" {
            Some("/api/v1/models")
        } else {
            None
        }
    }

    fn parse_extra_models(&self, body: &Value) -> Vec<ModelEntry> {
        if self.p().id != "zai" {
            return Vec::new();
        }
        let Some(list) = body.get("models").and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|m| {
                let id = m
                    .get("slug")
                    .or_else(|| m.get("id"))
                    .and_then(|v| v.as_str())?
                    .trim();
                if id.is_empty() {
                    return None;
                }
                let efforts = super::efforts_of(m);
                let reasoning =
                    super::reasoning_of_entry(m).or_else(|| (!efforts.is_empty()).then_some(true));
                Some(ModelEntry {
                    id: id.to_string(),
                    name: m
                        .get("display_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    context: m
                        .get("context_window")
                        .and_then(|v| v.as_i64())
                        .filter(|n| *n > 0)
                        .or_else(|| {
                            m.get("max_context_window")
                                .and_then(|v| v.as_i64())
                                .filter(|n| *n > 0)
                        }),
                    max_output: None,
                    price: String::new(),
                    efforts,
                    reasoning,
                })
            })
            .collect()
    }

    fn model_detail_request(&self, model: &str) -> Option<(&'static str, Value)> {
        if self.p().id == "ollama_chat" {
            Some(("/api/show", json!({ "model": model })))
        } else {
            None
        }
    }

    fn apply_model_detail(&self, entry: &mut ModelEntry, body: &Value) {
        if self.p().id != "ollama_chat" {
            return;
        }
        let mut efforts = super::efforts_of(body);
        if efforts.is_empty() {
            if let Some(def) = body
                .pointer("/thinking/default")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .map(str::to_lowercase)
                .filter(|s| !s.is_empty() && s != "auto")
            {
                efforts.push(def);
            }
        }
        if !efforts.is_empty() {
            entry.efforts = efforts;
            entry.reasoning = Some(true);
            return;
        }
        let thinking_cap = body
            .get("capabilities")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().any(|c| c.as_str() == Some("thinking")))
            .unwrap_or(false);
        let thinking_obj = body
            .get("thinking")
            .map(|v| v.is_object() || v.as_bool() == Some(true))
            .unwrap_or(false);
        if thinking_cap || thinking_obj {
            entry.reasoning = Some(true);
        }
    }

    fn model_source(&self) -> Option<ModelSource> {
        Some(ModelSource {
            param: "model",
            path: match self.p().id {
                "lmstudio" => "/api/v1/models",
                "nanogpt" => {
                    // Plain /v1/models returns only id/object/created/owned_by;
                    // the detailed list carries reasoning_efforts, context and
                    // max_output_tokens.
                    "/v1/models?detailed=true"
                }
                // These profiles mount the OpenAI-compatible models route
                // below a versioned base path rather than at /v1/models.
                "deepseek" | "volcengine" | "zai" | "vertex" => "/models",
                // The base already ends at the serving-endpoints route,
                // which lists endpoints (see the parse_models branch).
                "databricks" => "",
                "cometapi" => "/api/models",
                "cloudflare" => "/models/search?format=openrouter",
                "featherless" => "/v1/models?all=true",
                "nebius" => "/v1/models?verbose=true",
                "cohere" => "/v1/models?page_size=1000",
                _ => match self.p().protocol {
                    OpenAiChat => "/v1/models",
                    // Anthropic/Gemini paginate by default (20/50 a page):
                    // ask for the full first page so the picker sees all.
                    Anthropic => "/v1/models?limit=1000",
                    Gemini => "/v1beta/models?pageSize=1000",
                    Cohere => "/v1/models",
                },
            },
            needs_key: true,
        })
    }

    fn parse_models(&self, body: &Value) -> Vec<ModelEntry> {
        match self.p().protocol {
            Gemini => {
                let Some(list) = body.get("models").and_then(|d| d.as_array()) else {
                    return Vec::new();
                };
                list.iter()
                    .filter_map(|m| {
                        let raw = m.get("name").and_then(|n| n.as_str())?.trim();
                        let id = raw.strip_prefix("models/").unwrap_or(raw).to_string();
                        if id.is_empty() {
                            return None;
                        }
                        Some(ModelEntry {
                            id,
                            name: m
                                .get("displayName")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string(),
                            context: m.get("inputTokenLimit").and_then(|n| n.as_i64()),
                            max_output: m.get("outputTokenLimit").and_then(|n| n.as_i64()),
                            price: String::new(),
                            efforts: super::efforts_of(m),
                            reasoning: super::reasoning_of_entry(m),
                        })
                    })
                    .collect()
            }
            Anthropic => {
                let Some(list) = body.get("data").and_then(|d| d.as_array()) else {
                    return Vec::new();
                };
                list.iter()
                    .filter_map(|m| {
                        let id = m.get("id").and_then(|n| n.as_str())?.trim();
                        if id.is_empty() {
                            return None;
                        }
                        let efforts = super::efforts_of(m);
                        let reasoning = super::reasoning_of_entry(m)
                            .or_else(|| (!efforts.is_empty()).then_some(true));
                        Some(ModelEntry {
                            id: id.to_string(),
                            name: m
                                .get("display_name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string(),
                            context: m
                                .get("max_input_tokens")
                                .and_then(|n| n.as_i64())
                                .filter(|n| *n > 0),
                            max_output: m
                                .get("max_tokens")
                                .and_then(|n| n.as_i64())
                                .filter(|n| *n > 0),
                            price: String::new(),
                            efforts,
                            reasoning,
                        })
                    })
                    .collect()
            }
            Cohere => {
                // Cohere's /v1/models answers `{"models": [...]}`, each entry
                // keyed by `name` (not `id` inside a `data` array). Accept the
                // OpenAI-style envelope as a fallback for compatible proxies.
                let Some(list) = body
                    .get("models")
                    .or_else(|| body.get("data"))
                    .and_then(|d| d.as_array())
                else {
                    return Vec::new();
                };
                list.iter()
                    .filter_map(|m| {
                        let id = m
                            .get("name")
                            .or_else(|| m.get("id"))
                            .and_then(|n| n.as_str())?
                            .trim();
                        if id.is_empty() {
                            return None;
                        }
                        Some(ModelEntry {
                            id: id.to_string(),
                            name: String::new(),
                            context: super::openai_compat::context_of(m).filter(|n| *n > 0),
                            max_output: None,
                            price: String::new(),
                            efforts: super::efforts_of(m),
                            reasoning: super::reasoning_of_entry(m),
                        })
                    })
                    .collect()
            }
            OpenAiChat if self.p().id == "databricks" => {
                // `GET /serving-endpoints` answers
                // `{"endpoints": [{"name": ..., "state": {...}}, ...]}`;
                // the endpoint name is the model id for chat completions.
                let Some(list) = body.get("endpoints").and_then(|v| v.as_array()) else {
                    return Vec::new();
                };
                list.iter()
                    .filter_map(|m| {
                        let id = m.get("name").and_then(|n| n.as_str())?.trim();
                        if id.is_empty() {
                            return None;
                        }
                        Some(ModelEntry {
                            id: id.to_string(),
                            name: String::new(),
                            context: None,
                            max_output: None,
                            price: String::new(),
                            efforts: super::efforts_of(m),
                            reasoning: super::reasoning_of_entry(m),
                        })
                    })
                    .collect()
            }
            OpenAiChat if self.p().id == "lmstudio" && body.get("data").is_none() => {
                // LM Studio's native `/api/v1/models` wraps entries in
                // `models` with `key` / `display_name` / `max_context_length`,
                // filters non-LLMs, and nests reasoning under
                // `capabilities.reasoning.allowed_options`.
                let list = body
                    .get("models")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                list.iter()
                    .filter_map(|m| {
                        if let Some(t) = m.get("type").and_then(|v| v.as_str()) {
                            if t != "llm" {
                                return None;
                            }
                        }
                        let id = m
                            .get("key")
                            .or_else(|| m.get("id"))
                            .and_then(|v| v.as_str())?
                            .trim();
                        if id.is_empty() {
                            return None;
                        }
                        let name = m
                            .get("display_name")
                            .or_else(|| m.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let context = m
                            .get("max_context_length")
                            .and_then(|v| v.as_i64())
                            .or_else(|| {
                                m.pointer("/loaded_instances/0/config/context_length")
                                    .and_then(|v| v.as_i64())
                            })
                            .filter(|n| *n > 0);
                        Some(ModelEntry {
                            id: id.to_string(),
                            name,
                            context,
                            max_output: m
                                .get("max_output_tokens")
                                .and_then(|v| v.as_i64())
                                .filter(|n| *n > 0),
                            price: String::new(),
                            efforts: super::efforts_of(m),
                            reasoning: super::reasoning_of_entry(m),
                        })
                    })
                    .collect()
            }
            _ => model_entries(
                body,
                |_| true,
                super::openai_compat::context_of,
                |_| String::new(),
            ),
        }
    }
}

#[cfg(test)]
mod tests;
