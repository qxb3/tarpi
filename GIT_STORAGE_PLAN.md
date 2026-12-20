# Git-backed storage for `sync:` (GitHub, GitLab, self-hosted, any Git remote)

## Goal

Add a Git-repository storage provider to tarpi's existing sync system. The repository can be private or public (GitHub, GitLab, Codeberg, a self-hosted Gitea/Forgejo, or any bare Git repo) and stores the same shared data the existing `serve` / `connect` sync shares: chats, characters, personas, lorebooks, API settings, formatting, system prompts, embeddings, and presets according to `sync: items:`.

It must:

- work **alongside** the existing `serve` / `connect` sync, not replace it;
- reuse the existing scope/merge/conflict rules so both providers behave the same way;
- be fast and network-efficient: no full clone or worktree, incremental fetch/push, one batched commit per change, no rescanning or rehashing unchanged files;
- stay a generic Git provider; GitHub is just a remote URL, not a special case;
- keep credentials out of the repository and config, and make public repositories an explicit, heavily warned choice.

## Current sync model (the pieces to reuse)

The existing sync is mostly provider-neutral already:

- `mirror::Scope` selects categories: `chat`, `api`, `formatting`, `system`, `config`, `preset`.
- `mirror::Scanner` lists shared files and keeps content hashes between scans.
- `mirror::plan(base, local, remote)` does the three-way merge:
  - local-only change → push;
  - remote-only change → pull;
  - deletes propagate;
  - modified-vs-deleted keeps the modified copy;
  - both sides changed → newer wins and the older copy is kept as `<file>.conflict-<time>`;
  - unreadable/missing-side guards prevent wiping everything after a storage or mount disappears.
- `connect.rs` keeps `.sync-state.json` (path → last agreed hash) beside its data copy and applies actions using `mirror::plan`; `serve.rs` exposes a remote manifest/files.
- `mirror::valid_path`, `write_atomic`, temp/conflict-name filtering, size limits, and `describe` are shared rules.

The Git provider should plug a Git remote manifest and Git blob transport into the same engine. The existing TCP `serve` / `connect` provider remains unchanged in behavior and protocol.

## Configuration

Make each direct child of `sync:` a named provider category, plus a `use:` selector that chooses the default provider for `tarpi connect` (and automatic sync). The existing `serve` / `connect` feature becomes the `server` category; Git-backed storage is the generic `git` category. The key is `git`, not `github`, because the same code works with GitHub, GitLab, Codeberg, and self-hosted remotes — GitHub is configured by its URL.

```yaml
sync:
  # Default provider for `tarpi connect` when --use is not passed.
  # Values: server | git. Omitted: server (backward compatible).
  use: server

  # Existing serve / connect feature, now its own category.
  server:
    serve_url: 192.168.1.20:7878
    serve_trust_all: false
    encrypted: true
    clean_api_keys: true
    items: [chat, api, system]

  # Existing names are legacy aliases for server (including the serving-side
  # `sync: items:` list form `sync: [chat, api, system]`).
  # Git-backed storage: works with GitHub, GitLab, Codeberg, Gitea, or any
  # bare Git remote (HTTPS or SSH).
  git:
    remote: git@github.com:you/tarpi-data.git
    branch: main
    # Optional subdirectory in the repository. Omit for a dedicated repo
    # whose root holds the tarpi files.
    path: tarpi
    items: [chat, api, formatting, system, config, preset]
    # Remove api_key values from api.yaml and embeddings.yaml when syncing.
    # true is the safe default; false stores raw API keys in the repository.
    clean_api_keys: true
    # explicit acknowledgement that the repository may be public

`sync.use` picks the provider that `tarpi connect` runs by default (and the default provider for any automatic/status sync path). Explicit CLI selection always wins for that invocation without rewriting the config:

```
tarpi connect                  # uses sync.use (server here)
tarpi connect --use server     # force the existing serve / connect TCP provider
tarpi connect --use git        # force the Git repository provider
```

`tarpi connect --use <server|git>` validates that the named provider block exists and has the needed settings before starting; an invalid/missing provider is a clear error, not a silent fallback. `tarpi serve` remains the server provider's server-side command. Existing flat `sync:` configs without `use:` continue to default to `server`, so current users are unaffected; `sync: [chat, api, system]` still means the legacy `server` item list.

Also support a named provider form if useful later (`sync.<name>: { kind: git, ... }`), with `server` and `git` as the built-in categories and `use:` reserved (not a provider name). Useful remote examples:

```yaml
remote: git@github.com:you/tarpi-data.git
remote: https://gitlab.com/you/tarpi-data.git
remote: ssh://git@git.example.org/srv/git/tarpi-data.git
```

Backward compatibility:

- Current flat keys (`serve_url`, `serve_trust_all`, `encrypted`, `items`) and the serving `sync: [...]` form are parsed as `sync.server`; old behavior is preserved.
- The generated config template and docs move to the nested `sync.server:` / `sync.git:` shape.
- Validation checks each provider independently: valid scope names, non-empty remote, valid branch/path, known auth mode, no provider key named like a retained setting by accident.
- If `config` is shared through a provider, the machine-local provider definitions (especially the local `git:` remote/auth settings and `serve_url`) must survive a shared `config.yaml` pull instead of being overwritten by another device's sync setup.

## Repository layout

- Files are stored at their existing relative paths (`chats/...`, `characters/...`, `system-prompt.jsonl`, ...) under optional `path:`.
- The Git commit tree is the remote manifest; no extra manifest file needs to live in the repository.
- Only files in the configured `items` scope are ever read, written, or deleted. Unrelated files already present in the repository at other paths are left untouched.
- Never store per-machine state in the repo: no token, `serve-token`, `.sync-state.json`, `remote/`, `dictionary.txt`, `command_history`, temp files, conflict copies, or local `.m2v` files.
- First push creates the branch/orphan commit if the remote branch is absent. If the repository already contains files at the configured prefix, treat them like an existing remote for the normal three-way merge.

## Smart, efficient sync design

Keep a per-provider cache outside the data folder (for example `~/.config/tarpi/remote/git-<name>/` owning `.sync-state.json` plus a bare Git repository). Use the system `git` executable/plumbing so SSH agents, credential helpers, host keys, HTTPS tokens, and self-hosted servers all work without reimplementing Git auth. Do not keep a working-tree checkout.

Each sync round:

1. **Local scan:** run or reuse `mirror::Scanner` so only files whose stat/data changed are rehashed; build local entries and content hashes.
2. **Incremental fetch:** `git fetch` only the configured remote branch into the bare cache, with tags disabled. If the remote commit is unchanged since the last successful round, skip remote tree comparison and skip push when local is also unchanged (pure no-op round).
3. **Remote manifest:** read the remote tree with `git ls-tree -r -z` from the fetched commit. Map paths → blob OIDs/sizes. Never checkout or clone the working tree.
4. **Three-way plan:** compare base state (path → last agreed path hash/blob), local entries, and remote entries using `mirror::plan`. Restrict actions to the provider scope, apply unreadable/empty-side guards, and leave unchanged/out-of-scope paths alone.
5. **Transfer only changed blobs:** 
   - pull changed paths with `git cat-file --batch` (single process for all needed blobs), honor size limits, write atomically preserving remote mtimes where available;
   - push only changed/new local files: hash just those files (`git hash-object --stdin-paths` or a batched loop), build the new tree with Git plumbing (`update-index --cacheinfo`/`mktree`/`commit-tree`) against the fetched remote tree, never touching a worktree;
   - batch all changes for the round into one commit and one `git push` (no force). On non-fast-forward rejection, re-fetch and replan once or twice with a clear failure if it still races.
6. **Conflict handling:** use the same rules as `serve` / `connect`; keep the losing copy locally as `<file>.conflict-<time>` and do not commit conflict copies. Git has no per-file filesystem mtime, so use the last commit timestamp for that path only when a real both-sides-changed conflict needs tie-breaking (ordinary adds/updates/deletes compare blob OIDs). Never drop a change from the side that deleted the other.
7. **State save:** after each successful round save the new base mapping and remote commit OID. If a provider fails midway, keep local files and state consistent so the next round retries without data loss.
8. **Safety guards:** preserve the existing empty-remote/empty-local wipe protection, `valid_path` traversal checks, `is_temp_name` exclusions, size cap, atomic writes, and bounded retry/timeout behavior. Reject malformed remote tree entries or paths outside the scope.
9. **Concurrency/coordination:** serialize sync rounds globally (or per data root) with a lock so `server` and `git` providers never overwrite each other mid-round. Run one provider at a time; after a provider applies pulls, refresh the local scanner baseline so the next provider sees the new files as the current baseline rather than as local edits to push back accidentally. Overlapping scopes are allowed and converge on the next pass.

## Conflicts between devices

The Git provider must behave like the existing sync: **file-level three-way merge**, not a line/message merge. Each device stores its own base map (path → last agreed hash + remote commit OID), and every round compares `base / local / remote` with `mirror::plan`. Chat JSONL files, cards, and YAML settings are treated as whole files; two devices editing the same chat concurrently produce a conflict copy rather than a merged transcript.

| Situation | Result |
| --- | --- |
| Only one side changed a path | Pull or push that version normally. |
| Both sides changed the same existing path, or both created the same path with no base | Winner is newer by local mtime vs remote last-commit time for that path; loser kept locally as `<file>.conflict-<time>`, never committed or pushed. Remote wins ties. |
| One side modified a path, the other deleted it | The modification wins; the delete is not propagated. |
| One side deleted a path, other side unchanged | Delete propagates. |
| Both sides deleted | Settled, no action. |
| Local file was saved by the app after the scan but before a pull/delete | `copy_unchanged` check aborts that path for this round; local file stays intact and the next round settles it as a conflict if needed. |
| Remote history was force-pushed or rewritten by another tool | Fetch updates the cache ref only (never push with force); the new remote tree is treated as remote content against the base map and merged normally. |
| Another device pushed between our fetch and push | Push is rejected without force; re-fetch the new head, reset the round's remote view to it, replan against the same base/local state, apply conflict actions, and retry a bounded number of times. Only non-fast-forward races are retried; auth/protected-branch errors fail clearly. |
| Device offline for a while | Its local edits remain compared against its last base; next round pulls remote changes and conflicts only where both changed the same path. |

Additional points:

- `mirror::plan` is already provider-neutral; the Git provider must preserve its add/update/delete/conflict semantics and its empty-remote/empty-local wipe guards rather than inventing a separate merge path.
- Git does not store per-file filesystem mtime. Use the last commit touching a path only when a true both-sides-changed conflict needs the newer-wins tie-break. Clock skew between devices can choose either winner, but the loser is always kept as a conflict copy, so no version disappears.
- Conflict copies stay local and are filtered by `is_temp_name`; they are never synced through Git. Status/log output should list paths and whether local or remote won so the user knows to inspect the copy.
- When `server` and `git` providers share overlapping scopes, run them in a deterministic order under the global lock. They keep separate base maps; a pull by one provider is a normal local change to the next provider and may propagate, while a conflict created by one is local-only and is not uploaded by the other. Refresh the scanner baseline after each provider so the next pass does not mistake pulled data for an unsolicited local edit.
- Conflict detection must stay cheap: compare blob OIDs/hashes from the existing base map first; only paths where both sides differ from base need blob hashing, downloads, or a path commit-time lookup.

## Visibility and security

- Private repositories are the default recommendation; HTTPS/SSH transport security is delegated to system Git.
- **API keys are cleaned by default on both providers.** `sync.server.clean_api_keys` and `sync.git.clean_api_keys` are separate booleans, both defaulting to `true`. When true, synced `api.yaml` and `embeddings.yaml` have every `api_key` / `*_api_key` field blanked; connection URLs/models/settings still sync, each device keeps its own keys locally, and pulling merges the local keys back into the cleaned config. Setting a provider's `clean_api_keys: false` explicitly opts into syncing raw API keys over that provider (server wire or Git repository) — status and sync warnings call this out, and the option is independent per provider.
- When `clean_api_keys` is true, the server provider cleans on both ends (server manifest/get hashes and content are cleaned, uploads are cleaned and server-local keys merged; client hashes/upload/pull preserve local keys), and the Git provider cleans local blobs before commit/push and merges local keys on pull/migrate; no raw key bytes are transferred through that provider.
- Public repositories are explicitly allowed for users who opt in (`public: true`), with a clear warning that chats, character cards, system prompts, and config are plaintext and permanent in Git history. `clean_api_keys` remains a separate option; leaving it true keeps API keys out of the repository even on a public one.
- Credentials: `auto` uses system Git (SSH agent, credential helper, `GIT_ASKPASS`); `token` reads from an environment variable named by `token_env` (default `TARPI_GIT_TOKEN`) and never writes it to config/repo; `ssh` forces SSH key auth; `helper` delegates to Git credential helper. Keep token out of command-line args where process listings could see it. Reject remote URLs containing embedded passwords/tokens in docs/validation warnings.
- Document that deleting files later does not remove them from Git history.
- Do not run arbitrary repo hooks from the fetched repo; use plumbing commands on the local bare cache with hooks disabled (`--no-verify` where applicable, avoid executing remote content).

## Commands, lifecycle, and existing sync coexistence

- Provider configuration lives under the same `sync:` section; both `server` and `git` blocks may be present at once and are independent. `sync.use` selects the default provider for `tarpi connect`, while `--use server` and `--use git` override it per invocation.
- Proposed lifecycle:
  - `tarpi connect` dispatches to the provider selected by `sync.use` (default `server`); `tarpi connect --use server` / `tarpi connect --use git` force either provider for that run only;
  - `tarpi git-sync [--status] [--once] [--pull] [--push] [--migrate]` (or a focused subcommand name chosen during implementation) for explicit Git provider runs/status, plus configured background interval and a safe sync attempt on quit/startup when enabled;
  - keep existing `tarpi serve` / `tarpi connect` behavior and config compatibility intact; `tarpi serve` remains the server provider's server-side command, and `tarpi connect` with `sync.use: server` behaves exactly as before;
  - status/log/reporting includes provider name, last round counts, last commit/error, and conflict list without printing secrets;
  - background scheduling coalesces/debounces local edits and skips overlapping rounds; one failed provider does not block the other.
- Scope defaults for `git` use the legacy set (`chat`, `api`, `system`) unless `items` is listed, with `clean_api_keys: true` cleaning API/embedding keys by default; `clean_api_keys: false` on either provider is an explicit raw-key opt-out reported in status/warnings.

## Documentation and tests

- Update `docs/REFERENCE.md` and config template with nested `sync.server:` and `sync.git:` examples, private/public setup, GitHub/GitLab/self-hosted remotes, auth, CLI usage, and how it coexists with `serve` / `connect`.
- Unit tests: config parsing (old flat map, old list form, nested `server`, `git`, validation errors, multi-provider), scope filtering, legacy config migration.
- Integration tests with temporary bare Git repos (`file://` remotes, no network): first push/pull, round-trip across two devices, only-changed-blobs fetch/push, no-op round performs no commit, local/remote add/update/delete, both-sides conflicts + conflict copy, delete-vs-modify, unreadable/empty-side guards, rejected push retry, subdirectory prefix preserving unrelated files, branch missing creation, scope narrowing, `clean_api_keys` default cleaning / raw opt-out / local key merging on private and public configs, public opt-in, auth/env handling, bad remote/branch/path errors.
- Live-harness scenarios exercising config parsing and git sync alongside the existing `serve` / `connect` mock (using a local bare repo), plus status/error output checks.
- Performance check: second identical run should transfer only ref/tree metadata (no blobs, no commit); a one-file change should hash/fetch/push only that file and produce one commit.

## Tasks

- [x] Define provider-neutral sync abstraction around `mirror::Scope`, `Scanner`, `plan`, conflict copies, and shared state handling; keep `serve` / `connect` behavior unchanged.
- [x] Add nested `sync:` provider config parsing with `server` as the existing category, `use: server|git` default selector, backward-compatible legacy flat/list parsing, validation, and generated template/docs updates.
- [x] Wire `tarpi connect` to dispatch by `sync.use` and add `--use server|git` overrides with provider-existence validation and unchanged behavior when `server` is selected.
- [x] Add `sync.git` config schema (remote, branch, path, items, auth, token_env, public, clean_api_keys, interval) and `sync.server.clean_api_keys` with defaults true and validation; cleaning strips keys from synced api/embeddings files while local keys stay per device.
- [x] Implement Git remote backend using system Git plumbing and a per-provider bare cache, with incremental branch fetch and `ls-tree` remote manifests.
- [x] Implement efficient three-way sync rounds: reuse scanner hashes, batch only changed blob transfers, build trees/commits without a worktree, single push per round, and no-op round fast path.
- [x] Implement pull/push application with atomic writes, mtime handling, `copy_unchanged` pre-overwrite checks, conflict copies, delete/modify rules, unreadable/empty-side guards, path validation, and size limits.
- [x] Implement rejected-push fetch/replan/retry handling with non-fast-forward-only retry classification, remote force-push tree recovery, and safe error recovery/state persistence.
- [x] Add global sync locking and provider ordering/coexistence so `server` and `git` providers run sequentially without clobbering each other and propagate pulled changes correctly.
- [x] Implement credential/auth modes without storing secrets; support SSH agent, credential helper, and environment-token auth.
- [x] Implement public-repository opt-in guards and separate `clean_api_keys` handling for server and Git providers (default true, local key merging, raw opt-out warnings in status/log), with clear history caveats.
- [x] Keep machine-local provider settings safe when `config.yaml` is shared across devices.
- [x] Add CLI/status/lifecycle integration (`git-sync` command modes, background interval, startup/quit trigger, non-blocking reporting) and status log output.
- [x] Add unit tests for nested/legacy config parsing, `sync.use` selection, `--use` overrides, validation, scopes, server/git `clean_api_keys` defaults and raw opt-out, key cleaning/merging, public guard, and auth resolution.
- [x] Add integration tests using temporary bare Git remotes covering push/pull, no-op efficiency, conflicts, deletes, retries, prefixes, scope changes, and corruption/unreadable cases.
- [x] Add live-harness coverage for Git storage alongside the existing `serve` / `connect` scenarios.
- [x] Update `docs/REFERENCE.md` and config template with setup examples for GitHub, GitLab, and self-hosted remotes, public/private behavior, and coexistence with the server provider.
- [x] Run formatting, unit tests, full live-harness suite, and a manual two-device Git sync smoke test; update this plan's status.

## Status

Implemented and verified:

- `src/gitsync.rs`: Git storage provider (bare cache, incremental fetch/ls-tree, batched changed blobs, plumbing commits/pushes, conflicts, force-push/race recovery, migrate, status, auth, `clean_api_keys`, background session); `src/config.rs`, `src/mirror.rs`, `src/connect.rs`, `src/serve.rs`, `src/main.rs` wire config, locks, key cleaning/merging and CLI; template and `docs/REFERENCE.md` updated.
- `cargo fmt --all -- --check`: clean.
- `cargo test`: 985 passed, 0 failed (includes 14 gitsync integration tests, new config tests, and API-key cleaning/merging unit tests).
- `python3 tools/async_audit.py`: 0 violations.
- `live-harness --no-build --suite all`: 111 scenarios passed, 1295 checks (includes `sync_server_clean_api_keys`, `git_sync_cli_storage`, `git_sync_conflicts_and_api_optin`, `git_connect_use_selector`, `git_sync_live_chat`, `git_sync_alongside_server`).
- Manual two-device smoke: A pushed, B pulled/pushed, A pulled; remote contained only shared files with API keys cleaned by default (`clean_api_keys: true`).

