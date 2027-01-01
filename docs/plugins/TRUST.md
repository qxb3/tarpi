# Trust model

## Native, trusted, no sandbox

Plugins are native Rust `cdylib` libraries loaded into the tarpi process through a C ABI.
A loaded plugin can read files, open sockets, spawn processes, read API keys and chats,
and crash the process. tarpi deliberately does **not** implement permissions, capability
prompts, signatures, WASM isolation, or a sandbox. This matches the "everything is a
plugin" model: plugin authors are trusted as much as the tarpi binary itself.

The C ABI and JSON protocol are a compatibility and safety boundary (memory ownership,
error containment, ABI negotiation), not a security boundary.

## Prebuilt release assets

Prebuilt `.tar.gz` binaries are trusted native code exactly like source builds: installing
or loading one is the same trust decision as running a local binary, and tarpi does not
implement signatures, a sandbox, or permission prompts for them. `prebuilt.json` and
release assets are fetched from the plugin repository's GitHub Release (or a local
offline archive the user names). The installer verifies the metadata schema, plugin
id/version/ABI, exact host target, `source_commit` against the cloned source checkout,
archive size/SHA-256, `manifest.json` and `manifest_sha256`, `build.json` target/SDK/ABI
and source commit, the `tarpi_plugin_v1` descriptor, and declared `lib/` assets before
committing atomically. When no `--rev` is provided and the derived release tag exists,
the source-commit/manifest binding resolves at that tag's checkout; an explicit `--rev`
binds to that checkout.

Checksums and the `source_commit` binding provide integrity/consistency checks: they
detect truncated/tampered downloads and metadata/archive mismatches against the metadata
and source commit. They are **not** cryptographic signatures or publisher attestations;
an attacker who controls the release/tag/repository can publish matching metadata.
Verify the repository/release source, compare the commit if needed, or build from source
when stronger provenance is required. There is no auto-prebuilt fallback: only explicit
`--prebuilt` installs prebuilt binaries.

Prebuilt binaries, downloaded archives, staging caches, and `registry.json` stay under
the local config root and are never synced. `--disable-plugins`, `TARPI_DISABLE_PLUGINS`,
the persisted master switch, and per-plugin flags guarantee zero prebuilt binary
load/open/init/callback and no prebuilt fetch during disabled runs; management commands
and `/plugins` still work.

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
