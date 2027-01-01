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
tarpi plugin add file:///absolute/path/to/my-plugin
tarpi plugin add owner/repo
```

`add` clones/copies the repo, pins the commit, builds release, captures the cdylib and
declared assets, checks ABI and manifest, and atomically updates the registry. Failed
builds leave the registry unchanged. Cargo build output is streamed to stderr by
default; pass `--quiet` to suppress progress and build logs. Use `--disabled` to
install without enabling, `--rev <rev>` to pin a revision, `--all` to install every
member of a grouped repository without prompting, and `--replace` to replace a plugin
from another source.

## Rules

- `init` registers hooks/commands/providers/settings; keep it fast and side-effect light.
- All plugin data writes go under `plugins_dir/data/<id>` (SDK helpers expose `plugin_dir`).
- Never call host methods on the wrong lane: UI-thread host calls only from UI callbacks;
  worker callbacks may call `read`, `log`, `worker.cancelled`, and `service.call`.
- Return `PluginResult`/`PluginError` instead of panicking; a panic quarantines the plugin.
- Bump `version` with behavior changes; keep the SDK tag pinned.
