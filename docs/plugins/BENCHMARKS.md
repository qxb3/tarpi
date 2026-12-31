# Plugin performance baselines

Measured with `scripts/plugin_bench.sh` on Linux x86_64 (Rust stable 1.100.1,
release binary built with LTO/strip) using isolated `XDG_CONFIG_HOME` directories.
Absolute numbers vary by host; the ratio between plugin-free modes is the budget signal.

## Pre-plugin baseline vs current (Phase 10 before/after)

Pre-plugin baseline binary built from commit `9809cf2` (the commit immediately before
the plugin implementation) in a separate worktree, measured with the same harness and
host as the current binary:

| Measurement | Pre-plugin `9809cf2` | Current | Delta |
| --- | ---: | ---: | ---: |
| `tarpi --help` startup median | 1.70 ms | 1.78 ms | +0.08 ms (+4.5%) |
| release binary size | 19,159,224 bytes | 21,573,040 bytes | +2,413,816 bytes |
| `plugin list` (baseline has no command) | — | 1.83 ms | — |

Budget result: `TARPI_BASELINE_BIN=... scripts/plugin_bench.sh --check` passed with the
zero/disabled budget computed as `min(50 ms, baseline * 1.5 + 2 ms)` = 4.55 ms; measured
zero-plugin/disabled modes stayed 1.71–1.86 ms.

## Current baselines (Phase 10, after fast-path changes)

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

## Automated CI threshold gate

CI runs `TARPI_BIN=target/release/tarpi scripts/plugin_bench.sh --check` on Ubuntu after
the release build. The gate builds/installs the fixture plugin into an isolated XDG root
and measures zero-plugin, `--disable-plugins`, env-disabled, registry-present all-disabled,
and fixture-active CLI startup. Budgets enforced:

- zero/disabled startup <= 50 ms absolute (or `baseline*1.5 + 2 ms` when
  `TARPI_BASELINE_BIN` is supplied);
- `--disable-plugins` overhead <= max(2 ms, 25% of no-plugin startup);
- registry-present all-disabled overhead <= max(2.5 ms, 30% of no-plugin startup);
- active plugin startup <= max(300 ms, no-plugin*20) and active overhead <= 120 ms;
- active `fixture-cli echo` command within startup + 80 ms + 50%;
- release binary <= 40 MiB.

## Reproduce

```sh
cargo build --release
scripts/plugin_bench.sh
scripts/plugin_bench.sh --check
TARPI_BASELINE_BIN=/path/to/pre-plugin/tarpi scripts/plugin_bench.sh --check
cargo test --workspace
tests/plugin_e2e.sh
```

Performance exit check: all plugin-free modes are indistinguishable within run-to-run
noise (~0.05 ms) and within the 5% startup budget; active plugin startup is dominated by
intentional cdylib init (~5.6 ms measured over the no-plugin baseline).
