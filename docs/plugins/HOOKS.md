# Hooks

Hooks are the extension points through which plugins observe and filter host behavior.
The complete generated list with kind, cancelability, and description is in
[reference/hooks.md](reference/hooks.md).

## Chain semantics

- A hook chain is precomputed per hook name in deterministic order: descending priority,
  then ascending plugin id, then registration order.
- `pass` continues unchanged; `changed`/`replace` replaces the payload for later plugins;
  `cancel` stops the chain with a reason; `handled` short-circuits with a result; `drop`
  drops the current action; `consume` is input-only.
- Notifications return immediately after observing; their return value is ignored.
- Recursion is capped at 64 nested hook waves. Exceeding it returns a cancel/error.
- A plugin callback that panics or returns malformed JSON is fault-quarantined; the chain
  falls back to the last valid payload and continues.
- Hooks must never block the UI: long work belongs in a worker op reported back via events.

## Families

- App/session: `app.start.*`, `app.ready`, `app.tick`, `app.quit.*`, `session.open.*`,
  `session.close.*`.
- Input/commands/actions: `input.*`, `command.before/after`, `composer.*`, `action.*`.
- Chat/data: `chat.*`, `message.*`, `character.*`, `lore.*`, `persona.*`, `system.*`,
  `formatting.*`, `preset.*`, `regex.*`, `config.*`, `connection.*`, `store.*`, `save.*`.
- Prompt/generation: `prompt.*`, `generation.*`.
- Providers/tools: `tool.*`, `embedding.*`, `sync.*`.
- Modes: `serve.request.*`, `connect.*`, `import_st.*`.
- Management ops: `operation.<name>.before/after` (plus wildcard registration).
- UI: `chat.render.before`, `surface.render.before`, `surface.open/close.*`, `theme.*`.

`/plugins`, plugin management, the loader, and safety gates are exempt from all hooks.
