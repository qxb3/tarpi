# Plugin CLI commands and named services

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
