# Operations

Every built-in user-visible mutation/read is exposed through the universal operation
registry. The generated catalog is [reference/operations.md](reference/operations.md).

## Contract

- Input is a JSON object; schemas are derived from the operation catalog and validated
  before execution.
- `operation.<name>.before` runs first: plugins may observe, rewrite the input, cancel,
  or return `handled` (short-circuit). `operation.<name>.after` may observe or replace
  the result. Wildcard registrations such as `operation.*.before` are supported.
- Plugins invoke operations via `api.queue_operation(name, input)` or
  `api.queue_batch(list)` (maximum 256). Calls return a request id immediately; completion
  arrives as `operation.complete` or `operation.batch.complete` events. Reads are not
  automatically replayed; do not assume rollback on batch failure.
- Batches execute in order and stop at the first failure; results up to failure are kept.
- Plugin-registered operations are additive and cannot replace built-in names.

Operation categories cover app/navigation, chat/open/save, messages, swipes/branches,
composer/drafts, settings/config, characters/personas/presets/lore, embeddings, sync,
plugins/registry, tools, and generation. Each entry in the generated reference declares
its domain, whether it mutates state, and whether it opens a screen/modal.
