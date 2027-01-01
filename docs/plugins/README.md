# tarpi plugins

tarpi supports native, in-process Rust plugins built as `cdylib` libraries and loaded
through a stable C ABI (`tarpi_plugin_v1`) with serialized JSON payloads. Plugins are
trusted code with the full privileges of your user account: there is no permission
system, sandbox, or capability prompt.

## Quick start

Plugins are identified by their repository: a full URL or GitHub shorthand
(`owner/repo`).

```sh
tarpi plugin add qxb3/tarpi-plugins             # source build (default); checklist of official plugins (all off by default)
tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync  # install one group member directly
tarpi plugin add qxb3/tarpi-plugins --all --quiet   # silent source build of all official plugins
tarpi plugin add qxb3/tarpi-plugins --prebuilt --all  # opt-in prebuilt release assets (no cargo/rustc)
tarpi plugin add ./tarpi-git-sync-v0.4.0-x86_64-unknown-linux-gnu.tar.gz --prebuilt  # offline archive
tarpi plugin list                                   # shows ORIGIN/TARGET and prebuilt metadata
tarpi plugin list --json
tarpi plugin disable qxb3/tarpi-plugins/tarpi-tool-call
tarpi plugin enable qxb3/tarpi-plugins/tarpi-tool-call
tarpi plugin remove qxb3/tarpi-plugins/tarpi-tool-call        # keeps plugin data
tarpi plugin remove qxb3/tarpi-plugins/tarpi-tool-call --purge
tarpi plugin disable --all                      # persisted master switch off
tarpi --disable-plugins ...                     # process-wide gate
TARPI_DISABLE_PLUGINS=1 tarpi ...               # process-wide gate
```

Source build stays the default: `tarpi plugin add <repo>` clones the repository and runs
`cargo build`; there is no `--source` flag, no auto-prebuilt fallback, and only
`--prebuilt` opts into prebuilt installation. With `--prebuilt`, tarpi looks up the one
combined `prebuilt.json` asset on the matching GitHub Release (`v<version>` for a
single-plugin repo, `<member-dir>-v<version>` for a grouped member), downloads the
`.tar.gz` for the exact host target, verifies its size/SHA-256 and metadata, verifies the
archive `manifest.json`/`build.json`/descriptor/`lib/` assets against the source checkout,
and commits through the normal atomic registry path. A local `.tar.gz` argument with
`--prebuilt` installs offline without cloning or network access. Unsupported targets and
missing entries fail clearly and list available targets/entries. See
[AUTHORING.md](AUTHORING.md), [LIFECYCLE.md](LIFECYCLE.md), and [TRUST.md](TRUST.md).

A repository can contain several plugins by putting a `[group]` section with
`paths = ["plugin1", "plugin2"]` in its `tarpi-plugin.toml`. `tarpi plugin add owner/repo`
then shows a checklist starting with all members off (`Space` toggle, `a` toggle all,
`Enter` install, `Esc` cancel); `--all` installs every member without prompting.
Install one member directly with `owner/repo:plugin1` (full URLs and local paths append
`:path` too, for example `file:///repo:plugin1`).

Inside a chat, `/plugins` opens the host-only management screen (add, remove, toggle,
settings, keybinding capture, logs, build status). `/plugins`, plugin management, the
loader, and safety gates are not hookable by plugins.

## Plugin directory

Plugins live only under the local config root, never the shared `connect` data root:

- Linux/macOS/Termux: `$XDG_CONFIG_HOME/tarpi/plugins` (default `~/.config/tarpi/plugins`)
- Windows: `%APPDATA%\tarpi\plugins`

The directory contains `registry.json`, `store/`, `cache/`, and `data/`. Plugin
binaries and the registry are never synced. A plugin's syncable data categories live
under `data/<plugin-id>/sync/<category>/` and are only synced when explicitly selected.

## Documentation map

- [TRUST.md](TRUST.md): trust model, no-sandbox policy, recovery with gates.
- [AUTHORING.md](AUTHORING.md): build your first plugin.
- [LIFECYCLE.md](LIFECYCLE.md): install, build, load, toggle, remove, and persistence.
- [ABI.md](ABI.md): exported symbol, descriptor, dispatch, buffers, errors, versions.
- [HOOKS.md](HOOKS.md): hook catalog and chain semantics.
- [OPERATIONS.md](OPERATIONS.md): universal operation registry and queuing.
- [HOST_API.md](HOST_API.md): plugin-to-host calls and snapshots.
- [UI.md](UI.md): surfaces, cells, layers, anchors, slots, input, and widgets.
- [SETTINGS_AND_KEYS.md](SETTINGS_AND_KEYS.md): settings schemas and key actions.
- [WORKER_OPS.md](WORKER_OPS.md): worker pool, deadlines, cancellation, providers.
- [GENERATION_BACKENDS.md](GENERATION_BACKENDS.md): prompt/generation hooks and backend SPI.
- [SYNC_PROVIDERS.md](SYNC_PROVIDERS.md): sync provider/category contract and hooks.
- [CLI.md](CLI.md): top-level plugin commands and named services.
- [COOKBOOK.md](COOKBOOK.md): short recipes for common plugin shapes.
- [TESTING.md](TESTING.md): test matrix, headless tests, and benchmarks.
- [AGENTS.md](AGENTS.md): canonical playbook for coding agents.
- [reference/](reference/): generated hook, operation, host API, type, and surface references.

## Plugin repository docs

Plugin-specific usage, configuration, migration and testing docs live in the
[tarpi-plugins collection](https://github.com/qxb3/tarpi-plugins):

- [tarpi-tool-call](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-tool-call): [docs/TOOLS.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tool-call/docs/TOOLS.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tool-call/docs/TESTING.md)
- [tarpi-tract-embed](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-tract-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tract-embed/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-tract-embed/docs/TESTING.md)
- [tarpi-onnx-embed](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-onnx-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-onnx-embed/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-onnx-embed/docs/TESTING.md)
- [tarpi-m2v-embed](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-m2v-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-m2v-embed/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-m2v-embed/docs/TESTING.md)
- [tarpi-git-sync](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-git-sync): [docs/USAGE.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-git-sync/docs/USAGE.md), [docs/PROVIDER.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-git-sync/docs/PROVIDER.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-git-sync/docs/TESTING.md)

## Trusted-code warning

Installing from source runs `cargo build` (including build scripts); installing a
prebuilt archive downloads/extracts a native binary, and loading either form runs
arbitrary native code in the tarpi process with your full user privileges. Checksums and
source-commit bindings verify consistency with the release metadata, not publisher
authenticity (there are no signatures). Only install plugins, archives, and releases you
trust. Prebuilt binaries/registry stay local and are never synced; `--disable-plugins`,
`TARPI_DISABLE_PLUGINS`, master switch, and per-plugin flags still guarantee no prebuilt
binary is loaded or fetched by disabled runs.
