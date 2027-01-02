# Plugin CLI commands and named services

## Host plugin management commands

```sh
tarpi plugin add <repo>[:<member>] [--rev <rev>] [--disabled] [--replace] [--all] [--quiet]
tarpi plugin add <repo>[:<member>] --prebuilt [--rev <rev>] [--disabled] [--replace] [--all] [--quiet]
tarpi plugin add <archive.tar.gz> --prebuilt [--disabled] [--replace] [--quiet]
tarpi plugin list [--json]          # alias: ls
tarpi plugin remove <repo> [--purge]
tarpi plugin enable <repo>          # or --all
tarpi plugin disable <repo>         # or --all
```

`add` defaults to a source build. A local path or `file://` URL is handled as a folder:
`tarpi-plugin.toml` is read to tell a plugin from a group and the folder is copied as-is
(skipping `.git/` and `target/`), with no Git or commit required; uncommitted edits and
untracked files are included, and a deterministic content id stands in for the commit.
`--rev` is only for Git URL sources, not local directories. `--prebuilt` opts into release archive installation from
the combined `prebuilt.json` asset on the matching release (`v<version>` single plugin,
`<member-dir>-v<version>` grouped member); passing a local `.tar.gz` with `--prebuilt`
installs offline with no clone/network. There is no `--source` flag and no automatic
source/prebuilt fallback. Unsupported targets and missing entries report available
targets/entries. `plugin add` output lines append `(prebuilt <tag|offline>, target
<triple>)` for prebuilt installs. `--quiet` suppresses progress/build logs but preserves
the stdout summary. `--all` is incompatible with an offline archive; `--rev` is
incompatible with offline archives.

`plugin list` displays origin/target columns (`source` vs `prebuilt`) and health.
`plugin list --json` exposes additive fields per plugin: `origin`, `target`, `prebuilt`
(object with `release_tag`, `target`, `archive`, `archive_sha256`, `sdk_tag`,
`abi_minor`, `source_commit`, `offline`; absent/null for source builds), and `build`.
`/plugins` shows `[prebuilt]` in the list and origin/target/prebuilt details (release,
archive, checksum prefix, SDK/ABI, source commit, offline) in the detail pane; its add
form includes a Prebuilt toggle.

Management commands work while plugins are disabled (`--disable-plugins`,
`TARPI_DISABLE_PLUGINS=1`, persisted master switch) and never load plugin code. Disabled
runs never load/fetch prebuilt binaries; binaries, archives, caches, and `registry.json`
remain local-only and are never synced.


## Plugin commands

Plugins register top-level commands with `CliCommandRegistration` (name, aliases, summary,
help, argument specs, flags, optional subcommands, passthrough `--`, interactive flag).
Host dispatch runs after safety gates and before chat resolution:

```sh
tarpi fixture-cli --help
tarpi fixture-cli echo --text hi -- extra args
tarpi fixture-cli fail    # non-zero exit code
```

Reserved command names (`plugin`, `serve`/`s`, `connect`/`c`, `sync`, `import-st`,
help/version) cannot be registered. Sync providers may additionally declare
provider-backed CLI aliases through `SyncProviderRegistration.cli_aliases`; active aliases
behave like `tarpi sync --provider <id>` and share the same validation/uniqueness rules.
Duplicate/invalid registrations are
rejected at init with a clear error. `--disable-plugins` / env/master/per-plugin disable
hides plugin commands (they become unknown). Arguments parse into `CliInvokeRequest`;
the plugin returns `CliInvokeResponse { exit_code, stdout, stderr, launch_tui? }`.
Headless sessions provide read/operation access and serialize host access on the UI
safe point. Interactive commands (`interactive: true` or returning `launch_tui: true`)
open a real host terminal session (raw mode, alternate screen, input/tick loop, modal
stack, terminal restore) and render the plugin's registered screen; `CliInvokeResponse.
tui_surface` selects a specific screen (fallback: screen named after the command, then
the plugin's first screen). Esc is always a host recovery escape after the plugin sees
the event. `--disable-plugins` hides interactive plugin commands like all other plugin
CLI commands. Deadlines/cancellation apply to CLI worker invocations; `cli.dispatch.before`
and `cli.dispatch.after` hooks wrap both headless and interactive dispatch.

## Named services

Plugins register a service `<plugin-id>/<name>` with methods and JSON schemas. Other
plugins call via `api.service_call(plugin_id, service, method, params)`; the host routes
`service.call` worker op, validates method presence/schema, emits `service.complete`
with result or error, and returns `not_found`/`unavailable` for absent/faulted providers.
Concurrent calls are isolated and bounded by the worker pool. `service.list`/discovery
is exposed to plugins and host operations.
