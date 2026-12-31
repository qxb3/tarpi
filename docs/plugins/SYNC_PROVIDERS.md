# Sync providers

## Providers

`sync.use` selects `server` (built into tarpi) or a plugin provider id. `tarpi sync`
supports `--provider <id>`, `--once`, `--pull`, `--push`, `--status`, and `--set-items`.
`tarpi connect --use <id>` selects a provider for one run; `tarpi connect` with
`use: server` keeps the built-in server path. `tarpi git-sync ...` is a compatibility
alias for provider `git`.

Raw `sync.<provider-id>` sections in `config.yaml` are preserved verbatim for plugins.
`sync.server` and the list shorthand `sync: [items]` stay host-owned. Existing
`remote/git*` caches/workspaces and `.item-settings` scope behavior are preserved.

## provider `git`

Install and enable `dev.qxb3.tarpi-git-sync`:

```sh
tarpi plugin add https://github.com/qxb3/tarpi-git-sync
```

Config keeps the existing schema:

```yaml
sync:
  use: git
  git:
    remote: https://github.com/me/tarpi-data.git
    branch: main
    path: /tarpi/data/
    auth: auto        # auto | ssh | token | helper
    token_env: TARPI_GIT_TOKEN
    clean_api_keys: true
    interval_secs: 60
```

If the git plugin is absent/disabled, explicit git requests fail with install guidance;
background git sync skips with a warning; server sync and chat keep working. There is no
silent fallback.

## Provider worker contract

`sync.prepare -> workspace_key, warnings, writable_scope`, `sync.open -> session_token,
capabilities, interval_secs, clean_api_keys, state_dir`, `sync.head -> revision, entries,
unreadable, scope`, `sync.fetch(paths, revision) -> blobs`, `sync.commit(expected_revision,
puts, deletes) -> committed|conflict|failed`, optional `sync.set_scope`, `sync.status`,
and `sync.close`. The host owns validation, scope filtering, scanning/hashing, planning,
conflicts, atomic local writes, base advancement, retries, and session shutdown.
Paths not allowed by host scope validation are ignored or rejected; hooks cannot bypass
byte/scope validation.

## Plugin categories

A plugin registers categories (`category`, label, clean/merge capabilities). Items are
namespaced `x.<plugin-id>.<category>`; the reserved `settings` category maps to the
plugin's `settings.json`. A category's data lives under
`plugins/data/<id>/sync/<category>/` and remote path
`plugins/<id>/sync/<category>/...`. Category clean/merge worker ops are optional.
Unknown `x.*` names are preserved in `.item-settings` and ignored by peers/servers that
do not know them. `serve` advertises supported categories in the additive `extra_items`
field of `hello`; old peers ignore it. Core paths remain untouchable from plugin hooks.

## Hooks

`sync.session.before/after`, `sync.round.before/after`, `sync.plan` (filter/drop actions),
`sync.pull.before/after`, `sync.push.before/after`, `sync.delete.before/after`,
`sync.conflict`, `sync.scope.changed`, and `sync.error`. Host calls `sync.providers`,
`sync.status`, `sync.scope`, and `sync.trigger` expose provider/status/scope and trigger
rounds with completion events.
