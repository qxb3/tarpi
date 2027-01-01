# Plugin development agent playbook

This is the canonical playbook for agents working on tarpi plugins.

## Hard rules

1. Native in-process Rust cdylibs over the stable C ABI (`tarpi_plugin_v1`); no
   permissions, sandbox, or capability prompts.
2. Never weaken or hook plugin safety gates, management CLI, loader, `/plugins`, or
   `serve`. `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, master switch, and per-plugin
   flags must always produce a plugin-free run (zero load/open/init/callback/fetch).
3. Plugins live under `$XDG_CONFIG_HOME/tarpi/plugins` (platform local config fallback),
   never the shared/connect data root; never sync binaries, prebuilt archives, caches, or
   `registry.json`.
4. No hot reload/unload assumptions; registration happens in `init`, faults quarantine.
5. Preserve config/data compatibility: `embeddings.yaml`, `api.yaml`, `sync.git`,
   `remote/git*` caches/workspaces, server `serve` behavior.
6. `Api` is the only built-in embedding runtime. Core has no production built-in tools.
7. Moved code stays in its independent plugin repo; do not vendor migration sources into
   tarpi.
8. Regenerate `docs/plugins/reference/*.md` after changing protocol catalogs/types; drift
   test must pass.

## Prebuilt distribution rules

1. Source build stays the default. Only `--prebuilt` opts into prebuilt installation;
   there is no `--source` flag and no automatic source->prebuilt fallback.
2. One combined `prebuilt.json` (schema 1) per GitHub Release describes every plugin and
   target artifact in that release. Never fetch per-plugin metadata files.
3. Release tags: single-plugin repository `v<version>`; grouped repository member
   `<member-dir>-v<version>` (nested member paths join with `-`).
4. Archive format: deterministic `.tar.gz` containing exactly `plugin.so|plugin.dylib|
   plugin.dll`, resolved `lib/...` assets, `manifest.json`, and `build.json` (no
   `prebuilt.json`, no `Cargo.lock`). Archive filenames are relative release assets.
5. Target matrix mirrors tarpi's release binaries, keeping Android/Termux distinct:
   `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
   `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`,
   `armv7-linux-androideabi`, `x86_64-linux-android`. Plugins that cannot build a target
   omit it from `prebuilt.json` and document the gap explicitly.
6. Installer validates metadata schema, plugin id/version/ABI, exact target, source commit
   against the cloned checkout, artifact size/SHA-256, archive `manifest.json` and
   `build.json`, `manifest_sha256`, SDK tag/ABI minor, descriptor symbol/id/version/ABI,
   declared `lib/` assets, and extraction safety before committing atomically. Never
   weaken these checks.
7. Extraction is strict: only relative safe paths, no `..`/absolute/backslash paths, no
   symlinks/hardlinks/special files, bounded entry count and total uncompressed bytes,
   only expected top-level entries, no duplicates.
8. Prebuilt install never invokes cargo or rustc. Host target detection is compile-time
   (`build.rs` target); `TARPI_TARGET_TRIPLE` is only a test/debug override seam.
   `TARPI_PREBUILT_RELEASE_BASE_URL` and `TARPI_PREBUILT_HTTP_TIMEOUT_SECS` are test seams.
9. Offline install: `tarpi plugin add <archive.tar.gz> --prebuilt` requires no clone or
   network; provenance comes from archive `manifest.json`/`build.json`, with source commit
   when present or archive SHA-256 prefix fallback for the deterministic store key.
10. Registry schema is version 2 with additive optional `prebuilt` origin metadata
    (release tag, target, archive file/hash, SDK tag, ABI minor, source commit, offline).
    `plugin list --json` and `/plugins` show source vs prebuilt and target.
11. Release workflow (in `tarpi-plugins/.github/workflows/release.yml`) builds the target
    matrix, packages deterministic archives via `scripts/prebuilt.py`, merges per-target
    metadata fragments into one `prebuilt.json`, verifies archives, and uploads assets.
    Validate tag/member/version/manifest consistency before publishing.
12. Checksums bind an archive to `prebuilt.json`/source commit but are not signatures.
    Prebuilt binaries are trusted native code exactly like source builds; warn users and
    never imply checksums provide publisher authenticity.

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
- **Build/debug/recovery:** `tarpi plugin add <repo>` (source default) or
  `--prebuilt` (release archive/offline archive); management via `/plugins` and
  `tarpi plugin list/enable/disable/remove [--purge]`, `--disable-plugins`. Logs at
  `plugins/cache/logs/plugin-<id>.log` and build log path.
- **Prebuilt release:** update manifest/version, run the plugin repo's tests, validate tag
  with `python3 scripts/prebuilt.py validate-tag --tag <tag>`, tag and push, confirm the
  release workflow published target `.tar.gz` assets plus combined `prebuilt.json`, and
  verify an offline archive install + `scripts/prebuilt.py verify-archive`.
- **Grouped repo:** root `[group]` manifest lists relative `paths`; members have their
  own `tarpi-plugin.toml`; `plugin add` presents the CLI checklist (all off by default),
  `repo:member` installs one member directly, and `--all` installs all members. Prebuilt
  member tags use `<member-dir>-v<version>`.
- **Compatibility:** additive JSON fields, ignore unknown fields, keep ABI minor/minor
  negotiation; never rename existing hook/operation/provider ids without migration docs.
- **Completion:** tests (headless), docs updated, generated references regenerated,
  compatibility checked, example/plugin repo tagged and SDK pinned.
