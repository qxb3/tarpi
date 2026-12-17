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
