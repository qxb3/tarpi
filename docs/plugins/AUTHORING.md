# Authoring plugins

## Layout

```text
my-plugin/
  Cargo.toml
  tarpi-plugin.toml
  src/lib.rs
```

`Cargo.toml`:

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
tarpi-plugin = { git = "https://github.com/qxb3/tarpi", tag = "plugin-sdk-v1.1.0" }
serde_json = "1"
```

`tarpi-plugin.toml`:

```toml
[plugin]
id = "com.example.my-plugin"
name = "My Plugin"
version = "0.1.0"
abi = 1
description = "What this plugin does."
# Optional:
# crate = "my-plugin"
# requires = ["other.plugin.id"]
# assets = ["lib/libfoo.so", "*webgpu_dawn*"]
```

The manifest `id` must match `Plugin::ID` and be a safe reverse-DNS style id; it is an
internal namespace key, while users identify the plugin by its repository (full URL or
GitHub `owner/repo`). Artifacts and declared `lib/` assets are validated and SHA-256
pinned at install. An asset pattern may
use `*`/`?` in its final component to pick the platform library the build produced (a
wildcard may match no files when that dependency is not linked on the target). Installed
shared libraries under `lib/` are preloaded before the plugin artifact so its runtime
dependencies resolve from the plugin's own directory.

## Grouped repositories

A repository can hold several plugins. Put a group manifest at the repository root:

```toml
[group]
name = "My plugin collection"        # optional
description = "Several related plugins."  # optional
paths = ["plugin-a", "plugin-b"]     # plugin directories inside the repo
```

Each listed directory needs its own `tarpi-plugin.toml` (with a unique internal `id`)
and `Cargo.toml`. `tarpi plugin add owner/repo` clones once, shows a CLI checklist
starting with all members off (`Space` toggles, `a` toggles all, `Enter` installs,
`Esc` cancels), and installs the selected members. `tarpi plugin add owner/repo:plugin-a`
installs one member directly, and `--all` installs every member without prompting. Paths
must be relative, stay inside the repository, and not be duplicated.

## Minimal plugin

```rust
use tarpi_plugin::*;

struct Hello;

impl Plugin for Hello {
    const ID: &'static str = "com.example.hello";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register_command(CommandRegistration {
            name: "hello".into(),
            aliases: vec![],
            description: "Say hello".into(),
            usage: None,
            args_schema: json!({"type": "object"}),
            hidden: false,
        });
        api.register_hook("app.tick", 0);
        Ok(())
    }

    fn hook(&mut self, _api: &mut Api, _hook: &str, _payload: serde_json::Value)
        -> PluginResult<HookOutcome> {
        Ok(HookOutcome::Pass)
    }
}

export!(Hello);
```

`export!` emits the stable `tarpi_plugin_v1` symbol and catches panics at the boundary.

## Build and install

```sh
tarpi plugin add file:///absolute/path/to/my-plugin   # source build (default; working tree)
tarpi plugin add owner/repo
tarpi plugin add owner/repo --prebuilt                # release archive (no cargo/rustc)
tarpi plugin add ./my-plugin-0.1.0-x86_64-unknown-linux-gnu.tar.gz --prebuilt  # offline
```

For a local directory (a plain path or `file://` URL) source builds read the folder
directly: `tarpi-plugin.toml` is loaded from it to tell a single plugin from a group,
and the folder is copied as-is (skipping `.git/` and `target/`). Git is not required,
committing is not required, and uncommitted edits and untracked files are included; a
deterministic content id stands in for the commit. `--rev` applies only to Git URL
sources, not local directories.

`add` clones/copies the repo, pins the commit, builds release, captures the cdylib and
declared assets, checks ABI and manifest, and atomically updates the registry. Failed
builds leave the registry unchanged. Cargo build output is streamed to stderr by
default; pass `--quiet` to suppress progress and build logs. Use `--disabled` to
install without enabling, `--rev <rev>` to pin a revision, `--all` to install every
member of a grouped repository without prompting, and `--replace` to replace a plugin
from another source.

## Prebuilt releases

Source build remains the default. `--prebuilt` is explicitly opt-in; there is no
`--source` flag and no automatic fallback between source and prebuilt installs. A
prebuilt install never runs `cargo` or `rustc`.

### Release tags and metadata

- Single-plugin repository: tag `v<version>` (from `tarpi-plugin.toml` `version`).
- Grouped repository member: tag `<member-dir>-v<version>`; nested member paths join
  with `-` (for example `plugin-one-v0.4.0`).
- Each GitHub Release carries one combined `prebuilt.json` asset. Artifact `file`
  values are relative to the release download base URL
  (`https://github.com/<owner>/<repo>/releases/download/<tag>/`), so asset sets can be
  relocated without rewriting metadata:

```json
{
  "schema": 1,
  "source_commit": "<full git commit sha>",
  "plugins": {
    "<plugin-id>": {
      "version": "<plugin version>",
      "abi": 1,
      "artifacts": {
        "<target-triple>": {
          "file": "<archive filename>.tar.gz",
          "sha256": "<archive sha256>",
          "size": 1234567,
          "abi_minor": 2,
          "sdk_tag": "plugin-sdk-v1.1.0",
          "manifest_sha256": "<manifest.json sha256>"
        }
      }
    }
  }
}
```

Installer validation: schema version, plugin id/version/ABI, exact target match,
`source_commit` against the cloned source checkout, required fields, and archive
SHA-256/size before extraction. Without `--rev`, when the derived release tag exists in
the cloned repository, binding uses that tag's commit and manifest (so later default
branch commits do not break installing an existing release); an explicit `--rev` binds
to the requested checkout. Missing plugin entries or unsupported targets fail
clearly and list the available entries/targets.

### Archive contract

Deterministic `.tar.gz` archive (`plugin.so|plugin.dylib|plugin.dll` matching target):

```text
plugin.<ext>
lib/...        # resolved declared assets (same lib/ layout as source installs)
manifest.json  # serialized PluginManifest used for this build
build.json     # source_commit, target, abi_minor, sdk_tag, built_at
```

No `prebuilt.json` is embedded in archives. Extraction is strict: relative paths only,
no `..`/absolute/backslash paths, no symlinks/hardlinks/special files, bounded entry
count and uncompressed bytes, only expected top-level entries, no duplicates.
`manifest.json` must match the source manifest, `build.json` target must equal the host
target, `manifest_sha256` and SDK/ABI fields must match `prebuilt.json`, the descriptor
(`tarpi_plugin_v1`) must match id/version/ABI, every declared `lib/` asset must be
present, and undeclared `lib/` files are rejected.

### Target matrix

Plugins mirror tarpi's released binary targets (Android/Termux kept distinct from Linux
GNU):

- `x86_64-unknown-linux-gnu`
- `aarch64-unknown-linux-gnu`
- `armv7-unknown-linux-gnueabihf`
- `x86_64-pc-windows-gnu`
- `aarch64-linux-android`
- `armv7-linux-androideabi`
- `x86_64-linux-android`

A plugin that cannot build a target omits it from its release metadata and documents the
gap. Installing a missing target fails with the available target list.

### Local packaging and verification (`tarpi-plugins`)

The collection workflow lives in `tarpi-plugins/.github/workflows/release.yml` and uses
`scripts/prebuilt.py`:

```sh
# Validate tag/member/version/manifest consistency and print the target matrix.
python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-git-sync-v0.4.0

# Package one already-built cdylib into a deterministic archive + metadata fragment.
python3 scripts/prebuilt.py package --root . --member tarpi-git-sync \
  --target x86_64-unknown-linux-gnu --target-dir target \
  --binary target/x86_64-unknown-linux-gnu/release/libtarpi_git_sync.so \
  --source-commit "$(git rev-parse HEAD)" --built-at "$(git show -s --format=%ct HEAD)" \
  --out-dir dist --meta-out meta/meta-dev.qxb3.tarpi-git-sync-x86_64-unknown-linux-gnu.json

# Merge downloaded fragments into one prebuilt.json and verify archives.
python3 scripts/prebuilt.py collect --input artifacts --out dist/prebuilt.json
python3 scripts/prebuilt.py verify-archive --archive dist/<archive>.tar.gz

# End-to-end offline verification with the host binary.
tarpi plugin add dist/<archive>.tar.gz --prebuilt
tarpi plugin list --json
```

Prebuilt installs record origin (`prebuilt` vs `source`), release tag, target, archive
filename/SHA-256, SDK tag, ABI minor, and source commit in `registry.json` (schema
version 2). Offline archive installs store `prebuilt.offline: true`, use
`manifest.json`/`build.json` as provenance, and use `source_commit` when present or the
archive SHA-256 prefix as the deterministic store key fallback.

## Rules

- `init` registers hooks/commands/providers/settings; keep it fast and side-effect light.
- All plugin data writes go under `plugins_dir/data/<id>` (SDK helpers expose `plugin_dir`).
- Never call host methods on the wrong lane: UI-thread host calls only from UI callbacks;
  worker callbacks may call `read`, `log`, `worker.cancelled`, and `service.call`.
- Return `PluginResult`/`PluginError` instead of panicking; a panic quarantines the plugin.
- Bump `version` with behavior changes; keep the SDK tag pinned.
