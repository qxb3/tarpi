# Plan: full async rewrite (tokio as the engine)

Status: proposal. This plan covers making tarpi async end-to-end: tokio is the
single runtime and concurrency engine, every crate that offers an async API is
used async, and the architecture is reshaped around tasks and channels
(`mpsc`, `broadcast`, `watch`, `oneshot`) instead of ad-hoc threads, locks and
awaited modal loops. Behaviour (prompts, requests, files on disk, screens) must
not change; only *where work runs* and *how pieces communicate* changes.

---

## 1. Scope

### In scope

- One tokio runtime driving everything: the chat screen, the `/api`,
  `/formatting` and `/lore` manager screens, generation, token counting,
  health probes, imports, sync (`serve`/`connect`) and all file storage.
- Every dependency that has an async API used async: tokio itself
  (`fs`, `time`, `sync`, `net`, `io-util`), reqwest, crossterm's
  `event-stream`, futures streams. Sync-only crates (ratatui's draw API,
  `regex`/`fancy-regex`, `image`, serde) stay sync as *libraries* but are
  scheduled off the UI path (blocking pool / worker tasks) — see §5 F6.
- Channel-based architecture: a single UI-owning task, worker tasks that
  communicate over `mpsc` (point-to-point jobs and streams), `broadcast`
  (fan-out notifications), `watch` (latest-value state: theme, health, token
  totals, model-list cache) and `oneshot` (request/response jobs).
- All disk I/O async: the stores in `~/.config/tarpi/` (chats, characters,
  personas, presets, system prompts, lorebooks, formatting, config, history,
  mirror/sync scanner) move off the UI thread — `tokio::fs` where that is the
  natural fit, `spawn_blocking` wrappers as the migration step.
- No locked shared mutable app state: `App` keeps one owner (the UI task);
  everything it needs from workers arrives as owned messages; everything
  workers share is either immutable snapshots (`Arc<…>`) or `watch` values.
- Generation stream backpressure: bounded channels end-to-end so a stalled UI
  slows the HTTP read instead of buffering a whole reply in memory.
- Sub-screens (`/api`, `/formatting`, `/lore`) unified into the main event
  loop as screen states, so generation/tick/sync events keep flowing (or are
  explicitly, boundedly buffered) while a manager is open — today each is an
  awaited modal loop that freezes the main loop's `select!`.

### Out of scope (explicitly deferred, §8)

Async ratatui (no such API exists; drawing stays a fast sync function on the
UI task), async regex (no async engine exists; CPU regex runs in the blocking
pool/workers), async serde (parsing stays sync, scheduled appropriately),
multi-process actors, a web/WASM front-end, and any change to wire protocols,
file formats or prompt bytes.

### Current state, measured (v0.11.1)

- The main loop is already tokio: `tokio::select!` over crossterm
  `EventStream`, the generation channel and a 250 ms tick (`main.rs:530`).
  `/api`, `/formatting`, `/lore` break out of it into awaited modal loops
  (`main.rs:442-490`) during which generation events only accumulate in an
  unbounded buffer.
- Stores: **203 synchronous `pub fn`s, 0 async** across `chatstore`,
  `charstore`, `preset`, `persona`, `sysprompt`, `lorestore`, `config`,
  `formatting`, `history`, `mirror` — every save/load is a blocking
  `std::fs` call executed on the UI task (`App::save` awaits, but the fs work
  inside is synchronous).
- Channels today: generation over a tokio *unbounded* mpsc (`gen.rs`
  `GenMsg`); model-list and probe results over unbounded mpsc in `apitui`;
  one `std::sync::mpsc` + `std::thread::spawn` left in production
  (fancy-regex deadline, `regexscript.rs`), whose timed-out threads cannot be
  stopped and are abandoned — the circuit breaker added in v0.11.1 bounds
  them per script but they still leak up to 3 per script per engine.
- Globals behind `std::sync::Mutex`: the theme (`theme::current()` clones it
  on every call, many times per frame), `connect`'s reporter sender and
  pending-request map, `serve`'s scanner, `pathcomp`'s cache, `chatstore`'s
  lock. No `broadcast` or `watch` anywhere yet.
- HTTP: `conn::client()` builds a fresh `reqwest::Client` per call
  (`list_models`, probes, tokenize) — no shared connection pool.
- The sync scanner (`mirror::Scanner`, directory walks + hashing) runs on the
  UI thread in places, with `spawn_blocking` patches in `serve`/`connect`.
- CPU work on the UI thread: prompt building (with a script-heavy preset
  that was 336 ms before the engine-reuse fix, 37 ms after), regex compile on
  preset activation, display transforms on cache miss, image decode for
  character pictures, spell-check scoring per keystroke.
- Already async and staying so: reqwest generation streaming
  (`conn::run` spawned per reply), the `wire` read/write loops, token counter
  worker, health prober, import jobs — these are the patterns the rest of the
  app is brought in line with.

---

## 2. tarpi design principles this plan must follow

Derived from the existing code and docs (as in `PLAN_PRESET.md` §2); every
workstream below is checked against these. A change that violates one is
redesigned, not exempted.

| # | Principle (where it lives today) | Consequence for the async rewrite |
|---|---|---|
| P1 | Plain files in `~/.config/tarpi/`, hand edits fine, nothing locked in (README, `config.rs` path fns) | Async stores write the same bytes to the same paths; a hand-edited file mid-flight must still be picked up exactly as today (no long-lived open handles or watchers that go stale) |
| P2 | tarpi owns its formats; one prompt pipeline (`textgen::build_prompt`, `TgArgs`) | Async changes *where* prompt building runs, never *what* it builds; `TgArgs` gains an owned-inputs form so a worker task can build without borrowing `App` (D3) |
| P3 | Forgiving reads, explicit warnings; invalid input keeps the editor open | Async errors surface exactly where sync errors do today (status row, picker note, lint) — a failed background save is reported, never silently dropped |
| P4 | Simple on purpose; stated limits are features (README limits, `lorebook.rs` header) | No new framework crate without a decision gate (D5); hand-rolled channels/tasks over actor frameworks; hand-rolled `CancellationToken`-equivalent over `tokio-util` unless justified |
| P5 | No silent data loss (chat files are the record; sync keeps conflicts as files) | Debounced/coalesced saves must flush-before-quit and flush-before-switch unconditionally; a cancelled save job is a reported error, not a lost edit |
| P6 | Lean dependencies; hand-rolled where small (template tokenizer, tell-tale parsers) | New tokio features are free (same crate); any *new* crate needs the D5 gate with the async alternative named |
| P7 | Colocated unit tests per module (`#[cfg(test)]`), golden behaviour, suite green at every step | Each workstream lists its tests; each phase gate requires `cargo test` green, harness scenarios green, and a no-behaviour-change check (bytes on disk and on the wire identical) |
| P8 | The UI never blocks: drawing and key handling stay interactive while work runs (250 ms tick, streamed replies already feel live) | Hard budget: no fs, network, regex compile or prompt build on the UI task; anything measurable goes to a worker/blocking pool with a `oneshot` reply; draw itself stays a fast sync function (~ms) |

---

## 3. Correctness contract (applies to every change)

These invariants are the bar. Each is pinned by a test named in §5 and
tracked in §10.

1. **Byte-identical behaviour.** Prompts, request bodies, files on disk,
   sync wire bytes and screen contents are unchanged when nothing is in
   flight. (Golden tests + harness goldens pin this before each phase.)
2. **Single owner for `App`.** The UI task owns `App` mutably; no `Arc<Mutex<App>>`,
   no locks around app state. Workers receive owned snapshots and return
   owned results. Borrow-checker pain is solved with owned job structs, not
   shared mutability.
3. **Order is preserved per channel.** Generation chunks arrive in order;
   save jobs for one chat apply in dispatch order; key events are never
   reordered against the save/flush they imply (quit flushes before exit).
4. **Backpressure, not buffering.** Generation and model-list streams use
   bounded `mpsc`; a slow consumer slows the producer (the HTTP read). No
   unbounded channel remains in production paths except where the payload is
   inherently fire-and-forget and tiny (status reports).
5. **Nothing blocks the executor.** No `std::fs`, no `std::thread::sleep`,
   no `recv_timeout`, no lock held across `.await`, no CPU burst (regex
   compile/apply, prompt build, image decode, big parses) on runtime worker
   threads — those go to `spawn_blocking` or dedicated worker tasks.
6. **Cancellation is total.** Esc/stop aborts generation, a superseded token
   count or model fetch is dropped by id, closing a screen cancels its jobs;
   a cancelled job never writes partial files (atomic write-then-rename is
   preserved in async form) and never touches state after its screen closed.
7. **Broadcast/watch loss is handled.** `broadcast` receivers that lag must
   resync from the `watch` sources of truth rather than missing state;
   `watch` readers always see a coherent latest value. No `.unwrap()` on
   channel receives in production paths.
8. **Flush-before-exit.** Every save path (chat writes, settings, preset
   edits) either completes before the process exits or is reported as lost
   with the file left at its last coherent state. Debounce timers never
   outlive the app.
9. **Caps survive the move.** All existing caps (regex pattern/input/
   replacement sizes, fancy deadline + circuit breaker, file size limits)
   keep their values and semantics; async scheduling must not be able to
   queue unbounded work (job queues are bounded or coalescing).
10. **One runtime, no nested runtimes.** No `block_on` inside the app, no
    second multi-thread runtime for channels; the bottom-line binary is one
    `#[tokio::main(flavor = "multi_thread")]`.

---

## 4. Architecture overview

### Today

```
main (tokio::select! over EventStream | gen_rx unbounded | 250ms tick)
 ├─ App (owned, mutated by every handler; handlers are async fn)
 │   ├─ sync fs stores called inline (save/load on the UI task)
 │   ├─ conn::run spawned per reply ──unbounded mpsc──▶ GenMsg
 │   ├─ tokens worker (tokio spawn, std Mutex<HashMap> state)
 │   ├─ health prober (tokio spawn)
 │   └─ /api, /formatting, /lore: awaited modal loops (main loop frozen)
 ├─ serve/connect: wire read/write tasks (async) + Scanner (sync walks,
 │   spawn_blocking patches) + std Mutex globals
 └─ regexscript: fancy runs on std::thread + std mpsc recv_timeout
```

### Target

```
UI task (owns App mutably; the only task that draws or mutates App)
 ├─ inputs (all tokio::sync mpsc into the UI task, selected in one loop):
 │    crossterm EventStream ─┐
 │    generation results ────┤  bounded mpsc, backpressure to HTTP
 │    job results (oneshot) ─┤  fs / prompt-build / regex / image jobs
 │    tick timers ───────────┘  (tokio::time::interval per subsystem)
 ├─ screens as App state (/api, /formatting, /lore inside the same loop;
 │    their async jobs report back over the same channels)
 ├─ shared latest-value state over watch: Theme, health, token totals,
 │    model-list cache, sync status (broadcast for change pings)
 └─ workers (tokio tasks / spawn_blocking pool):
      ├─ generation (conn::run) — bounded out-channel
      ├─ stores (tokio::fs + spawn_blocking for sync-format codecs)
      ├─ prompt builder (owned inputs ──oneshot──▶ TgPrompt)
      ├─ regex engine (Arc<RegexEngine> built in background on preset
      │    change; fancy executes on a bounded blocking semaphore)
      ├─ token counter, health, imports, sync scanner/monitor, spell check
      └─ model-list fetches (shared reqwest::Client, results into watch)
```

Key moves, in one paragraph each:

- **One select loop to rule the screens.** `/api`, `/formatting` and `/lore`
  stop being awaited sub-loops and become `App` screen states fed by the same
  `select!`. Their existing async jobs (model lists, probes) already report
  over channels; unifying the loops means generation events, ticks and sync
  notifications keep being processed (or bounded-buffered with backpressure)
  while a manager is open, instead of piling up unbounded behind it.
- **Jobs, not calls, for everything slow.** Saving a chat, building a prompt,
  compiling a preset's regex scripts, decoding a character image: the UI
  task packs an owned job, sends it down a bounded `mpsc`, and the result
  returns on a `oneshot` (or the job channel's reply end). Ordering per
  resource is kept by dispatch order + a per-resource sequence id where the
  result applies state (chat saves carry the chat id + a generation counter;
  stale results are dropped, exactly like stale `GenMsg`s today).
- **Latest-value state over `watch`.** Anything the UI polls today
  (theme clone per draw, health status, token totals, cached model list,
  `connect::server_lost()`, sync scanner state) becomes a `watch` value a
  producer updates and the UI reads lock-free at draw time. Fan-out *events*
  ("settings changed", "server lost", "sync found changes") ride a
  `broadcast` channel whose receivers resync from the `watch` values, so a
  lagged receiver can never miss state.
- **CPU work has a pool with a budget.** `spawn_blocking` for fs codecs and
  parses that stay sync; a dedicated semaphore (2 permits) for fancy-regex
  runs so abandoned backtracking threads are bounded pool-wide, not
  per-script in addition to the existing circuit breaker. Regex *compile*
  moves off the UI/activation path entirely: changing the active preset
  builds the new engine in the background and swaps an `Arc<RegexEngine>`.
- **One HTTP client.** `reqwest::Client` built once at startup behind an
  `Arc` (or `OnceLock`) and cloned into every job — connection pooling,
  shared TLS config, one place to set timeouts.

### Decisions needing a yes/no before Phase 1 (recommendations given)

- **D1 — Stores: `tokio::fs` end state, `spawn_blocking` as the bridge.**
  Recommendation: Phase 1 wraps the existing sync store bodies in
  `spawn_blocking` behind async `save`/`load` facades (zero behaviour
  change, immediate unblocking); Phase 4 converts the hot, simple stores
  (chat writes, formatting, config) to native `tokio::fs` and keeps
  `spawn_blocking` only where a codec is inherently sync/CPU-bound.
  Alternative: big-bang `tokio::fs` in Phase 1 — rejected: 203 functions at
  once, unreviewable.
- **D2 — Channels: bounded everywhere user-visible, unbounded only for
  fire-and-forget reports.** Generation chunks: bounded (256) so backpressure
  reaches the HTTP read. Job dispatch: bounded (64) with coalescing for
  saves (only the newest save per chat matters). Status/report lines:
  unbounded is fine (tiny, lossy-acceptable) — or bounded with drop-oldest
  via `try_send`. Broadcast lag: receivers must resync (contract #7).
- **D3 — Prompt building gets owned inputs.** `TgArgs` borrows `App` state
  (`&Settings`, `&Character`, `&history`). For a worker task it becomes an
  owned `PromptInputs` (cloned `Value` settings, cloned `Character`, cloned
  history `Vec<Value>`, `Arc<RegexEngine>`, owned lore/note snapshots).
  Recommendation: build that struct at dispatch (clones are sub-ms at
  tarpi's sizes; the 37 ms build dwarfs them), keep `build_prompt`'s logic
  untouched. Alternative: keep prompt building on the UI task but make it
  *interruptible* in slices — rejected: macros/regex make slicing unsafe.
- **D4 — Theme and other globals: `watch`, not `RwLock`.** `theme::current()`
  becomes a `watch<Theme>` borrow (copy out, no lock held). Same treatment
  for spell-check availability and path-completion cache if profiling says
  they matter; otherwise they stay owned by the UI task. `std::sync::Mutex`
  survives only inside `spawn_blocking` closures and test helpers.
- **D5 — Dependencies: tokio features only, unless a gate says otherwise.**
  Enable tokio's `fs` feature (already depends on tokio). No `tokio-util`
  (hand-roll cancellation with `watch<bool>`/`Notify`), no actor framework,
  no async-regex crate (none exists that beats the pool+breaker design).
  Any exception needs its async alternative named and rejected in the PR.
- **D6 — Screen unification is Phase 2, not Phase 0.** The modal loops are
  the riskiest refactor (three screens, mouse handling, spell menus). Phase
  0/1 first make the freeze harmless (bounded gen channel + backpressure),
  so even if unification slips, nothing piles up unbounded.

---

## 5. Features

### F1 — Runtime foundations: one client, bounded channels, watch state

- Build the shared `reqwest::Client` once (`OnceLock` in `conn`, or built in
  `main` and stored on `App`); `conn::client()` callers (`list_models`,
  probes, tokenize, generation) all clone it. Keep per-request timeouts.
- Generation channel becomes bounded (`mpsc::channel(256)`); `conn::run`
  awaits sends, so a stalled UI backpressures the HTTP stream instead of
  buffering the reply. Tag each `GenMsg` as today (generation id) so stale
  results still drop.
- `health` and token totals move behind `watch`: producers update, the
  status row reads the latest value at draw time (today: `std::Mutex` state
  + polling in `on_tick`).
- Theme becomes a `watch<Theme>`: `theme::set` publishes, `theme::current()`
  borrows a copy — no `std::sync::Mutex` on the draw path.
- Gen-event handling in `run_tui` stays the model; sub-screen loops get the
  bounded channel immediately (contract #4) even before F4 unifies them.

Tests: client reuse is compile-time; add a unit test that a stalled consumer
stops `conn::run` from buffering beyond the bound (existing local-server
test in `chatcompletion.rs` extended, or a channel-level test); watch
publish/borrow round-trip for theme; existing suites green.

### F2 — Async stores: disk I/O off the UI task

- Async facades over the stores behind one internal trait-ish convention:
  `async fn load_*` / `async fn save_*` in `chatstore`, `charstore`,
  `preset`, `persona`, `sysprompt`, `lorestore`, `formatting`, `config`,
  `history`, `mirror::write_atomic`. Phase 1 bodies are the current sync
  bodies inside `spawn_blocking`; callers in `app/` await the facade instead
  of calling sync fs on the UI task.
- Atomic write preserved: tmp-write + rename + (where today) dir sync, in
  the async form; a cancelled/failed job leaves the previous file intact.
- Chat saves coalesce: `App::save` marks the chat dirty with a save
  generation; a save job snapshots the chat `Value` and writes it; a newer
  mark while a write is in flight schedules exactly one follow-up write of
  the newest snapshot. Quit/switch/character-change await the in-flight
  write (flush-before-exit, contract #8) — behavior identical, just not on
  the keystroke path.
- Mirror scanner (`mirror::Scanner::scan`, serve/connect change detection)
  becomes an async walk (spawn_blocking initially) feeding a `watch` of the
  last scan + a `broadcast` "changed" ping; the 200 ms poll loops in
  `serve`/`connect` become interval-driven tasks already shaped like this.

Tests: store round-trip goldens unchanged (same bytes); save-coalescing
test (burst of edits → one/two writes, final bytes correct); flush-on-quit
test; scanner equivalence test against the sync implementation's output.

### F3 — CPU pool: regex, prompt building, image decode, spell check

- Regex engine lifecycle: building `RegexEngine` (compile burst) moves to a
  background job on preset activation/edit; the result lands in an
  `Arc<RegexEngine>` swapped into `App` (and into in-flight prompt jobs);
  the UI never compiles on the activation path. The oversized-pattern
  refusal and size caps from v0.11.1 stay exactly as they are.
- Fancy execution: replace the `std::thread::spawn` + `std::sync::mpsc`
  deadline in `regexscript.rs` with `spawn_blocking` + `tokio::time::timeout`
  behind a 2-permit semaphore; keep the 3-strike circuit breaker (now
  counting pool-side timeouts). Abandoned blocking tasks still cannot be
  killed, but the pool+semaphore bounds them globally.
- Prompt building off-thread (D3): `PromptInputs` owned snapshot +
  `build_prompt_owned` (same logic, owned args); generation and `/prompt`
  dispatch it as a job and apply the `TgPrompt` on return. Token counting
  reuses the same path (its fingerprint/cache logic is unchanged, just fed
  from job results). The measured 37 ms preset build leaves the UI thread.
- Image decode (`image` crate in `charimg`) runs in `spawn_blocking`;
  spell-check scoring (per-keystroke marks) moves behind the existing
  spell task shape or is measured first — only offloaded if profiling at
  the phase gate shows it on the draw path.

Tests: prompt goldens byte-identical between borrowed and owned paths
(existing `textgen` tests re-pointed at the owned builder); engine swap test
(activation returns before compile finishes, old engine serves until swap);
fancy breaker test (script that always times out is skipped after 3);
prompt-job cancellation (superseded build dropped).

### F4 — One event loop: sub-screens as states, all sources multiplexed

- `/api`, `/formatting`, `/lore` become screen states inside `App`, fed by
  the main `select!`: crossterm events route by screen, generation/tick/
  sync events keep processing (generation chunks still append to the chat
  behind the manager, exactly as the bounded buffer allows today — but now
  drained live). Each screen keeps its current draw/key/mouse handling;
  only the loop ownership changes.
- Their background jobs (model-list fetch, connection test, lorebook
  probes) already report over channels; they re-point at the UI task's
  select instead of private loops. Closing a screen cancels its jobs
  (contract #6); returning restores the chat exactly as today (draw state,
  ignored ticks — the `tick.reset()` behaviour is preserved by construction).
- Tick handling splits per subsystem: health/token/sync timers become their
  own `interval` tasks publishing to `watch`/`broadcast`, replacing the
  monolithic 250 ms `on_tick` poll for anything that is not UI animation.

Tests: harness scenarios for each manager (open, edit, save, close, chat
still streams behind it); generation-during-manager test (mock server
streams while `/api` is open, reply lands complete); screen-state restore
(draft/scroll/swipes untouched, as today).

### F5 — Sync (`serve`/`connect`) and wire: fully task-based

- `wire` read/write loops are already tasks; they gain bounded channels
  (backpressure from the socket reader the same way generation does) and
  structured cancellation (dropping the session task group cancels both
  loops; today: stop flags + join polling).
- `connect`'s pending-request map moves off `std::sync::Mutex` to an actor
  task owning the map (requests arrive over `mpsc`, responses match by id),
  or stays `Mutex` if the audit shows it is only touched synchronously —
  decision recorded at the phase gate with the lock's hold-time evidence.
- Scanner/monitor tasks from F2 own all walks; `serve`'s monitor and
  `connect`'s watcher become interval tasks publishing `watch` digests;
  `spawn_blocking` scan patches are replaced by the one async scanner.

Tests: existing wire/serve/connect suites (mock servers in-tree) green;
slow-consumer backpressure test; reconnect-after-drop test unchanged.

### F6 — Crate audit: async everywhere it exists

- Table-driven audit recorded in this plan's PRs: for every dependency in
  `Cargo.toml`, state async-or-not and where the sync ones run:
  `tokio` (fs/time/sync/net — enable `fs`), `reqwest` (async ✓ shared
  client F1), `crossterm` (`event-stream` ✓ already), `futures-util`
  (streams ✓), `ratatui` (sync draw by design — UI task only, documented
  exception), `regex`/`fancy-regex` (sync CPU → F3 pool), `image` (sync
  decode → F3 pool), `serde`/`serde_json`/`serde_yaml`/`toml` (sync parse →
  inline for the small files tarpi reads, `spawn_blocking` only if a
  measured parse exceeds budget), `clap` (startup-only CLI parse, stays),
  `chrono`/`uuid`/`unicode-width`/`dirs`/`libc` (pure/startup/OS calls,
  stay), `ring` (sync crypto in `wire` seal/open — per-message CPU; pool
  only if profiling at the F5 gate shows it hot).
- `grep`-enforced end state: no `std::fs`, `std::thread`, `std::sync::mpsc`
  or `std::sync::Mutex` in production code outside an explicit allowlist
  (blocking-pool closures, test helpers) attached to the F6 PR.

Tests: the audit itself is the deliverable; `cargo test` + a grep-based
check in CI (or a test that walks `src/` — prefer CI grep, no test-only
file walking).

### F7 — Lifecycle: cancellation, timers, shutdown

- Every spawned task gets an owner and a cancellation path: generation
  (existing handle), token/health jobs (generation-counter supersede as
  today, via `watch` request values), imports, model fetches, sync monitor.
  Superseded work checks its generation id at apply time (the pattern
  `GenMsg` already uses) — no task needs cooperative-cancel plumbing beyond
  that, except generation stop, which keeps `JoinHandle::abort` semantics.
- Timers: `tokio::time::interval`/`sleep` replace all poll loops
  (`connect`'s 200 ms retry, serve's monitor tick, token retry backoff);
  no `thread::sleep` remains (contract #5).
- Shutdown: quit path drains in order — cancel generation, flush saves
  (F2), close sync session, drop runtime. Verified by harness quit-during-
  generation and quit-during-save scenarios.

Tests: cancel-during-stream, cancel-during-save-coalesce, quit-flush,
superseded token-count and model-fetch drops.

---

## 6. Phasing (each phase ends releasable, suite green)

- **Phase 0 — Foundations (F1):** shared HTTP client, bounded generation
  channel, `watch` for theme/health/tokens. No behaviour change; the queues
  just stop being unbounded/unshared.
- **Phase 1 — Stores off-thread (F2):** async store facades over
  `spawn_blocking`, coalesced chat saves with flush-on-quit, async scanner
  behind `watch`/`broadcast`. Disk bytes identical (goldens).
- **Phase 2 — One loop (F4):** sub-screens as states in the main `select!`;
  per-subsystem timers. The riskiest phase; generators keep flowing during
  managers, verified by harness.
- **Phase 3 — CPU offload (F3):** owned prompt inputs + prompt jobs, regex
  engine built/swapped in background, fancy on the bounded blocking pool,
  image decode pool. Activation and sends stop hitching.
- **Phase 4 — Sync/wire + audit (F5, F6, F7):** wire backpressure and
  structured cancellation, connect actor (or justified Mutex), timer
  cleanup, the crate audit table enforced by grep, docs (REFERENCE gains an
  architecture note; README unchanged unless a limit changed).

---

## 7. Risk register

| Risk | Impact | Mitigation |
|---|---|---|
| Owned prompt inputs (D3) subtly change prompt bytes | Wrong prompts sent; hard to notice | Goldens: borrowed vs owned builder byte-identical on the full `textgen` fixture set before switching callers; `/prompt` harness scenario per phase |
| Save coalescing loses an edit on quit/crash | Chat history loss — the worst failure here | Flush-before-exit enforced and tested (F2/F7); coalescing only merges *writes*, never versions; final bytes always the newest snapshot |
| Screen unification (Phase 2) regresses manager UX (mouse, spell menus, vim modes) | `/api`/`/formatting`/`/lore` breakage | One screen at a time (/api first — most channel-shaped already); harness per screen; rollback is per-screen (state enum branch) |
| `spawn_blocking` pool starvation by wedged fancy tasks | Other blocking jobs stall | Semaphore (2 permits) around fancy runs; circuit breaker; pool sized consciously, never used for unbounded queues |
| Bounded channels deadlock (producer awaits, consumer is the blocked party) | Frozen UI/generation | Only the UI task consumes UI-bound channels and it never awaits a send on them; sends from workers use the bounded channel whose receiver is the UI select — test with a stalled-consumer mock |
| Broadcast lag drops a state change | Stale status/health shown | Contract #7: broadcast is a ping only; state always re-read from `watch` |
| Clone-at-dispatch costs creep (settings/history clones per job) | Death by a thousand copies | Measure at each phase gate (prompt job clone budget <2 ms at reference sizes); `Arc` the big immutable pieces (`Arc<RegexEngine>`, `Arc<str>` settings snapshot) where clones show up |
| Scope creep into a framework rewrite | Months lost, behaviour drift | D5 gate; each phase releasable alone; async-where-it-exists is the bar, not async-everything-at-once |

---

## 8. Explicitly deferred

- Async ratatui or a retained-mode UI — draw stays an immediate-mode sync
  function on the UI task (it is milliseconds; the cost was never drawing).
- Async regex engines — none exist with fancy features; the pool +
  semaphore + breaker design is the answer, revisited only if a crate
  appears.
- `tokio::fs` for *every* store — Phase 1's `spawn_blocking` facades are
  acceptable end state for cold paths (preset/persona saves); native
  `tokio::fs` where measured hot (D1).
- Multi-process/background-daemon architecture, web front-end, and any
  change to the `serve`/`connect` wire protocol version semantics.
- Async spell-check and completion porting beyond scheduling (they are
  already task-shaped where it matters; F3 touches them only if measured).

---

## 9. Manual smoke checklist (run at each phase gate, in addition to `cargo test`)

- Start tarpi, send a message on a llama.cpp connection: reply streams,
  Esc stops it, tokens count exactly, status row live.
- Send on a Chat completions connection with a preset active: prompt
  identical to `/prompt` output; tracker renders natively.
- Open `/api` while a reply streams: reply completes behind the manager;
  test connection (`t`), pick a model, change effort, save, close — chat
  draft/scroll intact.
- Open `/formatting` and `/lore`, edit, save (Ctrl+S), cancel with discard
  guard; spell menus still open.
- Activate/deactivate presets (incl. script-heavy and oversized-pattern
  ones): no hitch on activation; `/preset` tabs all work.
- Quit mid-generation and immediately re-open the chat: last reply state
  correct, no lost or duplicated messages (flush path).
- `tarpi serve` + a second `tarpi connect` instance: edits sync both ways;
  kill the server mid-chat: status reflects it, tarpi keeps chatting locally
  per today's semantics.
- Full harness: `python3 tools/preset_harness.py` all scenarios green.

---

## 10. Feature checklist

### Phase 0 — Foundations (F1)

- [ ] Shared `reqwest::Client` built once; `conn::client()` per-call builds removed
- [ ] Generation channel bounded (backpressure to the HTTP read); stale-id drop preserved
- [ ] Theme behind `watch` (no `std::Mutex` on the draw path)
- [ ] Health and token totals behind `watch`; status row reads latest values
- [ ] Unit test: stalled consumer backpressures `conn::run`; theme publish/borrow round-trip

### Phase 1 — Async stores (F2)

- [ ] Async `save`/`load` facades for all stores (chatstore, charstore, preset, persona, sysprompt, lorestore, formatting, config, history) over `spawn_blocking`
- [ ] Atomic write-then-rename preserved in async form; failed jobs leave the previous file intact
- [ ] Chat saves coalesced with generation counters; newest snapshot wins
- [ ] Flush-before-quit/switch awaits in-flight writes (contract #8)
- [ ] Mirror scanner async: `watch` digest + `broadcast` change ping; poll loops replaced by interval tasks
- [ ] Tests: store round-trip goldens byte-identical; coalescing burst test; flush-on-quit test; scanner equivalence test

### Phase 2 — One event loop (F4)

- [ ] `/api` as a screen state in the main `select!` (jobs report over UI channels; generation keeps flowing)
- [ ] `/formatting` as a screen state in the main `select!`
- [ ] `/lore` as a screen state in the main `select!`
- [ ] Per-subsystem timers (health, tokens, sync monitor) as `tokio::time::interval` tasks publishing to `watch`
- [ ] Tests: generation completes behind each manager; draft/scroll/swipe restore after each screen; harness manager scenarios green

### Phase 3 — CPU offload (F3)

- [ ] `PromptInputs` owned snapshot + owned builder entry point; borrowed/owned goldens byte-identical
- [ ] Generation and `/prompt` build prompts as jobs (`oneshot` reply, superseded builds dropped)
- [ ] Regex engine built in background on preset change; `Arc<RegexEngine>` swap, old engine serves until swap
- [ ] Fancy execution on `spawn_blocking` behind a 2-permit semaphore; timeout circuit breaker kept (3 strikes)
- [ ] Image decode on the blocking pool; spell-check offloaded only if measured hot at the gate
- [ ] Tests: prompt goldens borrowed-vs-owned; engine swap test; fancy breaker test; superseded-build drop test

### Phase 4 — Sync/wire, lifecycle, audit (F5, F6, F7)

- [ ] Wire read/write loops on bounded channels with structured cancellation (no stop-flag polling)
- [ ] Connect pending-request handling actor-owned (or Mutex kept with hold-time evidence recorded)
- [ ] All poll/sleep loops replaced by timers; shutdown drains in order (cancel → flush → close)
- [ ] Crate audit table recorded; grep check: no `std::fs`/`std::thread`/`std::sync::mpsc`/`std::sync::Mutex` in production outside the allowlist
- [ ] REFERENCE gains the architecture note (one loop, channels, watch state); limits section unchanged unless a limit actually moved
- [ ] Tests: wire suite green; slow-consumer backpressure; reconnect-after-drop; quit-during-generation and quit-during-save harness scenarios

### Deferred (tracked, not planned in this cycle)

- [ ] Async ratatui / retained-mode UI (draw stays sync on the UI task)
- [ ] Async regex engine adoption (revisit if a crate appears)
- [ ] Native `tokio::fs` for cold stores (spawn_blocking facades are the accepted end state there)
- [ ] Multi-process actor split / daemon mode
- [ ] Web/WASM front-end
