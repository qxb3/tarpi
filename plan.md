# Plan: first-class reasoning and accurate token accounting across chat providers

**Date:** 2026-12-21  
**Status:** research + implementation plan (no code changed yet)  
**Target:** **52 providers** — **42 hosted/cloud** and **10 local/self-hosted** — with documented reasoning controls/traces and exact token reporting where the API provides it. Beaver is included as [net.beaverai.org](https://net.beaverai.org/docs/consumers/completions) (BeaverNet), not `beaverai.cloud`.

---

## 1. Executive summary

Tarpi already has the right internal primitives: `Piece::Reason`, `GenEvent::Reason`, `Usage`, a model-aware `reasoning_effort` selector, and exact counting through `/tokenize` for a few local backends. What is missing is breadth and correctness:

1. **Breadth is hand-written per connection kind.** There are 5 kinds in `conn::providers()` (`llamacpp`, `openai`, `chat`, `openrouter`, `ollama`). Hosted providers each speak a slightly different reasoning dialect and usage envelope, so adding 40+ providers one Rust struct at a time is not viable.
2. **Reasoning extraction is incomplete.** The shared OpenAI-compatible parser only understands `reasoning_content` / `reasoning` strings and some `thinking` content parts. It misses nested thinking chunks (Mistral), native Anthropic/Gemini/Cohere streams, Ollama `thinking`, `reasoning_details`, and providers that call the field `reasoning` instead of `reasoning_content`.
3. **There is a real non-streaming bug.** Provider-reported reasoning on a non-streamed reply is only emitted when `extract_think` is true (`src/conn/mod.rs:1215-1219`), while streamed reasoning is always surfaced. Reasoning must not depend on an RP preset.
4. **Usage drops useful and sometimes essential fields.** `Usage` only holds prompt + completion tokens and the app adds them together. It discards the provider's `total_tokens`, reasoning-token breakdown, cached-token counts, and partial stream updates. Some providers do not follow `total = prompt + completion` (xAI is the notable case), and some streams split usage across multiple events (Anthropic `message_start` + `message_delta`).
5. **Preflight counting only supports raw text.** `tokenize_request(&str)` cannot send structured chat messages or a model-aware request to endpoints such as Anthropic `count_tokens`, Gemini `:countTokens`, Kimi `estimate-token-count`, OpenAI `responses/input_tokens`, Mistral `responses/input_tokens`, or vLLM/SGLang structured tokenization.
6. **The current OpenRouter connection uses `/v1/completions`**, while OpenRouter's reasoning, tooling and usage documentation is centered on Chat Completions / Responses. The new OpenRouter profile should use Chat Completions.
7. **The kind picker cannot scale to 50 entries.** `PickKind` renders `kinds.len() + 4` rows in a fixed-width modal (`src/apitui.rs:1815-1835`).

### Recommendation

Add a **data-driven provider catalog** (`kind: "provider"` plus a `profile` id) that keeps the five legacy kinds working, and implement **one policy-driven OpenAI Chat Completions adapter** plus **three native protocol adapters** (Anthropic Messages, Gemini generateContent, Cohere v2). Two clouds (Bedrock, Vertex) use OpenAI-compatible chat with profile auth plus optional native count helpers. Local servers are profiles on the same catalog, with Ollama's native adapter remaining.

- **39 of 42 hosted profiles** use one policy-driven OpenAI-compatible Chat adapter with profile-level auth and quirks. **2 of those 39** — **Amazon Bedrock** and **Google Vertex AI** — also need native auth/count helpers for preflight counting.
- **3 hosted profiles** need native protocol adapters for full reasoning/token support: **Anthropic**, **Google Gemini (AI Studio)** and **Cohere**.
- **10 local profiles** cover Ollama, llama.cpp, vLLM, SGLang, LM Studio, KoboldCpp, TabbyAPI, LocalAI, MLX-LM and Docker Model Runner.

The matrix in [§5](#5-provider-matrix-52-providers) documents every provider with its control field, response field, usage arithmetic, preflight-count route, confidence and primary sources. **41 of 42 hosted profiles** have direct official documentation for reasoning and/or token reporting; **BeaverNet is pass-through-only at the gateway layer** and needs a live capability probe before a specific model is called “supported”. Live probes for every profile remain a release gate (docs change quickly; all sources below were checked on 2026-12-21).

---

## 2. Current tarpi baseline (what this plan builds on)

| Area | Current state | Consequence for this work |
| --- | --- | --- |
| Provider abstraction | `Provider` trait in `src/conn/mod.rs:278-391`; `providers()` lists five static kinds (`:569-585`). | Most trait methods are static (`label`, `default_url`, `generate_path`), so a 50-entry catalog should not become 50 trait objects. Add one catalog provider whose behavior is selected by a profile id and pass profile/params where needed. |
| Reasoning pieces | `Piece::Reason(String)` (`:260-268`); `ThinkSplitter` extracts `<think>` spans; `parse_reason_full` exists (`:329-335`). | Keep `Piece::Reason` / `GenEvent::Reason` as the UI boundary. Extend the parsers and stream decoder, not the UI event model. |
| Reasoning parsing | `openai_compat::reasoning_of` checks `reasoning_content`, `reasoning`, and content parts with string `thinking` (`src/conn/openai_compat.rs:92-117`). `chat_delta` reads reasoning + content from a delta (`:173-193`). | Add ordered extractors, nested `thinking: [{type:"text",text}]` (Mistral), `reasoning_details`, native event types, Ollama `thinking`, and avoid duplicate extraction when two fields carry the same trace. |
| Non-stream reasoning | Only emitted under `if req.extract_think` (`src/conn/mod.rs:1208-1220`). | Fix first: call `parse_reason_full` unconditionally, matching the streaming path. |
| Streaming reasoning | `parse_stream_line_pieces` returns `Vec<Piece>`; provider-reported `Reason` is always surfaced (`src/conn/mod.rs:1316-1356`). | Keep ordering (reason before/with text); adapters must emit ordered pieces from one delta. |
| Usage | `Usage { prompt_tokens, completion_tokens }` (`src/conn/mod.rs:271-275`). `on_gen_event` stores `prompt + completion` as one number (`src/app/generation.rs:698-706`). | Extend `Usage` with optional `total_tokens`, `reasoning_tokens`, `cached_tokens`, `cache_write_tokens`, and a merge path for partial stream events; store the richer value in `Jobs`. |
| Usage extraction | `Provider::usage_in` default reads OpenAI `usage` (`src/conn/mod.rs:360-379`), rejects zero prompt. `usage_of_line` parses any JSON line (`:1571-1578`). | Make usage parsing a profile dialect; merge partial usage; never assume every provider uses one event. |
| Usage request | `OpenAi::body_with` always sends `stream_options: {include_usage: true}` for streams (`src/conn/openai.rs:95-104`); `extra_body` can remove it. | Make this a per-profile policy. Some gateways add it themselves; Cohere compatibility rejects it; some servers require it. |
| Effort controls | `reasoning_effort` is a text setting on Chat/OpenRouter (`src/conn/openai.rs:33-37`), sent flat for Chat and as `reasoning: {effort}` for OpenRouter (`src/conn/openrouter.rs:96-112`). Level heuristics only know GPT-5, Claude and o1/o3/o4 (`src/conn/mod.rs:539-567`). | Replace family hard-coding with profile-declared controls + model-list metadata, keeping known-family fallbacks and manual typing. Model-specific values are frequently stricter than the OpenAI enum. |
| Preflight count | `count_tokens` posts `tokenize_request(text)` (`src/conn/mod.rs:1732-1750`). The token actor hashes raw text (`src/tokens.rs:76-89, 266-273`). | Add structured `PromptPayload` and profile-specific count requests; keep cache/debounce/backoff. Some providers have no preflight route and should stay estimate-only. |
| Model lists | `ModelSource` is a static `{param, path, needs_key}` and parsers are per provider (`src/conn/mod.rs:381-412`). | Add per-profile model-list auth headers and parsers later; essential for providers that advertise reasoning efforts in `/models` (Venice, Requesty, HF, Vercel, Ollama `/api/show`). |
| UI | New connection picker is a fixed List of `conn::providers()` (`src/apitui.rs:944-970`, `:1815-1835`). | Replace with a searchable, categorized catalog picker; keep legacy kinds under a secondary “Legacy connection types” section. |

---

## 3. Research findings: reasoning is seven request dialects and six response shapes

### 3.1 Request-control dialects

Profiles should declare **one primary request dialect** plus optional model-specific constraints. Most providers do not accept multiple dialects interchangeably; sending both can 400 or silently override one another.

| Code | Wire shape | Typical providers / notes |
| --- | --- | --- |
| **R0** | No portable control; reasoning model choice or model default only. | Some always-thinking open-weight models; Hyperbolic exposes no universal effort flag. |
| **R1** | Flat `reasoning_effort`: `none` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max` | OpenAI, xAI, DeepSeek (`none/low/high/max`, other names mapped), Groq, Cerebras, SambaNova, DeepInfra, Nebius, Requesty, Together (levels vary by model), Perplexity Orchestrator, Venice (flat accepted), Cloudflare models that support it. The accepted subset is model-specific. |
| **R2** | `reasoning: { effort?, enabled?, max_tokens?, exclude?, summary? }` | OpenRouter, DeepInfra (also flat), AI/ML API model schemas, Venice (also flat), Vercel AI Gateway, TabbyAPI, NanoGPT (`reasoning.enabled/effort/exclude`). OpenRouter maps effort to model-specific budgets/levels. |
| **R3** | `thinking: { type: enabled / disabled / adaptive, budget_tokens?/token_budget?, clear_thinking? }` (+ optional `output_config.effort`) | Anthropic native (`adaptive` + effort; legacy `enabled` + `budget_tokens` for older models), Cohere native (`enabled/disabled` + `token_budget`), DeepSeek (`thinking.type`), Z.ai (`thinking.type`, `clear_thinking`), Tencent TokenHub (`thinking`, `budget_tokens`), MiniMax M3 (`thinking` adaptive/enabled/disabled), Baidu DeepSeek/Kimi/GLM families. Field names and allowed model values differ. |
| **R4** | Template/extension toggles such as `enable_thinking`, `thinking_budget`, `chat_template_kwargs`, `separate_reasoning` | Alibaba Model Studio (`enable_thinking` + model-specific budgets), Baidu Qwen families (`enable_thinking`, `thinking_budget`, `thinking_strategy`), SiliconFlow (`enable_thinking`, `thinking_budget`), Novita (`enable_thinking`, `separate_reasoning: true`), SambaNova (`chat_template_kwargs.enable_thinking`), Featherless (`chat_template_kwargs`), Chutes (`chat_template_kwargs.thinking/enable_thinking`), and all local engines (llama.cpp, vLLM, SGLang, LM Studio, KoboldCpp, TabbyAPI, Docker Model Runner). |
| **R5** | Gemini native `generationConfig.thinkingConfig` (`thinkingLevel` for Gemini 3/4, `thinkingBudget` for 2.5, `includeThoughts`) or OpenAI-compat `reasoning_effort` + `extra_body.google.thinking_config` | Google Gemini API and Vertex AI. `thinkingLevel` and `thinkingBudget` cannot be sent together. Gemini 3/4 cannot turn thinking off; Gemini 2.5 accepts `none` on the compat layer. |
| **R6** | Ollama `think: bool / string / null`, with levels discovered from `/api/show` → `thinking.values` | Ollama local/cloud. `think` is model-defined; named levels must match exactly. Ollama's OpenAI compatibility route maps `reasoning_effort` / `reasoning.effort` aliases onto `think`. |

**Rules for the profile layer**

- Never send an effort just because the model family is known: send only a level the model declares (model-list `efforts`/`reasoning.supported_efforts`/`allowed_options`) or that the user typed manually. Preserve the current selector contract.
- Profile request transforms run **before** user `extra_body`; user extra fields keep final precedence, except tarpi-owned `messages` and `stream`. That gives an escape hatch without letting a stale extra break parsing.
- Support explicit off semantics per profile: literal `"off"` is not universal. OpenRouter uses `reasoning.effort = "none"` (current code already translates `off` → `none`); DeepSeek uses `none` or `thinking.type = "disabled"`; Anthropic Claude 5 accepts `thinking: {type:"disabled"}`; some models reject off entirely and only expose `auto`.
- When an effort changes between turns, keep history unchanged and do not inject reasoning back into prompts. Reasoning replay is explicitly **out of scope** for this chat-only round (no tool calling in tarpi); profiles that require signed reasoning replay for tool loops can add it later without changing the display/usage abstraction.

### 3.2 Response shapes

| Code | Where reasoning appears | Implementation need |
| --- | --- | --- |
| **O1** | `choices[0].delta.reasoning_content` / `message.reasoning_content` | Existing default; keep priority over `reasoning` when both are present and equal. |
| **O2** | `choices[0].delta.reasoning` / `message.reasoning` | Used by Cerebras, Groq, NanoGPT default, vLLM recent (`reasoning` replaced `reasoning_content`), MLX-LM, LocalAI, SambaNova, some NIM builds. Accept both field names in the OpenAI Chat decoder regardless of profile; profile priority decides if both are non-empty and different. |
| **O3** | Content-part arrays: `{type:"thinking", thinking:"..."}` (Anthropic-style via gateways), `{type:"thinking", thinking:[{type:"text",text:"..."}]}` (Mistral), `{type:"reasoning", ...}` | Extend content-part reader to walk nested text chunks. Return pieces in source order with text pieces; do not flatten `thinking` into `content`. |
| **O4** | Native streams: Anthropic `content_block_delta` / `thinking_delta`; Gemini `parts[].thought === true`; Cohere `content-delta` → `delta.message.content.thinking`; Bedrock native `reasoningContent`; Ollama top-level `thinking` (generate) or `message.thinking` (chat) | Adapters emit the same `Piece::Reason`; ignore `redacted_thinking` / signatures for display (do not leak base64 signatures into the chat). |
| **O5** | Structured `reasoning_details` (OpenRouter, Novita interleaved, some gateways) alongside plain `reasoning` / `reasoning_content` | Prefer the plain display string when present to avoid double rendering; extract `text`/`summary` from details only when no plain string exists. Structured details are not persisted/replayed in this iteration. |
| **O6** | No visible trace | OpenAI Chat Completions hides raw reasoning; Azure/OpenAI omit it. Do not infer that reasoning is off from an empty trace; usage `reasoning_tokens` may still be non-zero. |

### 3.3 Reasoning token arithmetic (the non-obvious part)

Most providers include reasoning tokens inside completion/output tokens. **Do not add `reasoning_tokens` to `completion_tokens`.** The documented exceptions/nuances:

- **xAI Chat Completions:** the response schema says `total_tokens` is the sum of prompt + completion, but its live/example payloads show `completion_tokens: 9`, `reasoning_tokens: 94`, `total_tokens: 135` (32 + 9 + 94), and a Postman example shows the same pattern. Treat xAI's `total_tokens` as authoritative and do **not** recompute it as `prompt + completion`. The profile marks `reasoning_outside_completion = true`.
- **Gemini native:** `totalTokenCount` = `promptTokenCount + candidatesTokenCount + toolUsePromptTokenCount + thoughtsTokenCount`; `thoughtsTokenCount` is separate from candidate tokens. OpenAI compatibility uses the OpenAI envelope where reasoning is reported under `completion_tokens_details.reasoning_tokens`.
- **Anthropic:** `output_tokens` includes thinking; the breakdown is `usage.output_tokens_details.thinking_tokens` on current models. Cache reads/writes are separate fields (`cache_read_input_tokens`, `cache_creation_input_tokens`); older extended-thinking docs used a different detail spelling, so the profile parser should accept `thinking_tokens` and `reasoning_tokens` if present.
- **Cohere native:** `usage.tokens` (tokens the model processed) and `usage.billed_units` (tokens billed) are different; reasoning is not separately broken out in the documented usage. Store billed and processed counts, not one merged number.
- **DeepSeek:** `completion_tokens_details.reasoning_tokens` is part of completion; `safety_tokens` (when `safety_check: high`) is already included in completion. `prompt_tokens = prompt_cache_hit_tokens + prompt_cache_miss_tokens`.
- **Baidu Qianfan:** reasoning content is not counted toward context length but **is** included in output token usage; `completion_tokens_details.reasoning_tokens` breaks it out.
- **NanoGPT:** fields are provider-dependent; it may backfill missing/zero usage from pricing metadata, and deliberately omits `reasoning_tokens` when the upstream does not count it. Missing reasoning count means unknown, not zero.
- **Chutes:** usage may be absent. Do not present an estimate as exact when absent.
- **Featherless:** docs state prompt/completion counts are included for non-streaming request responses and recommend `/v1/tokenize` post-hoc for streams; treat streamed usage as optional.
- **LocalAI:** usage reports `input_tokens`/`output_tokens`/`total_tokens`; breakdown objects contain only backend-supplied counts and may be empty. Do not invent `reasoning_tokens` there.
- **OpenRouter:** native token counts use the model tokenizer; `/api/v1/generation` exposes `native_tokens_*` after the request. OpenRouter documents no preflight count endpoint. Usage details are always included now; older `include_usage` knobs are deprecated/no-op.

---

## 4. Design

### 4.0 One internal API, many wire dialects

“Same API” here means **one tarpi-facing contract**, not that every upstream API is identical. Every provider — cloud, gateway or local — goes through the same internal calls, while a small profile decides how that provider spells things on the wire:

```text
UI / chat loop
  │
  │  build_request(conn, messages, stop) -> DirectRequest
  │  run(req)                            -> StreamStep { pieces, usage_delta, done, error }
  │  count_request(conn, PromptPayload)  -> CountRequest (optional)
  ▼
Catalog Provider  ──dispatches by profile──►  protocol adapter
  │                                             OpenAI Chat / Anthropic / Gemini / Cohere
  ▼
profile.reasoning ── request transform + output extractor
profile.usage     ── field paths + total arithmetic + stream usage policy
profile.count     ── text or structured preflight request
```

The chat loop, UI and status row never branch on provider names. They only see:

- `Piece::Reason(text)` and `Piece::Text(text)` in order.
- `Usage { prompt_tokens, completion_tokens, total_tokens, reasoning_tokens, cached_tokens, … }`.
- `Totals { tokens, exact }` from the token actor.
- `Reasoning effort` as the same selector in `/api`, with levels limited to what the current model declares or the user types manually.

**What the user does is identical everywhere.** In `/api`: pick a **Provider** from the catalog, enter the key, pick a model, optionally choose a reasoning level. The profile fills in the provider's default URL, auth headers, chat path, wire field names, usage arithmetic and whether a preflight token count exists. There are no per-provider forms for `thinking` vs `reasoning` vs `enable_thinking`.

**What differs is one profile declaration and, for three providers, a native protocol adapter.**

| Canonical input | OpenAI Chat | DeepSeek | Anthropic native | Gemini native | OpenRouter | Ollama native |
| --- | --- | --- | --- | --- | --- | --- |
| Reasoning level `high` | `reasoning_effort: "high"` | `reasoning_effort: "high"` + `thinking: {type:"enabled"}` | `thinking: {type:"adaptive"}` + `output_config: {effort:"high"}` | `thinkingConfig: {thinkingLevel:"high"}` | `reasoning: {effort:"high"}` | `think: "high"` only if `/api/show` declares `high` |
| Reasoning trace on the wire | hidden by OpenAI; nothing to display | `delta.reasoning_content` | `thinking_delta` blocks | `parts[].thought == true` | `delta.reasoning` | top-level `thinking` |
| Internal event | no `Reason`; `usage.reasoning_tokens` still available | `Piece::Reason` | `Piece::Reason` | `Piece::Reason` | `Piece::Reason` | `Piece::Reason` |
| Usage source | `usage` on last chunk | `usage` on last content chunk + `ctd.reasoning_tokens` | `message_start` + `message_delta` merged | `usageMetadata` (`thoughtsTokenCount` folded into normalized `Usage`) | `usage` always included | `prompt_eval_count` / `eval_count` on final object |
| Preflight count | `/v1/responses/input_tokens` | none → estimate | `/v1/messages/count_tokens` | `models/{model}:countTokens` | none → estimate | none → estimate |
| UI result | exact from usage; estimate before reply | exact from usage; estimate before reply | exact from merged usage or count endpoint | exact from usage or count endpoint | exact from usage; estimate before reply | exact from final usage; estimate before reply |

**Request path.** The UI stores the canonical value (for example `reasoning_effort = "high"` or unset/auto). `Profile::reasoning` turns that into the provider's request fields. Protocol adapters then apply auth/URL and send the body. User `extra_body` fields are merged last, except tarpi-owned `messages`/`stream`.

**Trace path.** Each protocol adapter returns a list of `StreamStep`s. The profile's output extractor turns provider-specific fields into `Piece::Reason` / `Piece::Text` in source order. Whether the provider calls the field `reasoning`, `reasoning_content`, `thinking`, a content part, or a native event type only matters inside that extractor. A provider that hides reasoning (OpenAI Chat) simply yields no `Reason` pieces; it is not treated as an error.

**Token path.** For a response, the profile's usage extractor normalizes every usage event into `Usage` fields, `UsageAccumulator` merges partial events, and `Profile::usage` supplies the arithmetic: whether reasoning is already inside completion, whether `total_tokens` is authoritative (xAI), and whether cached tokens are prompt subsets. The app receives one `GenEvent::Usage(Usage)` and shows `usage.accounted_total()` as exact. If no usage event arrives, `exact` stays false and the estimate remains. For preflight counting, the profile builds either a text request or a structured-messages request; if it has no such route, the count toggle is unavailable and the estimate is used until the next reply.

**Adding a provider** then means adding one profile row (for OpenAI-compatible providers) or one small native adapter plus profile for a new protocol. It does not change the chat loop, prompt builder, storage, status row or TUI.

### 4.1 Catalog profiles instead of 50 connection kinds

Add module `src/conn/catalog/`:

```text
src/conn/catalog/
  mod.rs         # Catalog Provider impl + request/usage/count dispatch
  profile.rs     # Profile, Protocol, AuthKind, ReasoningDialect, UsageDialect, CountDialect
  profiles.rs    # static PROFILES: &[Profile] (or include_str! JSON validated at startup/tests)
  openai_chat.rs # policy-driven OpenAI Chat Completions builder/parser
  anthropic.rs   # native Messages adapter
  gemini.rs      # native generateContent adapter
  cohere.rs      # native v2/chat adapter
  usage.rs       # UsageAccumulator / dialect extractors / arithmetic helpers
```

`Profile` fields (all static, validated by tests):

```rust
pub struct Profile {
    pub id: &'static str,             // "anthropic", "deepseek", "nanogpt", "vllm", ...
    pub label: &'static str,          // "Anthropic", ...
    pub category: Category,           // Frontier, Cloud, Gateway, Local
    pub protocol: Protocol,           // OpenAiChat | AnthropicMessages | GeminiGenerate | CohereV2
    pub base_url: &'static str,       // default; user may override
    pub chat_path: &'static str,      // usually "/v1/chat/completions"
    pub auth: AuthKind,               // Bearer | XApiKey | ApiKeyHeader | custom header pair
    pub extra_headers: &'static [(&'static str, &'static str)],
    pub reasoning: ReasoningDialect,  // request mapping + output priority + constraints
    pub usage: UsageDialect,          // field paths + total rule + cache/reasoning support
    pub stream_usage: StreamUsage,    // AutoInclude | AlwaysOn | Never | OptionalWithRetry
    pub count: CountDialect,          // None | TextOnly(...) | Structured(...) | SdkOnly
    pub docs_url: &'static str,
    pub verified_on: &'static str,
    pub confidence: Confidence,       // A | B | C (see matrix legend)
}
```

`Connection` gains `#[serde(default)] pub profile: String` (or stores it in `params`; a dedicated field is clearer and does not collide with sampler values). `Connection::provider()` continues to return a `Provider`; for `kind == "provider"` it returns a single `Catalog` implementation. Where the current trait methods need per-connection data (`generate_path`, default label/URL, auth, model source), add `*_for(&self, conn)` variants or pass `&Connection`/params. Legacy kinds keep their existing behavior.

**Why not 52 `Provider` impls?**

- `providers()` feeds the “new connection” picker and model picker; 52 kinds would require 52 new-connection branches and a special layout for every static method.
- Nearly all profiles share request/stream code; separate structs would duplicate SSE parsing, usage policy and test scaffolding.
- A profile table makes coverage testable: CI can assert unique ids, >= 40 hosted entries, every entry has a docs URL + fixtures, and no profile is shipped without reasoning/usage policy declarations.

### 4.2 Operation dispatch

1. **Request URL and auth**
   - `base_url` is normalized (strip trailing `/`, tolerate a trailing `/v1` as today).
   - `AuthKind::Bearer` keeps current `Authorization: Bearer`.
   - `AuthKind::XApiKey` sends `x-api-key` + profile headers (`anthropic-version` for Anthropic; OpenAI compat uses Bearer).
   - `AuthKind::ApiKeyHeader` sends `api-key` for Azure Foundry / compatible endpoints.
   - Gemini native uses `x-goog-api-key` (never put the key in a URL query string).
   - Bedrock/Vertex native auth beyond bearer/API keys (SigV4 / Google OAuth) is a stretch phase; profiles work first with user-supplied bearer/API-key credentials, and the plan flags SigV4/OAuth as a separate adapter task.

2. **Request body**
   - Reuse the OpenAI-compatible sampler field builder (`OpenAi::body_with`) for `Protocol::OpenAiChat`.
   - Apply the profile's request transform for reasoning controls, usage streaming policy, and known model-family field spellings (`enable_thinking`, `thinking`, `reasoning`, etc.).
   - Preserve user `extra_body` precedence, but keep rejecting attempts to replace `messages` or `stream`.

3. **Streaming decode**
   - Generalize the stream reader to a small `StreamDecoder` per protocol/profile that consumes SSE `event:` + `data:` pairs (or JSON lines for Ollama) and returns `StreamStep { pieces, usage_delta, done, error }`.
   - One call can return a reasoning part, a text part, and/or a usage delta; preserve source order.
   - `UsageAccumulator` merges partial usage across events and emits `GenEvent::Usage` only when the stream is done (or on the first complete report). This is required for Anthropic (`message_start` then `message_delta`), Gemini (usage metadata may appear on multiple chunks), and gateways that split usage.
   - Retain the current “wait for usage after text finishes” behavior with a per-profile grace period (current 3 s; bump to 5 s for multi-event native streams if needed). Stop on `[DONE]`, protocol done event, or grace expiry. A missing usage report must leave `exact=false`, never fabricate one.
   - Usage-only chunks / events with empty `choices` must not be treated as reply content or as terminal errors.

4. **Non-streaming**
   - Parse text and reasoning independently; emit all reasoning parts **before or in source order relative to text** (at minimum, always emit non-empty `parse_reason_full` regardless of `extract_think`).
   - For native content-block responses, emit reason blocks in order; text blocks go through the leak guard. Do not emit signatures, encrypted reasoning, or `redacted_thinking` as visible text.

5. **Leak guard**
   - Reasoning text must not be passed through the reply leak guard or appended to the stored reply body; it is already a separate `Reason` stream. `<think>` splitting still only applies to reply text when a preset enables it.

### 4.3 Usage model and arithmetic

Extend `Usage` (or introduce `UsageReport` while keeping `Usage` as the event payload):

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: Option<usize>,       // provider-reported total, if any
    pub reasoning_tokens: Option<usize>,   // subset of completion unless profile says outside
    pub cached_tokens: Option<usize>,      // prompt-cache reads
    pub cache_write_tokens: Option<usize>, // prompt-cache writes
    pub reasoning_outside_completion: bool,// xAI Chat Completions style
    pub partial: bool,                     // used by UsageAccumulator internally
}
```

Rules:

- **Authoritative total:** if the provider sent `total_tokens` (OpenAI, xAI, Gemini compat, DeepSeek, Perplexity Orchestrator, Requesty, etc.), use it as the billed/accounted total. Otherwise use `prompt + completion`, plus `reasoning` only when the profile declares reasoning outside completion.
- **Display/status row:** store the reported `Usage` in `Jobs` alongside the prompt fingerprint. The row shows `usage.accounted_total()` when the fingerprint still matches; this matches the provider's own count, including xAI where `total` includes separately reported reasoning. Existing estimate fallback stays when no usage was received.
- **Never double count:** `completion_tokens_details.reasoning_tokens` is informational unless the profile's arithmetic says otherwise. `safety_tokens` is informational (already inside completion). Cached tokens are a subset of prompt tokens; do not subtract them from prompt tokens for context size.
- **Partial merge:** scalar fields take the latest non-null value; optional fields merge when present; `partial` is cleared when the protocol reports completion/stream end or usage is complete. Anthropic `message_start` supplies input/cache counts and `message_delta` supplies output/thinking counts.
- **No usage report:** if a profile/server omits usage (Chutes may; Featherless streaming may; BeaverNet upstream may; Cohere compatibility might not send stream usage), do not mark exact. The status row keeps its estimate and/or the previous reported count only when the chat has not changed (current fingerprint logic).
- **Streamed token ticks (`GenEvent::Chunk(_, n)`)** are still arrival counts for animation, not accounting; do not feed them into `Usage`.

### 4.4 Preflight token counting

Replace `tokenize_request(&str)` with a payload-aware contract:

```rust
pub struct PromptPayload {
    pub text: String,               // always available; used for text-only tokenizers
    pub messages: Option<Vec<ChatMsg>>, // exact structured chat messages when the connection uses chat messages
}

pub enum CountRequest {
    Text { path: String, body: Value, pointer: &'static [&'static str] },
    Structured { path: String, body: Value, pointer: &'static [&'static str] },
    None,
}
```

Add `Provider::count_request(&self, conn, payload) -> Option<CountRequest>` (or on `Catalog` + legacy overrides). The token actor (`src/tokens.rs`) must hash and carry the `PromptPayload`, not just `.text`, so structured counts invalidate correctly when a role/message boundary changes.

**Policies**

- **Local servers with a preflight route** (llama.cpp, vLLM, SGLang, KoboldCpp, TabbyAPI, LocalAI, MLX-LM `server_v2`): auto-count when the server advertises the route, using the existing Prompt-lane actor, 60 s timeout, cache, debounce and 20 s retry backoff. Keep a per-connection “Count tokens on the server” toggle for forcing off/on. Probe failure falls back to estimate with the existing one-time status error.
- **Cloud providers:** preflight counting is **off by default** and opt-in per connection. Reasons: extra HTTP requests on every prompt change, potential rate limits or billing, and endpoint auth/schema complexity. The **response usage** path is always on and is the primary source of exact counts the user asked for. When opted in, use the profile's documented structured count request and send the same model/system/template inputs as the real call.
- **No route documented:** do not invent a local tokenizer in this phase. Show estimate until a reply returns usage. `tokenizes()` should reflect actual availability: false for estimate-only profiles, true only when a count request exists and is enabled.

**Verified preflight routes**

| Route shape | Providers (documented) |
| --- | --- |
| OpenAI Responses-shaped `/v1/responses/input_tokens` | OpenAI, Mistral AI; Azure v1 does **not** expose it (404 reports), so Azure profile leaves preflight off. |
| Anthropic Messages-shaped `/v1/messages/count_tokens` | Anthropic (`input_tokens`); Together (via its Messages API); MLX-LM `server_v2` (experimental, documented as `/v1/messages/count_tokens`). |
| Gemini `models/{model}:countTokens` / Vertex `.../models/{model}:countTokens` | Google Gemini API (AI Studio), Google Vertex AI; native `contents` payload. |
| Kimi `POST /v1/tokenizers/estimate-token-count` | Moonshot AI; `{model, messages}` → `data.total_tokens`; docs call it an estimate. |
| Text tokenize returning ids/count | Cohere `/v1/tokenize {text, model}`; Featherless `/v1/tokenize {model, text}`; llama.cpp `/tokenize {content}`; vLLM `/tokenize`; KoboldCpp `/api/extra/tokencount {prompt}`; TabbyAPI `/v1/token/encode {text or messages}` → `length`; LocalAI `/v1/tokenize`; SGLang `/tokenize` (accepts `prompt` or structured `messages`, returns `count`/tokens). |
| SDK/local only, not an HTTP API | Baidu Qianfan documents tokenizer downloads/scripts, so no automatic preflight. |
| None documented in official docs reviewed | Most hosted clouds/providers (OpenAI-compatible `usage` is the exact source). Exceptions where an undocumented route must not be assumed. |
| Native task endpoints not in scope initially | Bedrock `CountTokens` (model coverage varies; requires AWS auth) and Vertex native `countTokens` (requires Google OAuth) can be added after bearer/OAuth auth support; until then they are usage-only unless the user supplies a bearer token against the native route. |
| Provider-side post-hoc native counts | OpenRouter `/api/v1/generation` (`native_tokens_*`), Vercel `/v1/generation` (`native_tokens_*`), NanoGPT `/api/v1/usage/requests/{id}` / `x_nanogpt_pricing` — use only as accounting/audit fallback, never as preflight. |

### 4.5 UI and connection management

- Keep the five legacy kinds and their saved connections loading unchanged, except OpenRouter: migrate existing `kind: "openrouter"` connections to the catalog `openrouter` profile using Chat Completions (normalize base to `https://openrouter.ai/api`, keep model/key; warn in status that text-completions fields are no longer sent).
- New connection flow: `n` opens a **Provider catalog** picker with a search filter, category tabs/groups (Frontier, Cloud inference, Gateways/routers, Local/self-hosted), and a trailing “Legacy connection types” section. Show each profile's label and short note (`reasoning + usage`, `usage only`, `pass-through`) plus docs URL in the help line.
- In `/api`, the first setting for catalog connections is **Provider**; Enter opens the same picker. Changing it resets URL/model/reasoning/count settings to the new profile's defaults when the old URL is still the old profile default; if the URL or model was customized, keep them and only warn.
- Keep `Model` and `Reasoning effort` rows in the same positions; `Reasoning effort` help text names the real wire field and the supported levels for the current model when known. Unknown models get manual entry only (preserve current safety behavior).
- Add optional rows only when relevant: “Send usage request” policy is profile-driven (not a normal user toggle) with an advanced override via `extra_body`; add “Count tokens before reply” for cloud profiles with a `CountDialect`. The existing `Count tokens on the server` toggle remains for local/generic profiles.
- Profile docs URL is shown in the help text/status, and `t` error messages can include “check provider docs” without leaking API keys.
- `PickKind` modal sizing bug must be fixed by the new picker (scrollable list + clamped height). Do not simply pass 50 items to the old fixed list.

### 4.6 Migration and compatibility

- `api.yaml` stays compatible: old connections deserialize; `profile` is `#[serde(default)]`.
- `Connection::new("provider", name)` creates the default catalog profile only when explicitly selected; first-ever `/api` still creates local llama.cpp first as today.
- `textgen_type()` for catalog connections returns `crate::textgen::CHAT_TYPE`; prompt building and preset handling see them as chat completions. Existing `settings::ApiSettings::from_connection` mapping continues to work.
- For catalog connections, `uses_chat_messages()` is true; the request builder sends `ChatMsg`s, not a single prompt string.
- Legacy `ollama` keeps `/api/generate` behavior and gains `think` + `thinking` output parsing; local profiles can use Chat Completions where appropriate (llama.cpp, vLLM, SGLang, LM Studio, KoboldCpp, TabbyAPI, LocalAI, MLX-LM, Docker Model Runner).
- No new dependencies are strictly required; if SigV4/OAuth helpers are added later, isolate them behind auth modules and avoid pulling heavy cloud SDKs into the default binary unless needed.

### 4.7 How providers expose per-model reasoning capability (research synthesis)

The research shows there is **no industry-wide “reasoning type” field**. Only a minority expose structured per-model reasoning metadata; most publish model-family docs and reject unsupported fields with a 400. Local runtimes split between one good discovery endpoint (Ollama, LM Studio) and launch-time flags/templates (vLLM, SGLang, llama.cpp, others).

**Three discovery models**

| Discovery model | Providers / runtimes | What tarpi can rely on |
| --- | --- | --- |
| **Structured per-model metadata in an API** | OpenRouter (`supported_parameters` naming `reasoning`/`reasoning_effort`); Requesty (`reasoning.supported_efforts`); Venice (`supportsReasoning`, `supportsReasoningEffort`, `reasoningEffortOptions`, `defaultReasoningEffort`); Hugging Face router (`reasoning.supported_efforts`, `reasoning.mandatory`); Vercel AI Gateway (`reasoning_options[]` with `type: effort/toggle/budget_tokens` and `values`); **Ollama** (`/api/show` → `thinking.values`, `thinking.default`); **LM Studio** (`/api/v1/models` → `reasoning.allowed_options`, `reasoning.default`); TabbyAPI load-time parser detection (not a portable catalog field) | Fetch at model-pick/test time, cache with the model list, and drive the `Reasoning effort` selector. These are the only profiles that can auto-offer exact levels without guessing. |
| **Docs / model-family naming only** | OpenAI, Anthropic, Google Gemini, xAI, Mistral, Cohere, DeepSeek, Alibaba, Moonshot, Z.ai, MiniMax, Baidu, Tencent, Volcengine, Azure, Databricks, Together, Fireworks, Groq, Cerebras, SambaNova, DeepInfra, Nebius, Novita, SiliconFlow, NVIDIA hosted, Hyperbolic, Featherless, Perplexity, NanoGPT, Chutes, AI/ML API, CometAPI, Cloudflare, BeaverNet | Use the profile table: known-family heuristics (current `effort_heuristic` extended), user-typed custom level, and safe omission by default. Never send an unsupported level automatically; `400 unsupported_value` is the backstop, not the primary UX. |
| **Server launch config + chat template** | vLLM (`--reasoning-parser`, optional `--reasoning-effort-map`), SGLang (`--reasoning-parser auto` or named, `--default-chat-template-kwargs`), llama.cpp (`--reasoning-format`, `--reasoning-effort`, `--reasoning-budget`, GGUF Jinja template), KoboldCpp, LocalAI (per-model parser options), MLX-LM (chat template args / `server_v2` Anthropic mapping), Docker Model Runner (engine backend) | Treat reasoning support as server/model-config dependent. Profile defaults accept both `reasoning`/`reasoning_content` output spellings; preflight count auto-enables only when the route is advertised; the user can override via `extra_body`/`chat_template_kwargs`. Probe `/props`/models where available, but never assume a flag exists. |

**Model-level behavior categories observed**

| Behavior | Examples from the matrix | How tarpi represents it |
| --- | --- | --- |
| **Non-reasoning model** | Most standard instruct models | No effort control; no reasoning extraction expected. |
| **Always reasoning, depth fixed** | Kimi K3 (always on, default `max`); Gemini 3/4 (cannot disable); Z.ai GLM-5.3/5.4 (forced thinking); MiniMax M4/M3.1 (cannot disable); some xAI Grok 4.5+ (no `none`, only effort) | `Reasoning effort` selector offers only supported levels; no `off`/`none`. |
| **Hybrid on/off** | DeepSeek (`thinking.type`), Qwen/Alibaba & Baidu (`enable_thinking`), Z.ai GLM-4.6/5.x where disabling allowed, MiniMax M3, Cohere, Claude models that accept `disabled`, Ollama bool-valued `think`, Featherless/Chutes template booleans, SiliconFlow/Novita hybrid models | Offer `off`/`none` only when model metadata declares it; map to that provider's off spelling (`none`, `disabled`, `enable_thinking:false`, `think:false`). |
| **Effort levels** | OpenAI (`none`…`max`, model-dependent; GPT-6 rejects `none`), xAI (`low`/`medium`/`high`/`xhigh`, `none` only Grok 4.3), Mistral Large 4 (`low`/`medium`/`high`), Groq/Cerebras, Requesty, Together, Fireworks, Perplexity Orchestrator, Venice, Vercel, etc. | Canonical level list per family/profile; unsupported levels are hidden. Gateways differ: Requesty maps to nearest supported; Venice/Perplexity return 400 on unsupported values. |
| **Token-budget controls** | Anthropic legacy extended thinking (`budget_tokens`); Cohere native (`token_budget`); Gemini 2.5 (`thinkingBudget`); Volcengine/Ark and Tencent (`budget_tokens`); Baidu (`thinking_budget`); vLLM/SGLang/llama.cpp/TabbyAPI | Keep as provider-specific budget fields; do not force them into the enumerated effort selector unless the model metadata exposes a level mapping. |
| **Template-defined / unknown** | Hyperbolic hosted models, self-hosted vLLM/SGLang/llama.cpp engines, KoboldCpp, LocalAI, MLX-LM, Docker Model Runner, BeaverNet upstreams | Profile marks reasoning as model/template-dependent; parse every known output field; offer manual extra fields; no guessed levels. |

**Reasoning trace visibility varies independently of the control type**

- **Full separate trace:** DeepSeek, xAI Chat Completions, Mistral (thinking chunks), Qwen, Z.ai, MiniMax, Moonshot, Groq (`parsed`), Cerebras (`parsed`), SambaNova, Hyperbolic, Chutes, SiliconFlow, Novita, Ollama, vLLM/SGLang/Tabby/Kobold/llama.cpp/LM Studio depending on parser.
- **Summary or encrypted blocks only:** Anthropic thinking summaries (display configurable), Gemini `thought summaries` / thought signatures, OpenAI hidden raw reasoning (Chat Completions returns none; Responses exposes summaries), some gateway models returning summarized reasoning or placeholders (Venice/OpenRouter).
- **Optional or absent:** Groq/Cerebras `reasoning_format: hidden`; Featherless models that hide trace; Chutes may omit; Perplexity models may return no visible trace even when reasoning tokens are billed; BeaverNet backend-dependent.

**Design consequence:** the `Reasoning effort` selector and trace display cannot be driven by a single generic “reasoning type” flag. Tarpi combines: (1) model-list metadata where a provider supplies it, (2) profile-declared family rules and allowed levels, (3) user manual input, and (4) live probe/test verification. This matches §4.1 and the selector rules already in `conn::efforts_for_model`, but moves the source of truth into the profile/catalog layer instead of four model-family string checks.

---

## 5. Provider matrix (52 providers)

**Legend**

- **Status:** **A** = official docs directly cover reasoning behavior and token accounting (or exact usage) for the chat surface; **B** = OpenAI-compatible behavior documented but model/endpoint nuances must be validated live; **C** = gateway is a documented pass-through and reasoning/usage depend on the upstream model (BeaverNet).
- **Usage shorthand:**
  - **OAI** = `prompt_tokens`, `completion_tokens`, `total_tokens`; `completion_tokens_details.reasoning_tokens` optional; `prompt_tokens_details.cached_tokens` optional. Streamed usage with `stream_options: {include_usage: true}` unless a note says otherwise.
  - **OAI-R** = OAI plus provider-specific extra fields/notes in the cell.
  - **OAI-X** = xAI's OAI variant where `total_tokens` includes reasoning separately from `completion_tokens`.
  - **ANM** = `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `output_tokens_details.thinking_tokens`; split across `message_start` / `message_delta` in streams.
  - **GEM** = `usageMetadata.promptTokenCount`, `candidatesTokenCount`, `thoughtsTokenCount`, `cachedContentTokenCount`, `totalTokenCount` (total includes thoughts).
  - **COH** = `usage.tokens.{input_tokens,output_tokens}`, `usage.billed_units.{input_tokens,output_tokens}`, `usage.cached_tokens`.
  - **OLL** = `prompt_eval_count`, `prompt_eval_cached_count`, `eval_count` in the final object/chunk.
- **Preflight** = documented count route usable before sending; `—` means no official route reviewed → estimate only until response usage. `usage-only` is intentional and still satisfies accurate counting after the reply.
- **Provider names link to the primary official docs checked on 2026-12-21.**

### 5.1 First-party cloud APIs (18)

| # | Provider | Surface | Reasoning control → trace | Token accounting | Preflight count | Status |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | [OpenAI](https://developers.openai.com/api/docs/guides/reasoning) | OpenAI Chat Completions; Responses guidance | `reasoning_effort` (model-specific; Chat rejects unsupported values such as `max` or `none` on some models) → raw reasoning hidden; summaries only on Responses. Azure/OpenAI compat must omit unsupported sampling fields. | OAI. `stream_options.include_usage`; final chunk before `[DONE]`. | `POST /v1/responses/input_tokens` (Responses-shaped input; not identical to Chat template; see [token counting guide](https://developers.openai.com/api/docs/guides/token-counting.md)). | A |
| 2 | [Anthropic](https://platform.claude.com/docs/en/build-with-claude/thinking/adaptive) | Native Messages `/v1/messages` (OpenAI SDK compatibility endpoint ignores `reasoning_effort` and omits thinking in responses) | `thinking: {type:"adaptive"}` + `output_config.effort` on current models; legacy `thinking: {type:"enabled", budget_tokens}` for older models; `disabled` where accepted → `thinking` / `thinking_delta` blocks + signature (do not render signature). | ANM. Stream events: `message_start.message.usage` + `message_delta.usage`; merge before reporting. | `POST /v1/messages/count_tokens`; estimate (docs call it an estimate), supports messages/tools/images/PDF; free with RPM limits ([token counting](https://platform.claude.com/docs/en/build-with-claude/token-counting)). | A |
| 3 | [Google Gemini API](https://ai.google.dev/gemini-api/docs/generate-content/thinking) | Native `generateContent`/`streamGenerateContent`; OpenAI compatibility `/v1beta/openai/chat/completions` | `thinkingConfig.thinkingLevel` (Gemini 3/4) or `thinkingBudget` (2.5) + `includeThoughts`; compat `reasoning_effort` maps levels/budgets and `extra_body.google.thinking_config` can request thoughts → native parts with `thought:true`; compat reasoning text field follows summaries. Cannot disable thinking on Gemini 3/4; never send level+budget together. | GEM native (`total` includes `thoughtsTokenCount`). Compat: OAI usage with `completion_tokens_details.reasoning_tokens`; use `stream_options.include_usage` ([OpenAI compat](https://ai.google.dev/gemini-api/docs/openai)). | `POST /v1beta/models/{model}:countTokens` native ([tokens guide](https://ai.google.dev/gemini-api/docs/tokens)). No compat count route. | A |
| 4 | [xAI](https://docs.x.ai/developers/model-capabilities/text/reasoning) | OpenAI Chat Completions (`/v1/chat/completions`; deprecated in favor of Responses but supported) | `reasoning_effort`: `none` only on grok-4.3; `low/medium/high/xhigh` model-specific, cannot disable on 4.5+; some models reject `stop`/penalties → `message.reasoning_content` / `delta.reasoning_content`. | OAI-X: `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, `cost_in_usd_ticks`; `total_tokens` includes reasoning separately (do not recompute); `stream_options.include_usage`. See [Chat Completions API ref](https://docs.x.ai/developers/rest-api-reference/inference/chat-completions). | — | A |
| 5 | [Mistral AI](https://docs.mistral.ai/inference/conversations/reasoning) | OpenAI Chat Completions `/v1/chat/completions` | `reasoning_effort` model-specific (`none/low/medium/high/max` as documented per model; Large 4 only low/medium/high) → `content` is an array of `{type:"thinking", thinking:[{type:"text",text}]}` chunks then text; streaming `delta.content` switches between list and string. | OAI prompt/completion/total; `prompt_tokens_details.cached_tokens`; no separate reasoning-token breakdown documented in chat example; streaming usage final chunk. [Chat endpoint](https://docs.mistral.ai/api/endpoint/chat) | `POST /v1/responses/input_tokens` (Responses input shape; documented for `responses`, not raw Chat). | A |
| 6 | [Cohere](https://docs.cohere.com/v2/docs/reasoning) | Native `/v2/chat` (recommended); Compatibility `/compatibility/v1/chat/completions` | Native `thinking: {type:"enabled" or "disabled", token_budget?: N}` → content block/stream delta `thinking`; compat `reasoning_effort` accepts only `none`/`high` (maps to off/on) → trace in `reasoning_content` on the compat route (gateway-dependent; verify live); native has budget control. | COH native (processed vs billed units); native stream `message-end` usage. Compat: OpenAI-shaped usage; compatibility API does not support `stream_options` per third-party integration notes, so profile must not send it. | `POST /v1/tokenize {text, model}` (text-only; returns token ids; [reference](https://docs.cohere.com/reference/tokenize)). | A |
| 7 | [DeepSeek](https://api-docs.deepseek.com/guides/thinking_mode) | OpenAI Chat Completions `/chat/completions` | `thinking: {type:"enabled" or "disabled"}` (default enabled, precedence over effort) and `reasoning_effort`: `none/low/high/max` (`minimal→low`, `medium/xhigh→high`) → `reasoning_content`; do not send temperature/penalties in thinking mode. | OAI-R: `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, `prompt_cache_hit_tokens`, `prompt_cache_miss_tokens`, optional `safety_tokens`; docs say last stream chunk carries usage even without `include_usage` and no separate usage-only chunk (handle both). [API ref](https://api-docs.deepseek.com/api/create-chat-completion) | — | A |
| 8 | [Alibaba Cloud Model Studio](https://www.alibabacloud.com/help/en/model-studio/deep-thinking) | OpenAI-compatible `/compatible-mode/v1/chat/completions` | `enable_thinking: true/false` (passed top-level; model defaults vary), model-specific budget/effort options (`thinking_budget`, etc.); thinking-only models ignore/forbid off → `reasoning_content` in message/delta. | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`; `stream_options.include_usage` final chunk. | — | A |
| 9 | [Moonshot AI / Kimi](https://platform.moonshot.ai/docs/guide/kimi-k3-quickstart) | OpenAI Chat Completions `/v1/chat/completions` | Top-level `reasoning_effort`: `low/high/max` on K3/K3.1 (default `max`; always thinking); older hybrid/thinking models use their own template controls → `reasoning_content` before `content`. | OAI; stream usage final chunk ([streaming guide](https://platform.moonshot.ai/docs/guide/utilize-the-streaming-output-feature-of-kimi-api)). | `POST /v1/tokenizers/estimate-token-count {model, messages}` → `data.total_tokens` ([reference](https://platform.kimi.ai/docs/api/estimate)); docs call it estimation. | A |
| 10 | [Z.ai / GLM](https://docs.z.ai/guides/capabilities/thinking-mode) | OpenAI-compatible `/api/paas/v4/chat/completions` | `thinking: {type:"enabled" or "disabled", clear_thinking?: bool}` (GLM-5.3/5.4 force enabled; disabling errors) + `reasoning_effort`: `low/high/max` (GLM-5.2+; other levels mapped or rejected per model) → `reasoning_content`. | OAI prompt/completion/total; `prompt_tokens_details.cached_tokens`; `completion_tokens_details.reasoning_tokens` appears in OpenAI schemas/SDK docs, so parse optionally and do not require it. [Chat API](https://docs.z.ai/api-reference/llm/chat-completion) | — | B |
| 11 | [MiniMax](https://platform.minimax.io/docs/guides/text-generation) | OpenAI-compatible `/v1/chat/completions`; also Anthropic/Responses surfaces | `reasoning_effort`: `low/medium/high/xhigh/max` (model-dependent; M4/M3.1 default max and cannot disable), `thinking` adaptive/enabled/disabled for M3; `reasoning_split: true` separates thinking into `reasoning_content` (and `reasoning_details`) instead of `<think>` in content → `reasoning_content` + optional details. [OpenAI API ref](https://platform.minimax.io/docs/api-reference/text-openai-api) | OAI with `completion_tokens_details.reasoning_tokens` (docs examples); `stream_options.include_usage`; prompt cached tokens in Responses/native. | — | A |
| 12 | [Baidu Qianfan](https://intl.cloud.baidu.com/en/doc/qianfan/s/Wm95lyynv-intl-en) | OpenAI-compatible chat completions: intl `https://api.baiduqianfan.ai/v1/chat/completions` (docs examples also use `/v2/chat/completions` on the CN base); CN `https://qianfan.baidubce.com/v2/chat/completions` | `thinking: {type:"enabled" or "disabled"}` for DeepSeek/Kimi/GLM families, `enable_thinking: bool` for Qwen/ERNIE families, `thinking_budget`, `thinking_strategy` (`short_think`/`chain_of_draft`), `reasoning_effort` on gpt-oss → `reasoning_content`. Defaults vary by model. | OAI-R: `completion_tokens_details.reasoning_tokens` documented; thinking content included in output token count even though not counted toward context. Stream with `include_usage` (+ `chunk_include_usage` in docs examples). | — (docs provide offline tokenizer scripts only; [token length](https://intl.cloud.baidu.com/en/doc/qianfan/s/ymh4sv71t-intl-en)). | A |
| 13 | [Tencent TokenHub / Hunyuan](https://cloud.tencent.com/document/product/1823/131208) | OpenAI-compatible `https://tokenhub.tencentmaas.com/v1/chat/completions` (intl `tokenhub-intl.tencentcloudmaas.com`) | `thinking: {type:"enabled" or "disabled", budget_tokens?: N}`, `reasoning_effort` (`high/low/max/no_think` model-specific; Hy4 supports high/none; GLM/Kimi families vary) → `reasoning_content` (+ optional `reasoning_details`). [Protocol fields](https://cloud.tencent.com/document/product/1823/135872) | OAI with `completion_tokens_details.reasoning_tokens` and `prompt_tokens_details.cached_tokens` (shown in docs examples); `stream_options.include_usage`. | — | A |
| 14 | [Volcengine Ark](https://docs.volcengine.com/docs/ark/deep-thinking?lang=zh) | OpenAI-compatible `https://ark.cn-beijing.volces.com/api/v3/chat/completions` | `thinking: {type:"enabled" or "disabled"}` plus `reasoning_effort` / `reasoning.effort` (minimal maps near/off for some models; model-specific) → `reasoning_content`; preserve historical `reasoning_content` for tool turns (not sent by tarpi). | OAI-style usage; parse `completion_tokens_details.reasoning_tokens` when present; stream usage final chunk. Confirm exact reasoning detail presence via live probe. [Parameter notes](https://docs.volcengine.com/docs/82379/1956279?lang=zh) | — | B |
| 15 | [Azure AI Foundry / Azure OpenAI](https://learn.microsoft.com/en-us/azure/foundry/openai/how-to/reasoning) | OpenAI v1 `/openai/v1/chat/completions` (base `https://<resource>.openai.azure.com/openai/v1`); `api-key` header or Microsoft Entra bearer | `reasoning_effort` (same model rules as OpenAI) + `max_completion_tokens`; use `developer` role/messages as OpenAI models expect (tarpi may keep system unless profile gains role mapping); reasoning hidden, only token count/summaries via Responses → no reasoning text. | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`. [REST chat](https://learn.microsoft.com/en-us/azure/foundry/reference/rest/chat-create-chat-completion) | —; `/v1/responses/input_tokens` is not exposed on Azure v1 compatibility endpoints (404 reports). Anthropic-on-Foundry is a separate native path. | A |
| 16 | [Amazon Bedrock](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-chat-completions.html) | OpenAI-compatible Chat Completions on Bedrock (API key or SigV4); native Converse as future adapter | Reasoning controls are model/family-specific (e.g. `reasoning_effort` / `thinking` style fields through compatible providers); chat responses via OpenAI-compatible gateways expose reasoning fields; native Converse uses `reasoningContent` blocks. Profile treats reasoning as model-defined and only sends controls declared by model list/metadata. | OpenAI-compatible: OAI usage; native Converse: `inputTokens`, `outputTokens`, `cacheReadInputTokens`, `cacheWriteInputTokens` (map to Usage). Streaming usage through compat gateways must be verified; native event-stream is binary and not line-SSE. | Native [`CountTokens`](https://docs.aws.amazon.com/bedrock/latest/userguide/count-tokens.html) where model supports it; requires AWS auth and is model-dependent (not a universal route). No compat preflight doc. | B |
| 17 | [Google Cloud Vertex AI](https://docs.cloud.google.com/vertex-ai/generative-ai/docs/start/openai) | OpenAI-compatible endpoint for Gemini (OAuth bearer access token) + native `generateContent`; Claude/Llama served by other partner models may vary | Gemini: compat `reasoning_effort` maps to thinking levels/budgets; native `thinkingConfig`; responses expose thought summaries / reasoning per compat layer. Treat non-Google partner models as model-specific and fall back to native/Anthropic paths where needed. | Compat: OAI-style usage; native: GEM (`totalTokenCount` includes `thoughtsTokenCount`). [Count tokens](https://docs.cloud.google.com/vertex-ai/generative-ai/docs/multimodal/get-token-count) | Native `POST .../publishers/google/models/{model}:countTokens` (bearer/OAuth); optional phase after auth support. | B |
| 18 | [Databricks Foundation Model APIs](https://docs.databricks.com/aws/en/machine-learning/model-serving/query-reason-models) | OpenAI-compatible `https://<workspace>/serving-endpoints/chat/completions` with Databricks PAT/OpenAI client | `reasoning_effort` (`none/minimal/low/medium/high/xhigh/max`, model-dependent) → reasoning trace depends on served model (hosted reasoning models expose thinking; Claude endpoints follow Claude behavior). | Usage has `prompt_tokens`, `completion_tokens`, `total_tokens`, plus top-level `reasoning_tokens` and `cache_read_input_tokens`/`cache_creation_input_tokens` for applicable models; OpenAI-shaped stream with `stream_options.include_usage` per integration docs. [API ref](https://docs.databricks.com/aws/en/machine-learning/foundation-model-apis/api-reference) | — | B |

### 5.2 Inference platforms, routers and gateways (24)

| # | Provider | Surface | Reasoning control → trace | Token accounting | Preflight count | Status |
| --- | --- | --- | --- | --- | --- | --- |
| 19 | [Together AI](https://docs.together.ai/docs/inference/chat/reasoning) | OpenAI Chat Completions `/v1/chat/completions`; Messages API `/v1/messages` | `reasoning_effort` (`low/medium/high/max` etc. depending on model; some models only expose always-on/reasoning template flags) → `reasoning_content`/`reasoning` model-dependent; parse both. | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens` (OpenAI compat docs warn some non-reasoning models put `cached_tokens` flat; parse both). [OpenAI compat](https://docs.together.ai/docs/inference/openai-compatibility) | `POST /v1/messages/count_tokens` (documented under Together's [Messages API](https://docs.together.ai/docs/inference/messages-api)). | A |
| 20 | [Fireworks AI](https://docs.fireworks.ai/guides/reasoning) | OpenAI Chat Completions `https://api.fireworks.ai/inference/v1/chat/completions`; Anthropic compat | `reasoning_effort` (`low/medium/high/xhigh/max/none`, plus boolean/adaptive extensions per model) or `thinking: {type:"enabled", budget_tokens}` → `reasoning_content`; sometimes trace inline in content when model not parsed. | OAI with `completion_tokens_details.reasoning_tokens` (or `output_tokens_details`), `prompt_tokens_details.cached_tokens`; usage is included in final streaming chunk automatically (Fireworks extension). [API ref](https://docs.fireworks.ai/api-reference/post-chatcompletions) | — | A |
| 21 | [Groq](https://console.groq.com/docs/reasoning) | OpenAI Chat Completions `/openai/v1/chat/completions` (base `https://api.groq.com/openai/v1`) | `reasoning_effort` (model-specific; gpt-oss low/medium/high, Qwen none/default) and `reasoning_format`: `parsed` puts trace in `message.reasoning` / `delta.reasoning`; `raw` leaves `<think>` in content; `hidden` omits text while counting tokens → read `reasoning`, not only `reasoning_content`. | OAI-style usage; `stream_options.include_usage`; parse `completion_tokens_details.reasoning_tokens` if sent (community reports some Responses calls return 0). [API ref](https://console.groq.com/docs/api-reference) | — | A |
| 22 | [Cerebras](https://inference-docs.cerebras.ai/capabilities/reasoning) | OpenAI Chat Completions `https://api.cerebras.ai/v1/chat/completions` | `reasoning_effort` model-specific (`none/low/medium/high/max`; Kimi K3 adds `low/high/max`, medium/none rejected) and `reasoning_format`: `parsed` → `message.reasoning`/`delta.reasoning`; `raw` inline; `hidden` hides text; `clear_thinking` for supported models. | Reasoning tokens count toward `max_completion_tokens` and `usage.completion_tokens`; OAI usage with optional `completion_tokens_details.reasoning_tokens`; `stream_options.include_usage`. [Chat API](https://inference-docs.cerebras.ai/api-reference/chat-completions) | — | A |
| 23 | [SambaNova Cloud](https://docs.sambanova.ai/docs/en/features/text-generation) | OpenAI Chat Completions `https://api.sambanova.ai/v1/chat/completions` | `reasoning_effort` low/medium/high; for some open models `chat_template_kwargs: {enable_thinking: true}` enables thinking → `message.reasoning` (preferred) or `reasoning_content` depending on model (parser accepts both). [Chat API](https://docs.sambanova.ai/docs/api-reference/chat/create-chat-based-completion) | OAI prompt/completion/total (reasoning is included in output; `completion_tokens_details.reasoning_tokens` when provided); `stream_options.include_usage`. | — | A |
| 24 | [DeepInfra](https://docs.deepinfra.com/chat/reasoning) | OpenAI Chat Completions `https://api.deepinfra.com/v1/openai/chat/completions` | `reasoning_effort` (`none/low/medium/high`; docs list broader accepted values in API schema) or `reasoning: {effort, enabled}` → reasoning trace alongside response (accept `reasoning_content`/`reasoning`; docs examples show trace beside content). [API ref](https://docs.deepinfra.com/api-reference/chat-completions/openai-chat-completions) | OAI prompt/completion/total with `completion_tokens_details.reasoning_tokens` when provided; reasoning billed as output; stream usage via `stream_options.include_usage`. | — | B |
| 25 | [Nebius Token Factory](https://docs.tokenfactory.nebius.com/api-reference/inference/create-chat-completion) | OpenAI Chat Completions `https://api.tokenfactory.nebius.com/v1/chat/completions` | `reasoning_effort` (`none/minimal/low/medium/high/xhigh`; model-dependent values like GLM max appear in cookbooks) → `reasoning_content` normally; truncated replies may use `reasoning` instead (accept both). | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`; stream `stream_options.include_usage`. [Cached tokens](https://docs.tokenfactory.nebius.com/cached-tokens) | — | A |
| 26 | [Novita AI](https://docs.novita.ai/guides/llm-reasoning) | OpenAI Chat Completions `https://api.novita.ai/v3/openai/chat/completions` (newer guide shows base `https://api.novita.ai/openai`; profile default to current guide base and allow override) | `separate_reasoning: true` to move thinking from `content` into `reasoning_content` (default false), `enable_thinking` false on hybrid models, model-specific depth knobs; interleaved models may add `reasoning_details` → read `reasoning_content`, optionally `reasoning_details`. [Chat API](https://docs.novita.ai/api-reference/model-apis-llm-create-chat-completion) | OAI prompt/completion/total; details (cached/reasoning) model-dependent, parse if present; stream `stream_options.include_usage` final chunk. | — | B |
| 27 | [SiliconFlow](https://docs.siliconflow.com/en/userguide/capabilities/reasoning) | OpenAI Chat Completions `https://api.siliconflow.com/v1/chat/completions` | `enable_thinking: bool`, `thinking_budget: int` (docs default 4096; model-specific) → `reasoning_content`; thinking generally not replayed into later turns. [Chat API](https://docs.siliconflow.com/en/api-reference/chat-completions/chat-completions) | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, plus `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens`; stream `stream_options.include_usage`. | — | A |
| 28 | [NVIDIA NIM / build.nvidia.com](https://docs.nvidia.com/nim/large-language-models/latest/reasoning-model.html) | OpenAI-compatible NIM `/v1/chat/completions` (self-hosted container; vLLM or SGLang engine) | `reasoning_effort` for supported models (e.g. gpt-oss), plus engine/model template controls (`chat_template_kwargs`, `thinking_token_budget` on vLLM-backed deployments); older NIM docs use system prompt controls → `reasoning_content` or `reasoning` depending on version/engine; accept both. [Model notes](https://docs.nvidia.com/nim/large-language-models/latest/get-started/advanced/model-specific-deployment-considerations.html) | OAI-style usage; engine-specific details (`completion_tokens_details.reasoning_tokens`) may be present; parse if sent. [API ref](https://docs.nvidia.com/nim/large-language-models/latest/reference/api-reference.html) | Self-hosted only: depends on engine backend (`/tokenize` for vLLM/SGLang); not guaranteed by NIM cloud. | B |
| 29 | [Hyperbolic](https://www.hyperbolic.ai/docs/inference/text-apis) | OpenAI Chat Completions `https://api.hyperbolic.ai/inference/v1/chat/completions` | No universal effort parameter documented for the hosted chat surface (`supportsReasoningEffort: false` in integration notes); reasoning behavior is model/template-driven → `reasoning_content` next to content for reasoning models. [Quickstart](https://www.hyperbolic.ai/docs/inference/quickstart) | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`; `stream_options.include_usage`; fields vary by model. | — | B |
| 30 | [Featherless AI](https://featherless.ai/docs/chat-template-kwargs) | OpenAI Chat Completions `https://api.featherless.ai/v1/chat/completions` | Model-specific `chat_template_kwargs` (`enable_thinking`, `thinking`, `clear_thinking`, `preserve_thinking`, etc.; synonyms, false wins on conflict) → trace in `reasoning_content` or `reasoning` depending on model; accept both. | OAI prompt/completion/total; docs say counts are included for non-streaming responses and recommend tokenize for streams, so streamed usage is optional. [Completions](https://featherless.ai/docs/completions) | `POST /v1/tokenize {model, text}` → `{tokens:[...]}` (text-only; count = array length; [docs](https://featherless.ai/docs/v1-tokenize)). | B |
| 31 | [Perplexity Orchestrator API](https://docs.perplexity.ai/api-reference/gateway-chat-completions-post) | OpenAI Chat Completions `https://api.perplexity.ai/orchestrator/v1/chat/completions` | `reasoning_effort` (`none/minimal/low/medium/high/xhigh/max`, model-specific; unsupported value → 400) + optional `reasoning_mode` (`standard`/`pro`); output `message.reasoning_content` / `delta.reasoning_content`; text may be absent for some model families. Legacy Sonar chat API is superseded/retired. [Reasoning & caching](https://docs.perplexity.ai/docs/orchestrator/reasoning-and-caching) | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, `cache_write_tokens`; `stream_options.include_usage`; uses strict parameter subset (reject unknown fields rather than sending them). | — | A |
| 32 | [OpenRouter](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens) | Switch to OpenAI Chat Completions `https://openrouter.ai/api/v1/chat/completions` (current tarpi kind uses text `/v1/completions`) | `reasoning: {effort?, max_tokens?, exclude?, enabled?}` (or flat `reasoning_effort`; `include_reasoning` deprecated alias); returns `message/delta.reasoning` plus structured `reasoning_details` (summary/text/encrypted types) → surface plain `reasoning`; use details only if plain missing. | OAI + `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`/`cache_write_tokens`, `cost`, `cost_details`; docs say full usage is always included and old `usage.include`/`stream_options.include_usage` are deprecated/no-op ([usage accounting](https://openrouter.ai/docs/cookbook/administration/usage-accounting)). | —; OpenRouter explicitly has no preflight count endpoint; post-hoc native counts via `/api/v1/generation` ([API overview](https://openrouter.ai/docs/api_reference/overview)). | A |
| 33 | [NanoGPT](https://docs.nano-gpt.com/api-reference/endpoint/chat-completion) | OpenAI Chat Completions `https://api.nano-gpt.com/api/v1/chat/completions` (default modern field) | `reasoning_effort` or `reasoning: {enabled?, effort?, exclude?, delta_field?}` / `thinking`; request can turn reasoning on and hide with `exclude:true`; output in `choices[0].delta.reasoning` / `message.reasoning` (+ optional `reasoning_details`), not `reasoning_content` on the modern path. Legacy field-name path `/api/v1legacy/...` exists; use modern path and parse both. [Extended thinking](https://docs.nano-gpt.com/api-reference/miscellaneous/extended-thinking) | Streaming usage requires `stream_options.include_usage: true`; response usage may contain `ctd.reasoning_tokens`, flat `reasoning_tokens`, cache fields; may backfill missing counts from pricing metadata; omitted reasoning count means unknown. [Request billing](https://docs.nano-gpt.com/api-reference/endpoint/request-billing) | —; post-hoc per-request accounting via `GET /api/v1/usage/requests/{request_id}` (24h) if needed. | A |
| 34 | [Requesty](https://docs.requesty.ai/features/reasoning) | OpenAI Chat Completions `https://router.requesty.ai/v1/chat/completions` | `reasoning_effort` (`none/low/medium/high/xhigh/max`, model-specific; unsupported effort maps to nearest supported, budget string maps low/medium/high) → `reasoning_content` for DeepSeek/Anthropic and summaries for Responses-backed models; `/v1/models` exposes `reasoning.supported_efforts`. | OAI usage + `completion_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, `usage.cost`; streaming usage/cost only with `stream_options.include_usage` ([overview](https://docs.requesty.ai/api-reference/overview), [cost tracking](https://docs.requesty.ai/features/cost-tracking)). | — | A |
| 35 | [Hugging Face Inference Providers](https://huggingface.co/docs/inference-providers/guides/reasoning-controls) | OpenAI Chat Completions `https://router.huggingface.co/v1/chat/completions` | `reasoning_effort` string (supported values from `/v1/models` `reasoning.supported_efforts`, mandatory flag) → trace exposed alongside message; exact field name is provider-dependent, so accept `reasoning`/`reasoning_content` in the shared decoder and do not hard-code one. | OAI usage; `stream_options.include_usage` per [Chat Completion task docs](https://huggingface.co/docs/inference-providers/tasks/chat-completion); downstream provider controls exact details. | — | B |
| 36 | [Vercel AI Gateway](https://vercel.com/docs/ai-gateway/models-and-providers/reasoning) | OpenAI Chat Completions `https://ai-gateway.vercel.sh/v1/chat/completions` | `reasoning` object in Chat Completions (`effort`, `enabled`, `max_tokens`) and/or `reasoning_effort` shorthand; shared effort is translated to target provider, summaries are provider-dependent; responses expose `message.reasoning` (and provider-specific fields) → parse reasoning + fall back to legacy fields. [OpenAI chat compat](https://vercel.com/docs/ai-gateway/sdks-and-apis/openai-chat-completions) | OAI + `ctd.reasoning_tokens`, `ptd.cached_tokens`; `stream_options.include_usage`; `reasoning_options` in `/v1/models` drives selector. | —; post-hoc `/v1/generation` gives `native_tokens_prompt/completion/reasoning/cached` ([REST ref](https://vercel.com/docs/ai-gateway/sdks-and-apis/rest-api)). | B |
| 37 | [Venice AI](https://docs.venice.ai/guides/features/reasoning-models) | OpenAI Chat Completions `https://api.venice.ai/api/v1/chat/completions` | `reasoning_effort` or `reasoning: {effort?, enabled?, summary?}`, plus `venice_parameters.disable_thinking` for graceful off; supported values vary per model and `reasoning_effort` wins if both sent → `reasoning_content` (placeholders for encrypted/summarized provider traces) + optional `reasoning_details`/thought signature. Model list has `supportsReasoningEffort`, `reasoningEffortOptions`. | OAI with `completion_tokens_details.reasoning_tokens`, `prompt_tokens`, `completion_tokens`, `total_tokens`; usage emitted in a `choices: []` chunk with cost before `[DONE]`; parse regardless of `stream_options` ([chat API](https://docs.venice.ai/api-reference/endpoint/chat/completions)). | — | A |
| 38 | [Chutes](https://chutes.ai/docs/inference/reasoning) | OpenAI Chat Completions `https://llm.chutes.ai/v1/chat/completions` | `chat_template_kwargs.thinking` and/or `chat_template_kwargs.enable_thinking` (either fills the other), header `X-Enable-Thinking: true`, model-specific `reasoning_effort` inside `chat_template_kwargs` → `reasoning_content` or `reasoning`; answer may legitimately have neither trace. [Chat completions](https://chutes.ai/docs/inference/chat-completions/) | Usage may be absent; if present, OAI prompt/completion/total; no reasoning breakdown guarantee. Stream usage final chunk if server provides it. | — | B |
| 39 | [AI/ML API (AIML API)](https://docs.aimlapi.com/api-references/text-models-llm) | OpenAI Chat Completions `https://api.aimlapi.com/v1/chat/completions` | `reasoning_effort` (model-specific; o-series schema low/medium/high) and/or OpenRouter-style `reasoning: {effort?, max_tokens?, exclude?}` on newer schemas; `thinking` on Messages route; output is model-dependent—accept `reasoning_content`/`reasoning`/thinking parts and use per-model probe. [Messages/Responses mapping](https://docs.aimlapi.com/capabilities/messages-and-responses) | OAI usage with `ctd.reasoning_tokens`, `ptd.cached_tokens`, optional `meta.usage` credits/usd; stream `stream_options.include_usage`. | — | B |
| 40 | [CometAPI](https://apidoc.cometapi.com/api/text/chat) | OpenAI Chat Completions `https://api.cometapi.com/v1/chat/completions` | `reasoning_effort` for OpenAI-family models; provider-specific fields pass through (`thinking` for DeepSeek, etc.); docs warn behavior varies by routed provider → `reasoning_content` on thinking models; read provider-native fields. | OAI with `ctd.reasoning_tokens`, `ptd.cached_tokens`/`cache_write_tokens`; `stream_options.include_usage`; some models on the route require Responses instead of Chat. | — | B |
| 41 | [Cloudflare Workers AI](https://developers.cloudflare.com/workers-ai/configuration/open-ai-compatibility/) | OpenAI Chat Completions `https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1/chat/completions` | Model-specific controls: newer open models use `chat_template_kwargs.thinking`/`enable_thinking` and may read `reasoning_effort`; Kimi K2.6 returns `reasoning` (replacing `reasoning_content`), older models may use `reasoning_content`; profile accepts both and only sends model-declared controls. [Kimi K2.6 changelog](https://developers.cloudflare.com/changelog/post/2026-04-20-kimi-k2-6-workers-ai) | OAI-style `usage` in response; details vary by model/backend; stream usage if emitted; no separate reasoning-token guarantee documented. | — | B |
| 42 | [BeaverNet (`net.beaverai.org`)](https://net.beaverai.org/docs/consumers/completions) | OpenAI Chat Completions `https://net.beaverai.org/v1/chat/completions` (community-pooled upstreams) | **Pass-through gateway**: docs say thinking models may send reasoning in a separate delta field whose name depends on the backend (e.g. `reasoning`/`reasoning_content`); capability checks use `chat_template_kwargs: {enable_thinking:false}` and `think:false` for Ollama, so tarpi must not assume one request dialect—use model metadata and manual custom fields, parse both output names. [Capability checks](https://net.beaverai.org/docs/providers/capability-checks) | On streamed requests BeaverNet adds `stream_options.include_usage: true`; when the upstream reports it, the last chunk before `[DONE]` has `usage` with empty `choices` (non-stream: usage if upstream returns it). Models list exposes capability checks (`stream_usage`, `usage_reported`, etc.). [Glossary](https://net.beaverai.org/docs/glossary) | —; upstream-dependent; use `usage` when present and otherwise keep estimate. | C |

### 5.3 Local and self-hosted runtimes (10)

| # | Provider | Surface | Reasoning control → trace | Token accounting | Preflight count | Status |
| --- | --- | --- | --- | --- | --- | --- |
| 43 | [Ollama](https://docs.ollama.com/capabilities/thinking) | Native `POST /api/generate` (existing Ollama kind) or `/api/chat`; OpenAI compat `/v1/chat/completions` | Native `think: true/false/null/model-defined string`; levels from `/api/show` → `thinking.values`/`default` → native generate top-level `thinking` field, chat `message.thinking` (stream chunks carry `thinking`); compat `reasoning_effort`/`reasoning.effort` maps onto `think`. | OLL: `prompt_eval_count`, `prompt_eval_cached_count`, `eval_count` on final object/chunk; old Ollama may omit `prompt_eval_count` when fully cached. [Usage](https://docs.ollama.com/api/usage) | — (no public `/api/tokenize` in official docs; tokenize PRs only). Cloud base `https://ollama.com/api`; local `http://localhost:11434/api`. | A |
| 44 | [llama.cpp server](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) | Native `/completion` (existing kind) and OpenAI Chat `/v1/chat/completions` | `reasoning_format`/`--reasoning-format deepseek` moves thoughts to `reasoning_content`; request `reasoning_effort` (none disables; levels forwarded to template) + `chat_template_kwargs`; server `--reasoning-budget`; output `reasoning_content` (or raw in content when format none). | OAI `usage` + `timings` (`prompt_n`, `predicted_n`, `cache_n`); stream usage final chunk; timings useful for TPS/cache verification. | `POST /tokenize {content}` returns token array (exact; current LlamaCpp parser already reads `tokens`). | A |
| 45 | [vLLM](https://docs.vllm.ai/en/latest/features/reasoning_outputs) | OpenAI Chat Completions `/v1/chat/completions` | Start server with `--reasoning-parser`; request `reasoning_effort` (`none/minimal/low/medium/high/xhigh/max`, model/template mapped), `thinking_token_budget`, `chat_template_kwargs` (`enable_thinking`, `thinking`, etc.; effort auto-injects enable/disable); output `reasoning` (recent docs renamed from `reasoning_content`; accept both). | OAI with `completion_tokens_details.reasoning_tokens` when parser active, `prompt_tokens_details.cached_tokens` with details flag; `stream_options.include_usage`. [OpenAI-compatible server](https://docs.vllm.ai/en/latest/serving/openai_compatible_server) | `POST /tokenize` (text; structured options vary by version; returns token ids/count). | A |
| 46 | [SGLang](https://docs.sglang.io/docs/advanced_features/separate_reasoning) | OpenAI Chat Completions `/v1/chat/completions` | Start server with `--reasoning-parser`; `separate_reasoning` (default true) keeps reasoning separate; request `reasoning_effort` (tier strings or float 0–0.99 extension), `chat_template_kwargs` (`enable_thinking`, `thinking_budget`, etc.; template-dependent); output `reasoning_content` / `delta.reasoning_content`. [OpenAI APIs](https://docs.sglang.io/docs/basic_usage/openai_api_completions) | OAI usage; cache details with `--enable-cache-report`; reasoning token breakdown when parser/usage supports; `stream_options.include_usage`. | `POST /tokenize` accepts `prompt` or structured `messages` (with optional tools/reasoning_effort/template kwargs), returns `count`/tokens; exact chat-template-aware count ([native API](https://docs.sglang.io/docs/basic_usage/native_api)). | A |
| 47 | [LM Studio](https://lmstudio.ai/docs/developer/openai-compat/chat-completions) | OpenAI Chat Completions `http://localhost:1234/v1/chat/completions` | `reasoning_effort` support added in 0.4.8; per-model allowed values via `/api/v1/models` → `reasoning.allowed_options` and `default` (`off/on/low/medium/high`); `gpt-oss` puts trace in `message/delta.reasoning`; DeepSeek/other models use `reasoning_content` (separate field default ON since 0.4.7); some model families still need chat-template kwargs (known issue). [API changelog](https://lmstudio.ai/docs/developer/api-changelog) | OAI `usage` includes `completion_tokens_details.reasoning_tokens` since 0.4.8 plus cached prompt details; usage via `stream_options.include_usage`; verify stream behavior per version. | — | B |
| 48 | [KoboldCpp](https://koboldcpp.net/docs/api/endpoints) | OpenAI Chat Completions `/v1/chat/completions` | Request supports `reasoning_effort`, `chat_template_kwargs` (`enable_thinking`), `thinking_budget_tokens`, `reasoning_format`; thinking text returned in `reasoning_content`; stream chunks include OpenAI tool/reasoning deltas. [OpenAI API](https://koboldcpp.dev/api/openai) | OAI `usage` prompt/completion/total (stream final chunk); use `usage` as authoritative exact count. | `POST /api/extra/tokencount` (alias `/api/extra/tokenize`) with `{prompt}` → `value` + `ids`; docs note it also accepts OpenAI-style `messages`. | A |
| 49 | [TabbyAPI](https://github.com/theroyallab/tabbyAPI/blob/main/docs/03.-Usage.md) | OpenAI Chat Completions `/v1/chat/completions` | `reasoning_effort` flat or in `reasoning: {effort, enabled, max_tokens}`; `enable_thinking`; `reasoning_budget_tokens` (aliases `reasoning_budget`, `thinking_budget`, `thinking_token_budget`) forces reasoning end at budget; default server config has `reasoning: true` auto-detected; output `reasoning_content` in message/delta. [Server options](https://github.com/theroyallab/tabbyAPI/wiki/02.-Server-options) | OAI `usage` prompt/completion (and timing fields); streaming `stream_options.include_usage`; parse details if present. | `POST /v1/token/encode` with `text`: string **or** list of chat messages, optional `template_vars`, accepts BOS/special-token flags → `{tokens, length}`; use `length` ([router](https://github.com/theroyallab/tabbyAPI/blob/main/endpoints/core/router.py)). | A |
| 50 | [LocalAI](https://localai.io/docs/features/text-generation) | OpenAI Chat Completions `/v1/chat/completions` (native model config/parser) | Model-specific reasoning parser; `reasoning_effort` in model/request (values depend on template); output `reasoning` field (accepts `reasoning_content` on inbound assistant messages as alias); for interleaved models see [interleaved thinking](https://localai.io/docs/models/capabilities/text/interleaved-thinking). | Usage reports `input_tokens`, `output_tokens`, `total_tokens` and optional `input_tokens_details`/`output_tokens_details` only when backend supplies them; docs explicitly say LocalAI does not invent cached/reasoning breakdowns. | `POST /v1/tokenize` (model config + content; `tokens`/length from backend; [endpoint](https://github.com/mudler/LocalAI/blob/master/core/http/endpoints/localai/tokenize.go)). | B |
| 51 | [MLX-LM](https://github.com/ml-explore/mlx-lm/blob/main/examples/openai_reasoning_content.py) | `mlx_lm.server` or experimental `mlx_lm.server_v2` OpenAI Chat Completions `/v1/chat/completions` | Template-driven (`server_v2` maps Anthropic `thinking`/`output_config.effort` to template `enable_thinking`/`reasoning_effort`; classic server uses chat-template args); trace returned in `message.reasoning`/`delta.reasoning` (classic) and both `reasoning` + `reasoning_content` in `server_v2` ([SERVER_V2](https://github.com/ml-explore/mlx-lm/blob/main/mlx_lm/SERVER_V2.md)). | OAI prompt/completion/total plus `prompt_tokens_details.cached_tokens`; stream usage support depends on server version; confirm at runtime. [SERVER](https://github.com/ml-explore/mlx-lm/blob/main/mlx_lm/SERVER.md) | `server_v2` documents Anthropic-style `/v1/messages/count_tokens` (experimental); classic `mlx_lm.server` has no documented count route (`/tokenize` not listed in its endpoints). | B |
| 52 | [Docker Model Runner](https://docs.docker.com/ai/model-runner/api-reference.md) | OpenAI Chat Completions `http://localhost:12434/engines/v1/chat/completions` (or `/engines/{engine}/v1/...`) | Extra body `chat_template_kwargs` forwarded per request; reasoning output carried in `delta.reasoning_content` (transform types); engine-dependent budget via `_configure`/`thinking_token_budget` (llama.cpp backend `llamacpp.reasoning-budget`; vLLM backend `thinking_token_budget`; see [Docker Agent DMR provider](https://docs.docker.com/ai/docker-agent/providers/dmr)). | OAI prompt/completion/total; stream usage when engine emits final usage chunk; exact fields depend on llama.cpp/vLLM/MLX/SGLang backend. | — | B |

### 5.4 What is not in the 52

- **GitHub Models** is excluded because GitHub retired the catalog, playground and inference API on **2026-07-30**; the official docs now redirect users to Azure AI Foundry. Do not add a profile for it.
- **Beaver AI (`beaverai.cloud`)** is a separate hosted gateway from the user-confirmed [BeaverNet (`net.beaverai.org`)](https://net.beaverai.org/). Only BeaverNet is in the matrix.
- **Perplexity Sonar legacy** is superseded by the Agent API; the matrix uses the OpenAI-compatible **Orchestrator API** for Chat Completions.
- **Provider SDKs / pure gateways without a chat inference surface** are out of scope unless added as generic OpenAI-compatible custom URLs.

---

## 6. Implementation phases

Each phase should land independently with tests green. No phase requires live provider keys for CI; live verification is a separate opt-in harness.

### Phase 0 — Fix existing reasoning/usage plumbing and add profile types

**Files:** `src/conn/mod.rs`, `src/conn/openai_compat.rs`, `src/conn/chatcompletion.rs`, `src/conn/ollama.rs`, `src/gen.rs`, `src/app/generation.rs`, new `src/conn/catalog/profile.rs`, `src/conn/catalog/usage.rs`, tests alongside.

1. Extend `Usage` with optional fields and `accounted_total()` helper; update `GenEvent::Usage` call sites and `Jobs` to store richer usage.
2. Unconditionally emit non-stream reasoning in `run_inner`; add a regression test with `extract_think = false`.
3. Extend OpenAI Chat reasoning extraction: nested Mistral think chunks, `reasoning_details` fallback, priority/dedup rules, both `reasoning`/`reasoning_content`.
4. Add `UsageAccumulator` + partial merge; adapt stream loop to consume a `StreamStep`/usage delta instead of only full `Usage` per line.
5. Add profile types and a compile-time/test-validated catalog table shell; `Connection.profile` field + legacy serde compatibility.

**Acceptance**

- Existing tests pass.
- New tests cover: non-stream reasoning visible without RP preset; Mistral nested chunk; duplicate fields not doubled; Anthropic partial usage merge (unit fixture); xAI total arithmetic.
- `cargo test` (relevant modules) green.

### Phase 1 — Catalog provider, OpenAI Chat adapter, picker, and usage policy

**Files:** new `src/conn/catalog/{mod,openai_chat,profiles}.rs`; `src/conn/mod.rs`; `src/apitui.rs`; `src/modelpick.rs`; `src/app/backend.rs`/`connection.rs`; `src/tokens.rs`; `src/app/status.rs`; docs.

1. Implement `Catalog` `Provider` with `kind = "provider"` and profile lookup; extend trait methods as needed for connection-aware label/URL/path/auth.
2. Implement the policy-driven OpenAI Chat request builder:
   - sampler fields from `OpenAi::body_with`;
   - reasoning dialect transform for R1/R2/R3/R4 (R5/R6 initially handled by native/legacy adapters);
   - `stream_usage` policy (`AutoInclude`, `AlwaysOn`, `Never`, `OptionalWithRetry`), with one pre-stream 400 retry only when policy is `OptionalWithRetry` and no bytes have been received;
   - user `extra_body` precedence and validation.
3. Implement catalog stream/non-stream parser using shared reasoning extractors and `UsageAccumulator`.
4. Register the first wave of profiles on the OpenAI adapter (all **A/B** OpenAI-Chat rows; target ≥ 25 hosted profiles in this phase) with per-profile request/usage test fixtures. Leave Anthropic/Gemini/Cohere native profiles returning a clear “adapter not enabled” error until Phase 2 if split across PRs, or land their profiles with Phase 2.
5. Replace the kind picker with the searchable catalog picker and Provider row in `/api`; add optional “Count tokens before reply” row for count-capable cloud profiles.
6. Migrate saved `openrouter` connections to catalog Chat Completions profile (documented in REFERENCE).
7. Add CI catalog invariant tests: unique ids, ≥ 40 hosted profiles once complete (phase gate in Phase 2/3), every profile has docs URL, verified date, fixtures, and known count policy.

**Acceptance**

- Creating a connection from catalog works with default URL/auth/model/reasoning; legacy kinds still create/edit/test.
- Request fixtures prove every reasoning dialect emits the documented wire field and does not send unsupported fields for model-disabled cases.
- Stream fixtures prove reasoning + text + merged usage; missing usage stays estimate.
- `PickKind` test with 50+ entries renders without overflow.

### Phase 2 — Native adapters and all remaining hosted profiles

**Files:** new `src/conn/catalog/{anthropic,gemini,cohere}.rs`; profile entries; model list auth/parse helpers; tests/fixtures.

1. **Anthropic adapter:** `/v1/messages` request builder (system top-level, max_tokens, thinking adaptive/disabled/legacy enabled, output_config.effort), headers (`x-api-key`, `anthropic-version`), SSE event decoder for `message_start`/`content_block_start`/`content_block_delta` (thinking + text + signature)/`message_delta`/`message_stop`, error events; usage merge; count request.
2. **Gemini adapter:** native `generateContent`/`streamGenerateContent?alt=sse` request builder (`contents`, systemInstruction, generationConfig thinkingConfig), `x-goog-api-key`, thought-flagged parts, usageMetadata, `:countTokens`; optionally expose OpenAI-compat profile variant only if needed for model list parity.
3. **Cohere adapter:** `/v2/chat` request builder (`thinking`, messages, max_tokens), SSE content-delta thinking/text, `message-end` usage, `/v1/tokenize` count; keep compatibility notes documented for users who bring custom URLs.
4. **Hybrid profiles:** add Azure (api-key header + no preflight count), Bedrock (OpenAI-compatible chat with bearer/API key; CountTokens deferred until AWS auth), Vertex (OpenAI-compatible chat with bearer/OAuth token; native count deferred until token refresh), Databricks, and all remaining hosted B/C rows including BeaverNet pass-through.
5. Model-list parsing for profile-declared reasoning options where available (Requesty `reasoning.supported_efforts`, Venice capabilities, HF `reasoning`, Vercel `reasoning_options`, LM Studio `/api/v1/models`, Ollama `/api/show`); fallback to typed model/effort only when unknown.
6. Native preflight count support in the token actor: structured payloads (`PromptPayload`) and per-profile count request construction.
7. Catalog invariant test now enforces **≥ 40 hosted profiles** with status A or B (BeaverNet C does not count toward the gate; gate currently lands at 41).

**Acceptance**

- Anthropic/Gemini/Cohere fixtures cover streaming thinking + text interleaving, signatures ignored, usage in multiple events, count endpoints, and error envelopes.
- Hosted catalog test proves ≥ 40 A/B profiles; all 42 hosted rows exist.
- API key never appears in URLs/logs; auth headers per protocol tested.

### Phase 3 — Local profiles and structured counting/UX polish

**Files:** `src/conn/catalog/profiles.rs` (local entries), `src/conn/ollama.rs`, `src/conn/llamacpp.rs` if needed, `src/tokens.rs`, `src/app/status.rs`, `src/apitui.rs`.

1. Add all 10 local profiles and their request/usage fixtures.
2. Ollama legacy kind: parse `thinking` on `/api/generate`; expose `think` setting/levels from `/api/show` if not already; ensure current `prompt_eval_count` usage still works.
3. Structured preflight count for SGLang (`messages`), TabbyAPI (`text` messages form), MLX-LM `server_v2`, etc.; default auto-count for local servers with a route; cloud toggles default off.
4. Extend token cache key/actor for `PromptPayload`; keep 8-entry cache, 20 s backoff, Prompt lane, and no counting during generation.
5. Status/debug details: show reported usage source where useful (e.g. tooltip/help text), keep concise row; update `docs/REFERENCE.md` and README limits/backends explanations.
6. Catalog invariant test enforces **≥ 50 total profiles**, **≥ 40 hosted A/B**, **≥ 10 local**.

**Acceptance**

- All 52 provider rows have profile entries, primary docs links and at least one request + response fixture.
- Exact vs estimate behavior verified for: provider usage present, usage absent, partial stream usage, cached-only prompt, preflight success, preflight failure/backoff.
- Local servers with count routes auto-count; estimate-only providers never trigger network count calls.

### Phase 4 — Live verification and documentation

1. Add an env-gated live probe script/harness (extend `tools/live-harness` or add `tools/provider_probe`) that, for each provider with a configured key and model, sends a tiny prompt, records: HTTP status, request field accepted, reasoning field observed, usage object keys, stream usage placement, preflight count response. Never commit keys or raw provider outputs containing secrets.
2. Record results in a checked-in verification table or docs (date, profile id, model, status, notes). Any row without live verification stays marked by its docs confidence; release notes must not claim “verified live” without it.
3. Update `README.md` backend/limits sections and `docs/REFERENCE.md` API connections, token count, and reasoning help to describe provider catalog, exact vs estimate, and streaming usage.
4. Final review with `cargo fmt --check`, `cargo clippy` (if configured), and `cargo test` plus targeted provider tests.

---

## 7. Test plan (concrete cases)

### Per-profile fixture test (table-driven)

For each fixture directory `tests/fixtures/providers/<profile>/`:

- `chat_request.json` (or native protocol request): expected body after reasoning/count/usage transforms for:
  - effort unset (`auto`) → no control field;
  - effort a model-supported level → exact wire shape;
  - effort `off`/`none` when model declares it → exact off shape OR rejection/omission according to profile constraints;
  - user `extra_body` override precedence.
- `stream_reasoning.sse`: expected ordered `Piece::Reason`/`Piece::Text` sequence; exact field extraction; duplicate field case.
- `stream_usage.sse` (or NDJSON): expected merged `Usage` and `accounted_total`.
- `full_response.json`: text, full reasoning, error envelope.
- `count_request.json` + `count_response.json` if profile has a preflight dialect; otherwise assert `CountRequest::None`.

### Unit/integration regressions

- Non-stream reasoning emitted with `extract_think = false` (bug fix).
- `<think>` splitting remains gated by preset; provider-reported reasoning always surfaces.
- Mistral `content: [{type:"thinking", thinking:[{type:"text", text:...}]}]` parses and text parts in same delta keep order.
- Anthropic split usage merge: input/cache from `message_start`, output/thinking from `message_delta`; only one final `Usage` event.
- xAI usage: prompt 1269, completion 70, reasoning 137, total 1476 → `accounted_total() == 1476` (not 1339, not 1613).
- OpenAI/Gemini/DeepSeek usage: reasoning subset of completion, total not double counted.
- Missing usage (Chutes/Featherless stream/BeaverNet upstream) → exact false, estimate retained, no fabricated count.
- `stream_options` policy: AutoInclude sends it, AlwaysOn omits it (OpenRouter), Never omits it (Cohere compat), OptionalWithRetry retries once only before any stream data.
- Token actor cache invalidation when messages change but concatenated text stays same (structured payload hash).
- Catalog invariant tests:
  - all ids unique, all labels/base URLs non-empty, docs URLs valid `https://`;
  - hosted A/B count ≥ 40 (expected 41);
  - total ≥ 52 (42 hosted + 10 local);
  - every profile has fixtures and count policy;
  - legacy kind ids still resolve via `provider("llamacpp")`, etc.
- UI model picker / connection picker tests: 50+ entries scroll, filter narrows, Enter picks, Esc cancels; changing profile resets URL only when untouched.

### Live harness (opt-in, no secrets committed)

For each profile: `POST` with one short user message (e.g., “Reply with the single word pong.”), `max_tokens` modest, stream false and stream true. Capture only structural observations: reasoning field names, usage JSON shape (keys/values), whether `stream_options` was accepted, whether count endpoint returned a number, error message category. Redact API keys and prompts/responses unless explicitly enabled. Gate release claims on recorded results.

---

## 8. Risks, decisions and open items

| Topic | Decision / risk | Mitigation |
| --- | --- | --- |
| Provider/model churn | Docs and model names change frequently (e.g., Gemini 3/4 levels, Claude adaptive vs legacy, xAI effort rules). | Store `verified_on` on every profile; central profile table; fixture + live probe workflow; never infer unsupported effort levels silently. |
| Wire field variability | Same provider may accept `reasoning` or `reasoning_content`, and streaming field names differ from non-stream. | Shared decoder accepts both strings; profile priority list; Mistral nested chunks; test fixtures per profile. |
| Usage arithmetic | Some providers exclude reasoning from completion in `total` (xAI), some include it; Gemini adds thoughts to total separately. | Profile arithmetic flag + always trust provider-reported `total_tokens`; never add reasoning blindly; unit tests for each family. |
| Missing/partial usage | Chutes/Featherless/BeaverNet/Cohere-compat streams may omit usage; Anthropic splits usage. | `UsageAccumulator`; `exact=false` on absence; estimate fallback; post-hoc lookup noted only where documented. |
| Preflight cost/rate limits | Cloud count endpoints add requests and may rate-limit or bill differently (Anthropic is free with RPM limits; others vary). | Cloud preflight opt-in default off; local auto-count only where route exists; cache/debounce/backoff; request only on prompt change. |
| Structured count correctness | Counting raw concatenated text mismatches structured chat templates. | `PromptPayload` carries messages; count requests mirror provider shapes; only mark exact when provider returns the count. |
| Auth complexity | Bedrock SigV4, Vertex OAuth token refresh, Azure API-key/Entra, Anthropic custom headers cannot all use current `authed()` Bearer helper. | `AuthKind` per profile; bearer/API-key first; SigV4/OAuth explicit follow-up; never put keys in URLs. |
| Reasoning replay | Some providers (Mistral, DeepSeek-with-tools, Z.ai preserved thinking) benefit from or require returning reasoning for tool loops. | Out of scope for this chat-only iteration; tarpi does not call tools. Keep stored reasoning separate; add profile-gated replay later if needed. |
| Upstream pass-through gateways | BeaverNet, CometAPI, HF, AI/ML API, Cloudflare can route to heterogeneous models with different fields. | Treat profile as transport; parse common reasoning fields; rely on model metadata/manual control; mark C/B and require live model probe for strong claims. |
| OpenRouter migration | Existing saved OpenRouter connections use `/v1/completions`; new profile uses Chat Completions. | Auto-migrate saved kind on load or first save; normalize URL; keep model/key; document behavior; tests for serialization. |
| Status count meaning | Provider `total_tokens` is the billed request total; hidden reasoning may not be replayed in the next prompt. | Document that the exact figure is the provider's reported request total (prompt + completion, including hidden reasoning where applicable), while preflight count is the source of truth for the next prompt when available. |

**Assumptions made (no user decision currently needed):** Chat-completions only (no tool calling); no reasoning replay in history; API keys entered manually per connection as today; CI has no network; priority is breadth of documented profiles with honest fallbacks over inventing local tokenizers for providers with no count API.

---

## 9. Definition of done

- [ ] `plan.md` research matrix covers **52 providers**: 42 hosted (including BeaverNet at `net.beaverai.org`) + 10 local, with primary official source links and status labels.
- [ ] Catalog `kind: "provider"` creates/edits connections for all profiles; legacy kinds still work; picker is searchable/scrollable with 50+ entries.
- [ ] Reasoning: request controls per profile dialect; response extraction for O1–O6; non-stream bug fixed; no duplicate trace; no signature leakage.
- [ ] Usage: `Usage` carries prompt/completion/total/reasoning/cached fields; partial stream usage merges; provider `total_tokens` respected; missing usage never marked exact; xAI/Gemini/Anthropic/Cohere arithmetic covered by tests.
- [ ] Preflight counting: payload-aware count contract; documented structured/text routes implemented for the providers in §4.4; local auto-count; cloud opt-in; token actor cache uses payload hash.
- [ ] Tests: catalog invariants (**≥ 40 hosted A/B, ≥ 50 total**), per-profile fixtures for all 52, UI tests, regression tests; `cargo fmt --check` and `cargo test` green.
- [ ] Docs updated: `README.md`, `docs/REFERENCE.md`, and a checked-in live-verification table or notes; no “supported” claim beyond what docs + live probes justify.

---

## 10. Implementation checklist

Status 2026-12-21: implementation is in place and verified with unit tests plus mock-backed live-harness scenarios, including an env-gated real-network provider probe harness with Markdown/JSON observation reports and offline self-test. Where the shipped design adapted the draft (per-profile catalog kinds instead of a `Connection.profile` field), the checked item records the shipped shape explicitly. Saved older connections now auto-migrate once to catalog/native replacements (`chat` by unique catalog URL, `openrouter` → `openrouter_chat`, `llamacpp` → `llamacpp_server`, `ollama` → `ollama_chat`) and persist `schema: 3`; only the two renamed generic completion kinds (**Generic text completion**, **Generic chat completion**) remain selectable alongside the 52-profile catalog. Two real-network probes (BeaverNet and NanoGPT Qwen4 models from the local user's configured setup) were run on 2026-12-21; other provider profiles still await supplied credentials. No keys or raw responses are recorded.

### Phase 0 — Foundation and bug fixes

- [x] Extend `Usage` with `total_tokens`, `reasoning_tokens`, `cached_tokens`, `cache_write_tokens`, `reasoning_outside_completion` and `accounted_total()` arithmetic.
- [x] Add `UsageAccumulator` and update the streaming loop to merge partial usage events before emitting `GenEvent::Usage`.
- [x] Fix non-streaming provider reasoning so it is emitted even when `extract_think` is false.
- [x] Extend OpenAI Chat reasoning extraction for `reasoning` / `reasoning_content` priority, Mistral nested thinking chunks, `reasoning_details` fallback and duplicate suppression.
- [x] Add catalog profile types (`Profile`, `Protocol`, `AuthKind`, reasoning/usage/count dialects, stream usage policy, confidence and docs metadata).
- [x] Keep existing `api.yaml` connections loading with a schema marker: each catalog profile is its own catalog `Provider` kind id (no `Connection.profile` field). Schema-less files auto-migrate known legacy `chat` URLs and legacy `openrouter` once to catalog profiles and persist `schema: 2`; schema-2 files keep deliberate generic/legacy choices.
- [x] Add regression tests for non-stream reasoning, Mistral chunks, duplicate reasoning fields, partial usage merge and xAI total arithmetic.

### Phase 1 — Catalog provider, OpenAI Chat adapter and picker

- [x] Implement the catalog `Provider` as one policy-driven `CatalogProvider` instantiated per profile (`kind` = profile id) instead of a single `kind: "provider"` record; legacy trait call sites keep working by kind lookup.
- [x] Add connection/profile-aware generation hooks for label, default URL, path, auth headers, stream usage expectations and model source.
- [x] Implement `AuthKind` first wave: Bearer, `x-api-key` + Anthropic headers, `api-key` header and Gemini `x-goog-api-key`.
- [x] Implement the policy-driven OpenAI Chat request builder around `OpenAi::body_with`, preserving `extra_body` precedence.
- [x] Implement reasoning request transforms for flat effort, reasoning object, thinking objects + effort, enable-thinking toggles, template kwargs and native Anthropic/Gemini/Cohere thinking controls.
- [x] Implement `stream_usage` policies: Include, AlwaysOn, Never and OptionalRetry (one pre-stream 400 retry only).
- [x] Implement the profile-aware stream decoder returning ordered pieces, usage deltas, done and error events.
- [x] Implement non-stream text + reasoning parsing for OpenAI-compatible and native profiles.
- [x] Add request, reasoning-stream, usage-stream, full-response, auth, retry and error fixtures for the provider families.
- [x] Replace the fixed `PickKind` modal with a full-screen, searchable, scrollable provider catalog picker (laid out like the model picker) rendered as a `/formatting`-style grouped plain list: category headers + blank spacers between groups (no inline `[category]` tags), always-visible `Filter:` line with match count, a **Generic endpoints** group with only **Generic text completion** and **Generic chat completion**, and provider-specific legacy kinds removed from the picker. Scrolling keeps group headings visible and supports the mouse wheel.
- [x] Add catalog connection selection/creation in `/api` with defaults reset on a fresh connection; choosing a profile creates a connection with its catalog default URL and parameters.
- [x] Add the model-aware **Reasoning effort** selector backed by profile/metadata levels and manual custom entry.
- [x] Add the cloud **Count tokens before reply** opt-in row and keep local count toggle behavior.
- [x] Add the `openrouter_chat` catalog profile and auto-migrate old `kind: openrouter` connections to it (normalized base + model/key/params preserved), plus `chat` URLs matching unique catalog profiles (`beavernet`, `nanogpt`, ...), `llamacpp` → `llamacpp_server`, and `ollama` → `ollama_chat` (schema 3, saved back; legacy `n_predict`/`num_predict`/`repeat_penalty` params mapped). Changed BeaverNet to flat `reasoning_effort` after live Qwen4 probes accepted it; generic text/chat completion remain selectable and hidden legacy adapters only resolve old configs/tests.
- [x] Add catalog invariant tests for unique ids, docs URLs, counts and policy completeness.
- [x] Verify all legacy kinds (`llamacpp`, `openai`, `chat`, `openrouter`, `ollama`) still create, load and generate (unit + live-harness scenarios), including schema-2 deliberate legacy fixtures and a live-harness auto-migration scenario for old schema-less `api.yaml`.

### Phase 2 — Native adapters and hosted coverage

- [x] Implement the Anthropic Messages adapter: request builder, auth headers, adaptive/disabled/legacy thinking controls, SSE thinking/text handling, usage merge and `/v1/messages/count_tokens`.
- [x] Implement the Gemini native adapter: `generateContent` request, `x-goog-api-key`, `thinkingConfig`, thought-flagged parts, `usageMetadata` and `:countTokens`.
- [x] Implement the Cohere v2 adapter: `thinking` controls, `/v2/chat` SSE thinking/text events, `message-end` usage and `/v1/tokenize`.
- [x] Add Azure AI Foundry profile (api-key header, no preflight count on v1 compat, correct OpenAI model constraints).
- [x] Add Amazon Bedrock profile (OpenAI-compatible chat with bearer; native `CountTokens` recorded as auth-gated follow-up, usage-only).
- [x] Add Google Vertex AI profile (OpenAI-compatible chat with bearer; native `countTokens` remains gated by Google OAuth support, usage-only).
- [x] Add Databricks profile (workspace `/serving-endpoints`, model-specific effort, usage fields, include-usage streaming).
- [x] Complete and register the remaining hosted profiles so all 42 hosted rows exist, including BeaverNet pass-through policy.
- [x] Add model-list parsers for per-model reasoning metadata where available: OpenRouter, Requesty (live shape adds `supports_reasoning`), Venice, Hugging Face router, Vercel AI Gateway, LM Studio `/api/v1/models` (fixed to live shape: `models[].key`/`display_name`/`max_context_length` and nested `capabilities.reasoning.allowed_options`), and Ollama `/api/show` `thinking.values`/`thinking.default`; selector levels are now strictly API-provided (removed Qwen/family hardcoded guesses), and manually typed levels survive when an API exposes no level list.
- [x] Revisit all 52 provider model-list docs (2026-12-21): added xAI `capabilities.reasoning_effort`, Anthropic `capabilities.effort`/`thinking`, DeepSeek `/models` `effort.supported_levels`, Volcengine `/api/v3/models` `effort.supported_levels`, and Z.ai `/models` + `/api/v1/models` `supported_reasoning_levels` enrichment; corrected Cohere `models[]` parsing + `?page_size=1000`, Together top-level array parsing, Featherless `?all=true`, Nebius `?verbose=true`, CometAPI `/api/models`, Cloudflare `/models/search?format=openrouter`, and DeepInfra/Novita/Baidu/Chutes/NVIDIA/Gemini/Moonshot capability metadata; providers without API-provided levels remain manual-entry only (documented in `docs/LIVE_PROBES.md`).
- [x] Implement strict-subset parameter sanitation (Perplexity drops unsupported advanced sampler fields; DeepSeek omits sampling controls in thinking mode; `extra_body` remains explicit opt-in last).
- [x] Add native adapter fixtures: Anthropic split usage, Gemini thought summaries/levels, Cohere thinking blocks, error envelopes and count requests.
- [x] Enforce invariant: **at least 40 hosted A/B profiles** (41 present; BeaverNet C excluded) and all 42 hosted rows present.

### Phase 3 — Local profiles, structured counting and UX polish

- [x] Add the 10 local profiles: Ollama chat-compat, llama.cpp server, vLLM, SGLang, LM Studio, KoboldCpp, TabbyAPI, LocalAI, MLX-LM and Docker Model Runner.
- [x] Update the legacy Ollama kind to parse `thinking` on `/api/generate` (stream and full), map canonical reasoning effort to `think`, fetch `/api/show` thinking levels into model-picker entries, preserve `prompt_eval_cached_count`, and keep existing usage counts.
- [x] Add request/response fixtures for local engines with their documented parser, field and usage differences.
- [x] Add `PromptPayload` carrying text + structured messages to the token actor and hash it for cache identity.
- [x] Replace the raw-text-only tokenize contract with profile count requests for documented text and structured-message routes.
- [x] Implement structured preflight count for SGLang messages, TabbyAPI message encoding, MLX-LM `server_v2`, OpenAI Responses input-shape count, Anthropic, Gemini, Kimi, Mistral and Together; Vertex/Bedrock native counts remain auth-gated usage-only as documented above.
- [x] Auto-enable preflight counting for local servers with a route; keep cloud counting opt-in by default.
- [x] Preserve token actor Prompt-lane scheduling, cache size, 20 s retry backoff, debounce and no counting during generation.
- [x] Ensure missing, partial or unsupported usage never marks the count exact; only provider usage or a successful count response sets `exact = true`.
- [x] Add UI tests for 50+ catalog entries, grouped headers/spacers without inline tags, always-visible filter, filtering, scrolling, Enter/Esc/click selection, and opt-out count defaults; model-picker behavior is unchanged and covered by existing tests.
- [x] Enforce final invariants: **at least 40 hosted A/B profiles** (41), **at least 50 total profiles** (52) and **at least 10 local profiles** (10).
- [x] Verify `cargo test`, provider fixture tests, `cargo fmt --check` and `cargo clippy` (clippy finishes with pre-existing warnings only; no warnings in changed files).

### Phase 4 — Live verification, documentation and release gate

- [x] Extend `tools/live-harness` (mock, fixture, scenarios) with new catalog checks/scenarios: xAI reasoning/usage arithmetic, Anthropic split usage + count_tokens, Gemini native stream + countTokens, Cohere native stream + tokenize, Hugging Face stream_options retry, local llama.cpp server auto-count, Ollama `/api/show` enrichment, and the `/api` provider picker (filter/cancel/select/save).
- [x] Implement the env-gated live provider probe harness in `tools/live-harness/src/provider_probe.rs` (`provider_probe` scenario plus `provider_probe_selftest`): per-profile `TARPI_LIVE_KEY_<ID>` / `TARPI_LIVE_MODEL_<ID>` / `TARPI_LIVE_URL_<ID>` / `TARPI_LIVE_EFFORT_<ID>` gates, required model failover list, generation + baselining after reasoning rejection, OptionalRetry `stream_options` retry, and Markdown + JSON observation reports recording HTTP status, accepted/rejected reasoning fields, trace field names, usage key paths, stream-usage placement and preflight count responses. Reports redact keys and never include raw responses or token ids.
- [ ] Run the env-gated real-network probes for all providers with available credentials; never commit keys, raw secrets or private responses. **Partially run (2026-12-21)**: BeaverNet (`beavernet`) and NanoGPT (`nanogpt`) Qwen4 models were probed live through the local configured setup — both accepted flat `reasoning_effort`, returned reasoning traces (`reasoning`/`reasoning_content` for Beaver; `reasoning` for Nano) and usage keys; plain model-list calls exposed no effort ladder; hardcoded Qwen/family level guesses were removed so selectors rely only on API metadata (manual entry when absent). Follow-up live verification found NanoGPT publishes its allowed `reasoning_efforts` only on `/v1/models?detailed=true` (plain `/models` has only `id/object/created/owned_by`); tarpi now requests the detailed list. Other profiles remain pending credentials.
- [x] Check in the observation report format, a mock-backed verification table and the two real BeaverNet/NanoGPT live rows (date, profile id, model, observations, confidence) in `docs/LIVE_PROBES.md`, explicitly labeling mock vs live rows; other profiles remain marked by catalog confidence until live-run.
- [x] Update `README.md` (backends table, catalog overview, token counting behavior) for the provider catalog, reasoning controls, exact vs estimate counts and cloud opt-in.
- [x] Update `docs/REFERENCE.md` for the provider catalog, `/api` picker, reasoning effort semantics, usage arithmetic, preflight count routes and OpenRouter choice.
- [x] Run the full verification loop: formatting, lint/static checks, unit/fixture tests, UI tests, catalog invariant tests and live-harness scenarios.
- [x] Review the final diff against the Definition of Done in §9 and confirm no provider is claimed supported beyond its docs/fixtures; credentialed live-probe claims remain explicitly deferred.

### Verification log (2026-12-21, mock-backed plus two local live API probes)

- `cargo test --workspace --quiet`: 1031 tarpi unit tests passed (including catalog fixtures, full provider model-list metadata audit fixtures, Ollama `/api/show` enrichment, schema migration and catalog invariants) + 21 live-harness tests passed (including provider-probe env gating, stream observation, report redaction and mock catalog probes); 0 failed.
- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets`: pass (pre-existing warnings only; changed/new files clean).
- `target/release/live-harness --no-build --jobs 12`: **121 scenarios passed, 0 failed (1384 checks)** including full-screen grouped picker (Generic endpoints only, no legacy tags/rows, End/Home heading visibility, locked catalog Address), `api_legacy_migration` (chat/openrouter/llama.cpp/ollama), `provider_probe`, `provider_probe_selftest`, Ollama `/api/show` and internal legacy harness backend fixtures.
- Focused catalog/probe run: `backend_catalog_xai backend_catalog_anthropic backend_catalog_gemini backend_catalog_cohere backend_catalog_retry backend_catalog_local api_provider_picker provider_probe provider_probe_selftest backend_ollama`: **10 scenarios passed, 0 failed (81 checks)**, including the env-gated probe skip without credentials and the 5-profile mock self-test.
