# Sync providers

## Providers

`sync.use` selects `server` (built into tarpi) or a plugin provider id. `tarpi sync`
supports `--provider <id>`, `--once`, `--pull`, `--push`, `--status`, and `--set-items`.
`tarpi connect --use <id>` selects a provider for one run; `tarpi connect` with
`use: server` keeps the built-in server path. A sync provider may declare top-level CLI
aliases in `SyncProviderRegistration.cli_aliases`; the host routes each active alias to
`tarpi sync --provider <id>` using the host sync engine. `tarpi git-sync ...` is such an
alias declared by the `git` provider plugin, preserving the compatible invocation.

Raw `sync.<provider-id>` sections in `config.yaml` are preserved verbatim for plugins.
`sync.server` and the list shorthand `sync: [items]` stay host-owned. Existing
`remote/git*` caches/workspaces and `.item-settings` scope behavior are preserved.

## Provider plugin implementations

The built-in `server` provider stays in tarpi. The `git` provider is implemented by
[tarpi-git-sync](https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-git-sync); install, configuration, auth,
conflict and history docs live in that repository's
[docs/USAGE.md](https://github.com/qxb3/tarpi-plugins/blob/main/tarpi-git-sync/docs/USAGE.md).

## Provider worker contract

`sync.prepare -> workspace_key, warnings, writable_scope`, `sync.open -> session_token,
capabilities, interval_secs, clean_api_keys, state_dir`, `sync.head -> revision, entries,
unreadable, scope`, `sync.fetch(paths, revision) -> blobs`, `sync.commit(expected_revision,
puts, deletes) -> committed|conflict|failed`, optional `sync.set_scope`, `sync.status`,
and `sync.close`. The host owns validation, scope filtering, scanning/hashing, planning,
conflicts, atomic local writes, base advancement, retries, and session shutdown.
Paths not allowed by host scope validation are ignored or rejected; hooks cannot bypass
byte/scope validation. `sync.status` returns provider-owned `lines` (the host prints them
verbatim) and machine-readable `details`; core never formats provider-specific config keys.
Provider CLI aliases are validated like plugin CLI commands, must not collide with built-in
or reserved command names or other CLI commands/aliases, and are hidden while the provider
plugin is absent, disabled, faulted, or removed.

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
