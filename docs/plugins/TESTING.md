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
- **Sync:** `tarpi-sync-core` plan/clean/merge/scope tests, fixture sync provider/status,
  plugin category clean/merge, Git plugin local `file://` pull/push/conflict/items/status,
  server sync and `serve` with `--disable-plugins`, missing-provider guidance.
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
- Manual server category E2E: pass (`connect --use server` synced fixture category file with clean op).
- Plugin repos `cargo test`: all five pass; install from GitHub URLs verified for git-sync and tool-call.
- Performance baseline: `docs/plugins/BENCHMARKS.md`; release binary 21,607,232 bytes.
