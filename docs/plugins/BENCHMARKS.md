# Plugin performance baselines

Measured with `scripts/plugin_bench.sh` on Linux x86_64 (Rust stable 1.100.1,
release binary built with LTO/strip) using isolated `XDG_CONFIG_HOME` directories.
Absolute numbers vary by host; the ratio between plugin-free modes is the budget signal.

## Baseline (Phase 10, after fast-path changes)

| Mode | Measurement | Median |
| --- | --- | ---: |
| No plugins | `tarpi --help` startup | 1.80 ms |
| No plugins | `tarpi plugin list` | 1.82 ms |
| `--disable-plugins` | `tarpi --help` startup | 1.78 ms |
| `TARPI_DISABLE_PLUGINS=1` | `tarpi plugin list` | 1.83 ms |
| Registry present, plugins disabled (`TARPI_DISABLE_PLUGINS=1`) | `tarpi --help` startup | 1.77 ms |
| Fixture plugin active | `tarpi fixture-cli --help` (loads cdylib + init) | 7.44 ms |
| Fixture plugin active | `tarpi fixture-cli echo --text hi` | 7.46 ms |

Footprint:

- release `tarpi` binary: 21,607,232 bytes (single Api-only artifact, stripped/LTO)
- fixture plugin cdylib: 1,293,680 bytes
- fixture registry.json (one plugin): 1,466 bytes

## Hot-path changes verified

- **Zero/disabled plugins:** `composite_frame` returns before geometry, JSON payloads,
  slot measurement, or layer allocation when `active_plugin_count() == 0`; input
  gateway skips protocol conversion/capture/bubble hooks; key action dispatch exits
  before override file reads; hook chains are precomputed and empty checks are O(1).
  No registry or plugin file I/O occurs on chat/generation hot paths.
- **Active plugins:** hook chains/layer order are precomputed; slot measurement/draw
  callbacks are separate passes; plugin settings/schemas are cached in memory; slow
  callbacks are metered per plugin and written to the bounded log ring/file.
- **Providers:** sync scans/hashes through the host engine with provider-neutral
  batching; Git provider batches fetch paths and uses bare-cache git plumbing; tool,
  embedding, generation, and CLI/service worker calls use deadlines/cancellation and
  avoid repeated schema parsing.
- **Migration footprint:** base binary has no tract/ONNX/tokenizers/ndarray/m2v
  dependencies and no built-in tool implementations; provider code and model handles
  live in separate cdylib plugins.

## Reproduce

```sh
cargo build --release
scripts/plugin_bench.sh
cargo test --workspace
tests/plugin_e2e.sh
```

Performance exit check: all plugin-free modes are indistinguishable within run-to-run
noise (~0.05 ms) and within the 5% startup budget; active plugin startup is dominated by
intentional cdylib init (~5.6 ms measured over the no-plugin baseline).
