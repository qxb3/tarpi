# Cookbook

- **Overlay sprite** (`examples/plugins/sprite-overlay`): register a layer anchored to
  `Composer`, render cells in `surface`, return hit regions.
- **Prompt filter** (`examples/plugins/prompt-filter`): register `prompt.final`; return
  `HookOutcome::Changed` with updated prompt.
- **Custom screen** (`examples/plugins/custom-screen`): register a screen id, open with
  `api.host_call("ui.open_screen", json!({"screen": "my_screen"}))`, handle
  `surface` `render`/`event`.
- **Tool + command** (`examples/plugins/tool-command`): register a tool descriptor and
  `tool.start` worker op returning `{step: "done", content, is_error}`; register a slash
  command.
- **Embedding provider** (`examples/plugins/embedding-provider`): register
  `EmbeddingProviderRegistration` and implement `embedding.validate/resolve/embed`.
  Keep model handle caching inside worker state; host owns vector cache keys.
- **Sync provider** (`examples/plugins/sync-provider`): register provider id and implement
  `sync.prepare/open/head/fetch/commit/status/close`; use `tarpi sync --status`.
- **Plugin sync category** (`examples/plugins/sync-category`): register a category under
  `plugins/data/<id>/sync/<category>/`; optionally implement `sync.category.clean/merge`.
- **Generation backend** (`examples/plugins/generation-backend`): register backend id,
  return model lists and pull-based stream events; configure `kind: plugin` in `/api`.
- **CLI command** (`examples/plugins/cli-command`): register `CliCommandRegistration` and
  implement `cli.invoke` returning stdout/stderr/exit_code.

The starter template lives at `examples/plugins/starter-template`.
