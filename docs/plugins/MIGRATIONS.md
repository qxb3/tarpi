# Migrations

The base tarpi binary keeps the plugin runtime, host surfaces, and wire protocols. Moved
providers/tools live in independent Git repositories pinned to the SDK tag. Do not vendor
their sources into tarpi.

## 12.1 Tools -> `tarpi-tool-call`

Repo: https://github.com/qxb3/tarpi-tool-call (local: `~/Dev/projects/tarpi-tool-call`)
Plugin id: `dev.qxb3.tarpi-tool-call` (release tag `v0.1.0`)

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tool-call
```

- With the plugin enabled, all eight legacy tools (`roll_dice`, `random_choice`,
  `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`)
  are offered with matching definitions/results/traces; `ask` uses the generic pending
  input path.
- Without the plugin, or with `--disable-plugins`: no tools are offered; tool calls get
  normal missing-tool errors. Core keeps only wire types, runner, hooks, and test
  fixtures.

| Before (built in) | After |
| --- | --- |
| tools always available | install/enable `tarpi-tool-call` |
| no plugin flag | `tarpi plugin disable dev.qxb3.tarpi-tool-call` or `--disable-plugins` for no tools |

## 12.2 Embeddings -> tract / onnx / m2v plugins

Base exposes only `Api`. Saved `embeddings.yaml` remains unchanged; local connections
become unavailable until their runtime plugin is active.

| Local kind/runtime | Plugin repo | Plugin id |
| --- | --- | --- |
| `local_onnx/tract` | https://github.com/qxb3/tarpi-tract-embed (`~/Dev/projects/tarpi-tract-embed`) | `dev.qxb3.tarpi-tract-embed` |
| `local_onnx/ort` | https://github.com/qxb3/tarpi-onnx-embed (`~/Dev/projects/tarpi-onnx-embed`) | `dev.qxb3.tarpi-onnx-embed` |
| `local_m2v` | https://github.com/qxb3/tarpi-m2v-embed (`~/Dev/projects/tarpi-m2v-embed`) | `dev.qxb3.tarpi-m2v-embed` |

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tract-embed
tarpi plugin add https://github.com/qxb3/tarpi-onnx-embed
tarpi plugin add https://github.com/qxb3/tarpi-m2v-embed
```

Old release variants (`-tract`, `-onnx`, `-tract-onnx`) and per-variant AUR packages
collapse to one Api-only tarpi package plus optional plugin repos. Disabling a runtime
plugin mid-session removes its option/unavailable connections fail cleanly with guidance.

## 12.3 Sync -> `tarpi-git-sync`

Repo: https://github.com/qxb3/tarpi-git-sync (local: `~/Dev/projects/tarpi-git-sync`)
Plugin id: `dev.qxb3.tarpi-git-sync` (provider id `git`, release tag `v0.1.0`)

```sh
tarpi plugin add https://github.com/qxb3/tarpi-git-sync
```

| Before | After |
| --- | --- |
| built-in `tarpi git-sync ...` | plugin provider `git`; `tarpi git-sync ...` compatibility alias |
| `sync.git:` config | unchanged raw `sync.git:` config parsed by plugin |
| `remote/git*` caches/workspaces | preserved; plugin adopts existing cache dirs |
| `connect --use git` | requires git plugin; fails with guidance if absent |
| `serve` / `connect --use server` | built into tarpi, works with `--disable-plugins` |

Existing `.item-settings` scope names are preserved. New plugin category names
`x.<plugin-id>.<category>` are additive; old peers ignore unknown names validly. Use
`tarpi sync --provider git --status` or `tarpi git-sync --status`.
