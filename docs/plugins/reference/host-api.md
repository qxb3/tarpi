# Host API reference

Generated for SDK `plugin-sdk-v1.0.0`. Do not edit by hand.

## Plugin -> host (`Api::host_call` / `Api::call`)

| Method | Lane | Purpose |
| --- | --- | --- |
| `read` | UI | Read a snapshot domain (`app`, `chat`, `character`, `composer`, `config`, `tools`, `plugins`); optional dotted `path`. |
| `operation.queue` / `operation.invoke` | UI | Queue one registered operation; returns `request_id`; completion arrives as event `operation.complete`. |
| `operation.batch` | UI | Queue ordered operations (max 256); stops at first failure; completion event `operation.batch.complete`. |
| `event.emit` | UI | Publish a fire-and-forget event on the plugin bus. |
| `settings.get` / `settings.set` | UI | Read/write host-managed plugin settings validated against the declared schema. |
| `ui.redraw`, `ui.status`, `ui.set_input`, `ui.effect`, `ui.open_screen`, `ui.close_screen`, `ui.open_modal`, `ui.close_modal`, `ui.set_mouse` | UI | Queue UI effects; unavailable in headless mode (`unavailable`). |
| `service.call` | UI or worker | Queue a named cross-plugin service call; completion arrives as event `service.complete`. |
| `log` | any | Append a diagnostic line to the bounded ring and rotating log file. |
| `worker.cancelled` | worker | Query cancellation/abandonment for a worker token. |

## Host -> plugin dispatch opcodes

`init=1`, `hook=2`, `command=3`, `input=4`, `key_action=5`, `surface=6`, `worker=7`, `event=8`, `tick=9`, `deactivate=10`, `activate=11`, `shutdown=12`, `service=13`, `cli=14`, `settings_changed=15`. Payloads are JSON; responses are JSON; non-zero status carries a `PluginError` JSON body.

## Worker ops

Tool: `tool.start`, `tool.resume`, `tool.cancel`. Embedding: `embedding.validate`, `embedding.resolve`, `embedding.embed`. Generation backend: `generation.probe`, `generation.list_models`, `generation.stream_open`, `generation.stream_next`, `generation.stream_cancel`, `generation.stream_close`, `generation.count_tokens`. Sync provider: `sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`, `sync.set_scope`, `sync.status`, `sync.close`. Sync category: `sync.category.clean`, `sync.category.merge`. Services: `service.call`. CLI: `cli.invoke`. Custom operations: `operation.call`.
