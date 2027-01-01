# AGENTS.md — tarpi repository guide

Read `docs/plugins/AGENTS.md` and the relevant `docs/plugins/*.md` before changing plugin surfaces.

## Architecture

- Host binary: `src/` (TUI, operations, hooks, sync engine, plugin session/UI, provider
  adapters). Provider-neutral sync primitives: `crates/tarpi-sync-core`.
- Workspace crates: `crates/tarpi-plugin-protocol` (wire types/catalogs/generated docs),
  `crates/tarpi-plugin` (SDK, `export!`, widgets), `crates/tarpi-plugin-host`
  (registry/installer/loader/runtime/worker pool), `crates/tarpi-sync-core`.
- Plugin tools/tests: `tests/fixtures/fixture-plugin`; examples and starter template:
  `examples/plugins/`; E2E script: `tests/plugin_e2e.sh`; benchmark: `scripts/plugin_bench.sh`.
- Prebuilt distribution: `crates/tarpi-plugin-host/src/prebuilt.rs` (host target
  detection, release metadata lookup, streaming download/hash, strict `.tar.gz`
  extraction, offline archive install), `crates/tarpi-plugin-protocol` metadata types,
  `src/plugins/cli.rs`/`screen.rs` origin/target surfaces, `scripts/prebuilt.py` in
  `../tarpi-plugins`, and `docs/plugins/{AUTHORING,LIFECYCLE,CLI,TRUST,TESTING}.md`.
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
- Distribution invariants: default `plugin add <repo>` is a source build; only
  `--prebuilt` opts into prebuilt release/offline archive install; no `--source` and no
  auto fallback. Prebuilt installs never invoke cargo/rustc, validate target/source
  commit/size/SHA-256/manifest/build/descriptor/assets, strictly extract archives, and
  commit through atomic registry/rollback. Prebuilt binaries, archives, caches, and
  registry stay local and never sync; disabled gates guarantee zero load/fetch/init.
  Release tags are `v<version>` (single) and `<member-dir>-v<version>` (grouped), with
  one combined `prebuilt.json` per release. Registry schema is version 2 with additive
  `prebuilt` origin metadata. Host target detection is compile-time (`build.rs`),
  `TARPI_TARGET_TRIPLE` is only a test/debug seam.
- Required checks for plugin/distribution changes: `cargo test --workspace --locked`,
  `tests/plugin_e2e.sh`, `cargo test --manifest-path examples/plugins/Cargo.toml`,
  plugin repo tests, generated reference drift test, `scripts/plugin_bench.sh --check`,
  binary size <= 40 MiB, and `python3 tools/async_audit.py`.

## Workflow

1. Read relevant `docs/plugins/*.md` and use fixture plugin for new surfaces.
2. Implement + add tests in the same phase; run `cargo test --workspace` and E2E script.
3. Regenerate references after protocol catalog changes; run drift test.
4. Update docs only with evidence.
5. Keep template/example plugins compiling; pin SDK tag in plugin repos.
