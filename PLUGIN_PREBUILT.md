# PLUGIN_PREBUILT — Prebuilt Plugin Distribution Plan

Status: implemented

## Goal

Support distributing native plugins as prebuilt `.tar.gz` archives attached to
GitHub Releases, mirroring tarpi's own release binary matrix. Source builds stay
the default; prebuilt installs are explicitly requested with `--prebuilt` and
must not require Cargo/rustc on the user's machine.

## Locked decisions

- **Release metadata:** one combined `prebuilt.json` is published as a release
  asset. It is the single metadata lookup for the release and describes the
  plugins and target artifacts available there.
- **Release tags:**
  - Single-plugin repository: `v<version>`.
  - Grouped repository member: `<member-dir>-v<version>`.
- **Archive format:** `.tar.gz` per plugin + target triple.
- **Archive contents:** `plugin.so|plugin.dylib|plugin.dll`, resolved target
  `lib/...` assets, `manifest.json`, and `build.json`. No `prebuilt.json` is
  embedded in archives.
- **Offline install:** supported by installing a local prebuilt `.tar.gz` with
  `--prebuilt`.
- **Targets:** mirror tarpi's released binary matrix, keeping Termux/Android
  targets distinct from Linux GNU targets:
  - `x86_64-unknown-linux-gnu`
  - `aarch64-unknown-linux-gnu`
  - `armv7-unknown-linux-gnueabihf`
  - `x86_64-pc-windows-gnu`
  - `aarch64-linux-android`
  - `armv7-linux-androideabi`
  - `x86_64-linux-android`
  - Plugins that cannot build a target simply omit that target from their release
    metadata.
- **Install selection:** default `tarpi plugin add <repo>` remains a source
  build. There is no auto-prebuilt fallback and no `--source` flag. Only
  `--prebuilt` opts into prebuilt installation.
- **No backwards compatibility:** beta project; no legacy release metadata or
  old prebuilt registry compatibility layer is required. Registry schema may be
  bumped when needed.
- **Security/gates unchanged:** plugins remain trusted native code with no
  sandbox or capability prompts. Prebuilt binaries/registry stay local-only and
  are never synced. `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, master switch,
  and per-plugin flags still guarantee zero plugin load/open/init/callback.

## Documentation and agent-guidance coverage

Distribution changes must update both user/plugin docs and every agent playbook
that governs plugin work or releases:

- **Core plugin docs (`tarpi/docs/plugins/`):**
  - `README.md` — prebuilt install quick start, `--prebuilt`, offline `.tar.gz`.
  - `AUTHORING.md` — release workflow, tag conventions, archive/`prebuilt.json`
    contract, target matrix, local packaging/verification.
  - `LIFECYCLE.md` — source-default vs `--prebuilt`, download/verify/extract
    steps, offline archive install, registry provenance, failure behavior.
  - `CLI.md` — `plugin add --prebuilt <repo|archive.tar.gz>`, output/list fields,
    disabled/absent behavior.
  - `TRUST.md` — release-asset trust boundary, source-commit binding, checksum
    limitations vs signatures, trusted-native-code warning for prebuilt binaries.
  - `TESTING.md` — prebuilt unit/E2E/offline/no-toolchain/release-workflow tests.
  - `BENCHMARKS.md` — prebuilt installation/startup measurements if added to the
    benchmark or CI budget.
  - `AGENTS.md` — canonical playbook rules for prebuilt distribution/releases.
  - Regenerate `reference/*.md` if protocol/registry wire docs change.
- **Top-level/user docs:**
  - `tarpi/README.md` and `tarpi/docs/REFERENCE.md` — plugin install commands,
    prebuilt option, offline archive, trust warning.
- **Workspace/repository agent guides:**
  - Workspace root `AGENTS.md` (`/home/qxb3/Dev/projects/tarpi/AGENTS.md`) —
    workspace layout, release/packaging commands, official plugin matrix/pins.
  - `tarpi/AGENTS.md` — host plugin distribution surfaces, required checks, and
    prebuilt/offline invariants.
  - `tarpi/docs/plugins/AGENTS.md` — hard rules/checklists for prebuilt release
    metadata, tag conventions, archive safety, targets, and no-sync gates.
- **Plugin collection and per-plugin docs/agent files (`tarpi-plugins/`):**
  - `README.md` — release tags, prebuilt install, target matrix, offline usage.
  - Each plugin `README.md` / `AGENTS.md` / `docs/*.md` (`tarpi-git-sync`,
    `tarpi-tract-embed`, `tarpi-onnx-embed`, `tarpi-m2v-embed`,
    `tarpi-tool-call`): supported targets, release tag `<member-dir>-v<version>`,
    how to cut/verify a prebuilt release, asset requirements, and `--prebuilt`/
    offline install notes.

## Release metadata: `prebuilt.json`

One combined metadata asset per GitHub Release:

```json
{
  "schema": 1,
  "source_commit": "<full git commit sha>",
  "plugins": {
    "<plugin-id>": {
      "version": "<plugin version>",
      "abi": 1,
      "artifacts": {
        "<target-triple>": {
          "file": "<archive filename>.tar.gz",
          "sha256": "<archive sha256>",
          "size": 1234567,
          "abi_minor": 2,
          "sdk_tag": "plugin-sdk-v1.1.0",
          "manifest_sha256": "<manifest.json sha256>"
        }
      }
    }
  }
}
```

- Artifact `file` is resolved relative to the release download base URL so a
  release/mirror can relocate its asset set without rewriting metadata.
- Installer validates schema version, plugin id/version match, exact target
  match, `source_commit` match against the cloned source checkout, required
  fields, and archive SHA-256/size before extraction.
- Unsupported target or missing plugin entry fails clearly and lists the
  available targets/entries for `--prebuilt`.

## Archive layout and offline install

Deterministic `.tar.gz` archive:

```text
plugin.<ext>
lib/...                 # resolved platform assets such as onnxruntime/dawn libs
manifest.json           # plugin manifest used to build this archive
build.json              # source commit, target, ABI minor, SDK tag, built_at
```

- Extraction is strict: relative paths only, no `..`/absolute paths, no
  symlinks/hardlinks, bounded entry count and total size, only expected top-level
  files/directories.
- Installer verifies archive checksum/size, `manifest.json` id/version/ABI
  against source manifest (or against `manifest.json` itself for offline
  archive install), runs `verify_descriptor()` on `plugin.<ext>`, validates all
  declared assets under `lib/`, computes per-file records, and commits via the
  existing atomic staging/registry/rollback path.
- Offline install path:
  - `tarpi plugin add <archive.tar.gz> --prebuilt` installs directly from the
    local archive without cloning or fetching `prebuilt.json`.
  - Provenance comes from archive `manifest.json`/`build.json`; store key and
    registry metadata should remain deterministic (use `source_commit` when
    present, otherwise archive SHA prefix as fallback key).
- Registry/build metadata records prebuilt origin, target triple, release tag,
  archive filename/SHA-256, SDK tag/ABI minor, and source commit; `plugin list`
  and `/plugins` show prebuilt vs source-built.

## Host target detection

- Replace rustc-dependent `host_target_triple()` with compile-time target
  detection from the host binary build (e.g. build-script-provided target triple)
  so prebuilt selection never needs a Rust toolchain.
- Keep target matching exact and keep Android/Termux triples separate from Linux
  GNU triples.
- Retain a test/debug override seam (e.g. `TARPI_TARGET_TRIPLE`) only for CI,
  cross-target packaging tests, and local harness tests.

## Phases

### Phase 1 — Metadata and archive contract

- Define `prebuilt.json` schema, GitHub release URL/asset resolution, tag
  derivation (`v<version>` vs `<member-dir>-v<version>`), and archive layout.
- Add shared host-side types/parsers for release metadata and archive
  `build.json` metadata.
- Define registry additive metadata for prebuilt origin/target/archive hash and
  update `REGISTRY_VERSION`/validation/docs as needed.

### Phase 2 — Host prebuilt installation

- Add release metadata lookup and single-lookup combined `prebuilt.json` flow
  for `tarpi plugin add <repo> --prebuilt`.
- Add GitHub release asset download, streaming checksum/size verification,
  bounded temporary staging, safe `.tar.gz` extraction, and cleanup on failure.
- Verify manifest/build metadata, descriptor (`tarpi_plugin_v1`, ABI/id/version),
  declared assets, archive file list, and commit/source binding.
- Reuse existing registry lock, atomic directory swap, backup/restore/rollback,
  idempotency, replace rules, and `verify_entry` checks.
- Ensure prebuilt install never invokes cargo/rustc.

### Phase 3 — Offline archive install and CLI/UI surface

- Support `tarpi plugin add <archive.tar.gz> --prebuilt` with no repository
  clone/network requirement.
- Add `--prebuilt` option help/validation; keep default source behavior with no
  `--source` flag or auto fallback.
- Update `/plugins` add flow (or document CLI-only first if UI is deferred) and
  list/details view to show origin/target.
- Ensure `plugin list --json` exposes prebuilt metadata additively.

### Phase 4 — Grouped repository and release workflow

- Support grouped repos: derive `<member-dir>-v<version>` tags, handle one
  combined `prebuilt.json` lookup per release tag, and select member entries by
  plugin id/version/target.
- Add/update GitHub Actions release workflow in `tarpi-plugins` mirroring tarpi's
  release target matrix:
  - Linux x86_64/aarch64/armv7 GNU
  - Windows x86_64 GNU (MinGW)
  - Android aarch64/armv7/x86_64
- Build target matrix artifacts, package deterministic `.tar.gz` archives with
  assets, compute SHA-256/size, generate one combined `prebuilt.json`, and upload
  all assets to the release for the tag.
- Validate tag/version/member/manifest consistency in the release workflow and
  make missing target support explicit per plugin.

### Phase 5 — Official plugin updates, docs, and agent guidance

- Add/update release workflows/docs for official plugins (`tarpi-git-sync`,
  `tarpi-tract-embed`, `tarpi-onnx-embed`, `tarpi-m2v-embed`,
  `tarpi-tool-call`) as their build matrix/assets allow.
- Update core plugin docs in `docs/plugins/` (`README`, `AUTHORING`, `LIFECYCLE`,
  `CLI`, `TRUST`, `TESTING`, `BENCHMARKS`, generated references if needed) and
  user docs (`README.md`, `docs/REFERENCE.md`).
- Update agent markdown files: workspace `/home/qxb3/Dev/projects/tarpi/AGENTS.md`,
  `tarpi/AGENTS.md`, `docs/plugins/AGENTS.md`, `tarpi-plugins/README.md`, and each
  official plugin's `README.md`, `AGENTS.md`, and relevant `docs/*.md` with
  distribution rules, tag conventions, supported targets, release checklist, and
  verification commands.
- Keep source build documentation/default workflow unchanged and explicitly
  document that `--prebuilt` is opt-in with no auto fallback.

### Phase 6 — Tests and verification

- Unit tests:
  - metadata schema parsing/validation, tag derivation, target matching,
    combined metadata lookup
  - safe archive extraction (traversal, symlink/hardlink, overflow, unexpected
    entries), checksum/size mismatch, manifest/build/descriptor mismatch
  - atomic install, idempotency, replace, rollback, remove/purge, registry
    validation/health
- Integration/E2E:
  - prebuilt fixture/release served through local HTTP/test release-base seam
  - `--prebuilt` success and failure paths, no-toolchain PATH test (cargo/rustc
    absent), default source build unchanged
  - offline `.tar.gz --prebuilt` install
  - grouped repo tag `<member-dir>-v<version>` and combined metadata
  - safety gates never load/fetch prebuilt binaries during disabled runs; plugin
    dir/registry/cache never synced
- Run workspace tests, `tests/plugin_e2e.sh`, examples, plugin repo tests, and
  generated protocol docs drift test.

### Phase 7 — Performance squeezing

- Ensure no-plugin/disabled startup remains on the existing fast path and
  registry/loader overhead is unchanged.
- Stream downloads and hashes instead of loading entire archives in memory;
  avoid redundant hashing/copies where safe; keep extraction bounded and clean.
- Measure source vs prebuilt install time and cache/reuse opportunities; verify
  `scripts/plugin_bench.sh --check` and release binary size budget (<= 40 MiB).
- Run `tools/async_audit.py` and avoid adding unchecked blocking calls in
  production paths.

### Phase 8 — Bug analyzing and squashing

- Exercise failure injection: timeout, partial download, truncated archive,
  lock contention, disk errors, corrupt registry, disabled/faulted plugin,
  wrong ABI/SDK/target, mixed source/prebuilt installs.
- Audit error messages and cleanup of temporary staging/download files.
- Run full regression matrix, inspect leaks/duplicate work, fix all failures and
  flaky behavior, and confirm docs match implemented behavior.

## Task Checklist

### Phase 1 — Metadata and archive contract
- [x] Define and document `prebuilt.json` schema and release asset URL layout
- [x] Define tag convention: `v<version>` (single) and `<member-dir>-v<version>` (grouped)
- [x] Define deterministic `.tar.gz` archive layout (`plugin.<ext>`, `lib/`, `manifest.json`, `build.json`)
- [x] Add protocol/host types and validators for prebuilt metadata and `build.json`
- [x] Add registry metadata fields and schema/version handling for prebuilt origin/target/archive hash

### Phase 2 — Host prebuilt installation
- [x] Implement single combined `prebuilt.json` release lookup and source-commit binding
- [x] Implement bounded download + size/SHA-256 verification into staging
- [x] Implement strict `.tar.gz` extraction safety checks and cleanup
- [x] Verify manifest/descriptor/ABI/id/version/assets and declared target assets
- [x] Reuse atomic registry install/replace/idempotency/rollback path
- [x] Prove prebuilt install works without cargo/rustc

### Phase 3 — Offline archive install and CLI/UI surface
- [x] Implement `tarpi plugin add <archive.tar.gz> --prebuilt` offline install
- [x] Add `--prebuilt` flag handling/help; keep source as default and no `--source`/auto fallback
- [x] Surface prebuilt origin/target in `/plugins` and `plugin list --json`
- [x] Update management CLI docs and error guidance for `--prebuilt`

### Phase 4 — Grouped repository and release workflow
- [x] Implement grouped member tag derivation and combined metadata lookup
- [x] Add release workflow target matrix matching tarpi (Linux GNU, Windows GNU, Android/Termux distinct)
- [x] Package per-target `.tar.gz` archives with resolved assets and metadata
- [x] Generate combined `prebuilt.json` with checksums/sizes and upload release assets
- [x] Validate tag/member/version/manifest consistency in release workflow

### Phase 5 — Official plugin updates, docs, and agent guidance
- [x] Add prebuilt release support/workflows to official plugins as target support allows
- [x] Update `docs/plugins/README.md`, `AUTHORING.md`, `LIFECYCLE.md`, `CLI.md`, `TRUST.md`, `TESTING.md`, `BENCHMARKS.md` for prebuilt/offline distribution
- [x] Regenerate `docs/plugins/reference/*.md` if protocol/registry wire docs changed
- [x] Update user docs `tarpi/README.md` / `tarpi/docs/REFERENCE.md` for `tarpi plugin add ... --prebuilt` and offline tar.gz
- [x] Update agent files: workspace `/home/qxb3/Dev/projects/tarpi/AGENTS.md`, `tarpi/AGENTS.md`, `docs/plugins/AGENTS.md`
- [x] Update `tarpi-plugins/README.md` and every official plugin `README.md` / `AGENTS.md` / `docs/*.md` with release tags, target matrix, prebuilt/offline usage, and release verification steps
- [x] Document unsupported-target and offline failure behavior and no-auto-fallback rule

### Phase 6 — Tests and verification
- [x] Unit tests for metadata parsing, tag derivation, target matching, combined lookup
- [x] Unit tests for archive extraction security, checksums, manifest/descriptor failures, registry rollback
- [x] E2E prebuilt install via local HTTP/test base and offline archive install
- [x] E2E no-toolchain test with cargo/rustc removed from PATH
- [x] E2E grouped repo release tag and combined metadata flow
- [x] Verify disabled gates never load/fetch prebuilt binaries and binaries/registry never sync
- [x] Run `cargo test --workspace --locked`, `tests/plugin_e2e.sh`, examples, plugin tests, docs drift

### Phase 7 — Performance squeezing
- [x] Keep no-plugin/disabled startup and loader fast paths unchanged
- [x] Stream archive download/hashing and avoid redundant copies/hashes
- [x] Measure source vs prebuilt install time and add benchmark/regression check
- [x] Run `scripts/plugin_bench.sh --check`, binary size budget check, and `tools/async_audit.py`
- [x] Remove any temporary overhead or allocations found in install/registry paths

### Phase 8 — Bug analyzing and squashing
- [x] Inject failures: timeout, partial download, truncated archive, disk/lock errors, corrupt registry
- [x] Audit cleanup of staging, temp downloads, backups, and registry rollback paths
- [x] Test wrong ABI/SDK/target, mixed prebuilt/source updates, disabled/faulted plugins
- [x] Run full regression matrix and fix all failures/flakes
- [x] Reconcile docs/help/AGENTS with final behavior and record verification evidence
