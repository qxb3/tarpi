# Generation backends and prompt hooks

## Base and connections

The base build ships HTTP API connection providers plus a `plugin` connection kind.
Plugins can register a `GenerationBackend` with a declarative settings schema (including
secret fields). In `api.yaml`, choose `kind: plugin`, supply `backend: <id>` and the
submitted settings. The `/api` editor renders fields from the schema; secret fields are
scrubbed on sync like API keys, and unavailable/disabled backends fail clearly rather
than silently falling back. Existing HTTP backends are unchanged.

## Backend worker ops

`generation.probe` (custom settings validation), `generation.list_models`,
`generation.stream_open -> token`, pull-based `generation.stream_next` returning
`GenEvent` batches and `finished`, `generation.stream_cancel`, `generation.stream_close`,
and optional `generation.count_tokens`. Events include text, reasoning, tool calls,
usage, finish, and error. Host deadlines/heartbeats/cancellation apply; poll overhead is
bounded by batch size.

## Prompt and generation hooks

- Prompt: `prompt.build.before`, section filters (`prompt.section.system`, persona,
  world_info, examples, chat_history, tools, post_history), `prompt.lore.select`,
  `prompt.history.select`, `prompt.format`, `prompt.final`. Preview and request share the
  same assembled result.
- Generation: `generation.before` (intent), `generation.request.before/after`,
  `generation.stream.chunk`, `generation.stream.reasoning`, `generation.stream.end`,
  `generation.response.before_finish`, `generation.finish`, `generation.complete`,
  `generation.error`, `generation.cancelled`, `generation.stop`, `generation.retry`.
- Synthetic delivery: `generation.deliver` pushes a streamed reply bound to the active
  job token; stale tokens are rejected.
- Stream/reasoning filters apply before display throttle, leak guards, tool processing,
  and persistence so what is shown and saved matches.
- Knowledge hooks cover lorebooks, memory/embeddings, summaries, personas, system
  prompts, presets, regex scripts, formatting, and API connections.

## Example

See `examples/plugins/generation-backend` for a minimal registered backend fixture.
