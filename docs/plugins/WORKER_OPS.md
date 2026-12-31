# Worker operations

Worker ops move blocking/expensive work off the UI thread through a bounded worker pool
with per-plugin and per-lane limits, deadlines, cooperative cancellation, and abandonment
accounting.

## Calling convention

Host -> plugin `worker` callback receives `(op, payload)` and returns JSON. The payload
includes a `cancel_token`-addressable cooperative check; SDK exposes `api.cancelled()`.
Host deadlines produce timeout errors; timed-out invocations are abandoned and counted.
Repeated hangs/timeouts quarantine the plugin for that provider. Worker calls never run
on the UI thread; a worker that blocks cannot wedge rendering.

## Op families

- Tool: `tool.start`, `tool.resume`, `tool.cancel`.
- Embedding: `embedding.validate`, `embedding.resolve`, `embedding.embed`.
- Generation backend: `generation.probe`, `generation.list_models`,
  `generation.stream_open`, `generation.stream_next`, `generation.stream_cancel`,
  `generation.stream_close`, `generation.count_tokens`.
- Sync: `sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`,
  `sync.set_scope`, `sync.status`, `sync.close`, `sync.category.clean`,
  `sync.category.merge`.
- Services/CLI/custom: `service.call`, `cli.invoke`, `operation.call`.

Inputs/outputs are defined in `tarpi-plugin-protocol::WorkerRequest/WorkerResponse` and
the provider-specific request/response types. Errors use `PluginError`; non-retryable
failures return an error, transient provider failures may return `retryable` where the
contract allows. In-flight results for a plugin disabled/deactivated mid-call are
discarded. `serve`/server sync and available providers continue if a secondary provider
plugin is absent or disabled.
