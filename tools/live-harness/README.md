# live-harness

Rust rewrite of the Python live PTY harness (`full_harness.py` +
`preset_harness.py` + `harness.py`, removed). Drives the real
`target/debug/tarpi` binary on ptys against std-only mock backends
and asserts on the emulated screen, captured request bodies, and
files on disk.

Build/run (workspace member; the root `cargo build` still builds
only tarpi):

    cargo run -p live-harness --release -- [args]
    cargo run -p live-harness                 # debug tarpi is built too, unless --no-build

Set `TARPI_LIVE_FEATURES` (for example `tract`, `onnx`, or `tract,onnx`)
to build tarpi with those Cargo features and run the matching feature-aware
scenarios. Leave it unset for the default build: `embedding_local_onnx_chat`
then checks that LocalOnnx is absent from the new-connection kind picker, while
feature builds exercise the LocalOnnx runtime/device selectors and chat path.

Args mirror the Python harness: positional scenario names (exact or
fuzzy), `--component NAME` (repeatable), `--match SUBSTR`,
`--suite core|presets|all`, `--list`, `--no-build`, `--jobs N`
(default: min(cpu count, 8); core scenarios run in parallel on a
thread pool, `unit`/`audit` sequential). Full suite (`--suite all`,
the default) currently finishes in ~25 s on this machine.

Layout: `screen.rs` terminal emulator, `sess.rs` PTY session with
timestamped frame history (including mouse click/drag/wheel helpers),
`fixture.rs` seeded XDG configs, `mock.rs` recording mock backends (core +
preset variants + a SillyTavern mock for import-st), `scenarios.rs` core
suite, `ui_scenarios.rs` screenshot/screen coverage,
`interaction_scenarios.rs` small-control interaction checks (slider drags,
toggles, picker steps, digit editing, mouse clicks, save persistence), and
`preset_scenarios.rs` preset suite, `main.rs` runner/selection.

Run just the fine-grained interaction matrix:

    cargo run -p live-harness --release -- --component interactions

Those scenarios check both the rendered control (value/knob/toggle/selection)
and the file or prompt written behind it. The Voyage preset used by the
`preset:*` scenarios is bundled at `tools/live-harness/fixtures/Voyage-Universal-v6.0.2.json`, so the full suite needs no file in `~/Downloads`.

## provider probe harness

`provider_probe` is an env-gated real-network probe for the provider catalog
(`src/provider_probe.rs`), plus `provider_probe_selftest` for offline checks
against the catalog mocks.

Without `TARPI_LIVE_PROBES` the probe scenario is a no-op skip. With it, each
selected profile that has a key (hosted) and a model configured sends a tiny
streaming prompt, records accepted/rejected reasoning fields, the observed
trace field, usage object keys, stream-usage placement and the profile's
preflight count response, then writes Markdown + JSON reports under
`target/live-harness/` (or `TARPI_LIVE_REPORT`). API keys, prompts, raw
provider responses and token ids are never written; only statuses, HTTP codes,
field names/key paths and numeric counts. Profiles with default placeholder
URLs (Azure, Databricks, Cloudflare) need a URL override.

```sh
# Offline self-test (always safe, runs in the full suite):
cargo run -p live-harness --release -- --no-build provider_probe_selftest

# Env-gated real probes:
export TARPI_LIVE_PROBES=xai,anthropic        # or all / hosted / local
export TARPI_LIVE_KEY_XAI=... TARPI_LIVE_MODEL_XAI=grok-...
export TARPI_LIVE_KEY_ANTHROPIC=... TARPI_LIVE_MODEL_ANTHROPIC=claude-...
# Optional per-profile overrides:
# export TARPI_LIVE_URL_XAI=https://api.x.ai
# export TARPI_LIVE_EFFORT_XAI=low
# Shared: TARPI_LIVE_TIMEOUT_MS=60000 TARPI_LIVE_REPORT=...
cargo run -p live-harness --release -- --no-build provider_probe
```

Env variable suffixes are the profile id uppercased with non-alphanumerics
replaced by `_`: `TARPI_LIVE_KEY_<ID>`, `TARPI_LIVE_MODEL_<ID>`,
`TARPI_LIVE_URL_<ID>`, `TARPI_LIVE_EFFORT_<ID>`. The report format, observation
columns and checked-in mock-backed verification table live in
[`docs/LIVE_PROBES.md`](../../docs/LIVE_PROBES.md).
