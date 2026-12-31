# Plugin development agent playbook

This is the canonical playbook for agents working on tarpi plugins.

## Hard rules

1. Native in-process Rust cdylibs over the stable C ABI (`tarpi_plugin_v1`); no
   permissions, sandbox, or capability prompts.
2. Never weaken or hook plugin safety gates, management CLI, loader, `/plugins`, or
   `serve`. `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, master switch, and per-plugin
   flags must always produce a plugin-free run.
3. Plugins live under `$XDG_CONFIG_HOME/tarpi/plugins` (platform local config fallback),
   never the shared/connect data root; never sync binaries or registry.
4. No hot reload/unload assumptions; registration happens in `init`, faults quarantine.
5. Preserve config/data compatibility: `embeddings.yaml`, `api.yaml`, `sync.git`,
   `remote/git*` caches/workspaces, server `serve` behavior.
6. `Api` is the only built-in embedding runtime. Core has no production built-in tools.
7. Moved code stays in its independent plugin repo; do not vendor migration sources into
   tarpi.
8. Regenerate `docs/plugins/reference/*.md` after changing protocol catalogs; drift test
   must pass.

## Decision guide

- Need to react to host events or rewrite payloads? Use a hook (`HookOutcome`).
- Need state mutation visible to users? Use the operation registry; read snapshots with
  `api.read`; confirm by completion events.
- Need blocking work? Use a worker op + lane/deadline; never block UI callbacks.
- Need custom drawing? Register a layer/slot/screen/modal using cells + hit regions.
- Need settings? Declare `SettingsSchema` fields; store through host settings API.
- Need cross-plugin calls? Register/discover a named service; use `service_call`.
- Need sync? Implement the provider worker ops or declare a category under data/sync.

## Checklists

- **Scaffold:** manifest id matches `Plugin::ID`; Cargo pin SDK tag; `export!` macro;
  `crate-type = ["cdylib"]`.
- **UI:** anchor fallback for missing/off-screen targets, clip rect, stable slot measure,
  handle Esc/close, don't intercept `/plugins`.
- **State:** persist only under plugin data dir; use host settings for user config;
  treat settings file atomically; no global statics across reload assumptions.
- **Async:** worker ops idempotent/cancellable; discard superseded results; emit events
  with request ids; bound output sizes; handle timeout/fault.
- **Build/debug/recovery:** `tarpi plugin add <repo>` (URL, GitHub `owner/repo`, or local
  path); logs at `plugins/cache/logs/plugin-<id>.log` and build log path; recovery via
  `/plugins`, `tarpi plugin disable/enable/remove <repo> [--purge]`, `--disable-plugins`.
- **Grouped repo:** root `[group]` manifest lists relative `paths`; members have their
  own `tarpi-plugin.toml`; `plugin add` presents the CLI checklist (all off by default),
  `repo:member` installs one member directly, and `--all` installs all members.
- **Compatibility:** additive JSON fields, ignore unknown fields, keep ABI minor/minor
  negotiation; never rename existing hook/operation/provider ids without migration docs.
- **Completion:** tests (headless), docs updated, generated references regenerated,
  compatibility checked, example/plugin repo tagged and SDK pinned.
