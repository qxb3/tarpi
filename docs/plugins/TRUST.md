# Trust model

## Native, trusted, no sandbox

Plugins are native Rust `cdylib` libraries loaded into the tarpi process through a C ABI.
A loaded plugin can read files, open sockets, spawn processes, read API keys and chats,
and crash the process. tarpi deliberately does **not** implement permissions, capability
prompts, signatures, WASM isolation, or a sandbox. This matches the "everything is a
plugin" model: plugin authors are trusted as much as the tarpi binary itself.

The C ABI and JSON protocol are a compatibility and safety boundary (memory ownership,
error containment, ABI negotiation), not a security boundary.

## Host-only surfaces

The following are host-only and cannot be hooked, replaced, or drawn over by plugins:

- `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, the persisted master switch, and
  per-plugin enable/disable flags;
- the loader, registry, installer, and build pipeline;
- `tarpi plugin ...` management commands;
- the `/plugins` screen, its command, keys, layout, layers, modals, and drawing;
- `serve` itself (built into tarpi and usable with `--disable-plugins`).

Plugin input hooks, commands, layers, and modals never apply to `/plugins`.

## Disable gates and recovery

Any of these guarantees a plugin-free process (no library opened, no `init`, no callback):

1. `tarpi --disable-plugins ...` (one process; management CLI still works);
2. `TARPI_DISABLE_PLUGINS=1` (truthy values: `1`, `true`, `yes`, `on`);
3. `tarpi plugin disable --all` (persisted master switch; management UI still works);
4. `tarpi plugin disable <repo>` (per-plugin; changes apply live where valid and show
   "next run" when an unload is required).

A plugin that panics or hangs in a callback is fault-quarantined and its callbacks stop
until reactivated/restarted. A malformed registry fails closed (loads nothing) and
`/plugins` reports the corruption; restore or remove `registry.json` only after backing
it up. Plugins are never unloaded from memory in a running process.

## Data and sync boundary

`registry.json`, binaries, build caches, and build logs stay local. Plugin settings are
local by default (`plugins/data/<id>/settings.json`). Only a declared sync category under
`plugins/data/<id>/sync/<category>/` is eligible for sync, and only when both sides select
that category. Plugins never sync their binaries or registry.
