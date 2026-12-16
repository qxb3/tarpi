# Architecture Plan

Status as of commit `2f2a786`.

This plan covers **all** architecture findings from the post-items-1–3 review: the completed
baseline plus every remaining issue raised, expressed as checkboxes at the bottom.

## Completed baseline (items 1–3)

- **Typed config/prompt/chat path:** `settings::Settings` wraps the settings blob;
  `PromptConfig`, `ApiSettings`, `ContextTemplate`, `InstructTemplate`, `SysPromptSettings` and
  `PowerUser` view it typed; `textgen` takes typed config and `chat::Message` history.
- **App boundaries:** `App` is down from 113 fields to 48. `Jobs`, `Layout`, `Backend`,
  `ConfigState`, `FileSnapshots`, `StatsState`, `SpellState`, `RenderState`, `HistoryState`,
  `PathState`, `PointerState`, `RevisionState`, `TerminalState` and `Windows` own their fields
  behind named transitions.
- **Generic storage primitives:** `Store<T>` / `Stored` and `LineStore<T>` / `LineItem` share id
  rules, atomic writes and worker-backed async facades; local `slug` / `valid_id` / `unique_id`
  copies are gone.
- **Verification:** 735 unit tests and 69 live harness scenarios pass (335 harness checks).

## Remaining architecture findings

### 1. Settings still has two sources of truth

`ConfigState` holds the raw `Settings` value, `FileSnapshots` and `Backend`. `apply_settings`
(`src/app/connection.rs:115-138`) rebuilds a synthetic JSON blob from `base_settings()`, writes
persona/sysprompt/formatting and the connection overlay into it, then stores it. Callers repeatedly
re-parse typed views out of that blob:

- `self.config.settings().prompt()` in `generation.rs:26`, `status.rs:147`
- `.api()` / `.power_user()` in `generation.rs:197/213/217/239`, `status.rs:110`,
  `render.rs:11/23`
- `config.settings().raw()` still passed to `textgen::build_summary_prompt` (`summarize.rs:80`)

Additional raw-`Value` leaks remain in runtime paths:

- `Formatting` is four `Map<String, Value>` (`formatting.rs:701-706`) with runtime `FIELDS`
  lookup (`field_of(...).expect("known setting")`).
- Cards/greetings use raw `Value` (`charstore`, `greetings.rs`).
- `ChatState.header` is `pub Value` (`chat.rs:100-106`) and `note.rs:83-90` writes metadata by
  indexing JSON.

**Direction:** separate external SillyTavern settings (import/export adapter only) from tarpi's
runtime configuration. Build runtime `PromptConfig` directly from domain types (`Persona`,
`SysPrompt`, `FormattingConfig`, `Connection`, display settings). Type `Card`,
`FormattingConfig`, and `ChatMetadata`; keep `Value` only at import/export and unknown-field
preservation boundaries.

### 2. Modal priority is implicit across four dispatchers

`Windows` (`src/app/windows.rs`) centralizes the window fields (20 slots, 58 accessor methods), but
which window is on top is decided independently in:

- key routing: `src/app/events.rs` (`on_key`, around lines 54-147)
- mouse routing: `src/app/mouse.rs` (`on_mouse`, lines 7+)
- rendering: `src/ui/mod.rs:54-140` (`draw`)
- deferred-ask gate: `Windows::any_open` (`windows.rs:274`) via `import_flow.rs:205`

The recent `preset:manage` failure was caused by this: `on_mouse` checked `preset_screen` before
`card_modal`, so the preset form ignored mouse events while key handling did not.

**Direction:** represent the open stack explicitly (for example an `ActiveModal` / `WindowStack`
with one priority order). Each window implements key, mouse, render and draw-area behavior;
`any_open` is derived from the stack instead of a separate condition list.

### 3. Rendering still mutates app state; `App` remains a shared mutable context

48 fields remain on `App`, and 25 `app/*.rs` modules still import `use super::*`. `ui::draw` takes
`&mut App` and mutates it while rendering:

- calls `app.spell_names()`, `app.spell_touch()`, reads/clears spell state;
- `CardModalView::render` writes `text_w`, `view_h`, `hits`, `scroll` and cursor coordinates;
- the draw pass writes `app.layout`, which mouse/key handlers later interpret.

This makes draw order observable behavior and makes headless or out-of-order rendering unsafe.

**Direction:** split the screen into `ChatSession` (domain), `UiState` (layout, windows, pointer,
render caches) and `Runtime` (services, session, writers, inbox, effects). Make `draw` take an
immutable view plus a small mutable render view and return the frame layout instead of mutating
`App`.

### 4. Storage unification stops short of single-file stores and active pointers

`Store<T>` / `LineStore<T>` cover personas, presets, lorebooks and system prompts, but hand-rolled
writes remain:

- `chatstore::write` — manual `create_dir_all`, temp file, `write`, `rename`
  (`src/chatstore.rs:158-172`)
- `Formatting::save` (`src/formatting.rs:879-891`)
- `conn::Store::save` (`src/conn/mod.rs:611-637`)
- `history::write_entries` — direct `std::fs::write` (`src/history.rs:176-184`)
- active sentinel logic is duplicated between persona (`persona.rs:187-228`) and preset
  (`preset.rs:1367-1389`), while sysprompt stores `active` inside JSONL — three persistence models
  for the same concept.

Load policies also diverge: lorebooks report corrupt files via `load_all_reporting`, while
personas/presets/sysprompt silently skip bad files. Async writes use three mechanisms:
`WriterHandle`, `StoreWorker`, and direct `spawn_blocking`.

**Direction:** add `SingleFileStore<T>` / `AtomicFile` over the existing atomic writer for
`api.yaml`, `formatting.yaml`, config, vector memory and history; add an `ActivePointer` abstraction;
standardize store errors/diagnostics and one async write facade.

### 5. Large feature modules and duplicated provider/TUI machinery

Large modules:

| File | Lines | Main concern |
|---|---:|---|
| `src/textgen.rs` | 4351 | template engine, instruct mode, classic prompt, preset prompt, chat formatting, summary prompt, budget/stop logic |
| `src/input.rs` | 3199 | buffer, vim modes/motions/operators, insertion, undo, completion |
| `src/loretui.rs` | 2708 | full-screen manager loop/forms/list/editor |
| `src/apitui.rs` | 2295 | full-screen manager loop/forms/model picker/effort |
| `src/preset.rs` | 2277 | model, parser, lint, storage, sampler mapping |
| `src/lorestore.rs` | 1750 | model, import, storage, prompt search, cache |
| `src/conn/mod.rs` | 1714 | provider trait, settings overlay, request runner, streaming, tokenization |
| `src/fmttui.rs` | 1705 | full-screen manager loop/forms |
| `src/services.rs` | 1589 | `Stats`, `Lanes`, `WriterHandle`, `StoreWorker`, `Services` together |
| `src/app/events.rs` | 1309 | all key dispatch and several workflows |
| `src/app/preset_ui.rs` | 1150 | preset picker/form/blocks/vars/lint actions |

Two duplication themes stand out:

- **Providers:** five `Provider` implementations (`openai`, `openrouter`, `chatcompletion`,
  `llamacpp`, `ollama`) repeat request building, response parsing, error extraction, model-list
  parsing and tokenization. OpenAI/OpenRouter/Chat Completion share an OpenAI-compatible wire format.
- **Manager TUIs:** `fmttui`, `apitui` and `loretui` each implement their own key loop, scrolling,
  field editing, confirmation modal, picker and save flow. `cardedit`/`Input` is partially shared,
  but the manager screens do not reuse a common form/list widget layer.

**Direction:** split `textgen` into template/instruct/classic/preset/chat/summary modules; split
`services.rs` by responsibility; extract shared TUI form/list/confirm primitives; factor common
OpenAI-compatible provider behavior. Reduce `app/events.rs` and `app/preset_ui.rs` by moving
workflow logic into focused modules.

### 6. Domain invariants still live in public fields

- `ChatState { pub header, pub messages }` (`chat.rs:100-106`): app code pushes/removes messages
  directly and `note.rs` writes header JSON directly. Swipe consistency, branch slots, metadata
  shape and header/message rules are helper conventions, not type invariants.
- `Preset`, `Character` and `Formatting` expose public fields widely used by `preset_ui`,
  `card_modal`, `greetings` and `textgen`.
- `Pending` and `PendingGen` (`app/types.rs:14`, `27`) are public mutable records manipulated from
  several modules; `Jobs` wraps slots but not their contents.

**Direction:** make mutating operations methods on owning types (`ChatState::push_message`,
`set_metadata`, `set_swipe`, etc.) with private storage where possible; preserve unknown JSON fields
in private `extra` maps.

### 7. Process-global paths, caches and theme block isolation

Storage modules call global `config::persona_dir()`, `config::presets_dir()`,
`config::lorebooks_dir()`, `config::sysprompt_path()`, `conn::Store::load()` and so on.
`config::DATA_DIR` is a `OnceLock` set once per process. Module-level `OnceLock<Mutex<...>>` caches
exist in persona, sysprompt, preset and lorestore; theme is global too.

**Direction:** introduce a `Paths` / `StorageRoot` value owned by `Services` / `App` and passed into
store constructors and cache keys. Keep the process-level root only in `main`/binary entry. Share
one cache/fingerprint helper instead of per-module copies. Make theme/render globals injectable or
scoped.

### 8. Background and error model is fragmented

- `StoreWorker` uses one dedicated OS thread per store name, an unbounded `std::sync::mpsc`
  channel, and `catch_unwind`; threads live for the process and are not joined.
- `Services` additionally has `WriterHandle` actors, `Session` JoinSets, `spawn_service` handles and
  direct `spawn_blocking` calls.
- Worker boundaries flatten errors to `String` (`StoreWorker::run`); callers often do
  `map_err(|e| anyhow!(e))` or `unwrap_or_default()` (e.g. `list_async` returns empty on failure),
  so disk/worker failures can become silent “no data” states.

**Direction:** define one I/O execution contract for store workers and writer actors with typed
errors and a shared shutdown/health story. Keep `anyhow` at the app boundary, but do not lose error
kind at every worker hop. Surface worker failures explicitly instead of returning empty/default
lists where the distinction matters.

### 9. Testing and tooling

- 704 unit tests and 69 live harness scenarios pass.
- Harness timing flakiness showed fixed `send(..., settle)` sleeps are fragile; standardize
  `wait_until_file` / `wait_for_state` helpers.
- Add contract tests for every `Store` implementation, unknown-field round-trip tests for
  `Settings` / `ChatState` / `Card`, concurrency tests for `WriterHandle` vs `StoreWorker`, and
  error-propagation tests for async store facades.
- `cargo clippy --all-targets` reports 123 warnings (mostly test style, not blockers) to clean up
  once structural work settles.

---

## Proposed work order

1. **Collapse the settings mirror** (finding 1).
2. **Explicit window stack + App split + pure rendering** (findings 2–3).
3. **Finish the storage algebra** (finding 4).
4. **Split large modules and share provider/TUI machinery** (finding 5).
5. **Encapsulate domain invariants** (finding 6).
6. **Inject paths/theme and unify cache handling** (finding 7).
7. **Unify background worker/writer lifecycle and error model** (finding 8).
8. **Testing/tooling cleanup** (finding 9).

---

## Checklist

### Completed baseline (items 1–3)
- [x] Shared `slug` / `valid_id` / `unique_id` helpers and generic `Store<T>` + `LineStore<T>`
- [x] Worker-backed async store facades for persona, sysprompt, lorebook and preset paths
- [x] Typed `Settings` wrapper and `PromptConfig` / `ApiSettings` / `ContextTemplate` /
      `InstructTemplate` / `SysPromptSettings`
- [x] Typed `chat::Message` history path for prompt building
- [x] `App` state groups: `Jobs`, `Layout`, `Backend`, `ConfigState`, `FileSnapshots`,
      `StatsState`, `SpellState`, `RenderState`, `HistoryState`, `PathState`, `PointerState`,
      `RevisionState`, `TerminalState`, `Windows`
- [x] Seed-based testable `App` construction (`App::assemble` / `App::for_test`)
- [x] Unit tests and live harness green (704 unit tests, 69 harness scenarios)

### Finding 1 — Collapse the settings mirror (single config truth)
- [x] Decide and document the boundary between external SillyTavern `settings.json` and tarpi
      runtime configuration
- [x] Create a runtime config struct assembled directly from `Persona`, `SysPrompt`,
      `FormattingConfig`, `Connection` and connection params
- [x] Remove the `base_settings` -> overlay (`conn::overlay`) -> reparse loop from runtime paths
- [x] Restrict `Settings::raw_mut` / `conn::overlay` to the import/export/legacy boundary
- [x] Replace `Formatting` `Map<String, Value>` storage with a typed `FormattingConfig`
- [x] Replace `charstore` raw `Value` cards with a typed `Card` model preserving unknown fields in
      a private `extra` map
- [x] Replace `ChatState.header` direct JSON access with typed `ChatMetadata` methods
- [x] Remove remaining `jstr` / `ji64` / `jbool` calls from prompt/runtime paths
- [x] Add unknown-field preservation tests across settings, cards and chat metadata

### Finding 2 — Explicit modal priority and window stack
- [x] Define an explicit `WindowStack` / `ActiveModal` priority source of truth
- [x] Route key, mouse, render and deferred-ask gating through that single stack
- [x] Remove duplicate priority lists from `events.rs`, `mouse.rs`, `ui/mod.rs` and
      `Windows::any_open`
- [x] Give each window explicit key/mouse/render/draw-area behavior (trait or enum dispatch)
- [x] Derive `any_open` from the stack instead of maintaining a separate condition list
- [x] Add tests covering modal priority and precedence between windows

### Finding 3 — Split App state and make rendering pure
- [x] Split `App` into `ChatSession`, `UiState` and `Runtime` (or equivalent focused sub-structs)
- [x] Make `ui::draw` stop mutating domain state; take an immutable view and return frame layout
- [x] Move `CardModalView::render` side effects (`text_w`, `view_h`, `hits`, `scroll`, cursor
      coordinates) out of render or into an explicit render state
- [x] Stop input handlers from interpreting layout written during rendering (or make that contract
      explicit and testable)
- [x] Reduce `use super::*` reliance in `app/*.rs` to explicit state imports/methods
- [x] Add tests covering draw-order independence and headless rendering

### Finding 4 — Finish storage algebra (single-file, active pointer, diagnostics)
- [x] Add `AtomicFile` / `SingleFileStore<T>` over `store::write_atomic` for single-file stores
- [x] Migrate `chatstore::write` to the shared atomic writer
- [x] Migrate `Formatting::save` to the shared atomic writer
- [x] Migrate `conn::Store::save` to the shared atomic writer
- [x] Migrate `history::write_entries` to the shared atomic writer
- [x] Add `ActivePointer` abstraction and use it for persona and preset active files
- [x] Standardize store load-error reporting/diagnostics across persona, sysprompt, preset,
      lorebook, charstore and chatstore
- [x] Unify async write facades (`WriterHandle`, `StoreWorker`, `spawn_blocking`) behind one
      documented store I/O contract
- [x] Define one typed storage error boundary instead of flattening worker errors to `String`
- [x] Add a shared contract test suite run by every store implementation
- [x] Add concurrency tests for `WriterHandle` + `StoreWorker` on the same store/file

### Finding 5 — Split large modules and share machinery
- [x] Split `textgen.rs` into template / instruct / classic prompt / preset prompt / chat
      formatting / summary prompt modules
- [x] Split `services.rs` into stats / lanes / writer / store worker / services modules
- [x] Factor shared OpenAI-compatible provider helpers across openai, openrouter and
      chatcompletion
- [x] Extract shared TUI form/list/confirm/picker primitives for `fmttui`, `apitui`, `loretui`
- [x] Reduce `app/events.rs` and `app/preset_ui.rs` by moving workflow logic into focused modules

### Finding 6 — Encapsulate domain invariants
- [x] Make `ChatState` message/header mutation method-based with private fields where feasible
- [x] Encapsulate `Preset` mutable fields behind methods where invariants matter
- [x] Encapsulate `Character` mutable fields behind methods preserving card extras
- [x] Encapsulate `Pending` / `PendingGen` mutable invariants (or keep all transitions inside jobs
      operations)
- [x] Keep unknown JSON fields in private `extra` maps at typed boundaries

### Finding 7 — Inject paths, caches and theme (remove process globals)
- [x] Introduce `Paths` / `StorageRoot` owned by `Services` / `App` and passed into store
      constructors and cache keys
- [x] Remove global path lookups from store modules; keep process-level root in `main` only
- [x] Replace per-module `OnceLock` caches with one shared cache/fingerprint abstraction
- [x] Make theme/render globals injectable or scoped rather than process-global

### Finding 8 — Unify background worker/writer lifecycle and error model
- [x] Define one I/O execution contract for store workers and writer actors
- [x] Give store workers an explicit lifecycle (shutdown/join or documented process-lifetime
      workers; bounded/documented queues)
- [x] Replace error flattening to `String` at worker boundaries with typed errors where callers
      need error kind
- [x] Stop `unwrap_or_default()` in async facades from turning worker failures into empty results
      where the distinction matters
- [x] Surface background/worker failure diagnostics consistently to the UI/status
- [x] Add tests for worker failure propagation and cancellation

### Finding 9 — Testing and tooling cleanup
- [x] Standardize harness `wait_until_file` / `wait_for_state` helpers and remove fixed-settle
      timing assumptions in scenarios
- [x] Add error-propagation tests for async store facades
- [x] Clean up `cargo clippy --all-targets` warnings to zero
