# Live provider probes

The provider catalog's real-network probe is implemented in
`tools/live-harness/src/provider_probe.rs` as the env-gated `provider_probe`
scenario. It is intentionally off unless `TARPI_LIVE_PROBES` is set; without
credentials it skips cleanly. `provider_probe_selftest` exercises the same
HTTP probe and report code offline against the catalog mock servers and runs
in the normal live-harness suite.

## Running real probes

```sh
export TARPI_LIVE_PROBES=xai,anthropic        # or all / hosted / local
export TARPI_LIVE_KEY_XAI=... TARPI_LIVE_MODEL_XAI=grok-...
export TARPI_LIVE_KEY_ANTHROPIC=... TARPI_LIVE_MODEL_ANTHROPIC=claude-...
# Placeholder URLs (Azure, Databricks, Cloudflare) need an explicit base URL:
export TARPI_LIVE_URL_CLOUDFLARE=https://api.cloudflare.com/client/v4/accounts/<id>/ai
# Optional:
export TARPI_LIVE_EFFORT_XAI=low              # default "low"
export TARPI_LIVE_TIMEOUT_MS=60000
export TARPI_LIVE_REPORT=target/live-harness/provider-probe-report.md
cargo run -p live-harness --release -- --no-build provider_probe
```

Environment suffixes are the profile id uppercased with non-alphanumerics
replaced by `_`:

| Variable | Meaning |
| --- | --- |
| `TARPI_LIVE_PROBES` | Comma/space list of profile ids, `all`, `hosted` or `local`; unset/`off` skips. |
| `TARPI_LIVE_KEY_<ID>` | API key; required for hosted profiles, optional for local. |
| `TARPI_LIVE_MODEL_<ID>` | Model name sent in the probe; required for every profile. |
| `TARPI_LIVE_URL_<ID>` | Base URL override; needed when the catalog URL has a `YOUR_` placeholder or to target a local server. |
| `TARPI_LIVE_EFFORT_<ID>` | Reasoning effort value to probe (default `low`). |
| `TARPI_LIVE_TIMEOUT_MS` | Per-request timeout in ms (default `60000`). |
| `TARPI_LIVE_REPORT` | Report base path (default `target/live-harness/provider-probe-report.md`). |

Each runnable profile sends one tiny streaming prompt (with its catalog
reasoning dialect mapped to the provider's field). If the provider rejects
the reasoning fields with HTTP 400/422, the probe retries without them so the
report records `rejected` alongside baseline trace/usage observations.
Optional-retry stream-usage profiles retry once without `stream_options` on a
400. If the profile has a documented preflight count route, the probe sends a
small count request and records its status/numeric count/key names.

## Report format

The scenario writes Markdown (`...md`) and JSON (`...json`) versions. Neither
contains API keys, prompts, raw provider responses or token ids; tests assert
key redaction. Columns:

| Column | Meaning |
| --- | --- |
| Profile | Catalog profile id. |
| Model | Model name requested by the user's env. |
| Status | `ok`, `error` or `skipped`. |
| HTTP | Final generation HTTP status. |
| Reasoning fields (attempt) | Request field/value pairs sent for reasoning and `accepted` / `rejected` / `failed_http` / `not_tested`. |
| Trace field | Observed reasoning-trace field names (`reasoning_content`, `reasoning`, `delta.thinking`, `parts[].thought`, `delta.message.content.thinking`, ...), or `none`. |
| Usage keys | Flattened key paths observed under the usage object(s). |
| Stream usage placement | Where usage appeared (`usage-only-chunk(empty choices)`, `final-chunk`, `message_start.message.usage`, `message_delta.usage`, `message-end.delta.usage`, `chunk.usageMetadata`, ...). |
| Count response | `not supported`, count value with HTTP/keys, or an error status. |

## Checked-in verification notes

### Mock-backed self-test (not live provider verification)

Date 2026-12-21. Command:

```sh
cargo run -p live-harness --release -- --no-build provider_probe_selftest
```

Mock catalog servers only (`catalog-openai`, `catalog-anthropic`,
`catalog-gemini`, `catalog-cohere`); models are mock names. These rows verify
the probe harness and report format, not any real provider service.

| Date | Profile | Model | Status | Reasoning fields | Trace field | Usage keys | Placement | Count response | Confidence / notes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-21 | `xai` | `mock-grok` | ok | `reasoning_effort="high"` accepted | `reasoning` | completion_tokens, prompt_tokens, total_tokens | usage-only-chunk(empty choices) | not supported | mock self-test |
| 2026-12-21 | `openai_cloud` | `mock-gpt` | ok | `reasoning_effort="high"` rejected (HTTP 400), baseline retried | none | completion_tokens, prompt_tokens, total_tokens | usage-only-chunk(empty choices) | 123 tokens (`/v1/responses/input_tokens`) | mock self-test of rejected-reasoning path |
| 2026-12-21 | `anthropic` | `mock-claude` | ok | `thinking.type="adaptive"`, `output_config.effort="high"` accepted | `delta.thinking` | cache_creation_input_tokens, cache_read_input_tokens, input_tokens, output_tokens, output_tokens_details.thinking_tokens | message_delta.usage, message_start.message.usage | 321 tokens (`/v1/messages/count_tokens`) | mock self-test |
| 2026-12-21 | `gemini` | `gemini-test` | ok | `generationConfig.thinkingConfig.thinkingLevel="high"` accepted | `parts[].thought` | candidatesTokenCount, promptTokenCount, thoughtsTokenCount, totalTokenCount | chunk.usageMetadata | 222 tokens (`:countTokens`) | mock self-test |
| 2026-12-21 | `cohere` | `mock-command` | ok | `thinking.type="enabled"` accepted | `delta.message.content.thinking` | cached_tokens, tokens.input_tokens, tokens.output_tokens | message-end.delta.usage | 5 tokens (`/v1/tokenize`) | mock self-test |

### Real-network live verification table

Two real-network rows were checked on 2026-12-21 using the local user's
configured BeaverNet and NanoGPT credentials (keys and raw responses not
recorded). Other catalog profiles still await credentialed runs; do not mark
them verified live without one.

| Date | Profile | Model | Status | Reasoning fields | Trace field | Usage keys | Placement | Count response | Confidence / notes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-21 | `beavernet` | `iamroot/vllm8002-vision/Qwen4-35B-A3B-Heavy-Deckard` | ok (HTTP 200) | `reasoning_effort=low/high` accepted (content+reasoning); `reasoning_effort=none` accepted (content only) | `reasoning` + `reasoning_content` when thinking; none with `none` | prompt_tokens, completion_tokens, total_tokens, completion_tokens_details.reasoning_tokens, prompt_tokens_details.cached_tokens/created_cache_tokens | usage-only chunk (empty choices) | not supported | live request + `/v1/models` check; model list has no reasoning metadata (capabilities only) |
| 2026-12-21 | `nanogpt` | `dealignai/qwen4-35b-a3b-abliterated` | ok (HTTP 200) | `reasoning_effort=low/high` accepted (content+reasoning); `off`/`none` accepted (content only) | `reasoning` when enabled; none when disabled | prompt_tokens, completion_tokens, total_tokens, input_tokens, output_tokens, reasoning_tokens, cached/cache_creation_input_tokens, cost, currency, citation_tokens, search_queries, details.* | final chunk | not supported | live request + `/v1/models` check; model list exposes only id/object/created/owned_by (no reasoning metadata) |

Model-list checks on the same local setup also showed: a legacy Refuseless
`chat` connection advertises `reasoning_efforts` (`low/medium/high/xhigh/max`),
which tarpi parses into the selector; legacy OpenRouter's model entry has
`supported_parameters` naming `reasoning` and `reasoning: {mandatory:false}`
but no effort ladder; SandBase and NanoGPT custom `chat` model lists expose no
reasoning metadata. All hardcoded model-family level guesses (including the
temporary Qwen3/4/QwQ fallback) were removed: the selector now shows only the
allowed levels returned by the API's model-list metadata, keeping a manually
typed level when the API exposes no list.

### Model-list reasoning-level live verification (2026-12-21)

Live `GET` responses from the public model-list endpoints were compared with
the parser field shapes (and the official LM Studio response documented in
its REST API docs, since no local LM Studio server was running):

| Provider | Live field shape | Sample model -> parsed levels |
| --- | --- | --- |
| OpenRouter | `reasoning.supported_efforts`, `supported_parameters` | `prime-intellect/intellect-4` -> `max, high, low` |
| Requesty | top-level `supports_reasoning`, `reasoning.supported_efforts` | `vertex/gemini-helium` -> `min, low, medium, high, xhigh` |
| Venice | `model_spec.capabilities.supportsReasoning`, `reasoningEffortOptions` | `gemini-4-carbon` -> `low, medium, high` |
| Vercel AI Gateway | `reasoning_options` with `{type:"effort", values:[...]}` | `alibaba/qwen-3-32b` -> `none, low, medium, high` |
| Hugging Face router | `reasoning.supported_efforts` | `Qwen/Qwen4-35B-A3B` -> `xhigh, high, low, none` |
| LM Studio | `models[].key` / `display_name` / `max_context_length`, reasoning under `capabilities.reasoning.allowed_options` | fixed parser (previously expected `id` and top-level `reasoning`) |
| Refuseless (local setup, generic chat) | top-level `reasoning_efforts` / `reasoning_default` | live model `glm-5.3-flash-abliterated` -> `low, medium, high, xhigh, max` |
| NanoGPT (`?detailed=true`) | top-level `reasoning_efforts` + `reasoning.supported_efforts` + `capabilities.reasoning` | `dealignai/qwen4-35b-a3b-abliterated` -> `none, low, medium, high, max` (plain `/models` omits all of this; tarpi now requests `?detailed=true`) |

The live payloads also confirmed that BeaverNet, SandBase and OpenRouter's
selected `nvidia/nemotron-3.5-super-vl:free` entry expose no allowed-level
list, so those connections offer no guessed ladder (manual entry only). The
NanoGPT fetch bug was fixed: `/api/v1/models` without `?detailed=true` returns
only `id/object/created/owned_by`, while `?detailed=true` includes the exact
allowed `reasoning_efforts` list parsed by tarpi. Live-shape unit fixtures
were added for these exact shapes.

### Full provider model-list docs audit (2026-12-21)

Every catalog profile's official model-list/API documentation was revisited
for query parameters, endpoint paths and reasoning-level metadata. Selector
levels still come **only** from API-provided values; a capability boolean or
tag without an allowed list leaves the selector on manual entry.

Additional allowed-level fetches found and fixed (unit fixtures added):

| Provider | Documented model-list endpoint and field | Fix |
| --- | --- | --- |
| xAI | `GET /v1/models` → `capabilities.reasoning_effort` array (plus `default_reasoning_effort`) | Parse the array; empty array means no effort control |
| Anthropic | `GET /v1/models` → `capabilities.effort.{low,medium,high,max,xhigh}.supported`, `capabilities.thinking.supported`, `max_input_tokens`, `max_tokens` | Parse supported levels only, in low→max order; parse context/output limits; preserve thinking-capable models without effort levels |
| DeepSeek | `GET /models` → `effort.supported_levels` (`low/high/max`) and `context_window`/`max_output_tokens` | Correct path from `/v1/models` to `/models`; parse `effort.supported_levels` |
| Volcengine Ark | `GET /api/v3/models` (base `/api/v3`) → `effort.supported_levels`, `features.thinking.type`, limits | Correct path from base-relative `/v1/models` (wrong `/api/v3/v1/models`) to `/models`; parse effort levels and thinking flag |
| Z.ai / GLM | `GET /api/paas/v4/models` lists ids; `GET /api/v1/models` carries Codex-style `models[].slug` + `supported_reasoning_levels[].effort` + `context_window` | Correct primary path to `/models`; add a second catalog fetch from the origin's `/api/v1/models` and merge by id |

Provider-specific model-list path/envelope/query fixes without an allowed-level
list (metadata is parsed where structured, no guesses invented):

| Provider | Documented shape / bug fixed |
| --- | --- |
| Cohere | `GET /v1/models` returns `{"models":[{"name", "context_length", "features"}]}` (not OpenAI `data[]`); request `?page_size=1000`; parse the real envelope and `features` tags |
| Together AI | `GET /v1/models` returns a top-level JSON array (not `{"data": ...}`); parser now accepts bare arrays |
| Featherless | Default `/v1/models` returns 50 trending models; documented `?all=true` returns the full active catalog |
| Nebius Token Factory | Documented `?verbose=true` returns RichModel fields (`context_length`, `supported_features`, limits) rather than basic entries |
| CometAPI | Public catalog is `GET /api/models` (base `/v1` stripped), not `/v1/models`; path corrected |
| Cloudflare Workers AI | OpenAI-compat `/ai/v1` has no `/models`; use documented `GET /accounts/{id}/ai/models/search?format=openrouter` -> origin-relative `/models/search?format=openrouter` |
| DeepInfra | `/v1/models` metadata is under `metadata.context_length`, `metadata.max_tokens`, `metadata.tags` (`reasoning`, `reasoning_effort`); parsed |
| Novita | `/openai/v1/models` exposes `features: ["reasoning"]`, `context_size`, `max_output_tokens`; no level list (prose descriptions are not parsed) |
| Baidu Qianfan / Chutes | `supported_features: ["reasoning"]`, `max_output_length`; parsed; no level list |
| NVIDIA NIM | Some entries carry `supports_thinking: true`, `context_window`; parsed; no level list |
| Moonshot / Gemini | `supports_reasoning` / `thinking` booleans; parsed; no level list |

Checked and confirmed no allowed-level list on the documented model-list API
(therefore manual entry only; no hardcoded levels): OpenAI (basic
`id/object/created/owned_by`), Mistral (`capabilities.reasoning` boolean),
Alibaba Model Studio (native Query models exposes `capabilities` including
`Reasoning` and token limits, not allowed effort levels), MiniMax, Tencent
TokenHub, Fireworks, Groq, Cerebras (`/public/v1/models` and auth `/v1/models`
expose `capabilities.reasoning` only), SambaNova, SiliconFlow, Hyperbolic,
Perplexity, AI/ML API (list exposes `info`/`tags`; per-model `info.docsJson` is
a linked OpenAPI document, not model-list metadata and would require N
requests), Azure OpenAI (`/openai/v1/models` basic), Amazon Bedrock
(`bedrock-runtime` documents that OpenAI `GET /models` is unavailable; only
`bedrock-mantle` lists), Vertex AI, Databricks (serving endpoints have no
model-list level metadata), BeaverNet, and the local profiles
(`llamacpp_server`, `vllm`, `sglang`, `koboldcpp`, `tabbyapi`, `localai`,
`mlxlm`, `dockermodelrunner` expose basic/id+context lists; Ollama `/api/show`
and LM Studio `/api/v1/models` were already implemented).
