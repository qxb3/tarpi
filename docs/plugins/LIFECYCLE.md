# Plugin lifecycle

1. **Resolve** — `add` resolves a local path, Git URL, or GitHub `owner/repo` shorthand to
   a commit (default HEAD) and records the source, requested ref, and commit. A root
   `[group]` manifest lists member plugin directories; the CLI presents an all-off
   checklist, accepts a direct `repo:member` selector, or installs all members, then
   installs the selected members from the same clone. Source build is the default; with
   `--prebuilt` the same source resolution/clone provides `source_commit` binding and
   source manifests for release verification (when no `--rev` is given and the derived
   release tag exists in the clone, binding resolves at that tag's commit/manifest so
   post-release default-branch commits do not break existing releases). An existing local `.tar.gz` argument with
   `--prebuilt` takes the offline archive path and does not clone or use the network.
2. **Build (source, default)** — `cargo build --release` runs with JSON diagnostics,
   produces the cdylib, captures optional declared `lib/` assets, archives `Cargo.lock`,
   and writes build logs. Failure removes staging and leaves the registry untouched.
   **Prebuilt (`--prebuilt`)** — resolve the release tag (`v<version>` or grouped
   `<member-dir>-v<version>`), fetch the single combined `prebuilt.json`, verify
   `source_commit`, select the exact host target artifact, stream the download to bounded
   staging while checking size and SHA-256, and strictly extract the `.tar.gz` (plugin
   binary, `lib/` assets, `manifest.json`, `build.json`). Network/download/extraction
   failures remove staging and never touch the registry. Host target detection is
   compile-time (no rustc required).
3. **Validate** — source path: manifest schema, id/path safety, relative artifact paths,
   ABI, symbol presence, and SHA-256 checksums for the cdylib and assets. Prebuilt path:
   schema/plugin id/version/ABI match, `source_commit` match with clone, exact target,
   archive size/SHA-256, `manifest.json` match/sha256, `build.json` target/SDK/ABI/source
   commit, `tarpi_plugin_v1` descriptor id/version/ABI, declared `lib/` assets, archive
   file-list safety, and no undeclared/extra entries. Offline archives validate from
   their own `manifest.json`/`build.json` against the host target.
4. **Commit** — registry and artifacts are committed atomically using the existing
   staging/backup/rollback path; registry/schema writes are atomic and entry checks verify
   artifact/assets checksums. Same-source source/prebuilt installs update idempotently and
   may switch origin (`source` <-> `prebuilt`) while preserving the enabled flag; a
   different source requires `--replace`. Registry schema version 2 records the optional
   `prebuilt` origin metadata (release tag, target, archive filename/SHA-256, SDK tag/ABI
   minor, source commit, offline flag); `plugin list`/`/plugins` show prebuilt vs source
   and target. Offline archive installs use `source_commit` when present, otherwise the
   archive SHA-256 prefix as the deterministic store key fallback. Updates preserve the
   enabled flag unless `--disabled` is passed.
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
`--disable-plugins`. Prebuilt installs never invoke cargo/rustc; disabled runs never
fetch or open prebuilt binaries, and binaries/archives/registry/cache stay local and are
never synced.

## Failure behavior

- Unsupported target or missing plugin entry: fails before download with the available
  targets/entries listed; no auto-fallback to source.
- Metadata/source-commit/checksum/size/manifest/descriptor/asset mismatch: fails clearly,
  removes temporary download/staging files, and leaves registry/artifacts unchanged.
- Offline archive missing/invalid/truncated/wrong-target: fails without clone/network and
  leaves existing installs intact.
- Source build failures remain unchanged (atomic rollback, staging cleanup).
- There is no automatic prebuilt fallback for source installs and no `--source` flag.
