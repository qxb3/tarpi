# Testing and benchmarks

## Test matrix

- **Registry/install:** isolated `XDG_CONFIG_HOME`, local `file://` Git fixture repos,
  bad manifests/artifacts/checksums/ABI, path traversal, failed-build atomicity,
  source/replace rules, remove/purge, lock contention, stale staging, management under
  `--disable-plugins`.
- **Safety gates:** marker init test proving zero plugin code runs under
  `--disable-plugins` and `TARPI_DISABLE_PLUGINS=1`; persisted master and per-plugin
  flags; malformed registry loads nothing; management surfaces remain usable.
- **Runtime/ABI:** fixture init/registrations, duplicate rejection, hook chains/depth cap,
  operation queue/batches/completion, wrong-thread errors, panic quarantine/fallback,
  slow-callback diagnostics, live disable/reactivate, worker deadline/cancellation/
  abandonment/quarantine, log ring/file.
- **UI:** headless frame/input/slot/widget tests, resize/tiny terminal/unicode/transparent
  cells, z-order/anchors, focus/hit testing, `/plugins` exemption.
- **Generation/tools/embeddings:** prompt request/preview parity, stream transforms,
  backend probe/list/stream/tool/cancel/token count, fixture tool interactive/resume/
  cancel, plugin-free no-tools, local embedding unavailable vs fixture mock provider.
- **Sync:** `tarpi-sync-core` plan/clean/merge/scope tests, fixture sync provider/status
  and provider-declared CLI alias, plugin category clean/merge, Git plugin local `file://`
  pull/push/conflict/items/status, server sync and `serve` with `--disable-plugins`,
  missing-provider guidance.
- **CLI/services:** fixture top-level command help/args/passthrough/exit code and hidden
  state under disable; service echo/fail/missing/concurrent.
- **Docs/examples:** generated reference drift test; example plugins compile and unit
  tests pass; SDK rustdoc builds.

## Commands

```sh
cargo test --workspace
cargo test -p tarpi-plugin-protocol -p tarpi-plugin -p tarpi-plugin-host -p tarpi-sync-core
tests/plugin_e2e.sh                 # isolated local fixture/Git E2E (set TARPI_BIN to prebuilt binary)
cargo run --example gen_docs -p tarpi-plugin-protocol
scripts/plugin_bench.sh             # repeatable baseline benchmark
```

## Automated E2E matrix (`tests/plugin_e2e.sh`)

The isolated script covers: fixture install/list; plugin CLI help/args/passthrough/exit;
interactive CLI TUI launch with render/event callback evidence, rapid key input +
resize/SIGWINCH stress, Esc close and terminal restore; hook panic quarantine and worker
panic containment; worker deadline timeout + post-timeout recovery; tampered artifact
checksum rejection; corrupt registry fail-closed + recovery; missing artifact health;
`--disable-plugins` / env / master / per-plugin gates and management under gates;
fixture sync provider/category/status and provider CLI alias; malformed wire-protocol hook/init responses
(raw ABI fixture returning invalid JSON) contained/logged/faulted without host crash;
built-in `serve` + `connect --use server` syncing core files and a plugin sync category
with cleaning; Git plugin push/pull/status/compat alias and missing-provider guidance.

Additional automated Rust suites:
- `crates/tarpi-plugin-host` installer/security matrix (`cargo test -p tarpi-plugin-host installer_security`):
  valid install/idempotent add, disabled-state preservation on update, wrong-source
  `--replace` conflict/atomicity, failed-build rollback with staging cleanup, ABI
  mismatch, descriptor id mismatch, missing cdylib, manifest id and asset path traversal,
  missing manifest, tampered checksum/health, remove-keeps-data vs `--purge`, registry
  lock contention, stale staging cleanup.
- `crates/tarpi-plugin-host` runtime suite: mid-flight disable/refusal/reenable,
  depth cap, slow-callback diagnostics log/counters, event delivery round-trip.
- Main plugin module tests: adapter wrong-thread/headless/queue/event/settings contracts;
  ordered operation batches stop-on-error and event drain; `/plugins` TUI key-driven
  plugin and master-switch toggles with persisted registry; existing settings/keybinding/
  widgets/compositor/ancestors layer-order tests.
- `src/plugins/tools.rs` host integration test (`cargo test --bin tarpi real_tarpi_tool_call_plugin -- --ignored`):
  installs the real `tarpi-tool-call` plugin into an isolated root, verifies all eight
  plugin definitions exactly match legacy specs, executes all tools against legacy
  output (including interactive ask resume), and builds OpenAI/Anthropic/Gemini requests
  with plugin definitions/results.
- `src/conn/catalog/tests.rs` parity test covers all eight legacy tool definitions and
  execution results across OpenAI, Anthropic, and Gemini request/parse formats.

## Plugin repository test suites

Each plugin repository documents its own test suite and hardware smoke evidence:

- [tarpi-tool-call](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tool-call/docs/TESTING.md)
- [tarpi-tract-embed](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tract-embed/docs/TESTING.md)
- [tarpi-onnx-embed](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-onnx-embed/docs/TESTING.md)
- [tarpi-m2v-embed](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-m2v-embed/docs/TESTING.md)
- [tarpi-git-sync](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-git-sync/docs/TESTING.md)

## Performance budget and benchmarks (Phase 10)

`scripts/plugin_bench.sh` measures a set of repeatable operations in each mode:
no plugins, registry only/all disabled, `--disable-plugins`, and fixture plugin active.
It reports startup CLI/help timing, registry/artifact size, plugin-free gate cost, render
hot-path fast path, and sync round timing. Results from the final Linux x86_64 debug/release
environment are recorded in `docs/plugins/BENCHMARKS.md`. Critical paths use a fast path:
`composite_frame` returns before geometry/JSON allocation when no active plugins exist;
hook dispatch returns immediately on empty precomputed chains; gates are checked before
registry I/O. Budget: zero/all-disabled must not measurably regress pre-plugin baseline
beyond noise; active plugin hot paths precompute chains and avoid per-frame schema parsing.

## Final verification record

- `cargo test --workspace`: pass (host 1174, live-harness 21, protocol 7, SDK 3, host crate 1, sync-core 3).
- `tests/plugin_e2e.sh`: pass (install/list, CLI, disable gates, fixture sync provider/category, Git sync/compat/guidance).
- `cargo test --manifest-path examples/plugins/Cargo.toml`: pass (9 example plugins + starter template).
- Built-in server + plugin category E2E: pass (now automated in `tests/plugin_e2e.sh`).
- Plugin repos `cargo test`: all five pass; install from GitHub URLs verified for git-sync and tool-call.
- Performance baseline and pre-plugin comparison: `docs/plugins/BENCHMARKS.md`; release
  binary 21,573,040 bytes vs pre-plugin `9809cf2` 19,159,224 bytes, startup +0.08 ms.
  Automated gate: `scripts/plugin_bench.sh --check` runs in CI for zero/disabled/active
  plugin budgets (fixture plugin built/installed in isolated XDG); pre-plugin comparison
  verified with `TARPI_BASELINE_BIN`.

## Interactive CLI verification

`tests/plugin_e2e.sh` launches `tarpi fixture-tui` under a PTY, verifies the fixture
screen received `render:fixture_screen`, sends rapid key/resize stress, verifies an Esc
event reached the plugin surface, and confirms exit code 0 with terminal restoration.

## Platform / hardware verification limits

- Executed locally: Linux x86_64 (host + plugin crates, E2E, examples, release build,
  plugin runtime tests including CPU and **GPU** tract/ONNX + m2v). Plugin GPU smoke
  evidence is recorded in the `tarpi-tract-embed` and `tarpi-onnx-embed`
  `docs/TESTING.md` files.
- Supported platform scope (matching `.github/workflows/release.yml` + CI): Linux
  x86_64/aarch64/armv7, Termux/Android aarch64/armv7/x86_64 (release builds), Windows
  x86_64 and macOS (CI test/build; source/install coverage). CI runs the workspace test
  suite on Ubuntu, Windows (excluding the Unix-PTY-only live-harness), and macOS; the
  Unix live-harness runs on Linux/macOS.
- The unavoidable environment boundary is that local execution in this session is Linux
  x86_64 only; Windows/macOS results are reported from GitHub Actions CI runs for the
  pushed commit, not claimed from local Linux runs. CI run
  `https://github.com/qxb3/tarpi/actions/runs/52927042822` passed Ubuntu, Windows, and
  macOS workspace tests and release builds for commit `5902c94`, including the Ubuntu
  `Plugin performance budgets` step (`scripts/plugin_bench.sh --check`).
- Plugin GPU smoke evidence and commands live in each embedding plugin's
  `docs/TESTING.md`.
- Cross-compiled releases (aarch64/armv7 Linux, Termux/Android, Windows MinGW) are built
  by `.github/workflows/release.yml`; runtime E2E is executed on Linux x86_64 locally
  and workspace tests/builds on hosted Linux/Windows/macOS CI. Android/Termux device
  runtime testing is out of scope for this host (documented accepted limitation).
