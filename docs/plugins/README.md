# tarpi plugins

tarpi supports native, in-process Rust plugins built as `cdylib` libraries and loaded
through a stable C ABI (`tarpi_plugin_v1`) with serialized JSON payloads. Plugins are
trusted code with the full privileges of your user account: there is no permission
system, sandbox, or capability prompt.

## Quick start

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tool-call
tarpi plugin list
tarpi plugin disable dev.qxb3.tarpi-tool-call
tarpi plugin enable dev.qxb3.tarpi-tool-call
tarpi plugin remove dev.qxb3.tarpi-tool-call        # keeps plugin data
tarpi plugin remove dev.qxb3.tarpi-tool-call --purge
tarpi plugin disable --all                          # persisted master switch off
tarpi --disable-plugins ...                         # process-wide gate
TARPI_DISABLE_PLUGINS=1 tarpi ...                   # process-wide gate
```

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

Plugin-specific usage, configuration, migration and testing docs live in each plugin
repository:

- [tarpi-tool-call](https://github.com/qxb3/tarpi-tool-call): [docs/TOOLS.md](https://github.com/qxb3/tarpi-tool-call/blob/main/docs/TOOLS.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-tool-call/blob/main/docs/TESTING.md)
- [tarpi-tract-embed](https://github.com/qxb3/tarpi-tract-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-tract-embed/blob/main/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-tract-embed/blob/main/docs/TESTING.md)
- [tarpi-onnx-embed](https://github.com/qxb3/tarpi-onnx-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-onnx-embed/blob/main/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-onnx-embed/blob/main/docs/TESTING.md)
- [tarpi-m2v-embed](https://github.com/qxb3/tarpi-m2v-embed): [docs/USAGE.md](https://github.com/qxb3/tarpi-m2v-embed/blob/main/docs/USAGE.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-m2v-embed/blob/main/docs/TESTING.md)
- [tarpi-git-sync](https://github.com/qxb3/tarpi-git-sync): [docs/USAGE.md](https://github.com/qxb3/tarpi-git-sync/blob/main/docs/USAGE.md), [docs/PROVIDER.md](https://github.com/qxb3/tarpi-git-sync/blob/main/docs/PROVIDER.md), [docs/TESTING.md](https://github.com/qxb3/tarpi-git-sync/blob/main/docs/TESTING.md)

## Trusted-code warning

Installing a plugin runs `cargo build` (including build scripts). Loading a plugin runs
arbitrary native code in the tarpi process. Only install plugins whose source you trust.
