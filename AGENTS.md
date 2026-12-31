# AGENTS.md — tarpi repository guide

Read `PLUGIN_PLAN.md` and `docs/plugins/AGENTS.md` before changing plugin surfaces.

## Architecture

- Host binary: `src/` (TUI, operations, hooks, sync engine, plugin session/UI, provider
  adapters). Provider-neutral sync primitives: `crates/tarpi-sync-core`.
- Workspace crates: `crates/tarpi-plugin-protocol` (wire types/catalogs/generated docs),
  `crates/tarpi-plugin` (SDK, `export!`, widgets), `crates/tarpi-plugin-host`
  (registry/installer/loader/runtime/worker pool), `crates/tarpi-sync-core`.
- Plugin tools/tests: `tests/fixtures/fixture-plugin`; examples and starter template:
  `examples/plugins/`; E2E script: `tests/plugin_e2e.sh`; benchmark: `scripts/plugin_bench.sh`.
- Docs: `docs/plugins/` plus generated `docs/plugins/reference/` (never hand-edit;
  regenerate with `cargo run -p tarpi-plugin-protocol --example gen_docs`).

## Non-negotiable invariants

- Plugins are native trusted code; no permissions/sandbox. Do not add capability prompts.
- `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, persisted master switch, and per-plugin
  flags must guarantee zero plugin load/open/init/callback. `serve` remains built-in and
  works with `--disable-plugins`.
- `/plugins`, management CLI, gates, and loader are host-only and unhookable. A plugin
  consuming all input must not affect `/plugins`.
- Plugin directory is under the local config root (`$XDG_CONFIG_HOME/tarpi/plugins`),
  never the shared connect root; no sync of binaries/registry.
- Preserve `embeddings.yaml`, `api.yaml`, `sync.git`, `remote/git*`, and server sync
  compatibility. `Api` is the only built-in embedding runtime; core has no production
  built-in tools; moved code belongs in independent plugin repos.
- No unload/hot-reload; faults quarantine. Keep ABI/JSON changes additive and regenerate
  references.

## Workflow

1. Read relevant `docs/plugins/*.md` and use fixture plugin for new surfaces.
2. Implement + add tests in the same phase; run `cargo test --workspace` and E2E script.
3. Regenerate references after protocol catalog changes; run drift test.
4. Update docs and `PLUGIN_PLAN.md` checkboxes only with evidence.
5. Keep template/example plugins compiling; pin SDK tag in plugin repos.
