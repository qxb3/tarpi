# Plan: full async rewrite (tokio as the engine)

Status: proposal, revised after architectural review of the first draft.
This plan covers making tarpi async end-to-end: tokio is the single runtime
and concurrency engine, every crate that offers an async API is used async,
and the architecture is reshaped around owned long-lived tasks ("services"
and per-chat-round "sessions"), bounded lanes, and one UI inbox instead of
ad-hoc threads, locks and awaited modal loops. Behaviour (prompts, requests,
files on disk, screens) must not change; only *where work runs* and *how
pieces communicate* changes.

The first draft framed this as "move blocking calls off the UI thread".
That is necessary but not sufficient: running work inline on the UI task
today gives tarpi implicit atomicity (no save can interleave with an edit,
no job result can land on a chat that has since changed). The rewrite must
recreate those guarantees explicitly — per-resource writer actors,
revision-stamped jobs, session-scoped cancellation — or it will trade
hitches for silent data corruption. Those mechanisms are specified in §4
and are the load-bearing part of this plan.

---

## 1. Scope

### In scope

- One tokio runtime driving everything: the chat screen, the `/api`,
  `/formatting` and `/lore` manager screens, generation, token counting,
  health probes, imports, sync (`serve`/`connect`) and all file storage.
- Every dependency that has an async API used async: tokio itself
  (`time`, `sync`, `net`, `io-util`, `process` if D5's gate passes),
  reqwest, crossterm's `event-stream`, futures streams. Sync-only crates
  (ratatui's draw API, `regex`/`fancy-regex`, `image`, serde) stay sync as
  *libraries* but run in bounded worker lanes (§4.4) — see §5 F3.
- A channel/task architecture with named owners (§4):
  - **Services** — process-wide, created once in `main` (HTTP client, store
    writers, token/health actors, sync scanner). Live across chat rounds.
  - **Sessions** — per chat round (a session per `App`, mirroring the round
    loop in `main.rs`), owning a cancellation token and a `JoinSet` for
    everything spawned for that round. Torn down on chat switch, not only
    on process quit.
  - **One UI inbox** — a single bounded-ish `mpsc<UiMsg>` merging keyboard/
    mouse/resize (via a forwarder task from Phase 2; until then the loop
    keeps the `EventStream` branch it owns today), generation, job results
    and edge events, consumed by the one loop that owns `App` and the
    terminal.
  - **Worker lanes** — long-lived worker loops per service (not per-job
    `spawn_blocking` closures), each with a permit budget, a bounded queue
    and a stated drop/coalesce policy.
- All disk I/O off the UI task, through writer actors (§4.3): pure codecs
  (parse/serialize, name rules, hashing) stay synchronous Rust functions;
  only the ~30 IO-boundary functions become async jobs. `spawn_blocking`
  inside a writer loop is the accepted end state for stores (D1);
  `tokio::fs` replaces it only where a measured hot path needs concurrent
  reads (the scanner).
- No locked shared mutable app state: `App` keeps one owner (the UI task);
  workers receive owned, revision-stamped snapshots and return owned
  results. Shared latest-value state uses `watch` **only** where the
  consumer is an async task (§4.5); state read synchronously at draw time
  keeps cheap lock-free forms (atomics, owned fields).
- Generation streaming with chunk batching and a bounded channel (D7),
  with an explicit spike on the snapshot-actor alternative before Phase 2.
- Sub-screens (`/api`, `/formatting`, `/lore`) unified into the main event
  loop as a loop-level screen enum (§4.6), so generation/tick/sync events
  keep flowing while a manager is open. Screen state stays encapsulated in
  screen structs — it does **not** move into `App`.
- Terminal side effects become an **Effects** outbox (§4.6): handlers
  return effects (mouse mode, clear, image escapes, clipboard); only the
  terminal owner in the loop executes them. No worker ever writes stdout.
- Startup loads parallelised where independent, with a splash state if
  loading outlives terminal setup (§5 F2).

### Out of scope (explicitly deferred, §8)

Async ratatui (no such API exists; drawing stays a fast sync function on
the UI task, exempted from contract #5 with a measured budget — §3),
async regex (no async engine exists; CPU regex runs in lanes),
async serde (parsing stays sync, scheduled by lane), multi-process actors,
a web/WASM front-end, any change to wire protocols, file formats or
prompt bytes.

### Current state, measured (v0.11.1, re-verified for this revision)

- The main loop is already tokio: `tokio::select!` over crossterm
  `EventStream`, the generation channel and a 250 ms tick (`main.rs:530`).
  It redraws **unconditionally before every wakeup** (`main.rs:501`),
  including every streamed chunk. `/api`, `/formatting`, `/lore` break out
  into awaited modal loops (`main.rs:442–490`) during which generation
  events only accumulate in an unbounded buffer.
- Stores: **203 synchronous `pub fn`s, 0 async** across `chatstore`,
  `charstore`, `preset`, `persona`, `sysprompt`, `lorestore`, `config`,
  `formatting`, `history`, `mirror` — every save/load is a blocking
  `std::fs` call executed on the UI task (`App::save` in
  `app/lifecycle.rs:93` awaits, but the fs work inside is synchronous).
  Most of the 203 are pure functions (parsing, name rules, hashing); only
  ~30 touch the filesystem. Startup does its loads sequentially and
  synchronously before the first frame (`main.rs:599–759`), including a
  repair write (`lorestore::repair_at_startup`, `main.rs:601`).
- Rounds: `main` builds a fresh `App` + gen channel + terminal per chat
  round (`main.rs:683,752,769`). Anything spawned per-round today is a
  detached `tokio::spawn` (health `health.rs:59`, tokens `tokens.rs:144`,
  wire loops `wire.rs:570`) whose panics vanish and which nothing joins.
- Channels today: generation over a tokio *unbounded* mpsc (`gen.rs`
  `GenMsg`; sender type baked into `conn::run`'s signature,
  `conn/mod.rs:764`); model-list and probe results over unbounded mpsc in
  `apitui`; wire in/out unbounded (`wire.rs:565`); one `std::sync::mpsc` +
  `std::thread::spawn` left in production (fancy-regex deadline,
  `regexscript.rs:444`), whose timed-out threads cannot be stopped — the
  circuit breaker added in v0.11.1 bounds them per script but they still
  leak up to 3 per script per engine. No `broadcast` anywhere; `watch`
  only for wire `done` flags (`wire.rs:567`).
- Globals/locks, as they actually are: health is `Arc<AtomicU8>` +
  `Arc<AtomicBool>` (`health.rs`) — already lock-free and read
  synchronously at draw time; the theme is a `Copy` struct constructed
  from constants on every call (`theme.rs:101,223`) — there is **no**
  theme lock and nothing to publish, so the first draft's theme-`watch`
  workstream is deleted (§4.5); token counting is a `Mutex<State>` actor
  driven by a *mutating poll* from the draw/stats path
  (`tokens.rs:87`, called from `app/status.rs:155` every ≥400 ms tick);
  `connect`'s reporter sender and pending-request map are
  `std::sync::Mutex` (`connect.rs:243,270`) — the pending map's lock is
  held only for insert/remove, never across `.await`;
  `serve`'s scanner is `std::sync::Mutex<Scanner>` (`serve.rs:101`);
  `pathcomp` and `chatstore` have small caches/locks.
- Blocking work hiding outside the store count: `clipboard::copy` runs an
  external command with `child.wait()` and **no timeout** on the UI path
  (`clipboard.rs:46–62`); terminal side effects (`execute!` mouse toggles
  in `app/lifecycle.rs:64`, kitty escapes `main.rs:506–524`, OSC52 in
  `clipboard.rs`) write synchronously to stdout from handlers; the sync
  scanner's directory walks + hashing run on the UI thread in places,
  with `spawn_blocking` patches in `serve`/`connect`.
- HTTP: `conn::client()` builds a fresh `reqwest::Client` per call
  (`conn/mod.rs:692`; callers: `list_models`, probes, `count_tokens`,
  generation) — no shared connection pool, and only a connect timeout is
  set anywhere.
- `on_tick` (`app/lifecycle.rs:8`) is a coupled UI state machine — stream
  reveal by tps, drained-completion, import collection, ask promotion,
  status expiry, health tick, stats — not a set of independent timers.
  Splitting it per-subsystem must preserve the couplings that are UI-local
  (reveal/drain) and only extract the genuinely external ones
  (health/token/sync).
- Already async and staying so: reqwest generation streaming
  (`conn::run` spawned per reply), the `wire` read/write loops, token
  counter worker, health prober, import jobs — these are the patterns the
  rest of the app is brought in line with.

---

## 2. tarpi design principles this plan must follow

Derived from the existing code and docs (as in `PLAN_PRESET.md` §2); every
workstream below is checked against these. A change that violates one is
redesigned, not exempted.

| # | Principle (where it lives today) | Consequence for the async rewrite |
|---|---|---|
| P1 | Plain files in `~/.config/tarpi/`, hand edits fine, nothing locked in (README, `config.rs` path fns) | Async stores write the same bytes to the same paths; a hand-edited file mid-flight must still be picked up exactly as today. A snapshot taken before an `.await` must not clobber an intervening hand edit — writer actors check mtime/hash before rename (§4.3) |
| P2 | tarpi owns its formats; one prompt pipeline (`textgen::build_prompt`, `TgArgs`) | Async changes *where* prompt building runs, never *what* it builds; `TgArgs` gains an owned-inputs form so a worker task can build without borrowing `App` (D3) |
| P3 | Forgiving reads, explicit warnings; invalid input keeps the editor open | Async errors surface exactly where sync errors do today (status row, picker note, lint) — a failed background save is reported, never silently dropped. A dropped `oneshot` (worker panicked/cancelled) maps to `JobFailed`, never `.unwrap()` (§4.2) |
| P4 | Simple on purpose; stated limits are features (README limits, `lorebook.rs` header) | No new framework crate without a decision gate (D5); hand-rolled channels/tasks over actor frameworks. One justified exception: `tokio-util`'s `CancellationToken`, because hand-rolling it with `watch<bool>`/`Notify` has known wakeup-ordering pitfalls and the migrate is mechanical |
| P5 | No silent data loss (chat files are the record; sync keeps conflicts as files) | Debounced/coalesced saves must flush-before-quit and flush-before-switch unconditionally, with a timeout-and-report path (§4.7); a cancelled save job is a reported error, not a lost edit |
| P6 | Lean dependencies; hand-rolled where small (template tokenizer, tell-tale parsers) | New tokio features are free (same crate); any *new* crate needs the D5 gate with the async alternative named |
| P7 | Colocated unit tests per module (`#[cfg(test)]`), golden behaviour, suite green at every step | Each workstream lists its tests; each phase gate requires `cargo test` green, harness scenarios green, and a no-behaviour-change check (bytes on disk and on the wire identical). Async-specific tests use paused time and stalled consumers (§5 F1) |
| P8 | The UI never blocks: drawing and key handling stay interactive while work runs (250 ms tick, streamed replies already feel live) | Hard budget: no fs, network, regex compile or prompt build on the UI task; anything measurable goes to a lane worker with a `oneshot`/`UiMsg` reply. Draw+flush is the one sync exception — measured and budgeted (§3 #5a, F1 instrumentation) |

---

## 3. Correctness contract (applies to every change)

These invariants are the bar. Each is pinned by a test named in §5 and
tracked in §10.

1. **Byte-identical behaviour.** Prompts, request bodies, files on disk,
   sync wire bytes and screen contents are unchanged when nothing is in
   flight. (Golden tests + harness goldens pin this before each phase.)
2. **Single owner for `App` and for the terminal.** The UI task owns `App`
   mutably and owns `Term`/stdout exclusively; no `Arc<Mutex<App>>`, no
   locks around app state, no worker writes to stdout (effects, §4.6).
   Workers receive owned snapshots and return owned results.
3. **Order is preserved per channel, and structural ops never coalesce.**
   Generation chunks arrive in order; save jobs for one chat apply in
   dispatch order; delete/rename/import operations are never merged away
   (only consecutive same-file snapshot writes coalesce, §4.3); key events
   are never reordered against the save/flush they imply (quit flushes
   before exit).
4. **Backpressure with stated escape hatches.** Generation and wire bulk
   streams use bounded channels so a stalled consumer slows the producer.
   Terminal events (`Done`/`Error`) get a reserved slot so a full channel
   cannot delay them. Fire-and-forget reports (connect log lines) use
   `try_send` with drop-and-count, never an unbounded queue (§4.2).
5. **Nothing blocks the executor.** No `std::fs`, no `std::thread::sleep`,
   no `recv_timeout`, no lock held across `.await`, no CPU burst (regex
   compile/apply, prompt build, image decode, big parses, external
   clipboard commands) on runtime worker threads — those run in lanes.
   5a. *Draw exception:* ratatui draw + stdout flush is synchronous by
   necessity and runs on the UI task, budgeted (p95 draw+flush < 8 ms on
   the reference machine, Phase-0 instrumentation; a slow pipe/SSH is the
   known way to blow it, and the counter exists to prove it). Same for
   `terminal::size()`-class syscalls.
6. **Cancellation is total and scoped.** Esc/stop aborts generation; a
   superseded prompt/token/model job is dropped by revision stamp (§4.2);
   closing a screen cancels its jobs; ending a chat round cancels its
   session (§4.1); a cancelled job never writes partial files
   (atomic write-then-rename preserved inside writer actors) and never
   touches state after its session/screen closed.
7. **Latest-value vs edge-event discipline.** `watch` carries latest
   values for async-task consumers only; edge events (token error raised,
   sync changed ping, job finished) travel as `UiMsg`s on the inbox.
   `broadcast` is used only where ≥2 independent consumers exist and are
   enumerated in the PR (today: none — see §4.5). No `.unwrap()` on
   channel receives in production paths.
8. **Flush-before-exit, with a deadline.** Every save path (chat writes,
   settings, preset edits) either completes before the process/round ends
   or is reported as lost with the file left at its last coherent state.
   Flush awaits carry a timeout (default 2 s, gate-tunable); on timeout
   the terminal is restored and the loss is reported — quit never hangs
   in raw mode. Debounce timers never outlive their session.
9. **Caps survive the move.** All existing caps (regex pattern/input/
   replacement sizes, fancy deadline + circuit breaker, file size limits)
   keep their values and semantics; async scheduling must not be able to
   queue unbounded work (lane queues are bounded or latest-mailbox).
10. **One runtime, no nested runtimes.** No `block_on` inside the app, no
    second multi-thread runtime for channels. Runtime flavour
    (`multi_thread` vs `current_thread`) is decided by the Phase-0 spike
    (D8), then mandated in exactly one `#[tokio::main]`.
11. **Every spawned task is owned.** No detached `tokio::spawn` in
    production code: tasks belong to a session `JoinSet` or a service, are
    cancelled by token, and panics surface as a status/log event instead
    of vanishing (§4.1).

---

## 4. Architecture overview

### 4.1 Ownership tiers: Services, Sessions, UI task

Three lifetimes, mirroring who already exists:

```
main()
 ├─ RuntimeServices (created once, process-wide)
 │    ├─ http: Arc<reqwest::Client> (injected, D9; per-request timeouts at call sites)
 │    ├─ FileWriters: keyed writer actors (§4.3) — outlive rounds
 │    ├─ TokenActor / HealthActor (§5 F3; shapes decided there)
 │    ├─ ScannerActor (serve/connect; §5 F5)
 │    └─ lane semaphores (§4.4)
 ├─ per chat round:
 │    Session { id, cancel: CancellationToken, tasks: JoinSet }
 │      └─ generation, prompt jobs, model fetches, imports for this round
 │    App (owned by the UI loop; round-scoped state + revision counters)
 │    Screen enum (§4.6) owned by the loop alongside App
 └─ serve / connect run(): build RuntimeServices, no UI session
```

Round teardown (`exit_to` switch in `main.rs:783`) and process shutdown
share one drain routine (§4.7) with different deadlines: cancel session →
flush writers for the outgoing chat → drop session tasks → rebuild.
Services are never rebuilt per round (the shared HTTP client and writers
must survive, or Phase 1 reintroduces per-chat setup costs).

Supervision: the session `JoinSet` is polled opportunistically in the UI
loop (`join_next` with `now_or_never` each iteration is too hot — poll on
tick). A panicked task's `JoinError` becomes a `UiMsg::JobFailed` status
event. Service actors are long-lived loops; a panic there is a bug the
status row should name, and the service restarts its loop on next use
(lazy respawn from the handle) rather than poisoning the process.

Cancellation primitive: `tokio_util::sync::CancellationToken`
(one per session, child tokens per screen/job-class). D5 records why
hand-rolled `watch<bool>`/`Notify` was rejected: no `cancelled()` future,
permit/memory-ordering edge cases, and every call site re-deriving the
same select pattern.

### 4.2 One inbox, revision stamps, drain budgets

All inputs to `App` merge into one `mpsc<UiMsg>` (bounded, capacity sized
per class below). Producers:

- a **crossterm forwarder task** owning the `EventStream`, sending
  `Key/Mouse/Resize/Paste` — exactly one consumer of the stream, ever.
  It arrives in Phase 2 (§5 F4 sequencing): until the first screen flips
  into the enum, the loop keeps today's direct `EventStream` branch, and
  during the per-screen migration the forwarder supports a
  pause-and-hand-back control so a not-yet-flipped modal loop can borrow
  the stream exactly as it does today;
- generation (`conn::run` out-channel feeds a forwarder, or `conn::run`
  sends `UiMsg::Gen` directly — decided in F1; the generation channel
  itself stays a separate bounded mpsc so backpressure reaches the HTTP
  read, D7);
- job completions (prompt builds, store loads, image decodes) as
  `UiMsg::JobDone { stamp, result }`;
- edge events (token-count failure, health transition if it becomes an
  edge, sync "changed", reporter lines in `connect` mode).

Every job/result carries a **stamp**:

```rust
struct Stamp {
    session: SessionId,
    chat_rev: u64,        // bumped on any chat mutation
    settings_rev: u64,    // bumped on config/persona/formatting apply
    preset_rev: u64,      // bumped on preset activation/edit; engine Arc version
    conn_rev: u64,        // bumped on connection change
    job_id: u64,
}
```

The UI increments counters at mutation points (cheap `+= 1` in the
existing handlers). A result applies only if its stamp still matches the
fields it depended on; otherwise it is dropped and counted
(instrumentation, F1). Snapshot semantics are thereby explicit: a prompt
built from dispatch-time inputs is *sent* only if nothing it read has
since changed — or, if a future decision prefers as-of-dispatch, the
stamp check is what records that decision per job type.

Channel classes on the inbox (one mpsc, three send policies):

| Class | Contents | Send policy |
|---|---|---|
| Must-not-lose | Gen `Done`/`Error`, job results needed for flush, shutdown edges | `.await` send; generation channel reserves terminal-event capacity so these never wait behind chunks |
| Backpressuring | Gen chunks, bulk wire payloads | `.await` send (bounded 256 for generation; batching per D7) |
| Droppable | Status/report lines, health transitions, unchanged-digest pings | `try_send`; on full, drop + count (instrumentation), never block a producer |

Loop fairness: with one inbox, FIFO order is the merged arrival order —
a forwarder flood can still starve keys. The loop therefore drains with a
budget: process all non-generation messages first (`biased` order via
two-phase drain: `try_recv` sweep for input/job/edge classes up to N,
then up to M gen chunks or ~8 ms, whichever first), then draw if dirty.
*Draw coalescing:* handlers and producers set a dirty flag (via the
message itself); the loop draws once per iteration at most and only when
dirty or on the 250 ms tick's reveal step. This replaces today's
draw-before-every-select (`main.rs:512`).

Result delivery plumbing: jobs reply with `oneshot<Result<T, JobError>>`
*or* post `UiMsg::JobDone` — one convention, decided in F1 and used
everywhere: **oneshot for request/response jobs whose caller awaits**
(flush, picker loads), **UiMsg for fire-and-forget completions** (prompt
builds, token counts). A dropped oneshot receiver (session ended) is a
normal outcome, mapped to `JobFailed` only when someone is still awaiting
it; it must never hang a flush (contract #8 timeouts).

### 4.3 Writer actors: stores without snapshot races

The store layer splits into two kinds of functions, and only one kind
changes:

- **Pure codecs stay synchronous and untouched**: parse/serialize,
  name/stem rules, hash/digest, card normalization, template handling.
  All existing unit/golden tests keep targeting these.
- **IO boundary (~30 functions)** moves behind per-resource writer
  actors. A writer actor owns one file (chat file, config, a lorebook,
  formatting, …) or one directory scope, and runs a loop:

```
loop {
  select! {
    cmd = cmds.recv()        -> structural ops (FIFO, never coalesced):
                                Delete / Rename / Import / LoadModifyWrite(closure-id)
    snap = mailbox.changed() -> latest snapshot write (coalesced):
                                check mtime/hash guard -> write_atomic -> ack watch<rev>
    _ = cancel.cancelled()   -> drain acked rev, exit
  }
}
```

Key properties:

- **Latest-mailbox saves.** `App::save` no longer writes; it stamps
  `chat_rev`, serializes (serialization is CPU — lane or inline if
  measured small; chat JSON is the known large case, so lane it) and
  publishes the bytes to the chat writer's mailbox. The writer always
  writes the newest snapshot; intermediate revs are skipped by design.
  Flush = await `ack_watcher` reaching ≥ target rev, with timeout.
  This replaces the first draft's "generation counter + follow-up write"
  bookkeeping, which re-derived the same state machine per call site.
- **Read-modify-write inside the actor.** Operations that today read a
  file, decide, and write (`charstore::save` stem/duplicate probing,
  `config::write_text` after `read_text`, lore repair) become commands
  executed by the writer, which holds the file lock-free for their whole
  duration. Callers never snapshot-then-write across an `.await`.
- **Hand-edit guard (P1).** Before rename, the writer stats the target
  and compares mtime/hash against what it last loaded/wrote/recorded.
  A mismatch means the file changed underneath: re-read and re-apply for
  RMW commands; for snapshot saves, report "file changed on disk —
  kept yours/discarded mine" per today's sync-conflict conventions
  (conflicts become files, never silent overwrites). `serve`/`connect`
  writers for the same paths are the *same* actors (writers are keyed by
  path in `RuntimeServices`), so local and synced writes cannot race.
- **Picker/list loads are jobs with stamps.** `/chats`/`/characters`
  lists capture `settings_rev`/a list-rev at dispatch; a late result
  landing on a picker the user has moved on from is dropped by stamp.
- Startup loads (config, char list, chat list/load, API store) run as
  parallel lane jobs joined in `main` before the first round (F2);
  the startup lore-repair write goes through its writer like any other.

Atomicity is preserved inside the writer: tmp-write + rename + dir sync
(where today), in its sync-in-a-lane form (D1). A cancelled writer leaves
the previous file intact; a panicked writer is respawned and its mailbox
replays the newest snapshot.

### 4.4 Lanes: bounded worker loops instead of the shared blocking pool

`spawn_blocking`-per-call against tokio's global pool gives no isolation:
a wedged scan starves chat saves. Instead, each service runs a
long-lived worker loop fed by a bounded queue, gated by a lane semaphore
acquired *before* entering a blocking section:

| Lane | Work | Permits | Queue policy on saturation |
|---|---|---|---|
| Save | writer-actor blocking sections (fsync/rename), chat serialize | 2 (reserved — nothing else may take these permits) | latest-mailbox (queue depth ≤ running+1 by construction) |
| Prompt | prompt builds, token-count text prep | 2 | drop queued-not-running superseded jobs (stamp check at dequeue) |
| RegexFancy | fancy-regex executions | 2 | existing timeout → circuit breaker; excess awaits a permit, bounded by breaker skip |
| Scan | mirror walks + hashing | 1 | latest-request mailbox (rev-stamped; stale scan results discarded) |
| Parse/Image | card/image decode, large serde parses (only if measured > budget) | 2 | bounded 16; overflow = `JobFailed` reported, never queued unbounded |
| External | clipboard commands (§5 F6) | 1 | latest-only (a second copy request replaces a still-queued first) |

Rules:

- A queued-not-running job can be dropped (stamp/superseded check at
  dequeue). A *running* blocking job cannot be killed — lanes bound the
  blast radius, and long CPU work gets cooperative checkpoints where the
  code allows (prompt build per block, regex apply per message, scan per
  directory) checking `cancelled()` between units.
- `spawn_blocking` is used *inside* worker loops for the blocking
  section only; the loop itself is an async task. Where a whole service
  is inherently a blocking loop (scanner), the loop runs as one
  `spawn_blocking` task with an async command channel bridged in — one
  such task per service, named in F2/F5, never per call.
- Fancy-regex keeps its 3-strike breaker, now counting lane timeouts;
  abandoned threads hold a Fancy permit until they unwedge, which is the
  pool-wide bound the first draft wanted, but they can no longer starve
  Save/Prompt permits.
- Inline-on-UI-task is still allowed for *measured-tiny* work (small
  serde parses of config-sized files, hashing chat-sized strings);
  the Phase-0 instrumentation (§5 F1) is what earns an item the inline
  exemption, and the exemption list is recorded in the F6 audit table.

### 4.5 `watch` discipline, and deletions from the first draft

Rule: `watch` is for **latest-value state consumed by an async task**
(`.changed().await` / `.wait_for()`), where losing intermediates is
correct. State read **synchronously at draw time** keeps its current
cheap form. State with exactly one consumer gets an mpsc edge, not a
broadcast. Applied to today's globals:

- **Theme: no change.** `Theme` is a `Copy` struct of constants
  (`theme.rs:101`); `theme::current()` constructs it. There is no lock,
  no clone cost worth a channel, and no cross-task publisher. If a
  dynamic theme ever lands, it will be a field on `RuntimeServices`
  read at draw — recorded here so the first draft's theme-`watch`
  workstream is formally deleted, not silently dropped.
- **Health: keep atomics** (`health.rs`) for the draw-time read. Only if
  F3 moves probing into an actor does health gain a `watch` *output* for
  other async consumers; the draw path keeps reading the atomic snapshot
  the actor publishes. Connection-change invalidation stays a sync call
  from the UI (`reset()`), which the actor observes via its next tick —
  no `watch<Option<Connection>>` input race to design.
- **Token totals**: become actor output via `watch<Totals>` (consumers
  are the stats path and, later, prompt preview) **plus** `UiMsg` edges
  for the once-only error (`take_error` semantics cannot ride a watch).
  Input is *push* — the UI sends `(stamp, backend, text)` only when the
  prompt fingerprint changes (`app/status.rs:134` already computes it);
  the current mutating poll in `total()` (`tokens.rs:87`) is deleted.
- **Model-list cache**: `watch<Arc<ModelCache>>` keyed by `conn_rev` +
  `fetched_at` (single-flight fetch in F1/F4; consumers: `/api` screen
  and the chat model's effort selector). Staleness is in the value, so a
  lagged reader resyncs by reading the watch, never by refetching.
- **Sync digest**: scanner actor publishes `watch<ScanDigest { rev, … }>`;
  "changed" edges ride `UiMsg` (UI) or a oneshot wake (connect task).
  **Broadcast is not adopted**: no current state has ≥2 independent
  consumers (the `connect` reporter is a single mpsc to the serve log).
  Adopting it requires naming the second consumer in the adopting PR
  (contract #7).
- **Path-completion cache**: UI-owned, behind the External/Parse lane
  only if measured; otherwise unchanged. Not shared state.

### 4.6 Screens as a loop-level enum; Effects for terminal side effects

The modal loops (`apitui::manage`, `fmttui::manage`, `loretui::manage`)
each take `&mut Term` + `&mut EventStream` and own local state. Moving
that state *into `App`* (first draft) bloats an already ~240-field struct
and forces `ui::draw(f, &App)` to know every screen. Instead, the loop
owns:

```rust
enum Screen {
    Chat,                                   // draws via App
    Api(ApiScreen),                         // state extracted from apitui::manage
    Formatting(FormattingScreen),
    Lore(LoreScreen),
}
```

Each screen struct keeps today's encapsulated state and gains
`on_event(&mut self, ev, ctx: &mut App) -> Vec<Effect>`,
`on_msg(&mut self, msg: &UiMsg, ctx) -> Vec<Effect>`,
`draw(&mut self, f: &mut Frame, ctx: &App)` — ctx exists so screens can
apply results to `App` exactly as `api_closed`/`lore_closed` do today,
without owning it. Generation/tick/sync messages arrive at the loop
regardless of the active screen; `Chat` handling of gen chunks is the
current `on_gen_event`, now also valid behind a manager. Closing a screen
cancels its child token (model fetches, probes) and restores mouse mode
via an effect. Migration is one screen at a time (F4), `/api` first as
planned before.

**Effects**: handlers (App and screens) become pure-ish state transitions
that *return* effects instead of touching the terminal:

```rust
enum Effect {
    SetMouse(bool), ClearScreen, RedrawForce,
    WriteBytes(Vec<u8>),        // kitty/OSC52 escapes, built by the handler
    CopyClipboard(String),      // executed as an External-lane job (F6)
    Quit, SwitchRound(Exit),
}
```

The loop's terminal owner executes effects in order after handling the
message. Benefits beyond tidiness: one stdout writer by construction;
handlers unit-testable headlessly (assert effects, no terminal);
the kitty-image post-draw write (`main.rs:514`) becomes an explicit
effect emitted by draw-time layout, not a side channel around `term.draw`.

Timers: external subsystems (health probes, token actor wakeups, scanner
interval, wire beats) use `tokio::time::interval` with
`MissedTickBehavior::Skip` set explicitly (burst catch-up after a manager
freeze or laptop sleep is a self-inflicted storm; wire beats already set
`Delay` deliberately, `wire.rs:634` — keep per-consumer reasoning, don't
uniform-set). UI-local timing stays in the loop: the 250 ms tick remains
for reveal/drain/status-expiry (`on_tick`'s couplings, §1), and
`tick.reset()`-on-manager-close behaviour is preserved by construction
since the same loop owns both.

### 4.7 Shutdown and round-switch drain (one routine, two deadlines)

```
drain(session, deadline):
  1. cancel session token (generation abort, job children cancelled)
  2. for each writer with unacked revs for this session's files:
       await ack ≥ target rev, timeout = deadline
  3. close sync session if connect-mode (existing finish())
  4. join session JoinSet with remaining deadline; abort stragglers, count them
  5. report any unflushed revs as lost (status/log), files remain at last acked rev
```

Process quit uses the full deadline and then restores the terminal
*unconditionally* (the drain runs inside the loop; if it times out, the
loop exits anyway and `main` restores — contract #8). Round switch uses
the same path with the outgoing chat's writer only, so switching chats
cannot lose the previous chat's tail (today's implicit guarantee, now
explicit). Import/summary jobs are session children and cancel with it —
today `quit()` aborts the import handle by hand (`app/lifecycle.rs:84`);
the session token subsumes that.

### Key moves, in one paragraph each

- **Services/Sessions split.** Process-wide things (HTTP client, writers,
  scanner) are built once; round things (generation, prompt jobs,
  imports) are born into a session and die with it. This is what makes
  Phase 2's unified loop safe across chat switches, and what the first
  draft's single "UI task owns App" picture missed: `App` is per-round,
  so everything it spawns must be too.
- **Jobs replaced by stamps + lanes.** Every off-thread job carries the
  revision tuple of what it read; lanes bound how much queued work can
  pile up and let queued superseded jobs be dropped before they spend a
  blocking thread. Staleness becomes a checked property, not a hope.
- **Writers, not facades.** Stores keep their pure sync codecs and gain
  IO-boundary actors that serialize per file, coalesce snapshot writes
  by mailbox (not by caller bookkeeping), guard hand edits, and ack
  flushes. `serve`/`connect`/`chat` writes to a path share one writer.
- **One inbox + one terminal owner.** Crossterm gets a forwarder task;
  generation, jobs and edges merge into `UiMsg`; handlers emit `Effect`s;
  the loop drains with budgets and draws on dirty. Fairness and redraw
  storms are designed, not emergent.
- **Screens as an enum beside `App`.** Manager state stays encapsulated;
  only loop ownership changes. `App` does not grow screen fields.
- **One HTTP client, injected, with a timeout matrix (D9).** Built in
  `RuntimeServices`, cloned into jobs. Per-request timeouts: overall
  deadlines for probe/list/count; stream-idle (`read_timeout`) for
  generation. Probes/token counts yield while a generation to the same
  origin is in flight (single-host backends like llama.cpp).
- **Instrumentation first (F1).** Counters for draw+flush ms, handler
  durations, lane queue waits/drops, save ack latency, stamp-drop
  counts, gen batch sizes — behind `TARPI_ASYNC_STATS`, printed on quit to
  stderr. Every "only if measured" decision in F3/F6 and both spikes
  (D7/D8) read from this, not from vibes.

### Decisions needing a yes/no before Phase 1 (recommendations given)

- **D1 — Stores: writer actors over lane `spawn_blocking`; `tokio::fs`
  only where measured.** Phase 1 wraps IO bodies inside writer-actor
  loops (sync codecs untouched, bytes identical). `tokio::fs` is *not*
  the stated end state: its file ops run on tokio's blocking pool
  internally, so conversion buys no parallelism and complicates atomic
  rename/dir-sync and per-file ordering that writer actors currently
  guarantee. Exception: the scanner's concurrent directory reads may use
  `tokio::fs` if Phase-1 measurement shows walk time matters. Alternative
  (all-`tokio::fs` Phase 1) rejected: 203 functions at once, unreviewable,
  and it would dissolve the per-file serialization §4.3 relies on.
- **D2 — Channels: one inbox, classed policies; broadcast deferred.**
  Generation chunks bounded (256) with batching (D7). Inbox must-not-lose
  classes await; droppable classes `try_send`+count. No `broadcast`
  until a PR names ≥2 consumers (§4.5). Lane queues bounded or
  latest-mailbox per §4.4. Unbounded channels surviving Phase 4 must be
  listed in the F6 audit with a reason (expected: none in production).
- **D3 — Prompt building gets owned inputs + stamps.** `TgArgs` borrows
  `App` state. For a lane job it becomes an owned `PromptInputs` (cloned
  settings `Value`, `Character`, history, lore/note snapshots,
  `Arc<RegexEngine>`) stamped with the revision tuple. Recommendation:
  build at dispatch (clones are sub-ms at tarpi's sizes; the 37 ms build
  dwarfs them), keep `build_prompt`'s logic untouched, apply the result
  only if the stamp still matches (as-of-send semantics). Alternative
  (keep building on UI, slice interruptibly) rejected: macros/regex make
  slicing unsafe. As-of-dispatch semantics remain the fallback *per job
  type* if a golden shows send-time checking changes behaviour.
- **D4 — Shared state by consumer shape, not by fashion.** Async-task
  consumers → `watch` (model cache, sync digest, token totals). Draw-time
  sync reads → atomics/owned fields (health, theme). Edges → `UiMsg`.
  `std::sync::Mutex` survives only inside lane blocking sections, inside
  writer actors' command handling, and test helpers — and, by exception
  with recorded hold-time evidence, `connect`'s pending map (D10).
- **D5 — Dependencies: tokio features + one justified addition.**
  Enable tokio's `process` feature only if F6's clipboard job needs it
  (alternative: External lane `spawn_blocking` with `try_wait` poll —
  acceptable, deciding factor is timeout cleanliness). Add `tokio-util`
  for `CancellationToken`/`JoinSet`-adjacent utilities (rejected
  alternative: hand-rolled `watch<bool>`+`Notify`, whose missed-wakeup
  and permit semantics are easy to get subtly wrong in exactly the
  shutdown paths this plan leans on). No actor framework, no
  async-regex crate. Any further exception names its async alternative
  and rejects it in the PR.
- **D6 — Screen unification is Phase 2, and lands as an enum (F4), one
  screen at a time.** Phase 0/1 first make the modal freeze harmless
  (bounded generation channel + batching, D7) so even if unification
  slips, nothing piles up unbounded.
- **D7 — Generation transport: bounded batched mpsc now, snapshot-actor
  spike before Phase 2.** Primary shape: `conn::run` batches chunks
  (~8–16 ms window or ~4 KB, whichever first; `/prompt`/golden bytes
  unaffected — batching changes timing, not content) into a bounded
  (256) channel; terminal `Done`/`Error` reserve capacity. Spike (F1):
  prototype the alternative — generation actor owns assembly, publishes
  `watch<GenSnapshot>` + edge `UiMsg`s — and compare on: provider
  idle-timeout behaviour under a stalled UI, wakeup counts on Android,
  code churn in `Pending`/reveal. Decision recorded before Phase 2
  builds screen unification on top of either shape. Rationale for
  spiking rather than asserting: contract #4's backpressure argument
  assumes an infinite stream; a reply is finite and must be buffered
  somewhere anyway — the question is whether the buffer lives in the
  channel or in the generating actor.
- **D8 — Runtime flavour by measurement.** Spike in Phase 0:
  `multi_thread` (today's default) vs `current_thread` + lanes, on
  desktop and Termux: startup-to-first-frame, gen throughput, key
  latency under a script-heavy preset, idle wakeups. Prior expectation,
  to be falsified: `current_thread` wins or ties — there is one UI task
  and all CPU already goes to lanes, so extra executor threads buy
  little and cost battery/thread churn on phones. Whichever wins becomes
  the single mandated flavour (contract #10).
- **D9 — HTTP client injected via `RuntimeServices`, not a global.**
  `conn::client()` per-call builds are deleted; callers receive
  `Arc<reqwest::Client>` (or a clone) from services. No `OnceLock`
  global: `serve`/`connect`/tests build their own services. Timeout
  matrix per operation (F1) lives at call sites on the `RequestBuilder`.
- **D10 — `connect` pending map: keep the `Mutex` by default.** Its lock
  is held only for insert/remove (verified, `connect.rs:338–356`); the
  dispatch task is already the de-facto actor. Converting to
  command-client form is optional polish in F5, taken only if hold-time
  evidence at the gate says otherwise. Effort goes to the wire lanes
  (§5 F5) instead.

---

## 5. Features

### F1 — Foundations: services/sessions, one inbox, HTTP injection, instrumentation, spikes

- `RuntimeServices` built once in `main` (and by `serve`/`connect`
  `run()`s): shared `reqwest::Client`, lane semaphores, path-keyed
  writer registry (actors land in F2; the registry type lands here so
  phases don't re-plumb). `conn::client()` deleted; `list_models`,
  `probe`, `count_tokens`, `conn::run` take the injected client.
  Timeout matrix: probe/list/count get short overall timeouts;
  generation gets connect timeout (client) + stream-idle read timeout
  (per-request) and **no** overall deadline. Health probes and token
  counts skip/defer while a generation to the same origin is in flight.
- `Session` type: `CancellationToken` + `JoinSet` + `SessionId`, created
  per round in `main`'s loop where the fresh `App` is built today
  (`main.rs:752`), torn down via §4.7. The drain routine lives here;
  Phase 1 wires writers into it fully.
- One `UiMsg` inbox (§4.2) with the three send-policy classes for
  generation/job/edge traffic; loop restructured to budget-drained reads
  + dirty-flag draws. The `EventStream` stays the loop's direct select
  branch this phase (the forwarder task is a Phase-2 move, F4 sequencing
  note — introducing it now would strand the still-modal screen loops,
  which borrow the stream). Generation channel becomes bounded (256)
  **with chunk batching** and reserved terminal-event capacity — the
  `UnboundedSender<GenMsg>` in `conn::run`'s signature changes to the
  bounded sender, forcing all call sites to be audited. Sub-screen loops
  keep working unchanged this phase, but now sit behind the bounded
  generation channel, so the modal freeze backpressures instead of
  buffering.
- Revision counters on `App` (`chat_rev`, `settings_rev`, `preset_rev`,
  `conn_rev`, `job_id`) bumped at existing mutation points; `Stamp`
  struct defined and used by the first migrated job (model-list fetch
  → `watch<ModelCache>`, single-flighted by `conn_rev`).
- Instrumentation (std-only, `TARPI_ASYNC_STATS=1`): counters/timers for
  draw+flush ms (p50/p95/max), handler duration max, lane
  acquired-wait/queue-drop counts, writer ack latency, stamp-drop
  counts, gen batch sizes, task panics joined. Printed to stderr on
  quit. This is a Phase-0 deliverable, not an afterthought: D7/D8 spikes
  and F3/F6 measurement gates consume it.
- Spikes D7 (generation snapshot actor prototype, throwaway branch) and
  D8 (runtime flavour A/B) run here; outcomes recorded as amendments to
  D7/D8 before Phase 1 ends.
- Tests: stalled-consumer backpressure test (bounded gen channel stops
  `conn::run` buffering beyond bound+batch; terminal events still land);
  stamp-drop test (superseded model fetch ignored); session cancel test
  (round teardown cancels a parked job, no apply-after-close);
  paused-time tick test (`start_paused`) for loop skin. Existing suites
  green; draw p95 recorded as the F1 baseline.

### F2 — Writer actors and async stores; startup parallel loads

- Split each store into pure codecs (untouched, keep all tests) and IO
  boundary functions. IO goes behind writer actors (§4.3) registered in
  `RuntimeServices` keyed by path: chat files (one per chat), config,
  formatting, sysprompt/persona files, lorebooks, presets, API store,
  history. `mirror::write_atomic` becomes the writers' shared primitive
  (in-lane, sync form per D1), preserving tmp+rename+dir-sync.
- `App::save` becomes: stamp `chat_rev`, serialize in the Save/Parse
  lane (measured choice), publish to the chat writer's mailbox. Flush
  points (quit, switch chat/character, generation finish where today
  `save().await` is called) await ack ≥ target rev with the §4.7
  timeout. The ~20 existing `save().await` call sites become
  `mark_dirty()` (sync, UI-local) plus explicit flushes only where
  today's ordering semantics require completion — enumerating which is
  part of the work, with the harness as backstop.
- RMW operations move inside writers: `charstore` save/delete/set-field,
  config read-modify-write, lorebook edits, startup lore repair, preset
  save/delete. Hand-edit guard (mtime/hash) per §4.3; conflicts surface
  as today's status/conflict-file behaviour.
- Picker/list loads (`chatstore::list`, `charstore::list`, persona/
  lorebook lists) become stamped lane jobs; stale picker results drop.
- Startup: independent loads (config, characters, API store, then the
  chosen character's chat list+load) run as joined lane jobs instead of
  sequential sync calls (`main.rs:599–759`); terminal splash only if
  measurement shows first-frame delay matters on Android.
- Mirror scanner gains its Scan-lane actor shape here insofar as
  `serve`/`connect` need it (full wire integration in F5): rev-stamped
  requests, `watch<ScanDigest>` output, one interval owner.
- Tests: store round-trip goldens byte-identical (pure codecs + writers);
  burst-coalescing test (N edits → ≤2 writes, final bytes = newest);
  hand-edit-guard test (external modification between load and snapshot
  publish is detected, not clobbered — the test the first draft lacked);
  flush-on-quit and flush-on-switch tests incl. timeout path (writer
  wedged → quit completes, loss reported, file at last acked rev);
  RMW-under-concurrent-sync-command test.

### F3 — CPU lanes: prompt, regex, tokens, health, image, spell

- Prompt jobs on the Prompt lane (§4.4): owned `PromptInputs` (D3) +
  `build_prompt_owned` (same logic), stamped; generation and `/prompt`
  dispatch as jobs and apply on stamp match. Superseded queued builds
  drop at dequeue. Token counting reuses the same path: the UI already
  computes `prompt_fingerprint` (`app/status.rs:134`) — push
  `(stamp, backend, text)` to the token actor only on fingerprint change;
  totals publish via `watch`, failures as `UiMsg` edges (replacing
  `take_error` polling and the mutating `total()` poll).
- Regex engine lifecycle on lanes: compile moves to a background job on
  preset activation/edit (stamped by `preset_rev`); result lands as
  `Arc<RegexEngine>` swapped into `App` + offered to in-flight prompt
  jobs (stamp decides which engine a given build uses — D3 semantics);
  old engine serves until swap. Oversized-pattern refusal and size caps
  from v0.11.1 unchanged.
- Fancy execution moves from `std::thread`+`std::sync::mpsc`
  (`regexscript.rs:444`) into the RegexFancy lane: `spawn_blocking`
  section + `tokio::time::timeout`, 2-permit semaphore, 3-strike breaker
  counting lane timeouts (the breaker, not the semaphore, bounds
  wedged-thread accumulation).
- Health: probing stays actor-shaped (spawned probe per due tick) but
  joins the session `JoinSet` and yields to in-flight generation (F1
  matrix). Draw-time state stays atomic (§4.5); no watch conversion
  unless a second async consumer appears and is named.
- Image decode (`charimg`) on the Parse/Image lane, stamped by
  character/avatar rev. Spell-check scoring moves to a latest-mailbox
  job (single slot: keystrokes coalesce to newest text) **only if**
  Phase-0 instrumentation shows it on the draw path; otherwise it stays
  UI-local and the decision is recorded with the numbers.
- Tests: prompt goldens borrowed-vs-owned byte-identical across the full
  `textgen` fixture set before callers switch; engine-swap test
  (activation returns pre-compile, old engine serves, stamp drops a
  build that raced the swap); fancy breaker test (always-timeout script
  skipped after 3, lane permits recovered); superseded-build drop test;
  token-actor dedup test (same fingerprint pushed twice = one request;
  failure backs off 20 s as today, error arrives exactly once as edge).

### F4 — One loop: screen enum, Effects, per-subsystem timers

Sequencing note: `EventStream` has exactly one consumer at a time today
because the loops are exclusive. The forwarder task (§4.2) and the screen
enum therefore land together in this phase, one screen at a time:
introduce the forwarder owning the stream and feeding the inbox, extract
the first screen's (`/api` — most channel-shaped already) state struct
into the enum, and give the forwarder a pause-and-hand-back control
(pause → the stream returns to the loop over a oneshot; resume → the
loop hands it back) so not-yet-flipped screens (`/formatting`, `/lore`)
keep borrowing it in their modal loops exactly as today. Each flip
shrinks the hand-back's use; it is deleted when the last screen flips.
Then `/formatting`, then `/lore`.

- `Screen` enum owned by the loop (§4.6); each screen's
  `on_event`/`on_msg`/`draw(ctx)` extracted from its current
  key/mouse/draw handling with no behaviour change. `App` gains no
  screen fields; `api_closed`/`formatting_closed`/`lore_closed` become
  called from loop-level close handling. Screen jobs (model fetch —
  now the F1 cache, connection test, lore probes) take a child
  cancellation token; closing the screen cancels them.
  `tick.reset()` semantics preserved by construction (§4.6).
- Effects outbox (§4.6): migrate mouse toggles (`set_mouse`), manager
  mouse-capture on/off, `term.clear()` on screen close, kitty image
  writes, and OSC52 clipboard sends to effects executed by the loop's
  terminal owner. Handlers stop touching stdout.
- Timers: health/token/sync intervals become actor-internal (F3/F5)
  with explicit `MissedTickBehavior`; the loop's 250 ms tick remains
  purely UI-local (reveal/drain/expiry). Generation completion behind
  an open manager is drained live by the unified loop.
- Tests: harness scenarios per manager (open/edit/save/close, chat draft/
  scroll/swipes intact); generation-during-manager test (mock server
  streams while `/api` open; reply lands complete behind it);
  screen-close-cancels-jobs test (model fetch for a dead screen never
  applies); effects unit tests (handler returns `SetMouse(false)` etc.
  with no terminal present).

### F5 — Sync (`serve`/`connect`) and wire: classed lanes, one scanner actor

- Wire channels split by class (§4.2 policies): **bulk** messages on a
  bounded channel (sized generously — a bounded *inbox* coupled to the
  slowest RPC caller must not let beats starve and trip
  `BEAT_TIMEOUT`); **beats/control** on a separate lane that is never
  queued behind bulk (beats already interleave in `send_message`,
  `wire.rs:615` — preserve that under bounding). `Sender::send`'s
  sync-never-block contract (`wire.rs:537`) becomes explicit per call
  class: bulk = async send at await-able call sites; report/notify =
  `try_send` + drop-count at sync call sites. Every current `send()`
  caller is classified in the PR; none silently changes meaning.
- Structured cancellation: `wire::start`'s two loops join the caller's
  session/service `JoinSet` under a child token, replacing stop-flag
  polling as the primary mechanism (`Notify` stop stays as belt-and-
  braces inside the loops). `done` watch remains the graceful-close ack.
- Pending-request map: keep `Mutex` (D10) unless gate evidence says
  convert; either way the dispatch task is the single consumer of the
  inbox and the map's lock is never held across `.await` (asserted by
  code structure + a comment at the lock site).
- Scanner actor (from F2) becomes the single owner of walks for both
  `serve` and `connect`: `watch<ScanRequest{root, scope, rev}>` in,
  `watch<ScanDigest>` + changed-edges out; the duplicate wake sources
  (200 ms polls in `serve.rs:246`/`connect.rs:1109` *and* connect's
  `WAKE` notify) collapse into the actor's interval + remote-edge input.
  Hashing runs on the Scan lane with per-directory cancel checkpoints;
  stale-rev results are discarded at publish.
- Reporter (`connect::report`, today a global `Mutex<Option<sender>>`):
  becomes a `RuntimeServices` handle set at connect start; lines are
  droppable-class (§4.2). No global static survives.
- Tests: existing wire/serve/connect suites (mock servers in-tree) green;
  slow-bulk-consumer test (beats still flow, link stays alive, bulk
  backpressures); reconnect-after-drop unchanged; scanner equivalence
  vs current output; report-line ordering preserved under burst.

### F6 — Crate & blocking audit: async everywhere it exists, lanes for the rest

- Table-driven audit recorded in this plan's PRs: for every dependency
  in `Cargo.toml`, state async-or-not and where the sync ones run:
  `tokio` (sync/time/net/io-util; `process` only per D5), `reqwest` ✓
  (injected client, F1), `crossterm` `event-stream` ✓ (forwarder, F4),
  `futures-util` ✓, `ratatui` (sync draw — UI task only, contract #5a
  exception, documented), `regex`/`fancy-regex` (→ Fancy/Prompt lanes),
  `image` (→ Parse lane), `serde`/`serde_json`/`serde_yaml`/`toml`
  (inline for measured-small inputs per §4.4 exemption list, else lane),
  `clap` (startup-only), `chrono`/`uuid`/`unicode-width`/`dirs`/`libc`
  (pure/startup/OS calls, stay), `ring` (per-message wire CPU; lane only
  if F5-gate counters show it hot), `anyhow` (pure).
- Beyond crates — the first draft's audit missed these, all now in scope:
  `std::process` clipboard (`clipboard.rs:46`) → External lane job with a
  timeout (hung `wl-copy` must not freeze the UI; `try_wait` polling
  inside the lane closure, or `tokio::process` if D5 enables it);
  sync stdout writes → Effects (F4); `terminal::size()`/termcolor
  detection → startup-only, exempt-listed with rationale.
- Grep-enforced end state (CI or phase-gate script, not a file-walking
  test): no `std::fs`, `std::thread`, `std::sync::mpsc`,
  `std::sync::Mutex`, `std::process::Command`, or `UnboundedSender`
  in production code outside the explicit allowlist (lane blocking
  sections, writer-actor internals, `connect` pending map per D10, test
  helpers). The allowlist itself is reviewed in the F6 PR — an entry
  is a claim that the site is bounded, and must say why.
- Tests: the audit itself is the deliverable; `cargo test` + grep gate.

### F7 — Lifecycle completion: supervision, shutdown, docs

- Sweep: no detached `tokio::spawn` remains in production (grep-owned,
  F6 list); every task is in a session/service `JoinSet` or is a named
  service loop with a restart-on-panic path. Timer sweep: all poll/
  sleep loops replaced (connect 200 ms retry, serve monitor, token
  backoff) with `interval`/`sleep` under explicit missed-tick behaviour.
- Shutdown ordering (§4.7) wired for both quit and round-switch;
  `serve` drains its monitor + listener the same way (no terminal
  involved, deadline still applies).
- Docs: REFERENCE gains the architecture note (services/sessions,
  lanes, inbox, writers); README limits section unchanged unless a
  limit actually moved (none is planned to).
- Tests: quit-during-generation, quit-during-write (incl. wedged-writer
  timeout), switch-during-prompt-build, panic-injection test for one
  lane job (status shows failure, UI alive) — harness + unit.

---

## 6. Phasing (each phase ends releasable, suite green)

- **Phase 0 — Foundations & measurement (F1):** `RuntimeServices`/
  `Session` skeleton, injected HTTP client + timeout matrix, bounded
  batched generation channel, one inbox for gen/job/edge traffic
  (`EventStream` still a direct loop branch; screens still modal but
  behind the bounded channel), revision
  counters + stamps on the first migrated job, draw coalescing,
  instrumentation counters, D7/D8 spikes decided. No behaviour change;
  queues stop being unbounded/unshared and every later "if measured"
  gate gets its numbers.
- **Phase 1 — Writers off-thread (F2):** writer actors for all stores,
  mailbox-coalesced chat saves with ack-flush (quit + switch), RMW
  commands inside writers, hand-edit guard, stamped picker loads,
  parallel startup loads, scanner actor in Scan lane. Disk bytes
  identical (goldens); the hand-edit and wedged-writer tests land here.
- **Phase 2 — One loop (F4):** crossterm forwarder (with hand-back
  during migration) + `Screen` enum + Effects, one screen at a time
  (`/api`, `/formatting`, `/lore`); per-screen child tokens. The riskiest
  phase; generation keeps flowing during managers, verified by harness
  per screen.
- **Phase 3 — CPU lanes (F3):** prompt jobs + owned inputs + stamps,
  token actor (push input, watch+edge output), regex engine background
  build/swap, fancy on its lane, image lane, spell only if measured.
  Activation and sends stop hitching; stamp-drop counters prove
  superseded work is being dropped, not just queued.
- **Phase 4 — Sync/wire, audit, lifecycle (F5, F6, F7):** classed wire
  lanes, scanner-actor consolidation for serve/connect, reporter via
  services, supervision sweep, timer sweep, crate/blocking audit
  enforced by grep, docs. Optional per D10: pending-map conversion
  only with gate evidence.

Cross-phase rules: no phase may widen a channel bound, remove a cap, or
add a detached spawn; each phase's PR records its instrumentation deltas
(draw p95, lane waits, stamp drops) in the PR description so regressions
are visible in review, not at release.

---

## 7. Risk register

| Risk | Impact | Mitigation |
|---|---|---|
| Snapshot save clobbers a hand edit made during the await (P1) | Silent chat/settings loss — worst failure class here | Writer-actor mtime/hash guard (§4.3) + dedicated test; RMW inside writers, never caller snapshots |
| Stale job applies to changed state (chat edited mid-prompt-build, preset swapped mid-build) | Wrong prompt sent / wrong list shown; hard to notice | Revision stamps on every job (§4.2); goldens borrowed-vs-owned; stamp-drop counter watched in Phase 3 gate |
| Session leaks across chat rounds (detached per-round tasks writing to the next chat) | Cross-chat corruption, phantom jobs | Services/Sessions split (§4.1); contract #11 (no detached spawns); round-teardown drain shared with quit (§4.7) |
| Screen enum extraction regresses manager UX (mouse, spell menus, vim modes) | `/api`/`/formatting`/`/lore` breakage | One screen at a time, harness per screen; screen state stays encapsulated (no `App` bloat); modal code path remains until that screen's flip |
| Lane starvation: scan/image work blocks saves | Flush-on-quit queues behind hashing; quit feels hung | Reserved Save permits (§4.4); per-lane queues bounded/latest-mailbox; wedged-writer timeout test |
| Wedged fancy-regex threads accumulate | Blocking threads leak (today's bug, relocated) | Fancy lane permits + existing 3-strike breaker counting lane timeouts; permits held by wedged threads bound the total |
| Bounded channels deadlock (producer awaits, consumer is the blocked party) | Frozen UI/generation | Only the loop consumes the inbox and never `.await`s a send into it; terminal events reserve capacity; wire bulk/control lanes separated so beats can't deadlock behind bulk (F5); stalled-consumer tests per channel |
| Flush hangs quit (panicked/wedged writer, dropped oneshot) | Terminal stuck in raw mode | Ack-based flush with timeout (§4.7); terminal restored unconditionally after drain deadline; `JobFailed` mapping for dropped oneshots |
| `watch` becomes a junk drawer (theme/health converted without consumers) | Complexity, init-order bugs, test pollution | §4.5 consumer-shape rule; theme workstream deleted; health keeps atomics; broadcast deferred until a second consumer is named |
| Clone-at-dispatch costs creep (settings/history clones per job) | Death by a thousand copies on large chats | Phase-0 counters measure clone+serialize per lane; `Arc` the big immutable pieces (`Arc<RegexEngine>`, `Arc<str>` snapshots) where counters show it |
| Runtime-flavour / generation-shape choices made on vibes | Months of tuning the wrong knob | D7/D8 spikes are Phase-0 deliverables with recorded criteria (Android wakeups, provider idle behaviour, key latency) |
| Scope creep into a framework rewrite | Months lost, behaviour drift | D5 gate; each phase releasable alone; §4.4 lanes are hand-rolled loops over semaphores, no actor framework |

---

## 8. Explicitly deferred

- Async ratatui or a retained-mode UI — draw stays an immediate-mode
  sync function on the UI task (contract #5a budget; the cost was never
  drawing).
- Async regex engines — none exist with fancy features; the lane +
  breaker design is the answer, revisited only if a crate appears.
- Native `tokio::fs` for stores — writer-actor lanes are the accepted
  end state (D1); `tokio::fs` only for a measured scanner win.
- `broadcast` fan-out — adopted only when a second consumer is named
  (§4.5); until then mpsc edges + watch values cover every real case.
- Dynamic theming infrastructure — theme is constants today (§4.5);
  if theming becomes dynamic, it arrives as a `RuntimeServices` field,
  designed then.
- Multi-process/background-daemon architecture, web front-end, and any
  change to the `serve`/`connect` wire protocol version semantics.
- Async spell-check/completion engine porting beyond scheduling
  (latest-mailbox lane job if measured, F3; no engine rewrite).

---

## 9. Manual smoke checklist (run at each phase gate, in addition to `cargo test`)

- Start tarpi, send a message on a llama.cpp connection: reply streams,
  Esc stops it, tokens count exactly, status row live. (Phase 0+:
  attach `TARPI_ASYNC_STATS=1` once and eyeball draw p95 / gen batches.)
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
- Switch chats mid-prompt-build (script-heavy preset): the build neither
  sends into the new chat nor loses the old chat's tail (session drain).
- Hand-edit a chat file in a second terminal while tarpi is open, then
  send a message: the edit is picked up or conflict-reported — never
  silently overwritten (P1 guard).
- `tarpi serve` + a second `tarpi connect` instance: edits sync both
  ways; kill the server mid-chat: status reflects it, tarpi keeps
  chatting locally per today's semantics; a bulk sync of a large card
  does not stall beats into a false "lost" quit.
- Clipboard (`<leader>y`): works via the configured tool/OSC52; with the
  tool stubbed to hang, tarpi stays responsive and reports failure
  (External lane timeout).
- Full harness: `python3 tools/preset_harness.py` all scenarios green.

---

## 10. Feature checklist

### Phase 0 — Foundations & measurement (F1)

- [ ] `RuntimeServices` built once (injected `reqwest::Client`, lane semaphores, writer registry); `conn::client()` deleted; per-operation timeout matrix (stream-idle for generation, overall for probe/list/count); probes/token counts yield during generation
- [ ] `Session` (token + `JoinSet` + id) per round; drain routine (§4.7) with deadlines; no detached spawns added
- [ ] One `UiMsg` inbox with classed send policies (gen/job/edge traffic; `EventStream` stays a direct loop branch until Phase 2); budget-drained loop; dirty-flag draw coalescing
- [ ] Generation channel bounded (256) with chunk batching + reserved terminal-event capacity; `conn::run` signature migrated off `UnboundedSender`
- [ ] Revision counters + `Stamp`; model-list fetch single-flighted into `watch<ModelCache>` keyed by `conn_rev`
- [ ] Instrumentation counters behind `TARPI_ASYNC_STATS` (draw ms, handler max, lane waits/drops, stamp drops, batch sizes, panics); baseline recorded
- [ ] D7 spike (generation snapshot actor) and D8 spike (runtime flavour) run; decisions recorded as D7/D8 amendments
- [ ] Tests: stalled-consumer backpressure + terminal-event delivery; stamp-drop; session-cancel-no-apply; paused-time loop test

### Phase 1 — Writer actors & stores (F2)

- [ ] Stores split pure-codec (untouched) vs IO boundary (~30 fns); writer actors keyed by path in `RuntimeServices`; local + synced writes share one writer per path
- [ ] `App::save` → stamp + serialize (lane) + publish to mailbox; ack-watched flush on quit/switch/finish with timeout-and-report
- [ ] Structural ops (delete/rename/import) FIFO, never coalesced; RMW commands executed inside writers
- [ ] Hand-edit guard: mtime/hash checked before rename; conflicts reported/kept as files per sync conventions
- [ ] Stamped picker/list load jobs; parallel startup loads (splash only if measured)
- [ ] Scanner actor on Scan lane (rev-stamped requests, `watch<ScanDigest>`), consolidating serve/connect polls
- [ ] Tests: store goldens byte-identical; coalescing burst; hand-edit guard; flush-on-quit/switch incl. wedged-writer timeout; RMW vs concurrent sync command

### Phase 2 — One loop (F4)

- [ ] Crossterm forwarder task introduced with pause/hand-back control (§5 F4 sequencing note), deleted when the last screen flips
- [ ] `Screen` enum + screen structs extracted from `manage()` loops; `/api` flipped first, then `/formatting`, then `/lore`; `App` gains no screen fields
- [ ] Effects outbox (mouse, clear, kitty writes, OSC52) executed only by the loop's terminal owner; handlers stop touching stdout
- [ ] Per-screen child cancellation tokens; screen close cancels its jobs; `tick.reset()` behaviour preserved
- [ ] External timers actor-owned with explicit `MissedTickBehavior`; loop tick reduced to UI-local reveal/drain/expiry
- [ ] Tests: generation completes behind each manager; draft/scroll/swipe restore; close-cancels-jobs; headless effect assertions; harness manager scenarios green

### Phase 3 — CPU lanes (F3)

- [ ] `PromptInputs` owned snapshot + stamped prompt jobs (Prompt lane); borrowed/owned goldens byte-identical before caller switch
- [ ] Token actor: push input on fingerprint change only; `watch<Totals>` + error edges; mutating `total()` poll deleted
- [ ] Regex engine built in background per `preset_rev`; `Arc<RegexEngine>` swap; stamp decides in-flight builds
- [ ] Fancy execution on RegexFancy lane (2 permits, timeout, 3-strike breaker); `std::thread` path deleted
- [ ] Health probes session-owned, generation-yielding; atomics retained for draw reads
- [ ] Image decode on Parse lane (avatar-stamped); spell-check latest-mailbox job only if Phase-0 counters indict it (decision recorded either way)
- [ ] Tests: prompt goldens; engine-swap race; fancy breaker + permit recovery; superseded-build drop; token dedup/backoff/single-error-edge

### Phase 4 — Sync/wire, audit, lifecycle (F5, F6, F7)

- [ ] Wire bulk/control lanes bounded separately; beats never queue behind bulk; every `Sender::send` caller classified (await vs try+count)
- [ ] Wire loops under session/service `JoinSet` + child tokens; graceful `done` ack retained
- [ ] Scanner actor single-owner for serve+connect (interval + remote edge in, digest watch out); reporter via `RuntimeServices`, no global static
- [ ] Pending-map `Mutex` kept (D10) or converted only with gate evidence recorded
- [ ] Clipboard on External lane with timeout; stdout side effects only via Effects (F4 leftovers swept)
- [ ] Supervision sweep: no detached `tokio::spawn` in production; panics surface as status events
- [ ] Crate/blocking audit table recorded; grep gate green (`std::fs`/`std::thread`/`std::sync::mpsc`/`std::sync::Mutex`/`std::process`/`UnboundedSender` outside allowlist = fail)
- [ ] REFERENCE architecture note added; limits unchanged unless a limit moved
- [ ] Tests: wire suite green; slow-bulk-consumer (beats alive, link survives); reconnect-after-drop; quit-during-generation/write/switch harness; panic-injection status test

### Deferred (tracked, not planned in this cycle)

- [ ] Async ratatui / retained-mode UI (draw stays sync per contract #5a)
- [ ] Async regex engine adoption (revisit if a crate appears)
- [ ] Native `tokio::fs` for stores (writer lanes are the end state, D1)
- [ ] `broadcast` adoption (only with a named second consumer, §4.5)
- [ ] Multi-process actor split / daemon mode
- [ ] Web/WASM front-end
