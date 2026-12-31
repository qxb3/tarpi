# Host API

SDK helpers wrap `Api::host_call`/`read`/`settings_*`/`log`/`emit`/`queue_*` and lane
checks. The generated method table is [reference/host-api.md](reference/host-api.md).

## Reads and queued mutations

`read(domain, params)` returns a snapshot for domains `app`, `chat`, `character`,
`composer`, `config`, `tools`, and `plugins`. Reads are cheap snapshots; paths can select
subfields. Mutations go through operations and complete asynchronously via events.

- `api.queue_operation(name, input) -> request_id`
- `api.queue_batch(requests) -> batch_id`
- `api.emit(topic, payload)` for fire-and-forget plugin events
- `api.service_call(plugin_id, service, method, params) -> request_id`
- `api.log(level, message, fields)` writes to the bounded per-plugin ring and rotating
  log file (`plugins/cache/logs/plugin-<id>.log`)

Completion events are delivered to every plugin via the `event` callback:
`operation.complete`, `operation.batch.complete`, `service.complete`, plus custom topics.

## Lanes

UI-thread callbacks (`init`, `hook` for UI hooks, `command`, `key_action`, `input`,
`surface`, `event`, `tick`, `settings_changed`) may use all host methods except worker
cancellation. Worker callbacks (`worker`) may only call `read`, `log`, `service.call`,
and `worker.cancelled`; other calls return `wrong_thread`/`unavailable`. UI host methods
are unavailable in headless modes and return `unavailable`.
