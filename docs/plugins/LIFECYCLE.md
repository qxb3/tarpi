# Plugin lifecycle

1. **Resolve** — `add` resolves a local path, Git URL, or GitHub `owner/repo` shorthand to
   a commit (default HEAD) and records the source, requested ref, and commit. A root
   `[group]` manifest lists member plugin directories; the CLI presents an all-off
   checklist, accepts a direct `repo:member` selector, or installs all members, then
   installs the selected members from the same clone. Each install builds in a unique
   staging directory; the registry lock serializes commits.
2. **Build** — `cargo build --release` runs with JSON diagnostics, produces the cdylib,
   captures optional declared `lib/` assets, archives `Cargo.lock`, and writes build logs.
   Failure removes staging and leaves the registry untouched.
3. **Validate** — manifest schema, id/path safety, relative artifact paths, ABI, symbol
   presence, and SHA-256 checksums for the cdylib and assets are checked before commit.
4. **Commit** — registry and artifacts are committed atomically. Same-source adds update
   idempotently; a different source requires `--replace`. Updates preserve the enabled flag
   unless `--disabled` is passed.
5. **Load** — on a non-disabled process, gates are evaluated, the registry is read,
   load order is deterministic (soft `requires`, then plugin id), checksums are verified,
   shared libraries under the plugin's `lib/` assets are preloaded, the library is opened,
   `tarpi_plugin_v1` resolved, ABI negotiated, `init` called, and registrations validated.
   Duplicate/invalid registrations are rejected.
6. **Run** — callbacks run on the UI thread or worker lanes as documented. Toggling a
   plugin disable/reactivates live where possible; screens/modals/providers may only
   disappear on the next frame/request, never leave dangling callbacks. New plugins become
   active on the next run.
7. **Fault** — a panic (caught by the SDK boundary) or repeated worker timeout quarantines
   the plugin and stops its callbacks. `/plugins` shows the fault and log tail. Restarting
   the process after fixing settings/plugin state reactivates it.
8. **Remove** — `remove <repo>` (optionally `<repo>:<member>` or `<repo>#<member>`) deactivates and deletes
   binaries/meta while keeping the plugin's data directory unless `--purge`. Removed
   plugins cannot be called; a restart is required to fully unload an already loaded
   library.
9. **Shutdown** — `shutdown` callbacks run, workers are cancelled/joined, and handles are
   released. Hot reload and in-process unload are non-goals.

Management commands and `/plugins` never load plugin code, including under
`--disable-plugins`.
