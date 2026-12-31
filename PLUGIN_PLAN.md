# tarpi Plugin Extension System

This document is the implementation plan for a native, unrestricted plugin system for tarpi. It is a design and delivery plan only; no plugin runtime code is part of this change.

## Build order (read this first)

Work in this order; later items depend on earlier contracts and runtime pieces:

**0 Contracts & fixtures → 1 Registry, installer, CLI, `--disable-plugins` gates → 2 `/plugins` screen → 3 Runtime core, operation registry, worker lanes, commands/input → 4 UI compositor, settings, keybindings → 5 Generation, backend providers, knowledge hooks → 6 Tool system migration → 7 Embedding runtime migration → 8 Sync contract & Git sync migration → 9 Remaining modes, plugin CLI, services, docs → 10 Performance fixes → 11 Bug squashing and final acceptance.**

Performance work is a distinct late phase after all functionality and migrations are in; bug squashing comes after performance fixes, and only then is the release/sign-off checklist completed.

Section 9 contains the per-phase deliverables and "done when" criteria in this same order. Section 14 is the complete checkbox task list; work top to bottom. Sections 1-8 and 10-13 are the reference design behind those tasks.

## 1. Decisions at a glance

- **Plugins are native, in-process Rust code.** A plugin is a Rust `cdylib` (`.so`, `.dylib`, `.dll`) built from a Git repository and loaded into the tarpi process with `libloading`.
- **There is no permission system and no sandbox.** Installing a plugin and enabling it means trusting it with the user's full account: files, network, processes, API keys, chats, terminal, and tarpi's memory. The host API exists to make powerful things convenient and consistent, not to confine plugins.
- **The ABI is stable C ABI, not Rust ABI.** Plugins compile against an SDK crate; host and plugin exchange versioned messages. Rust structs, `ratatui` types, trait objects, and allocators never cross the library boundary.
- **Plugin capability covers semantics, UI, and lifecycle.** Plugins can read and operate on every tarpi data domain, hook every pipeline stage, register commands/screens/modals/tools, intercept all input, and paint any terminal cell on any screen.
- **A plugin can draw anywhere, anchored to anything.** The UI exposes a cell surface, named layers, semantic render hooks, slots that reserve layout space, and anchors such as "after message 12", "the composer", or "this modal". Cell-level canvas allows text art, sprites, panels, and full-screen custom interfaces.
- **Plugins live under the local config directory:** `$XDG_CONFIG_HOME/tarpi/plugins` (normally `~/.config/tarpi/plugins`), or the platform equivalent resolved by tarpi's existing local config-dir logic. They are machine-local and are never synced by `serve`, `connect`, or `git-sync`.
- **Recovery does not depend on plugins.** `--disable-plugins` and `TARPI_DISABLE_PLUGINS=1` guarantee a plugin-free process. A persisted master switch and per-plugin enable flags provide finer control. Plugin management is a host-only surface.
- **Management is available in both places:** `tarpi plugin add|remove|list|ls ...` on the CLI and `/plugins` in the TUI, where plugins can also be enabled, disabled, added, and removed.
- **Documentation is part of the feature.** Extensive authoring documentation lives under `docs/plugins/`, with a dedicated `docs/plugins/AGENTS.md` playbook for coding agents and a root `AGENTS.md` entry point.

## 2. Trust model and safety

### 2.1 What installing and running a plugin means

`tarpi plugin add` is already a code-execution event: Cargo builds the repository, which can run `build.rs`, procedural macros, and arbitrary code through the user's Cargo configuration. Loading the resulting library runs more arbitrary code in the tarpi process.

A loaded plugin can, without asking tarpi:

- read, modify, or delete any file the user can access, including `config`, chats, characters, API keys, and SSH/Git credentials;
- make network requests, start processes, install software, and open raw terminals/devices;
- read and corrupt tarpi's in-process memory, including plugin ABI state, by unsafe code or a bad FFI implementation;
- hang, crash, abort, or leak the process;
- write the plugin registry or artifacts directly, bypassing installation rules.

There are no capability prompts, permission manifests, signatures, allowlists, or revocation infrastructure. Adding a plugin is the consent decision. `tarpi` must not pretend otherwise in UI or docs.

### 2.2 Plugin-free execution and disable gates

The runtime is disabled when **any** of these is true:

| Gate | Lifetime | Effect |
| --- | --- | --- |
| `tarpi --disable-plugins ...` | One process | No plugin library is opened, initialized, or called. Works for chat and non-chat subcommands. |
| `TARPI_DISABLE_PLUGINS=1` | One process | Same as the flag. Truthy values: `1`, `true`, `yes`, `on` (case-insensitive); falsey values do not disable. |
| Master switch in the local registry (`enabled: false`) | Persisted | No plugin loads until re-enabled. Toggled from `/plugins` or `tarpi plugin disable --all`. |
| Per-plugin `enabled: false` | Persisted | That plugin is skipped. Toggled from `/plugins` or `tarpi plugin disable <id>`. |

Rules that make the gate dependable:

- Gate evaluation happens before registry entries are loaded and before any plugin code is opened. Plugin code cannot affect `--disable-plugins`, argument parsing, config loading, or the gate itself.
- `--disable-plugins` wins regardless of registry state or environment. There is no force-enable flag.
- In a disabled run, plugin slash commands, keybindings, screens, tools, hooks, and layers do not exist.
- `tarpi plugin ...` and `/plugins` remain available in a disabled process. They read and write the local registry, but do not open or execute installed plugins. `/plugins` states why plugins are off for this run.
- `tarpi plugin add` still builds the requested repository when explicitly invoked; building is executing the repository's build scripts. It does not load the built plugin into that process.
- The master switch lives in the local plugin registry, not in `config.yaml`. `config.yaml` can be shared or synced to another machine, while plugins are machine-local.

Recovery from a broken plugin is therefore always possible out of band: restart with `tarpi --disable-plugins`, or use `tarpi plugin disable --all` / `tarpi plugin remove <id>`, then fix the registry from `/plugins`.

### 2.3 Failure containment

The runtime contains what can be safely contained, and documents what it cannot:

- **Rust panics** in plugin initialization, hooks, providers, or commands are caught at the C ABI boundary. The plugin is marked **faulted** for the rest of the process, its remaining callbacks are skipped, the built-in operation continues with the last valid payload, and a status message plus `/plugins` detail records the failure.
- **ABI mismatch, missing export, checksum mismatch, malformed manifest, missing artifact, and load errors** skip the plugin with a visible error. They never prevent tarpi from starting.
- **Malformed or unreadable registry** fails closed: no plugins load, tarpi says so, and `/plugins` shows the problem. It is not silently rewritten.
- **Segfaults, aborts, stack overflow, deadlocks, memory corruption, and `panic = "abort"`** are not containable. They can take down or wedge tarpi. The process-wide `--disable-plugins` flag is the recovery path.
- **Blocking UI callbacks** cannot be preempted safely. Plugin callbacks run synchronously on the UI thread; plugins must offload slow work and return an event when it completes. A watchdog records slow-callback warnings for `/plugins` diagnostics but cannot stop the callback.
- **Reentrancy and feedback loops:** callbacks cannot mutate the app directly. They queue host commands that run after the callback returns. Nested hook waves are tagged with an origin and capped (initial proposal: 64 transitions per originating event); exceeding the cap reports an error instead of hanging the event loop.

### 2.4 Host-only surfaces

These are not hookable, replaceable, or consumable by plugins:

- `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, registry master switch, and per-plugin enable flags;
- the ABI loader, registry, artifact verification, and build manager;
- `tarpi plugin ...` commands;
- the `/plugins` command and `Screen::Plugins` (including its input, layout, and drawing);
- the safety status banner and fault reporting in `/plugins`.

A plugin can still block the composer or draw misleading content elsewhere, and can corrupt the process anyway. `--disable-plugins` is the guarantee; `/plugins` exclusion exists so management remains usable when plugins are merely misbehaving.

## 3. What "everything" means

"Everything" is defined as **complete semantic coverage plus complete terminal coverage**, not as exposing private Rust symbols or memory layout.

1. **Every tarpi domain is readable and operable through stable host operations.** Cover characters, chats, messages, swipes, branches, greetings, generations, prompts, presets, lore, memory, embeddings, tools, personas, formatting, config, keybindings, themes, connections, stores, imports, sync, and UI state.
2. **Every state transition and pipeline stage has hooks.** Before-hooks can observe, rewrite, replace, or cancel according to the hook's contract; after-hooks observe the result. Pipeline hooks exist inside prompt building, streaming, tool rounds, rendering, and input dispatch, not only at the outermost user action.
3. **Every visual and input surface is composable or overridable.** Plugins can decorate or modify every screen and modal, add new screens and modals, register layers at arbitrary cells, reserve layout space, capture bubbles of key/mouse/paste/resize events, and own focus and the cursor.
4. **Plugins can also go around the host.** Native plugins already have `std::fs`, networking, threads, and processes. The host API is the supported way to keep tarpi's caches, writers, revision stamps, rendering, and saves coherent, not a security boundary.
5. **What is not exposed as API:** private struct layout, direct borrows of `App` or screen structs, Rust ABI symbols, ratatui `Frame`/`Buffer` types across FFI, and arbitrary raw pointers into host state. Reaching into tarpi internals directly is unsupported and may break on any build. Editing tarpi's files directly is possible but bypasses stores, writer conflict detection, sync, and revision stamps.

### 3.1 Capability map

| Area | What a plugin can do | Principal hooks and registrations |
| --- | --- | --- |
| Process and lifecycle | Run code at startup, readiness, tick, shutdown; observe sessions, jobs, and mode changes; schedule timers and background work | `app.start.*`, `app.ready`, `app.tick`, `app.quit.before/after`, `session.*`, `job.*`, timers |
| Screens, modals, frames | Hook every built-in screen and modal; alter semantic render models; draw cell layers anywhere; reserve slots; open custom screens/modals; override theme tokens | `<surface>.open.before/after`, `<surface>.close.before/after`, `<surface>.render.before`, `theme.resolve`, layers, slots, custom providers |
| Input and commands | Intercept, rewrite, or consume every key, mouse, paste, hover, resize, and focus event; intercept actions and command dispatch; register slash commands, aliases, argument completions, help entries, and action handlers | `input.key.capture`, `input.key.bubble`, `input.mouse.*`, `input.paste.*`, `input.resize`, `action.before/after`, `command.before/after`, command/screen providers |
| Characters | List, read, create, edit, import, export, and delete cards; read/write avatars and images; manage greetings; switch the active character | `character.*`, `greeting.*`, `import.*`, `avatar.*` |
| Chats and messages | List/open/create/delete chats; read and edit every message field; insert/delete; swipes, branches, summaries, search, one-shot, notes, chat metadata; edit the draft and trigger saves | `chat.*`, `message.*`, `swipe.*`, `branch.*`, `summary.*`, `search.*`, `composer.*` |
| Generation | Change request kind, parameters, connection, prompt sections, final prompt, HTTP request shape; register complete generation backends (custom wire protocol, model listing, probes, streaming) with durable connection settings; rewrite or synthesize streaming chunks; rewrite final output; trigger or cancel regen/swipe/continue/impersonate/summarize; observe errors | `generation.*`, `prompt.build.*`, `prompt.section.<name>.*`, `prompt.lore.*`, `prompt.history.*`, `prompt.format.*`, `prompt.final`, `generation.stream.*`, `generation.finish`, `generation.error`, generation backend providers |
| Model tools | Register tools with JSON schemas; intercept definitions, calls, and results; replace built-ins; register interactive ask tools | `tool.definitions`, `tool.call.before/after`, `tool.result`, `ask.*` |
| Lore, memory, embeddings | CRUD and activation/scanning of lorebooks; entry injection order; vector recall; embedding jobs and connection tests; register embedding backends/run vendors that compute vectors in worker ops; summaries | `lore.*`, `lore.select`, `memory.*`, `embedding.*`, `summary.*` |
| Personas, prompts, presets | Read/write persona, system prompt, formatting, presets, regex scripts; validate or rewrite edits; activate presets; alter regex execution; hook prompt rendering | `persona.*`, `system.*`, `formatting.*`, `preset.*`, `regex.*`, `prompt.*` |
| Config, settings, keybindings | Read and update config, keybindings, theme, mouse/editor options; declare plugin settings rendered by the host and stored in the plugin namespace; register namespaced keybinding actions with defaults/overrides and contexts; resolve theme colors | `config.before/after`, `settings.*`, `keybind.*`, `action.before/after`, `theme.*`, settings schemas, action providers |
| CLI and headless | Register top-level CLI commands with host-rendered help, declared arguments/flags, `--` passthrough, stdout/stderr, exit codes, and optional TUI launch; hook argument dispatch for non-reserved commands | CLI command providers, `cli.dispatch.before/after`, headless worker ops |
| Storage and interchange | Use host stores and operations or raw files; plugin JSON KV and private data directory; declare plugin settings; register custom sync categories so plugin data can ride the same sync engine and providers; observe saves; hook imports and exports; implement sync providers; observe, filter, and trigger sync rounds | `store.*`, `save.*`, `settings.*`, `sync.*`, `serve.*`, `connect.*` |
| Extension fabric | Operations, commands, tools, screens, modals, layers, slash commands, CLI commands, event bus, timers, managed background jobs, host effects, cross-plugin named services and events | Providers plus `operations.*`, `bus.emit`, `bus.on`, `services.*`, host effects |

"Before" hooks are filters/guards where the operation is cancelable; "after" hooks are notifications. Hook families are documented with exact payloads, cancel semantics, and ordering in the generated hook reference.

### 3.2 Hook contract

Every hook has a generated name, payload type, and result type. The rules are fixed:

- **Ordering:** hooks run by descending numeric priority, then ascending plugin id, then registration order. Built-in behavior runs outside the plugin chain (plugins wrap it); layers stack by band and z-index.
- **Filters** (`*.before`, `*.transform`, `prompt.section.*`): receive the current payload and return it unchanged, changed, or `Cancel(reason)` where the operation can be cancelled. A cancelled operation skips later filters and the built-in action, and reports the reason if it came from a plugin.
- **Notifications** (`*.after`, `*.changed`): cannot alter the result unless explicitly a result-rewriting hook.
- **Input:** capture hooks can `Pass`, `Replace(event)`, or `Consume`; a consumed event never reaches the built-in handler. Bubble observers run after built-in handling when it was not consumed. Paste, hover, drag, release, focus, and resize follow the same model.
- **Providers** (operations, slash commands, screens, modals, tools, layers, slots, settings schemas, keybinding actions, CLI commands, generation backends, embedding providers, sync providers, sync categories, named services): registered once during initialization. Duplicate names fail registration. Intercepting a built-in command or action is done through the explicit `command.before` / `action.before` hook, not by silently shadowing a provider; the few host-reserved surfaces in section 2.4 stay closed.
- **Universal operation registry:** every built-in action that changes tarpi state is a named host operation with a schema, a before/after hook pair, and a callable command-queue form. UI handlers, slash commands, screens, and plugins all go through the same registry rather than reaching directly into `App` fields. Read-only access is the typed host API. An operation's before-hook may pass, rewrite the request, cancel, or short-circuit with a supplied result (`Handled`); its after-hook may observe or replace the result. This is the enforcement mechanism for "every transition has hooks": adding a feature without registering its operations fails the coverage test, and the generated `reference/operations.md` is the list of everything a plugin can invoke. Plugins may register their own named operations for other plugins to call, but cannot unregister built-ins; they intercept or replace behavior through hooks. Built-in validation still runs on operation inputs and outputs, so a hook cannot persist structurally invalid state through the registry even though it can fully change the action's behavior.
- **Reads during a callback** see a consistent pre-operation view (whole objects or paginated views for large chats). Data returned to the plugin is owned by the plugin; no host borrow survives the callback.
- **Writes during a callback are queued operations.** Operations are validated and applied in order at the next safe point after the hook chain, through the same operation registry used by built-in code. Each operation runs its own hooks normally. Operations may carry a request id; per-operation completion/failure arrives as events. A batch is ordered and fails at the first rejected operation; it is not a rollback transaction, and the completion event reports exactly which operations applied.
- **Two callback lanes:** UI callbacks (hooks, input, drawing, commands) run on the UI thread and may use stateful host API. **Worker ops** are the supported background entry point for compute providers such as embedding backends, tool handlers, sync providers, generation backends, and CLI handlers. The host dispatches them on a worker lane with serialized input; they cannot touch app state or UI, may run concurrently, and return a serialized result. Background plugin threads that are not worker ops get only a thread-safe `post_event` handle and must not read or mutate app state directly. The SDK wraps both patterns, but the lanes are part of the ABI.
- **Worker deadlines and abandonment:** every worker op carries a host-chosen deadline and a cooperative cancellation token. Expiry abandons the invocation and returns a timeout to its caller; the plugin thread cannot be forcibly stopped, so its eventual result is discarded. Each plugin has a bounded number of in-flight and abandoned invocations per lane. Exceeding that bound, or repeatedly abandoning calls, marks the provider unavailable/quarantines the plugin with a visible error instead of leaking threads or wedging a lane. UI, tool, sync, and embedding callers all have defined timeout behavior (fallback, retry, or error result).
- **Logging and diagnostics:** the SDK has a host log call (level, message, fields) available from both lanes. Lines go to a bounded per-plugin diagnostic ring shown in `/plugins`, an optional rotating log file under the plugin cache, and an optional debug mode. Logs are never required for correctness.
- **Determinism:** transforms used for display and persistence must be deterministic for the same input and plugin state, because they may run on redraw, prompt preview, retry, or stale-job re-evaluation.
- **Faults:** catching a panic skips the rest of that plugin's callbacks and falls back to the last valid payload for the current hook chain. Worker-op panics surface as that operation's error and quarantine the plugin; they never cross FFI.

### 3.3 Prompt and generation pipeline hooks

The generation hooks follow the real pipeline instead of one coarse interception point:

1. **Intent:** `generation.before` receives kind (`reply`, `regen`, `swipe`, `continue`, `impersonate`, `summary`, empty-send), nudge, prompt snapshot, connection, tool settings, and flags. It may rewrite inputs or cancel.
2. **Prompt build:** `prompt.build.before`; per-section filters for `system`, `persona`, `world_info`, `examples`, `chat_history`, `tools`, and `post_history`; `prompt.lore.select` for activation and insertion; `prompt.history.select` for inclusion and trimming; `prompt.format.*` for instruct/story formatting; `prompt.final` sees the complete built request or prompt and can replace it.
3. **Dispatch:** `generation.request.before` receives the provider request model (URL, headers, body, streaming settings) and may rewrite it. The built-in request proceeds unless cancelled.
4. **Stream:** `generation.stream.chunk` and `generation.stream.reasoning` filter each delta before the display throttle and accumulator see it; a filter may replace, drop, or inject text. `generation.stream.end` observes completion. Transformations are applied before leak guards and persistence, so host invariants still run on the transformed text. A plugin may satisfy the current job with a synthetic stream through a job-bound command instead of letting a request go out.
5. **Assemble:** `generation.response.before_finish` sees assembled text, reasoning, usage, and tool calls before tool execution/commit. Tool calls run through `tool.call.before`, the built-in or plugin handler, `tool.result`, and `tool.call.after`; follow-up rounds re-enter at dispatch with round metadata.
6. **Commit:** `generation.finish` may rewrite the final result; message insert/replace, save, and `generation.complete` follow. `generation.error`, `generation.cancelled`, stop, and retry are observable.
7. **Synthetic delivery:** a plugin that owns generation can call `generation.deliver` with the current job token, chunks, reasoning, tool calls, and end/error status. Stale tokens are rejected by the existing revision-stamp rules.

The existing `Stamp` currency checks remain host-owned. Plugin commands that save or deliver results must go through the UI thread so they carry the current session/chat/settings/preset/connection revisions.

#### Generation backend providers

Hooks and synthetic delivery can already implement any model protocol, but custom backends also need durable connections and first-class manager UI. A generation backend provider registers a backend id, display name, declarative connection-settings schema, and capabilities (completion/chat, streaming, tools, model listing, connection probe, token counting). Its worker ops cover:

- `probe(settings) -> ConnectionInfo` for the `/api` connection test;
- `list_models(settings) -> [ModelEntry]` for model picking;
- pull-based streaming so every crossing remains a worker op with a deadline: `stream_open(request) -> stream_token`, then repeated `stream_next(token, max_events, deadline) -> { events: [GenEvent], finished }`, plus `stream_cancel(token)`/`stream_close(token)`. `GenEvent` carries semantic text, reasoning, tool calls, usage, and finish/error events; the provider parses its own wire protocol and may block inside `stream_next` only up to the deadline, using its own background reader and returning empty batches/heartbeats as needed; and
- optional `count_tokens` for status estimates.

The host drives `stream_next` on the backend worker lane, feeds returned semantic events into the existing generation pipeline (stream transforms, display throttle, tool loop, leak guards, persistence, stamps), and treats timeout, cancellation, or a vanished token as a generation error with the normal retry/stop UI. A provider can pipeline reads internally but cannot push unbounded events.

A plugin backend gets a connection kind `plugin` with `backend = "<id>"` and provider-owned settings in `api.yaml`. The host renders the settings form from the schema (secret fields participate in the existing API-key cleaning rules), keeps prompt construction, prompt hooks, stream transforms, tool rounds, leak guards, saves, and revision stamps in core, and marks connections unavailable when the backend plugin is absent or disabled (the connection is preserved, never silently rerouted). Built-in HTTP/OpenAI-compatible/catalog backends can move onto the same internal interface without changing their protocol or config. `generation.request.before` and synthetic `generation.deliver` remain available for narrower interception.

### 3.4 UI model

#### Surfaces and IDs

Screens are addressed by stable string ids independent of Rust enum variant names:

- `chat`, `startup_pick`
- `api`, `formatting`, `lore`, `embedding`, `presets`, `char`, `pick`, `note`, `memory`, `summarize_prompt`, `config`, `models`
- `plugins` (host-only)

Built-in modals are addressed the same way: `import_ask`, `lore_ask`, `greet_ask`, `greet_edit`, `image_modal`, `card_modal`, `pos_edit`, `picker`, `search`, `prompt_view`, `help`, `persona_edit`, `sys_edit`, `note_edit`, `vector_edit`, `config_edit`, and the inline tool `ask` prompt. This covers every variant currently in `ActiveModal` and `Windows`, including boolean-flag windows.

For every surface, plugins get:

- `open.before` (can cancel or redirect), `open.after`, `close.before` (can cancel or replace the exit), `close.after`;
- `render.before` for the surface's semantic render model;
- `input.key.capture` / `.bubble`, `input.mouse.*`, `input.paste.*`, `input.resize`, focus changes;
- the base frame after host layout, through layers.

#### Layers and surfaces

- A **layer** belongs to a plugin, has an id, a band, a z-index, an optional clip rectangle, and an anchor. Bands are ordered `Overlay`, `Hud`, `PluginModal`, `Tooltip`. Higher bands draw later. Multiple layers of one plugin and across plugins all composite into the same frame buffer.
- A layer draws into a **Surface** over the live cell grid. It can read existing cells and write cells, so it can decorate, partially repaint, or completely cover host output. A transparent cell leaves the host cell alone.
- Surface primitives cover cells, text spans, fills, boxes, horizontal/vertical rules, clipped sub-surfaces, styled paragraphs, canvas grids, and optional image placements. Styles mirror tarpi's color/modifier model (default/RGB/indexed colors, bold/dim/italic/underline/reversed) but use protocol-owned types, not `ratatui` types.
- Drawing is clipped to the terminal and the layer's clip rectangle. Unicode width, grapheme handling, and wrapping helpers come from the host/SDK so plugin text measures the same as tarpi text. There are no direct stdout writes in the supported model; raw writes are possible but bypass the compositor and will be overwritten or corrupt the screen.
- No plugin hooks run while `Screen::Plugins` is active.

#### Anchors, slots, and geometry

The host publishes a geometry snapshot for each frame: full screen, content rect, title, status row, chat viewport, composer, open menus, each message's drawn line range, modal rects, and named slots. Anchors resolve against that snapshot:

- screen and component anchors: `Screen`, `Content`, `ChatViewport`, `Title`, `Status`, `Composer`, `Menu`, `Modal(id)`, `Screen(id)`;
- chat anchors: `Message { index }`, `AfterMessage { index }`, `MessageLine { index, line }`, `BeforeComposer`, `AfterComposer`, `ScrollIndicator`;
- relative anchors: offset from another anchor or an absolute cell coordinate;
- constraints: fixed width/height, percentage, min/max, and alignment. A missing anchor (for example a scrolled-off message) is explicit, so plugins can skip or fall back.

**Slots** let a plugin affect layout instead of only painting over it. A slot registration returns a measured contribution (extra rows or columns) during the measure pass. The host lays out the screen with that extra space, then asks the slot to draw into the reserved rectangle. Initial slots include `title.left/right`, `status.left/right`, `chat.before_messages`, `chat.after_messages`, `chat.before_message`, `chat.after_message`, `chat.before_composer`, `chat.after_composer`, `menu.footer`, `screen.before_content`, and `screen.after_content`. Plugins can define named slots inside their own screens/modals.

This distinction matters:

- **Overlay layer anchored to a message** draws a character at a specific spot, but does not reflow the transcript.
- **Slot contribution after a message** reserves rows for an inline panel or sprite, and the host scrolls and hit-tests around it.

Both are supported. Slots are measured from the same read snapshot used for that frame; draw callbacks never determine layout.

#### Input, focus, hits, and cursor

- Every layer may register hit regions (`id`, rect, pointer semantics, hover/click/drag/scroll callbacks). Hit testing follows layer band, z-index, then registration order. Topmost consumed mouse events do not reach lower layers or the host.
- Plugin screens/modals own a focus scope. Within a focus scope plugins route keys themselves or use SDK widgets; keys they do not consume bubble to global `/plugins`-excluded hooks and then to the host if the plugin opts to let them pass.
- Plugin modals enter the same topmost-input gate as built-in modals. They can be stacked above built-in modals and closed independently. A plugin can capture all keys while its modal is active; out-of-band `--disable-plugins` remains the recovery.
- The host draws the terminal cursor at a plugin-requested position when a plugin owns focus; alternatively the plugin draws its own cursor cell. The plugin visibility rules for the host cursor follow the existing chat behavior.
- Hover/click coordinates are delivered in both screen coordinates and anchor-local cells, with modifier keys and button state. Resize regenerates geometry before the next draw and delivers a resize event.

#### Redraw, timing, and animation

- The host keeps its existing draw coalescing and 33 ms frame budget. Plugins request a redraw or an animation frame; they never drive the terminal directly.
- `app.tick` and animation callbacks receive monotonic time and elapsed intervals. Redraws requested inside a draw callback schedule the next eligible frame.
- A plugin can stop requesting frames and receive tick/timeout callbacks. Timer granularity is the UI loop's wake-up plus draw budget, not a hard real-time guarantee.

#### Custom screens, modals, and SDK widgets

- `register_screen` supplies an id, title, optional key hints, event handler, renderer, and close result. The host adds a plugin-screen variant to its screen manager and routes input, redraw, tick, and close through it. Opening returns a request id; the result is delivered as an event.
- `register_modal` supplies a plugin modal with the same lifecycle, drawn in the `PluginModal` band (or as a full-screen modal if requested). Multiple plugin modals form a stack.
- A plugin-provided screen owns its content rectangle and can draw anywhere in it, showing the ordinary terminal backdrop or its own. It can call host operations like any other callback.
- The SDK ships optional widgets built on the protocol: list/selection, text input with host-consistent editing keys, buttons, tabs, paged log, and scroll area. They are conveniences; raw cells and events remain available so plugins are never limited to the widget set.

#### Example: a character at a specific chat spot

A sprite plugin registers a layer and a `chat.render.before` transform. When message 12 is visible, its draw callback resolves `Anchor::AfterMessage { index: 12 }`, clips to a small rect, writes transparent cells forming the character, and registers a hitbox. If it wants the sprite to occupy layout space instead, it registers a slot contribution on `chat.after_message` for that message. A click opens its custom modal through the normal modal stack. No renderer change in tarpi is needed for this plugin.

### 3.5 Beyond the chat screen

Plugins load in every non-management process mode: interactive chat, character startup, all manager screens/modes, `serve`, `connect`, `git-sync`, and `import-st`, unless a disable gate is active. Each mode reports what it supports through the host context.

- In interactive modes, all UI surfaces are available.
- In headless modes, UI-only calls return a typed "unavailable in this mode" error; data, lifecycle, import/export, sync, and protocol hooks remain available.
- Non-interactive surfaces (`serve` request handling, sync push/pull, CLI import) get their own before/after hooks in the later phase. The plugin cannot assume a chat round exists.
- `tarpi plugin ...` management commands never initialize the plugin runtime.

### 3.6 Settings, keybindings, CLI commands, and cross-plugin services

These extension points close gaps that hooks alone do not cover: durable plugin configuration, discoverable keyboard access, non-chat entry points, and request/response collaboration between plugins.

**Plugin settings.** A plugin may declare a settings schema (`string`, `text`, `bool`, `integer`, `number`, `enum`, `path`, `secret`, `list`, `map`, nested groups, defaults, descriptions, validation and change hooks). The host stores values under the plugin's namespace (`settings.json` in its data directory), exposes typed get/set/watch calls, renders the schema as a host-owned form in `/plugins` details, and records changes as `settings.changed`. A secret field is masked in UI and logs. A plugin may also ignore the schema and store its own settings in its data directory. Settings are local by default; a plugin that wants them synced registers a sync category (the special category `x.<plugin-id>.settings` claims the host settings file; other categories own their own subdirectory). `sync.<provider-id>` configuration sections remain provider-owned raw YAML where existing config must round-trip unchanged.

**Keybinding actions.** A plugin may register action ids namespaced as `<plugin-id>:<action>` with a label, default key(s), context (global, chat, a named screen, or its own screen/modal focus), and a handler. The host resolves built-in and plugin actions through the same keymap, detects conflicts deterministically (built-in actions win unless the user overrides; plugin defaults never silently steal a built-in key), stores overrides in host plugin settings with capture UI in `/plugins`, and passes `action.before` hooks before invoking. Built-in action ids are reserved; raw key hooks remain for lower-level handling. Plugin action handlers run as UI callbacks.

**CLI commands.** A plugin may register top-level CLI commands (and nested subcommand names) with a summary, detailed help, and a declarative argument/flag schema. Core pre-scans argv after normal gating; when the first command token is not a built-in, it loads enabled plugins and looks for a matching CLI provider before rejecting the command. `tarpi --help` lists provider contributions with their plugin id. Command names may not shadow built-in commands or host-reserved management names, and duplicate plugin registrations fail visibly. Argument parsing follows the declared schema; remaining `--` tokens pass through. Headless execution runs in a host-owned headless session on a worker lane: the handler gets stdout/stderr capture, exit code, cooperative cancellation, and serialized request/response access to the operation registry and read-only host API (no UI). Interactive commands may request a host terminal session and then use plugin screens/modals through the normal UI runtime. `--disable-plugins` removes plugin CLI commands and makes those names unknown. `tarpi plugin ...` never loads plugins.

**Named services and event bus.** Plugins can register named request/response services (`<plugin-id>/<service>`) with method names and JSON-schema request/response types, list available services, and call them asynchronously from UI callbacks, worker ops, or CLI handlers. Calls run on worker ops, return through request ids/events, and never block the UI; a missing or faulted provider yields a typed error. Services are discovered dynamically, so consumers must handle absence gracefully; optional manifest `requires` may declare ordering only, not permissions. Fire-and-forget notifications use the existing event bus. Host services (generation, storage, sync, UI, operations) use the same calling convention, so SDK wrappers are uniform.

## 4. Plugin packaging, SDK, and ABI

### 4.1 Repository shape

A plugin is an ordinary Cargo package (or workspace) in a Git repository:

```text
my-plugin/
  Cargo.toml
  Cargo.lock
  tarpi-plugin.toml
  src/lib.rs
  AGENTS.md            # optional copy or link to the plugin-author agent playbook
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
tarpi-plugin = { git = "https://github.com/qxb3/tarpi", tag = "plugin-sdk-v1.0.0" }
```

The SDK tag is pinned by the plugin's `Cargo.lock` and documented in its own repository. During SDK development, a path dependency to the local tarpi checkout can replace the Git dependency.

`tarpi-plugin.toml`:

```toml
[plugin]
id = "org.example.sprite"     # reverse-DNS style, globally unique, stable
name = "Sprite"
version = "0.1.0"             # semver; must match the loaded descriptor
abi = 1
description = "Draws a character in the chat."
# crate = "my-plugin"         # optional; needed when the repo is a workspace
# requires = ["org.example.core"]  # optional soft load-order hint; missing entries do not block loading
```

Validation is strict. `id` uses lowercase ASCII letters, digits, `.`, `_`, and `-`; there is no `permissions` field or reserved capability list. An optional `assets` list declares supporting shared libraries or data files that are packaged in the versioned `lib/` directory beside the cdylib (the ONNX Runtime embedding plugin uses this). The manifest's id, version, and ABI must match the descriptor exported by the built library; mismatch rejects the build.

### 4.2 SDK and ABI

Three new workspace crates keep the boundary testable:

- `crates/tarpi-plugin-protocol`: shared, serializable wire types and constants only. Contains the ABI version, manifest structs, hook names and payload structs, host API operations and commands, scene/layer/style/input types, and the host-call envelope. Both host and SDK depend on it; no tarpi app internals live here.
- `crates/tarpi-plugin`: the author-facing SDK. Provides the `Plugin` trait, `Api` builder, typed hooks, command/provider registration, surfaces and widgets, async helpers, and the export macro that generates the C ABI symbols and catches panics.
- `crates/tarpi-plugin-host`: loader, ABI dispatch, registry, install/build transactions, checksums, and process locking. It has no dependency on `App`; the tarpi binary supplies the host call handler through a trait.

ABI shape (exact structs finalised in phase 0):

```text
exported symbol: tarpi_plugin_v1() -> *const PluginDescriptor

PluginDescriptor:
  abi_major, abi_minor, id, version
  create(host_api) -> instance
  dispatch(instance, opcode, input_bytes, out_buffer) -> status
  release(instance, buffer)              # frees a buffer the plugin returned
  destroy(instance)

host API table (function pointers + context):
  call(context, opcode, input_bytes, out_buffer) -> status
  release(context, buffer)               # frees a buffer the host returned
  post_event(thread-safe handle, bytes)
```

- All cross-boundary data is byte buffers plus lengths; v1 encodes payloads as JSON using the protocol crate's serde types. Each side allocates its returned buffer and the receiving side releases it through the producing side's `release` function. Input buffers are borrowed only for the duration of the call. The C ABI owns no Rust types, trait objects, or allocator assumptions.
- `dispatch` opcodes carry `init`, UI hook callbacks, command/screen/provider deliveries, worker ops (`tool.*`, `embedding.*`, `sync.*`, `generation.backend.*`, named-service calls, sync-hook calls), tick, deactivate/activate, and shutdown. Hook and provider registration happens in `init` and returns the registered names/providers for validation. Host accepts additive fields and unknown fields per the protocol's compatibility rules.
- ABI major is in the exported symbol; a future major can coexist as `tarpi_plugin_v2`. ABI minor is negotiated at `init` with host version and supported capabilities. A plugin requiring a newer minor is skipped with a clear error. Additive hooks/ops bump minor; semantic breaks bump major and the SDK tag.
- JSON is the v1 contract because it decouples independently compiled Rust crates and makes payloads inspectable. Per-frame drawing uses structured protocol values; if profiling shows JSON overhead matters, a compact encoding can be added under the same semantic protocol without changing the ABI design.
- `export!` wraps every export and callback in `catch_unwind`, never lets a panic unwind across FFI, and turns `Err`/panic into a structured error response. Plugins built with `panic = "abort"` lose that protection and are documented as such.
- Plugins cannot use stateful host APIs from worker ops or arbitrary background threads. Worker ops receive a read-only serialized context and return results; SDK-provided job/thread helpers post events to the UI thread; direct stateful calls from other threads return a typed `WrongThread` error. Worker-op handlers must be thread-safe and may be called concurrently. The only stateful entry points outside the UI thread are host-owned sessions that expose an explicit serialized request/response facade (headless CLI commands and the sync engine); these never hand out app pointers or allow UI calls.

### 4.3 Target and build requirements

- Plugins are built for the host target triple with the locally installed Cargo toolchain. Cross-compiled plugins are not installed by `add`; build on the target or add explicit toolchain options later.
- `add` clones/fetches with the `git` CLI (already a tarpi dependency for sync), checks out the resolved commit, reads `tarpi-plugin.toml`, and builds with `cargo build --release --message-format=json-render-diagnostics`.
- The build uses a dedicated target directory under the plugin cache, captures the compiler-artifact message whose target kind is `cdylib`, and records the produced library. A plugin may declare supporting files or libraries to package beside it under `lib/`; their names are validated, copied with the artifact, and checksummed. Missing Cargo/Git, build failure, missing cdylib or declared assets, manifest/descriptor mismatch, or unsupported target leaves the registry untouched.
- The installed record pins source URL, requested ref, resolved commit, manifest, checksum, compiler/target metadata, and the Cargo lockfile used (archived with the record). Re-adding resolves and builds the requested commit; nothing rebuilds implicitly at startup.
- Builds run with the user's environment and permissions. There is no isolated build container.

## 5. Filesystem layout and lifecycle

### 5.1 Location

Everything plugin-related lives under the **local** config directory, resolved by the same logic as tarpi's existing config dir:

```text
$XDG_CONFIG_HOME/tarpi/plugins        # when XDG_CONFIG_HOME is set
~/.config/tarpi/plugins               # default on Linux, macOS as currently resolved, Termux
%APPDATA%/tarpi/plugins               # Windows, unless XDG_CONFIG_HOME is set as today
```

The host exposes a `plugins_dir()` rooted in the local `StorageRoot` (not the shared data root used by `tarpi connect`). Thus plugins stay with the machine even when chats and characters come from a connected server.

```text
plugins/
  registry.json
  lock
  store/
    org.example.sprite/
      0.1.0-8f3a1c2d9e4b/
        plugin.so | plugin.dylib | plugin.dll
        lib/            # optional plugin-owned shared libraries/assets (e.g. ONNX Runtime)
        manifest.json
        build.json
        Cargo.lock
  cache/
    git/            # clones/checkouts used for installs; purgeable
    target/         # cargo target dirs; purgeable
    logs/           # recent build and plugin diagnostic logs
    staging/        # incomplete builds; cleaned on startup
  data/
    org.example.sprite/   # plugin-private persistent files and host KV
```

- `registry.json` is the single source of truth for installed plugins, per-plugin enabled flags, the master switch, and the current artifact reference. Writes reuse the store's atomic-write primitives and are serialized by `lock`. Registry and artifacts are never synced.
- Artifact paths are stored relative to `plugins/` and validated at load. The loader verifies the SHA-256 checksum of the cdylib and every declared plugin-owned asset before opening a library, and passes the install directory to the plugin at initialization. `lib/` exists for plugins whose runtime needs supporting shared libraries, such as the ONNX Runtime embedding plugin.
- `data/<id>/` belongs to the plugin. Host KV storage writes atomically there; plugins can also keep arbitrary files there via the host path or raw filesystem. Removing a plugin keeps this directory by default; `remove --purge` (and the TUI's purge choice) deletes it.

### 5.2 `add` transaction

1. Resolve the repository and optional ref to a full commit hash without touching the registry. Clone into a unique staging directory; do not check out into an existing install.
2. Validate `tarpi-plugin.toml` and required files. Confirm the plugin id is allowed to occupy the slot (see rules below).
3. Build in the build cache; capture logs, the cdylib artifact, and any declared supporting libraries/assets. Compute checksums for all of them and write the meta record.
4. Under the registry lock, re-check conflicts, move the artifact/meta into content-addressed `store/...`, update `registry.json` atomically, and garbage-collect unreferenced artifacts. A crash before this commit leaves only staging garbage and no registry entry.
5. New ids are enabled by default unless `--disabled` (or the TUI's disabled choice) is given. Updates preserve the existing per-plugin enabled flag. Re-adding the same commit is idempotent and keeps the enabled flag.
6. If an id already exists from a different normalized repository URL, `add` refuses unless `--replace` is given, and `--replace` is shown explicitly in the result. A repository cannot silently take over another plugin's id.

Concurrent builds do not hold the registry lock while compiling. The commit is serialized; a losing concurrent commit sees the updated registry and applies the same conflict rules. Build cancellation kills the child build and discards staging.

### 5.3 Loading and activation semantics

- At startup (after gates and before the first screen), the manager reads the registry, filters disabled/faulted/invalid entries, verifies artifacts, and loads enabled libraries in a deterministic order: optional manifest `requires` first when present, then ascending plugin id. Load errors are per-plugin and visible in `/plugins`; they do not stop startup.
- **No native library is unloaded during the process.** Unloading Rust dynamic libraries is unsafe with threads, TLS, and outstanding callbacks. The set of mapped libraries is fixed at startup.
- **Enable/disable at runtime:** toggling a loaded plugin flips its dispatch gate immediately. Disabling stops all new callbacks; enabling reactivates it if it was loaded and not faulted. The registry is updated for the next run.
- **Adding or enabling a plugin that was not loaded at startup** records the change and shows "starts next run". It is not loaded mid-process.
- **Removing a loaded plugin** deactivates it immediately and removes its registry entry; the mapped code stays in memory until exit. The UI marks it "removed; restart to unload" while the process lives.
- **Deactivate/activate callbacks:** disabling a loaded plugin calls its optional `deactivate` callback so caches and model handles (for example embedding runtimes) can be released; enabling calls `activate`. In-flight worker ops may finish after deactivation, but their results are discarded and the plugin must keep its state valid until they return. This is not library unloading.
- **Faulted** is session-only. A restart is required to try a faulted plugin again. Disabling it also prevents loading next run.
- **Registry master switch off or startup disable gate** means zero plugin libraries are opened. `/plugins` still reports installed entries and lets the user toggle them, but changes only affect future runs.

## 6. User-facing management

### 6.1 CLI

```text
tarpi plugin add <git-repo> [--rev <rev>] [--disabled] [--replace]
tarpi plugin remove <id> [--purge]
tarpi plugin list
tarpi plugin ls
tarpi plugin enable <id>
tarpi plugin disable <id>
tarpi plugin enable --all
tarpi plugin disable --all
```

- `add` handles Git URLs and local repository paths, including `#ref` as an alternative to `--rev` if implemented; the resolved commit is printed and stored. It streams concise progress to stderr and build logs to the plugin log; stdout ends with the installed id/version/commit or a clear failure.
- `remove` requires the exact id. It deletes the registry entry and current artifact; data is kept unless `--purge` is passed. Removing a missing id is an error with the id in the message.
- `list` / `ls` prints id, version, enabled state, ABI, short commit, source, and health (ok, artifact missing, ABI mismatch, checksum mismatch, faulted only applies in TUI). `--json` is available for scripting.
- `enable`/`disable` address a plugin id. `--all` on disable switches the master switch off; `--all` on enable switches it back on without changing per-plugin flags. Specific-id enable on an already enabled plugin is harmless.
- `--disable-plugins` is a global flag available on every command form, e.g. `tarpi --disable-plugins`, `tarpi --disable-plugins serve`. It never prevents plugin management commands from editing the registry.
- Management is non-interactive and uses no TUI, so it works over SSH, in scripts, and in a broken terminal.

### 6.2 `/plugins` screen

`/plugins` opens a new host-owned `Screen::Plugins`, managed like the other loop-state screens (not a plugin modal), so background events keep flowing. It is listed in the `/` command menu and help, and is reachable from chat even in a run with `--disable-plugins`. The command itself is resolved before plugin command hooks and cannot be intercepted.

Layout and behavior:

- Header/status: master-switch control (key `A`) that toggles the persistent pause without changing per-plugin flags, run-mode banner (`active`, `all plugins disabled by --disable-plugins`, `paused by master switch`), and count of loaded/faulted entries.
- Plugin list: enabled indicator, id, version, source host, commit, and state badge: `active`, `disabled`, `faulted`, `enabled · next run`, `removed · restart to unload`, `missing artifact`, `incompatible ABI`.
- Detail pane for the selection: manifest description, full source/ref/commit, install/build metadata, registered hooks/commands/screens/tools with hit counts, last build log tail, last runtime error, and fault/quarantine state.
- A permanent one-line reminder that plugins are trusted native code with full user access. No capability checklist or fake permission indicators.
- Toggle with Space/Enter: writes registry and flips the loaded dispatch flag when applicable; shows whether the change took effect now or needs a restart.
- Add (`a`): a form for repository URL, optional ref, and initial enabled choice. Submission starts the same `install` job as the CLI on a dedicated build lane, without freezing the UI. Progress and logs appear in a build panel; the user can leave the screen and the build continues, with success/failure reported to the chat status. Success marks the row `enabled · next run` (or disabled) until restart. Failure never changes the registry.
- Remove (`d`/Delete): confirmation names the plugin and offers a purge-data choice (default off). Removal updates the registry and deactivates the loaded plugin immediately; the row is gone after the next refresh, with a restart note if code remains mapped.
- `r` refreshes from disk; `/` filters the list by id/name/source; `Esc`/`q` returns to chat. The screen supports mouse hit targets like the existing manager screens.
- If registry reading fails, the list shows the error and the repair path (fix/remove the registry file with `--disable-plugins`); the screen never auto-rewrites it.

The `/plugins` command, screen, and its keys are exempt from plugin input/command hooks and layers. A plugin cannot hide this screen, toggle its own flags, or intercept the add/remove build path.

## 7. Integration into tarpi

### 7.1 New crates and modules

- Add workspace members: `crates/tarpi-plugin-protocol`, `crates/tarpi-plugin`, `crates/tarpi-plugin-host`.
- Add `src/plugins/` to the binary:
  - `mod.rs`: initialization and mode context;
  - `adapter.rs`: host API calls and command application, the only layer that knows `App` and screen structs;
  - `hooks.rs`: typed dispatch at App operations and pipeline stages;
  - `ui.rs`: layer stack, geometry/anchors/slots, cell compositor, hit testing, cursor;
  - `cli.rs`: `tarpi plugin` command parsing and output;
  - `screen.rs`: `/plugins` screen.
- Add `plugins_dir()` / local-path access in `src/config.rs`; plugin storage lives on the local `StorageRoot` side so `connect` cannot redirect it to the synced data directory.
- Add a `Lane::Build` (one permit) in `src/services/lanes.rs` for installs; add plugin wake/result variants to `UiMsg` or a small plugin message channel drained by the same loop. The phase-8 sync migration additionally extracts shared mirror/scan/plan code into `crates/tarpi-sync-core` and adds a `src/sync/` host adapter plus a dedicated sync worker lane.

### 7.2 Runtime ownership and callback boundary

- `Services` owns the thread-safe `PluginManager`: resolved plugin directory, registry, gates, registry lock, build queue, and the sender that wakes the UI for plugin-posted events. It is process-wide and can be shared by non-chat modes.
- The UI thread owns the loaded `PluginRuntime`: mapped libraries, plugin instances, callback dispatch, registrations, fault state, layers, slots, focus, and hit regions. Instances are never required to be `Send`; all callbacks run on the UI thread. Noninteractive modes create the same runtime on their main thread.
- A host call receives an opaque context valid only for that callback. It contains read-only views of the current snapshot and a command queue. Mutating host functions append commands; they never mutate `App` or screen structs directly. `PluginRuntime` never passes pointers to `App`, `Screen`, ratatui buffers, or plugin-owned state across the ABI.
- After a hook chain returns, the adapter drains commands at a safe point (after mutable borrows are released), validates and applies each through the same methods used by built-in actions, and emits queued command completion events. This is what makes hooks able to call actions without reentrancy bugs.
- Plugin callbacks receive input as protocol values, not crossterm types. The adapter converts key, mouse, paste, and resize events at the gateway.

### 7.3 Input and rendering integration

The current `main.rs::run_tui` loop has a single `Screen` enum and dispatches events and draws per variant; `App` handles chat input and modals through `Windows`, and `ui::draw` renders the chat into a `Frame`. The integration is:

- **Input gateway:** before a terminal event reaches `App::on_event` or any screen's `on_event`, the gateway builds the current surface context, runs plugin capture hooks/layers, and applies any consume/replace result. Non-consumed events go to the existing handler; bubble hooks run afterward. The same dispatch handles plugin screens/modals and their focus stack. `/plugins` bypasses this gateway.
- **State hooks:** adapter calls are placed at operation boundaries, not scattered inside renderers. `App` and manager-screen operations get before/after plugin calls at the point where no mutable borrow is held. Command dispatch in `app/commands.rs` gets `command.before` before the built-in `match` and `command.after` after it. Submission and input editing get composer hooks. Window transitions in `app/windows.rs` and the per-screen open/close sites get surface hooks.
- **Rendering:** each screen's base output remains host-owned. For the chat, semantic hooks cover message lines, tool traces, reasoning blocks, title, status, composer, and menus; equivalent render-before hooks are added for manager screens where their semantic model is useful. After the host draws its frame into the terminal buffer, the compositor applies slot contributions (already measured) and plugin layers directly to that buffer before the terminal flushes it. Geometry is recorded and published for the next input dispatch. Layers cannot change host layout except through slots.
- **Custom screens/modals:** `Screen` gains a plugin-provided variant (or an indirection around its current variants), and the modal gate gains a plugin-modal stack above `Windows::active_modal`. Plugin screen draw/event/tick are routed through the same gateway and compositor.
- **Effects:** plugin requests for status messages, clipboard, redraw, clear, mouse mode, raw bytes, and image placement become existing `Effect` queue entries executed only by the loop owner. `plugin_post_event` wakes the UI inbox and is the only cross-thread API.

### 7.4 Data, revisions, and async work

- All host-mediated reads and writes go through existing domain operations. A plugin save triggers the normal writer path, conflict detection, and flush; a plugin message insert bumps the same revisions and marks the chat dirty. This is why plugins should not write chat/card files directly.
- Plugin callbacks perform no blocking I/O for host operations. Builds, clipboard, model probes, and plugin-owned async work run off the UI thread. Plugin code can still block deliberately; it is trusted native code.
- Completion of queued commands and plugin background jobs arrives as UI events. Results from plugin jobs that choose to participate in stamping are dropped if the session/chat/settings/preset/connection revisions moved.
- Plugin KV and data paths are local and per-plugin. There is no automatic cross-plugin shared store; plugins share information through bus events or their own files. Shared state can be added later if real plugins need it.

## 8. Documentation and agent playbook

### 8.1 Documentation tree

Documentation is written alongside the phases that implement each surface, not at the end. Required structure:

```text
AGENTS.md                              # repo entry point; links plugin authors to docs/plugins/AGENTS.md
docs/plugins/
  README.md                            # overview, trust warning, quick start, doc map
  TRUST.md                             # no permissions, native consequences, disable gates, recovery
  AUTHORING.md                         # scaffold, manifest, Cargo setup, build, install, local testing
  LIFECYCLE.md                         # directories, add/remove/update, restart semantics, faults, data
  ABI.md                               # C ABI, versions, ownership, JSON protocol, compatibility rules
  HOOKS.md                             # hook model and guide; generated catalog is linked below
  OPERATIONS.md                        # universal operation registry, schemas, before/after hooks, invoking/mutating rules
  HOST_API.md                          # operations by domain, read/queue rules, effects, jobs, bus
  UI.md                                # surfaces, layers, cells, slots, anchors, input, focus, widgets
  SETTINGS_AND_KEYS.md                 # plugin settings schemas, storage, host-rendered form, keybinding action registration/contexts
  CLI.md                               # plugin CLI command registration, args, output, exit codes, TUI launch, headless mode
  GENERATION_BACKENDS.md               # custom model backend provider: schema, connections, probes, models, streaming, auth/sync
  WORKER_OPS.md                        # worker callbacks, concurrency, deadlines, abandonment, cancellation, provider state and cache identity
  SYNC_PROVIDERS.md                    # sync contract: provider trait, worker ops, host engine responsibilities, sync hooks, sync categories, CLI mapping
  COOKBOOK.md                          # complete examples: sprite, inline panel, modal, command, tool, embedding provider, sync provider, prompt filter, stream filter, custom screen
  TESTING.md                           # headless harness, isolated config, fixture plugin, CI for plugin repos
  MIGRATIONS.md                        # built-in tool migration, embedding provider migration, legacy variant mapping
  AGENTS.md                            # agent playbook for creating and modifying plugins
  reference/
    hooks.md                           # generated from protocol definitions
    operations.md                      # generated catalog of every host operation and mutation
    host-api.md                        # generated API/protocol/command catalog
    types.md                           # generated wire types
    surfaces.md                        # screen/modal ids, anchors, slots
examples/plugins/
  sprite-overlay/                      # custom character at a message anchor + slot variant
  prompt-filter/                       # prompt/chunk transform
  custom-screen/                       # modal/screen + input + hit regions
  tool-and-command/                    # slash command, model tool, interactive ask
```

Content requirements:

- Every page names the exact SDK tag it applies to and links to the source crate docs. Rustdoc on `tarpi-plugin` and `tarpi-plugin-protocol` is built in CI.
- `TRUST.md` and `README.md` lead with the fact that plugins run in-process with full user access and that `add` executes Cargo build scripts. They document `--disable-plugins`, `TARPI_DISABLE_PLUGINS`, the master switch, per-plugin disable, and `tarpi plugin disable --all`.
- `AUTHORING.md` gives the repository template, the exact paths under `$XDG_CONFIG_HOME/tarpi/plugins`, how to use a local path Git repository for development, how to add with a pinned ref, and how to read build logs.
- `UI.md` is the visual contract: coordinate units, transparent cells, bands/z-order, clipping, unicode width, anchors when off-screen, measure-vs-draw for slots, hit regions, focus, cursor, redraw rules, and `--disable-plugins` recovery for a plugin that captures input. It explicitly forbids relying on direct stdout writes.
- `OPERATIONS.md` explains the universal operation registry: names, schemas, hook order, queued invocation and batch completion semantics, which built-ins are reserved, and how a feature adds its operations and hooks together. It links to the generated `reference/operations.md`.
- `HOST_API.md` groups every operation by domain and marks read-only vs queued mutation, cancellation behavior, and whether it is available in headless modes. It states that raw file access bypasses tarpi's invariants.
- `SETTINGS_AND_KEYS.md`, `CLI.md`, and `GENERATION_BACKENDS.md` each contain a complete runnable example, the reserved-name rules, failure modes, and tests. `WORKER_OPS.md` includes deadline/abandonment behavior and the per-lane limits in addition to concurrency and deactivation.
- `WORKER_OPS.md` defines the second callback lane: which operations are worker ops, what context they receive, thread-safety and concurrent-call requirements, how cancellation and deactivation affect in-flight work, and how provider/cache identity is reported.
- `COOKBOOK.md` examples are compiled as SDK examples or doctests where possible, with a headless render test for each UI example. It includes a tool provider and an embedding provider, not only UI examples.
- `TESTING.md` shows an isolated development loop: point `XDG_CONFIG_HOME` at a temporary directory, add a local Git repo, run tarpi with `--disable-plugins` as a baseline, and use the fixture harness for golden frames and synthetic input.
- `SYNC_PROVIDERS.md` specifies the sync API contract end to end: the host engine's responsibilities, provider worker operations, scope/capability negotiation, plugin-defined sync categories and their cleanup/merge callbacks, optional category negotiation with `serve`, sync hook payloads and ordering, status/CLI mapping, and the built-in `server` provider versus the Git plugin. It includes minimal provider and category walkthroughs.
- `MIGRATIONS.md` explains how the tool-call engine moved to the provider registry with the legacy tools now living in the `tarpi-tool-call` repo, how the old `tract`/`onnx`/`tract-onnx` binaries and `local_onnx`/`local_m2v` connections map to the `tarpi-tract-embed`, `tarpi-onnx-embed`, and `tarpi-m2v-embed` repos, and how core Git sync moved to the `tarpi-git-sync` repo's `git` provider plugin while `serve` stayed built in. It includes repo URLs, local paths, install/add commands, and plugin ids.
- `reference/` is generated from the protocol crate so hook names, payload fields, and command names cannot drift from code. CI fails if generated docs differ.
- `README.md` and `docs/REFERENCE.md` gain a Plugins section covering the flag, `/plugins`, CLI commands, and the config-directory location; the manual's contents links to it.

### 8.2 `AGENTS.md` for plugin authors

`docs/plugins/AGENTS.md` is the canonical, self-contained playbook for a coding agent working in a plugin repository. The root `AGENTS.md` is the repository-level agent guide and points to it. The playbook contains:

1. **Read first:** links to `TRUST.md`, `AUTHORING.md`, `HOOKS.md`, `OPERATIONS.md`, `HOST_API.md`, `UI.md`, and the provider guide for the area being extended; the current SDK tag and how to pin it.
2. **Hard rules:** no permission checks or fake capability declarations; no direct terminal writes; no blocking work in callbacks; no host state access from background threads or worker ops; respect worker deadlines and cooperative cancellation; no dependence on tarpi private internals; manifest and exported descriptor must match; pin the SDK tag and keep `Cargo.lock` committed.
3. **Decision guide:** when to use an operation hook, slash command, CLI command, keybinding action, tool, generation backend, embedding provider, sync provider, sync category, named service, slot, layer, modal, or full custom screen, and when to declare settings instead of hand-rolling config. Prefer semantic hooks/operations for behavior and layers for appearance; use slots only when layout space is needed. For sync providers, read `SYNC_PROVIDERS.md` first: the host owns scope, planning, cleaning, conflicts, and writes; the provider owns transport/auth and must not apply its own scope or merge rules. For generation backends, core keeps prompt, tools, transforms, commits, and stamps; the provider only probes, lists models, and streams semantic events.
4. **Scaffold checklist:** `Cargo.toml` (`cdylib`), `tarpi-plugin.toml`, `src/lib.rs` with `export!`, `Plugin::init` registering only what is needed, deterministic ids, cleanup of timers/jobs on close.
5. **UI checklist:** bounds and clipping, wide-character/grapheme handling, transparent cells, missing anchors, terminal resize, redraw request only when state changed, hit regions updated from drawn rects, focus and key pass-through, cursor ownership, small-terminal behavior (including tarpi's "too small" frame).
6. **State and data checklist:** read during callbacks, queue mutations through registered operations, wait for completion events, never assume a queued operation already ran, save through the host for chats/cards/config, use the plugin data directory for private files, prefer declared settings over bespoke config files, handle stale job results and partial batch application.
7. **Async pattern:** choose the right lane. Use worker ops for compute such as tool handlers, embedding providers, sync providers, generation backends, and CLI handlers; return serialized results, keep handlers thread-safe, honor deadlines/cancellation tokens, and use UI callbacks for applying changes. Background threads post events to the UI. Cover cancellation, abandonment limits, deactivation with in-flight calls, stale results, shutdown, and no unbounded threads or timers.
8. **Build and verify commands:** `cargo build --release`, `git init`/commit for a local repo, `tarpi plugin add file:///...`, `/plugins` checks, `tarpi --disable-plugins` baseline, XDG-isolated config, golden frame tests where applicable.
9. **Debugging:** `/plugins` errors and logs; build log path; why raw stdout breaks rendering; how to recover with `--disable-plugins` and `tarpi plugin disable`.
10. **Compatibility:** how ABI minor/major versions work, how to tell whether a hook is available, when to bump the plugin version, and the fact that native behavior outside the host API is not covered by ABI guarantees.
11. **Completion checklist:** format/build, manifest/descriptor consistency, tests run, UI checked at multiple sizes, disabled-run behavior unaffected, no permissions code, docs updated.

A starter template under `templates/plugin/` (or an example repository) mirrors this checklist so agents can begin from a correct layout. The template's `AGENTS.md` links back to the canonical playbook rather than duplicating it.

## 9. Execution order (build this first)

Phases are sorted by hard dependency and risk. Finish a phase's acceptance criteria before starting the next migration; do not build feature migrations against an unfrozen runtime/UI contract. Docs and tests for a surface are written in the phase that adds it, with final docs polish in phase 9. Performance fixes are Phase 10, only after all functionality is complete; bug squashing is Phase 11, only after the performance work; final sign-off closes Phase 11.

| Order | Phase | Why it comes here |
| --- | --- | --- |
| 0 | Contracts and fixtures | Freezes ABI, wire types, hook/operation names, and the fixture plugin everything else tests |
| 1 | Registry, installer, CLI, disable gates | Makes adding/removing plugins and plugin-free runs reliable before any plugin code is loaded |
| 2 | `/plugins` management screen | Gives a host-only recovery/management surface before plugin callbacks exist in chat |
| 3 | Runtime core, operations, worker lanes | Every later feature depends on the operation registry, hooks, worker deadlines, logging, and live gating |
| 4 | UI compositor, settings, keybindings | Completes the "everything UI" and durable plugin configuration layer before providers add UI of their own |
| 5 | Generation, backends, knowledge hooks | Establishes the generation/provider contracts and non-UI data hooks used by tools, embeddings, and sync |
| 6 | Tool system migration | First migration; proves the provider/worker/interaction pattern on a contained subsystem |
| 7 | Embedding runtime migration | Second migration; adds binary/runtime plugin packaging, shared libraries, and worker-lane compute at scale |
| 8 | Sync contract and Git sync migration | Third migration; largest external contract, built on CLI/settings/worker/runtime patterns already proven |
| 9 | Remaining modes, CLI commands, services, docs | Closes non-chat hooks and ecosystem surfaces and completes docs/examples before optimization starts |
| 10 | Performance fixes | Measures and fixes overhead with zero, disabled, and active plugins; runs only after feature work is complete |
| 11 | Bug squashing and final acceptance | Stabilizes everything after performance changes, adds regression tests, fixes open defects, then signs off the plan |

### Phase 0: Contracts and fixtures

- Add workspace crates for protocol, SDK, and host; write the ABI/trust ADRs.
- Define manifest schema, ABI 1 descriptor/dispatch envelope, host call envelope, error codes, surface/style/input/scene types, worker deadline/cancellation shapes, operation envelope, and the initial hook/operation name catalog with payload types.
- Build a fixture plugin repository under `tests/fixtures/` used by later phases; add protocol round-trip tests and rustdoc examples.
- **Done when:** the fixture builds as a cdylib against the SDK, protocol types round-trip, and the ABI symbol/panic-wrapper contract has tests.

### Phase 1: Registry, installer, CLI, and disable gates

- Implement local plugin directory resolution, registry schema, locking, artifact/meta store (including `lib/` assets), staging/build pipeline, Git resolution, checksum verification, conflict rules, removal, and list.
- Add `Commands::Plugin` and subcommands `add`, `remove`, `list`/`ls`, `enable`, `disable` including `--all`; add global `--disable-plugins` and `TARPI_DISABLE_PLUGINS` evaluation (runtime loading comes next, but gates are already resolved and tested).
- **Done when:** a local Git fixture installs, rebuilds, lists, disables, removes, and purges via CLI with isolated XDG config; failed builds leave no registry change; concurrent commit conflicts are correct; management works under `--disable-plugins`.

### Phase 2: `/plugins` management screen

- Add `Screen::Plugins` to `run_tui` with list, detail, toggle, add form, background build panel, remove/purge confirmation, filter, mouse support, and run-mode banners.
- Wire it to the manager from phase 1; build jobs run on `Lane::Build` and report progress/result without freezing the UI. No plugin hooks apply to this screen.
- **Done when:** add/remove/enable/disable work from the TUI and match CLI state; a build can finish while the user is back in chat with a status notification; the screen is fully usable with `--disable-plugins`.

### Phase 3: Runtime core, operation registry, worker lanes, and commands

- Implement loader (checksum, symbol, ABI negotiation, init), UI-thread `PluginRuntime`, host call context, universal operation registry with queued invocation, short-circuit/result replacement, ordered batches, and completion events, event bus, thread-safe posting, panic quarantine, slow-callback diagnostics, logging ring/file, and shutdown.
- Add the bounded worker-op pool with deadlines, cooperative cancellation, abandonment accounting, per-lane limits, async completeness across the ABI, and provider-unavailable/quarantine behavior.
- Add input gateway for chat, slash-command registration/menu entries/completions, `command.before/after`, key/action interception, status/effects, and the first operation hooks for startup, tick, quit, chat/message/composer, and storage operations.
- Wire enable/disable/remove live-gating semantics and status messages; connect `/plugins` detail to loaded registrations, logs, and faults.
- **Done when:** fixture plugin registers a command and key action, transforms a submitted draft, invokes operations and receives ordered completion events, saves through a host operation, hits a worker deadline without wedging the UI, is quarantined after a panic, and is completely absent under `--disable-plugins`; a plugin consuming all chat input still cannot affect `/plugins`; a coverage test fails if a built-in operation lacks registered hooks.

### Phase 4: UI compositor, settings, and keybindings

- Add geometry snapshots, anchors, slots/measure pass, layer stack, cell surfaces, z-bands, hit regions, focus scopes, cursor ownership, redraw/animation requests, and theme overrides.
- Implement semantic render hooks for chat and then manager screens; composite layers over every built-in screen and modal; add custom screen and modal providers and the plugin-modal stack.
- Add plugin settings schema/storage, host-rendered settings forms in `/plugins` details, namespaced keybinding action registration/contexts/conflict resolution, and override capture UI.
- Add SDK widgets (list, text input, button, tabs, pager, scroll).
- **Done when:** fixture plugins draw a character at a message anchor, reserve an inline panel via slot, open a modal with clickable regions, run a custom screen, draw over a built-in manager screen, declare a settings schema that edits/persists through `/plugins`, register a namespaced key action and override it, and are stable across resize and tiny terminals; `/plugins` remains untouched by a plugin that consumes all input.

### Phase 5: Generation, backend providers, and knowledge hooks

- Place hooks through prompt assembly, formatting, history/lore selection, request dispatch, stream transforms, synthetic delivery, final response, cancel/error, and commit; leave full tool rounds/SPI to phase 6.
- Add the first-class generation backend provider SPI: declarative connection schema, plugin connection kind in `api.yaml`, dynamic `/api` fields, probe, model listing, pull-based `stream_open`/`stream_next`/`stream_cancel` semantic events, deadlines, unavailable-when-plugin-absent behavior, and API-key cleaning for secret fields. Core keeps prompt/transform/commit logic.
- Add hooks for lore, memory, embeddings, summaries, personas, system prompts, presets, regex scripts, formatting, and connections.
- **Done when:** a prompt filter is visible in `/prompt` and the actual request; a streaming transform is both displayed and saved; a fixture custom backend can be created in `/api`, probe, list models, stream text/reasoning/tool events, and be cancelled; cancellation and stale stamps behave correctly; a plugin can inject a synthetic streamed reply.

### Phase 6: Tool system migration (repo: `~/Dev/projects/tarpi-tool-call`)

- Execute the tool migration in section 12.1: core gets the provider registry/runner/worker ops/generic interactive input and hooks; the existing eight tools move out of core into the independent `tarpi-tool-call` plugin repository.
- Create `~/Dev/projects/tarpi-tool-call` and `qxb3/tarpi-tool-call` with `gh` per section 12.0 before porting tools. Do not vendor the plugin source into tarpi.
- **Done when:** the tarpi repo contains no production tool implementations; a plugin-free base or `--disable-plugins` offers no tools; installing/enabling `tarpi-tool-call` from its repo restores all eight legacy tools with matching definitions/results/traces; plugin tools work end to end; interactive plugin tools pause/resume/cancel.

### Phase 7: Embedding runtime migration to separate plugins

- Execute the embedding migration in section 12.2: add the embedding provider SPI and worker ops, keep `Api` as the only host provider, make `/embedding` availability dynamic, and move runtimes out of core.
- Create with `gh` at the start of the phase: `~/Dev/projects/tarpi-tract-embed` (`qxb3/tarpi-tract-embed`) for `local_onnx/tract`, `~/Dev/projects/tarpi-onnx-embed` (`qxb3/tarpi-onnx-embed`) for `local_onnx/ort`, and `~/Dev/projects/tarpi-m2v-embed` (`qxb3/tarpi-m2v-embed`) for `local_m2v`. Each is an independent repo pinning the SDK.
- Release the plugin repositories and parity tests before removing the legacy modules and build features. Then collapse releases, installers, AUR packages, and CI to the single Api-only tarpi binary and publish the migration notes.
- **Done when:** a base tarpi offers only Api; installing/enabling the tract or onnx repo plugin restores that LocalOnnx runtime after restart; both restores both runtimes; the m2v repo plugin restores LocalM2v; saved local connections are preserved and unavailable until their plugin is active; disabling a runtime mid-session falls back cleanly; old optional dependencies and release variants are gone from tarpi.

### Phase 8: Sync contract and Git sync provider migration (repo: `~/Dev/projects/tarpi-git-sync`)

- Execute the sync migration in section 12.3: extract the shared sync engine into `tarpi-sync-core`, define the sync provider contract in the protocol/SDK, make the built-in server path an internal provider, and move Git transport/state into the independent `git` sync provider plugin.
- Create `~/Dev/projects/tarpi-git-sync` and `qxb3/tarpi-git-sync` with `gh` per section 12.0 (inferred repo path; confirm before creating). Do not vendor Git transport code into tarpi after cutover.
- Keep `serve` built in and wire-compatible (optional additive category negotiation only). Add generic sync CLI/commands, preserve `sync.git` YAML and existing `remote/git*` caches/workspaces, add sync hooks and namespaced plugin sync categories for other plugins, and fail clearly when `git` is requested without its plugin.
- **Done when:** `sync.use: git`, `connect --use git`, and the Git sync commands work only when the git plugin from `tarpi-git-sync` is active; `use: server`, `serve`, and server `connect` work with `--disable-plugins` and without any sync plugin; existing Git remotes and last-sync state migrate without re-upload or conflict storms; another fixture provider plugin can implement the same contract and be selected with `connect --use <id>`; a fixture plugin category syncs its own data through both the server and Git providers while old peers/servers ignore it cleanly; sync hooks can observe/filter/trigger rounds; status shows provider details from the plugin.

### Phase 9: Remaining modes, CLI commands, services, docs, and examples

- Extend hooks to `import-st`, `serve`, and server `connect`; add headless availability reporting and tests (the sync engine is already covered in phase 8).
- Implement top-level plugin CLI command registration/dispatch/help/argument schemas, headless host session with operation access and stdout/stderr/exit codes, optional TUI launch, named cross-plugin request/response services, service listing/calls, and expose logging through the SDK.
- Finish the docs tree and generated references (`OPERATIONS.md`, `SETTINGS_AND_KEYS.md`, `CLI.md`, `GENERATION_BACKENDS.md`, `WORKER_OPS.md`, `SYNC_PROVIDERS.md`, `MIGRATIONS.md`, references), examples, starter template, root `AGENTS.md`, `docs/plugins/AGENTS.md`, README, and reference-manual updates. Confirm the migration docs list the final plugin ids and old-to-new mappings from phases 6-8.
- Add diagnostics polish (logs/hook counts) and the coverage checklist in the PR template. Do **not** start performance work until this feature surface is complete.
- **Done when:** a fixture plugin adds a working `tarpi <name>` command with help/args/exit code, another plugin calls its named service, `--disable-plugins` makes the command unknown, every public operation surface has documented hooks or an explicit non-goal, docs build and generated references are current, all example plugins build and pass their headless tests, and the documented recovery flows work.

### Phase 10: Performance fixes (after all features)

- Establish baselines first with no plugins, with the plugin registry present but all plugins disabled, with `--disable-plugins`, and with representative active plugins: startup/load time, binary size, memory, draw latency/frame budget, input latency, generation streaming throughput, tool-op latency, embedding batch latency, sync round time, build/install time, and registry size.
- Fix zero/disabled-plugin overhead: gate checks and hook tables must be O(1) on the hot path, no per-frame JSON/allocations/locks when no plugin hooks a path, and no registry/plugin I/O during chat/generation.
- Fix active-plugin overhead: cache parsed schemas and protocol payloads, avoid cloning large payloads (paginated/batched reads, borrowed views where allowed), precompute hook chains and layer order, batch cell operations, avoid redundant redraws/requests, and meter slow callbacks per plugin.
- Fix provider and migration costs: embedding model cache reuse and vector-cache key computation, tool call batching/worker-op overhead, sync scan/hash/clean/merge and Git process counts, generation backend stream polling overhead, CLI/service discovery cost.
- Fix native footprint and startup: lazy-load optional provider plugins, strip release cdylibs where appropriate, avoid pulling unrelated dependencies into plugins, cache ONNX/tract model handles correctly, and verify plugin builds stay within documented size/startup budgets.
- Add repeatable benchmark scripts/harness, record before/after numbers in docs/CI, add regression thresholds for the critical paths, and document the measured plugin overhead contract.
- **Done when:** all baselines are recorded, the zero-plugin and all-disabled paths meet the "no measurable regression" budget against pre-plugin tarpi, active-plugin hot paths have measured improvements with no behavior change, and performance benchmarks are repeatable and tracked.

### Phase 11: Bug squashing and final acceptance (last)

- Run the complete verification matrix from section 10 across platforms, plugin modes, migrations, and providers; run stress/fault-injection passes (worker hangs/timeouts, panics, malformed protocol, corrupt/missing registry/artifacts, disabled-mid-operation, sync conflicts, interrupted builds, offline networks, tiny terminals, rapid resize/input, long sessions).
- Triage every defect into fixed / documented limitation / intentional behavior; fix all correctness, data-loss, crash, deadlock, leak, compatibility, and docs bugs. No known high-severity issue may remain open.
- Add a regression test for every fixed bug and strengthen coverage/integration tests where the bug escaped; re-run phase "done when" checks for every earlier phase after performance and bug changes.
- Re-verify docs, generated references, plugin repo URLs/tags/install commands, `AGENTS.md` instructions, migration mappings, flags, paths, and plugin IDs against the shipped build.
- Complete the final acceptance and gap-audit sign-off in section 14; the task is not finished until every checkbox is checked with evidence.
- **Done when:** all bug fixes have regression tests, all section 10 test categories pass, no known blocker bugs remain, all earlier phase acceptance criteria still pass after phases 10-11, every section 13 audit item is verified, and every section 14 checkbox is checked.

## 10. Testing and acceptance

- **Registry/install:** temp XDG config root; local Git fixture repositories; manifest validation; path-traversal attempts via id/paths; checksum mismatch; missing cdylib/symbol; ABI mismatch; build failure atomicity; wrong-source id with/without `--replace`; remove/purge; lock contention; stale staging cleanup.
- **Safety gates:** fixture whose init would write a marker file; with `--disable-plugins` or `TARPI_DISABLE_PLUGINS=1` the marker is never created and runtime callbacks are never called; registry master switch and per-plugin flags are honored; management UI still works while disabled; malformed registry loads nothing.
- **ABI/runtime:** init/registration, duplicate registration failure, operation/command/event round trips and ordered batch completion, wrong-thread rejection, panic quarantine with fallback payload, callback depth cap, slow-callback diagnostic, live disable/reactivate, no unload assumptions; worker deadlines, cooperative cancellation, result abandonment, per-plugin in-flight/abandoned limits, timeout errors in tool/embedding/sync callers, and quarantine on repeated hangs; log ring/file output.
- **Operation coverage:** every registered host operation declares mutation/read nature, schema, hooks, and command-queue form; a coverage test fails when a built-in UI handler mutates state outside an operation or when an operation lacks hooks; generated `reference/operations.md` matches the registry.
- **Settings/keybindings/CLI/services:** schema validation/masking/persistence and `/plugins` form editing; settings survive plugin upgrade and remain local unless a category syncs them; namespaced key actions, context routing, built-in precedence, override capture, and reset; plugin CLI top-level/nested commands, help, args, `--` passthrough, headless stdout/stderr/exit codes, interactive launch, reserved-name collisions, and `--disable-plugins` hiding; duplicate/invalid CLI registrations; named service discovery, success/error/missing/faulted calls, and concurrent calls.
- **UI:** synthetic frame tests for cells, clipping, transparency, wide characters, z-order across plugins, anchor misses, slot measure stability, small sizes and resize; simulated key/mouse/paste sequences for consume/replace/pass, focus stacking, hit testing, cursor position, and `/plugins` exemption. Golden cell grids should avoid brittle styling snapshots where possible.
- **Generation/data:** protocol tests for hook order and payload mutation; prompt preview/request parity; streaming transform display/persistence parity; tool loops; stale stamps; save completion through writers; plugin KV persistence; purge behavior; generation backend schema/connection YAML round-trip, secret cleaning, probe/model list, tool-call streaming, cancel, unavailable-when-disabled, and no silent fallback; existing built-in backends unchanged.
- **Full TUI:** headless tests use isolated `XDG_CONFIG_HOME` and a fixture repo; exercise `/plugins` add/toggle/remove with background build and real chat-screen rendering. `--disable-plugins` snapshots must match a build with no plugins.
- **Tool migration:** with the `tarpi-tool-call` repo plugin installed, old/new definitions and tool results match for every provider format and all eight legacy tools work; without it (or with `--disable-plugins`) no tool definitions are offered and calls return normal missing-tool errors; plugin, interactive, failing, capped, concurrent, and disabled-mid-turn tools produce the expected results and traces; `/tools` remains unchanged.
- **Embedding migration:** legacy YAML round-trips unchanged; no-plugin runs offer only Api and preserve unavailable local entries; tract-only, onnx-only, both, and m2v combinations expose exactly their options; vectors match legacy implementations within tolerance; disable/enable and cache invalidation behave correctly; old release variants have a documented plugin mapping.
- **Sync migration:** the same conflict/clean/merge/plan fixtures run against the host engine and the server adapter; git plugin tests cover auth modes, branch/path prefixes, `.item-settings` scope, non-fast-forward retries, cache adoption, seeded connect copies, status, and config compatibility; no-plugin runs keep `serve` and server `connect` working and reject `git` requests with guidance; a fixture provider validates the generic contract and sync hooks; a fixture plugin category syncs its own files over both providers, is offered only when both sides know it, preserves unknown `x.*` names in `.item-settings`, leaves core paths untouchable, and is ignored cleanly by non-supporting peers.
- **Performance:** with no plugins or all disabled, the runtime adds no per-frame allocations beyond gate checks. Active hook lists are precomputed per hook; frames only run layers for active plugins; JSON/scene overhead is measured before further optimization.

## 11. Risks, non-goals, and later work

### Risks and mitigations

- **Unstable Rust boundary:** solved by C ABI plus versioned serialized protocol; the cost is marshalling overhead and protocol maintenance. Generated references, round-trip tests, and additive compatibility rules manage drift.
- **Hook coverage drift:** every new user-visible operation or pipeline stage must add its hooks and update the generated catalog; PR checklist and tests enforce this.
- **Queue semantics confusion for authors:** the SDK provides typed helpers and examples; docs emphasize "read now, mutate later, confirm by event"; tests cover command completion.
- **UI breakage from misbehaving overlays:** clipping, hit-test isolation, and `/plugins` exclusion reduce accidental lockout, but a trusted plugin can still capture keys or draw over everything. `--disable-plugins` is the guaranteed escape.
- **Native crashes:** cannot be contained without moving execution out of process or into WASM, which conflicts with the "everything, trusted" requirement. Clearly documented; no false safety.
- **Platform coverage:** dynamic libraries and Cargo builds differ across Linux, macOS, Windows, and Termux. The installer records target and surfaces unsupported/mismatched builds; CI builds and loads the fixture on the main desktop targets where runners allow it.
- **Management during builds:** builds are long and inherit environment/network. Background jobs, atomic staging, and locks keep them out of the chat path; cancellation and startup cleanup prevent stale staging from being treated as installed.

### Non-goals for this design

- permission manifests, capability prompts, sandboxing, WASM isolation, static analysis, signatures, or a plugin store;
- hot reload, in-process unload, or live SDK upgrades;
- syncing plugin binaries, registry, or plugin data between devices;
- cross-platform automatic compilation of plugins during runtime;
- plugins modifying the host-only management plane or safety gates;
- exposing Rust private internals as a compatibility promise.

### Later additions that fit this design

- `tarpi plugin update`, `rebuild`, and `info`; a `tarpi plugin new` scaffold from the starter template.
- Versioned typed service-definition packages and richer dependency negotiation on top of the baseline named-service calls.
- Optional binary scene encoding for the frame path after profiling.
- A test-only or user-invoked plugin trace viewer built on the existing diagnostic ring.

## 12. Feature migration plans

Three existing subsystems move onto the plugin runtime in different ways:

- **Tool calling** keeps its provider wire protocols, tool-call state machine, and orchestration in core, but its hard-coded tool catalog and executor become a provider registry. The existing built-in tools move to the `tarpi-tool-call` plugin repository. A plugin-free base has the tool-call plumbing but no tools; installing `tarpi-tool-call` restores all existing tools, and any plugin can add tools or intercept/replace the ones it provides.
- **Local embeddings** become provider plugins. Base tarpi keeps the existing embedding system intact but exposes only `Api` as a backend. Separate `tract` and `onnx` runtime plugins restore those LocalOnnx runtimes; because `Api` is to be the only built-in option, the existing `LocalM2v` backend must also move out to its own optional plugin.
- **Git sync** becomes a sync-provider plugin. tarpi keeps a stable sync contract, shared engine, and the built-in `server` provider backing `tarpi serve` / `connect`; the Git transport, auth, remote-tree state, and `git` provider move to a plugin. Other plugins can also implement a provider or hook into sync rounds.

### 12.0 First-party migration repositories

Each migration is developed, versioned, and released in its own Git repository under `~/Dev/projects/`, not inside the tarpi checkout and not as workspace members. The repositories are created on GitHub with the `gh` CLI when their phase starts (Phase 6, 7, or 8), then cloned to the exact working paths below.

| Migration | Local working copy | GitHub repo (created with `gh`) | Working plugin id | What it registers |
| --- | --- | --- | --- | --- |
| Tool call system | `~/Dev/projects/tarpi-tool-call` | `qxb3/tarpi-tool-call` | `dev.qxb3.tarpi-tool-call` | Every legacy model tool (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`) |
| Tract embedding runtime | `~/Dev/projects/tarpi-tract-embed` | `qxb3/tarpi-tract-embed` | `dev.qxb3.tarpi-tract-embed` | Embedding provider `local_onnx` / runtime `tract` |
| ONNX Runtime embedding | `~/Dev/projects/tarpi-onnx-embed` | `qxb3/tarpi-onnx-embed` | `dev.qxb3.tarpi-onnx-embed` | Embedding provider `local_onnx` / runtime `ort` |
| Git sync | `~/Dev/projects/tarpi-git-sync` | `qxb3/tarpi-git-sync` | `dev.qxb3.tarpi-git-sync` | Sync provider id `git` |
| LocalM2v embedding | `~/Dev/projects/tarpi-m2v-embed` | `qxb3/tarpi-m2v-embed` | `dev.qxb3.tarpi-m2v-embed` | Embedding provider `local_m2v` |

The tool-call, tract, ONNX, and M2v paths are fixed by the requirement. **One name is still inferred:** no sync repository path was listed, so the plan uses `~/Dev/projects/tarpi-git-sync`; confirm or rename it before running that `gh repo create` command. Working plugin ids follow the `dev.qxb3.tarpi-*` namespace and may be adjusted once before first release; repo paths and names above are fixed for this plan.

Repository setup, run once per repository at the start of its phase:

```sh
cd "$HOME/Dev/projects"
gh auth status
gh repo create qxb3/tarpi-tool-call   --public --clone --description "tarpi model tool-call plugin"
gh repo create qxb3/tarpi-tract-embed --public --clone --description "tarpi LocalOnnx embedding runtime: tract"
gh repo create qxb3/tarpi-onnx-embed  --public --clone --description "tarpi LocalOnnx embedding runtime: ONNX Runtime"
gh repo create qxb3/tarpi-m2v-embed   --public --clone --description "tarpi LocalM2v embedding provider plugin"
# after confirming the inferred sync name:
gh repo create qxb3/tarpi-git-sync    --public --clone --description "tarpi Git sync provider plugin"
```

- `--public` matches the public tarpi project; use `--private` consistently if a plugin is meant to stay private, and make sure `gh`/Git auth works for `tarpi plugin add`.
- After cloning, each repository gets its own `Cargo.toml` (`crate-type = ["cdylib"]`), `Cargo.lock`, `tarpi-plugin.toml`, `src/`, tests/fixtures, README, and `AGENTS.md` pointing at tarpi's `docs/plugins/AGENTS.md` at the pinned SDK tag.
- Pin the SDK as a Git dependency on a `plugin-sdk-v*` tag (or an exact commit before tags exist); do not commit a `path = "../tarpi/..."` dependency. For local SDK iteration, use a Cargo patch/config override that stays untracked.
- Develop/install from the local clone with `tarpi plugin add file://$HOME/Dev/projects/<repo>` after committing; install the published form with `tarpi plugin add https://github.com/qxb3/<repo>`. Never develop by copying migration code into tarpi core.
- The tarpi repository keeps only the host contracts, shared core engines, docs, and migration glue; it does not vendor these plugin repositories. Migration checklists below name the repo each task belongs to.

### 12.1 Tool call system

#### Target and policy

Core keeps everything that is part of model/provider compatibility and the generation state machine:

- `ToolCall`, `ThinkingBlock`, provider wire parsing/encoding (`openai_tools`, `anthropic_tools`, `gemini_tools`, streamed/merged call parsing), synthetic ids, thought signatures, argument helpers, and request-field protection stay in core;
- turn ownership, the round cap, the final no-tools request, batch ordering, result truncation, tool-result chat rows, commit-only-final-prose behavior, `/tools`, `tools.hidden`, `tools.max_rounds`, `tools.max_result_chars`, and the tool trace renderer stay in core;
- the eight legacy tools (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`) are **not** registered by core production code. They are implemented as plugin tools in `~/Dev/projects/tarpi-tool-call` through the same provider interface any plugin uses, and are restored by enabling that plugin. Core's only tool providers are test fixtures.

Without `tarpi-tool-call` (or with `--disable-plugins`), model tool calling still works structurally: a backend may return tool calls, but the registry has no definitions to offer and a call naming an unregistered tool becomes a normal error tool result. With the plugin installed, existing users see the same tool set and behavior as before.

#### Current coupling to remove

Today `src/tools.rs` is both the protocol module and the whole catalog: `specs()` returns the fixed list, `execute()` is a name match over built-ins, and `ask` is special-cased by name in `App::continue_tool_calls`. `execute_tool_batch` builds a `ToolContext` from cloned user/character/history/lorebooks and runs synchronous calls in `spawn_blocking` on the `Tool` lane. `PendingAsk` holds the paused call and the remaining calls. `app/generation.rs` also calls `tools::specs()` directly for schema budgeting and request definitions.

These are split into:

- `tool_wire` (or the wire half of `tools.rs`): provider formats, `ToolCall`, parsing helpers, and request definitions for call/tool messages. No app or store dependencies.
- `tool_registry`: tool descriptors, providers, name resolution, definition assembly for a generation, and hooks.
- `tool_runner`: invocation state machine, async/worker execution, interaction pausing/resuming, result capping, error mapping, and cancellation.
- `tarpi-tool-call` repository (not core): the existing eight tools implemented behind the provider interface, shared helpers for dice/tarot/search/card queries, plugin id/manifest, and their tests.

#### Tool provider interface

A provider registers once and supplies:

- stable tool name, description, JSON-Schema parameters, and optional metadata for `/` help/inspection;
- an origin (`plugin { id }`; host-test origins only in test builds), used for diagnostics and conflict reporting, and capability flags including whether the tool may request interactive input;
- a handler with the shape `start(invocation) -> ToolStep`, where `ToolStep` is `Done(ToolResult)` or `Input(ToolInputRequest)`;
- `resume(invocation_token, answer) -> ToolStep` when the tool can ask for interactive input;
- an optional `cancel(invocation_token)` / drop path for cleanup.

Plugin tools execute through worker ops, never on the UI thread:

- The host starts `tool.start` on the `Tool` lane with a serialized invocation: call id/name, validated arguments, the round and remaining budget, `max_result_chars`, and the same read-only context the legacy tools receive today (character/card fields, chat history snapshot, active/card lorebooks, user name, current time, config subset relevant to tools). The worker op has no stateful host API, no UI access, and may run concurrently with other calls.
- `Done` returns content text/JSON and an error flag. `Input` returns a host-rendered question (`title`, `question`, `choices`, `allow_custom`) and pauses that call. The host answers through the normal in-chat prompt and invokes `tool.resume`; the tool state is kept by the plugin, keyed by an opaque token and call id.
- If the plugin needs to change tarpi state as part of a tool (for example insert a message or suggest a command), it does so in the UI-thread `tool.call.after` hook via queued host commands. Worker ops do not touch app state directly.
- Tool results are still capped and converted into `tool` role rows by core. The runner keeps result order, stops a batch at an interactive call, and preserves remaining calls for after the answer.

Because providers declare whether they may request input, the runner can keep today's batching: consecutive non-interactive calls run as a batch, the first input-capable call runs by itself, and the runner pauses only if it actually returns `Input`; calls after it stay in `remaining`. A tool flagged as input-capable that returns `Done` simply lets the runner continue.

`ask` is converted first to the generic interactive path. `PendingAsk` becomes `PendingToolInput` holding the call, input request, plugin invocation token, and remaining calls. The existing ask UI, keys, mouse handling, custom-answer field, and cancel behavior are reused; only the parsing and resume plumbing become generic. The `tarpi-tool-call` plugin's `ask` and every other plugin's interactive tools then follow the same path.

#### Hooks and registration

The tool hooks from section 3 are the integration points:

- `tool.definitions` runs after the registry collects the definitions of active plugin tools (including `tarpi-tool-call`) for a request; plugins can add/remove/replace definitions, rewrite schemas/descriptions, or hide a tool for that request. A tool is removed for a request by returning a definition list without it, not by unregistering it globally.
- `tool.call.before` can rewrite arguments, replace the target handler, or reject a call before dispatch; the rejection becomes a model-visible error tool result unless the hook supplies replacement content.
- `tool.call.after` and `tool.result` observe/rewrite the result content and error flag before it is recorded and capped. The host applies its hard limit after final transforms.
- Provider names registered by plugins must be unique. Registering a tool whose name is already registered fails that plugin's registration with a visible error; overriding another plugin's tool is done intentionally through `tool.definitions` / `tool.call.before`, so a later-loaded plugin cannot accidentally shadow a tool.

If no definitions remain after hooks, core omits tool definitions and normal prose generation proceeds. `/tools` and the status output say that no tools are currently available. In a plugin-free base or with `--disable-plugins`, the registry has no production tool providers: the legacy tools appear only when `tarpi-tool-call` is enabled.

#### Migration steps and acceptance

1. **T1, core registry and runner (tarpi repo):** split wire types from catalog/execution; implement descriptors, registry, runner, worker op start/resume/cancel, generic `PendingToolInput`, tool hooks, and test-only providers. Verify request definitions and tool results against the old implementation across OpenAI, Anthropic, and Gemini using test providers. No production built-in tools remain in core.
2. **T2, tool plugin repository (start of Phase 6):** create `~/Dev/projects/tarpi-tool-call` and `qxb3/tarpi-tool-call` with `gh` per section 12.0; scaffold manifest, Cargo, SDK pin, `AGENTS.md`, and README. Port all eight legacy tools and their tests from tarpi into the plugin through the provider/worker-op interface, including the `ask` interactive state machine and context snapshot fixtures. Install locally with `tarpi plugin add file://$HOME/Dev/projects/tarpi-tool-call` and prove the tool set, definitions, results, and traces match the old core behavior across all provider formats.
3. **T3, interaction and edge cases:** add a fixture plugin with normal/interactive/error/large/panicking tools plus slow/concurrent calls; verify UI responsiveness, result ordering, round cap, stop/cancel, answers after cancel, quarantine, duplicate registration, removed/disabled tool in an in-flight turn, plugin-free no-tools behavior, and `--disable-plugins` no-tools behavior.
4. **T4, docs and publishing:** push the plugin repo, tag its plugin release, document install/add commands and the no-plugin/enable/disable matrix, update the tool-provider cookbook and `MIGRATIONS.md` section 12.1. The tarpi repository contains no copy of the tool implementations.

No chat-file, config, or database migration is needed. Tool calls/results are turn-local today, and all config keys and `/tools` behavior stay the same. The visible product changes are: a plugin-free base offers no model tools; installing `tarpi-tool-call` restores the legacy set; generic interactive prompts now serve plugin tools; and plugin tools appear in model definitions.

### 12.2 Tract and ONNX embedding runtimes

#### Target and plugin split

Base tarpi keeps the complete embedding system: `embeddings.yaml`, connections, Lorebooks and Vector memory scope selectors, prefixes, input types, timeouts, vector caches, batch chunking, score handling, keyword/word fallback, the `/embedding` manager, and sync rules. What changes is where backend implementations come from:

| Installed/active plugins | Available in a new connection |
| --- | --- |
| none | `Api` only |
| `tarpi-tract-embed` (`dev.qxb3.tarpi-tract-embed`) | `Api`, `LocalOnnx` with runtime `Tract` |
| `tarpi-onnx-embed` (`dev.qxb3.tarpi-onnx-embed`) | `Api`, `LocalOnnx` with runtime `ONNX Runtime` |
| both ONNX runtime plugins | `Api`, `LocalOnnx` with both runtime choices |
| `tarpi-m2v-embed` (`dev.qxb3.tarpi-m2v-embed`) | adds `LocalM2v` |

The two ONNX runtimes are **separate plugins with separate ids, artifacts, versions, enable flags, and repositories**: `~/Dev/projects/tarpi-tract-embed` (`qxb3/tarpi-tract-embed`) and `~/Dev/projects/tarpi-onnx-embed` (`qxb3/tarpi-onnx-embed`), created with `gh` as described in section 12.0. They share the one `LocalOnnx` connection kind because the existing YAML stores `kind: local_onnx` plus `runtime: tract|ort`; each plugin contributes one runtime implementation to that kind. Loading both populates both runtime choices, exactly restoring today's `tract-onnx` build. Loading one offers only that runtime for new/edited connections.

`LocalM2v` is the third hardcoded backend. Because `Api` is to be the only built-in option, it cannot remain in the base binary. It is extracted to its own plugin repository, `~/Dev/projects/tarpi-m2v-embed` (`qxb3/tarpi-m2v-embed`), not into either ONNX runtime plugin. With no embedding plugins at all, `Api` is the only built-in option; adding the m2v plugin adds LocalM2v again.

Existing saved connections are not removed or rewritten. A saved `local_onnx` or `local_m2v` connection without its plugin remains in the file and UI, is reported unavailable with the missing runtime/provider named, and falls back to keyword/word matching just like a failed connection does today. Adding the plugin and restarting makes it usable again without editing or recreating the connection. The stored runtime is never silently changed; if `ort` is stored and only the tract plugin is active, the connection stays unavailable until the ONNX Runtime plugin is installed or the user explicitly edits it to Tract. With no runtime plugins, LocalOnnx is absent from the new-connection picker, matching today's no-feature build.

#### Current coupling to remove

- `ConnectionKind` hardcodes `Api`, `LocalM2v`, and `LocalOnnx`; `OnnxRuntime::supported`, `gpu_supported`, and `Default` consult Cargo features.
- `embeddings.rs` has `LocalHandle::{M2v, Onnx}` with cfg-gated branches, `resolve_local_handle`, and `validate_onnx_model` calling `localm2v`/`onnxembed` directly.
- `onnxembed.rs` contains tokenizer/model/pooling logic plus both runtime implementations behind `cfg(feature = "tract" | "onnx")`; `localm2v.rs` is the second local runtime.
- `embedtui.rs` uses `KINDS`, `onnx_available()`, and feature-gated rows/descriptions; `onnxembed::ensure_android_vulkan_loader()` is called from `main.rs`.
- Cargo features `tract`/`onnx`, optional dependencies, CI feature matrices, `install.sh` variants, `release.sh` assets/packages, and the eight AUR source/binary packages exist only to compile these backends into tarpi.

All of these backend-specific branches move behind a host provider SPI; the remaining embedding engine no longer knows about tract, ONNX Runtime, Tokenizers, Model2Vec, or Cargo features.

#### Embedding provider SPI and worker ops

Host core owns:

- the built-in `Api` provider (HTTP endpoint, model, API key, prefixes, input types, timeouts, errors, cache keys);
- connection/scope config and YAML schema, kind availability, provider-neutral connection validation, the `/embedding` manager shell, and cache/fallback logic;
- a registry of embedding providers, keyed by `(kind, runtime_variant)` where relevant, collected from active plugins plus built-in Api.

A provider descriptor declares:

- kind and variant (`local_onnx` + `tract`, `local_onnx` + `ort`, `local_m2v` with no variant), display label, UI field schema/field values, and whether a compute device choice applies;
- its capabilities (`cpu`, `gpu`, supported devices per target) and a stable provider identity (plugin id, plugin version, implementation fingerprint);
- worker operations: `validate` (metadata only: dimensions/model size or error), `resolve` (canonical model identity/version for caching, or load-on-demand), and `embed` (one batch of final texts with connection fields and role context, returning vectors plus dimension and model identity).

Provider registration for an already-claimed `(kind, variant)` is rejected with a visible error, so the tract and ONNX Runtime plugins cannot both claim `local_onnx/tract`. Providers for the known kinds use the host's canonical field layout so `embeddings.yaml` does not change:

```yaml
# Fields shown for a LocalOnnx connection; other kinds keep their existing fields.
kind: local_onnx          # local_onnx / local_m2v / api
model_path: ~/models/...  # local to this device, never synced
runtime: tract            # tract or ort; synced as today
onnx_device: cpu          # local to this device, never synced
```

Additional plugin-provided kinds may use the declarative field schema; the initial migration only needs the three existing shapes.

Execution rules:

- All local-model validation, model loading, tokenization, inference, and pooling run in provider worker ops on a dedicated embedding compute lane, never on the UI thread or an async runtime thread. The current kinds move from `spawn_blocking` calls into plugins without putting heavy work in UI callbacks.
- A plugin owns its loaded-model cache (keyed by canonical path, file stamps, device, runtime) and synchronization. Provider worker ops may be invoked concurrently by lorebook and memory jobs, so handlers must be thread-safe. The host adds provider identity/version and the provider-returned model identity to its embedding cache scope, so enabling a different plugin build or replacing a model file cannot reuse stale vectors.
- Deactivation calls the plugin's deactivate path; in-flight worker ops may finish but their results are discarded when the provider is no longer active, and the plugin must remain memory-safe until they return. Reactivation reloads models on demand.
- The host still applies prefixes, input types, query/document role handling, chunking, score thresholds, fallback, and result caps. Plugins receive final texts/roles and return vectors; they do not decide lore matching or memory behavior.

#### `/embedding` behavior after migration

- New connection kind picker is built from active providers: base shows only Api. Installing the tract plugin and restarting adds LocalOnnx; the tract runtime is its only runtime choice. Installing the ONNX Runtime plugin adds that runtime choice. With both, the existing LocalOnnx connection form shows both under Runtime exactly like today's `tract-onnx` build. The m2v plugin adds LocalM2v.
- Runtime options for LocalOnnx come from loaded runtime providers, not `cfg!(feature = ...)`; GPU availability comes from the provider's capabilities, not `ort_webgpu`/feature checks. Default runtime for a new LocalOnnx connection is the first available runtime (Tract when both are available, preserving today's preference); saved connections keep their stored runtime.
- Existing saved local connections appear with an unavailable status that names the missing provider/runtime (and is not silently deleted). The kind picker hides unavailable kinds; the connection editor still lets the user view/preserve fields and switch to an available runtime/provider when one exists. Error/probe messages no longer mention rebuilding with `--features`; they say which provider/runtime is not loaded and point to plugin installation docs.
- Disabling a loaded runtime plugin at runtime immediately removes its provider from availability; scopes using it stop resolving and fall back on the next embedding job. Re-enabling (when the plugin was loaded at startup) restores it. Adding a new runtime plugin still follows the global rule: it becomes available on the next run.
- With `--disable-plugins`, only Api is available. Keyword/word matching keeps working; saved local connections stay unavailable.

#### Extracting the implementations

- Split `onnxembed.rs` into shared ONNX model/tokenizer/pooling logic plus tract-specific and ort-specific inference modules, then move them into `~/Dev/projects/tarpi-tract-embed` and `~/Dev/projects/tarpi-onnx-embed` respectively (each an independent repo created with `gh`; see section 12.0). Each plugin compiles its own runtime dependency and exports only its provider. The tract plugin takes `tract-onnx`, `tract-linalg`, the `tarpi-tract-wgpu` fork, Tokenizers, and the Android/Termux Vulkan setup currently in `main.rs`/`onnxembed.rs`. The ONNX Runtime plugin takes `ort`, Tokenizers, and `ndarray`, with the existing CPU/WebGPU/CoreML behavior and dynamic-library loading. `localm2v.rs` moves into `~/Dev/projects/tarpi-m2v-embed`.
- Plugin-owned supporting libraries are kept beside the plugin artifact in its versioned store directory and included in install checksums. The host passes the plugin's install directory in `init`; `tarpi-onnx-embed` locates its bundled `onnxruntime` / Dawn libraries there (or falls back to system libraries) and reports a clear load error if missing. The tract and m2v plugins are self-contained cdylibs.
- Each plugin owns its platform notes and build requirements: ONNX Runtime shared libraries on desktop/Termux, tract's pure-Rust/Vulkan path, and model files supplied by the user. Tarpi never downloads models; plugin installation still builds from the plugin's Git repository like any other plugin.
- The plugin repositories include parity fixtures: for a tiny ONNX model and an m2v model, compare old and plugin vectors within numerical tolerance on CPU, and run GPU smoke tests where available. They also test missing/corrupt models, device/runtime metadata, concurrent embed calls, validation dimensions/size, and fallback errors. Core parity tests consume built artifacts from these repositories without vendoring their source.

#### Release, installer, and compatibility migration

1. **Stage E1, SPI in core:** add the provider registry, worker ops, embed lane, dynamic kind/runtime availability, and mount the legacy implementations behind the new SPI for parity testing. The user-facing default does not change until plugins exist, except for internal refactoring.
2. **Stage E2, plugins and parity (start of Phase 7):** create `tarpi-tract-embed`, `tarpi-onnx-embed`, and `tarpi-m2v-embed` with `gh` in `~/Dev/projects` per section 12.0; scaffold/pin each SDK, port the implementations, and release/validate them against legacy outputs on supported targets. Docs list repo URLs, plugin ids, exact add commands, and the old-variant mapping.
3. **Stage E3, cut over:** new tarpi builds expose only Api in a plugin-free run. Release notes map old installs to plugins:

   | Old build / connection | New action |
   | --- | --- |
   | default, with `LocalM2v` connections | add the m2v plugin |
   | `-tract`, or LocalOnnx with runtime Tract | add the tract plugin |
   | `-onnx`, or LocalOnnx with runtime ONNX Runtime | add the ONNX Runtime plugin |
   | `-tract-onnx`, or both runtime values in use | add both runtime plugins |
   | `Api` connections | nothing; unchanged |

4. **Stage E4, remove legacy:** after the plugin release is established, delete `onnxembed.rs`/`localm2v.rs` and their dependencies from core, remove Cargo features `tract`/`onnx`, delete the feature matrix from CI, collapse `release.sh` to one tarpi binary, simplify `install.sh` (drop `--variant`), and collapse the eight AUR packages to the single package. Update `README.md`, `docs/REFERENCE.md`, install docs, and the plugin migration page to stop describing build variants and to document adding runtime plugins.

No `embeddings.yaml` migration is needed: existing files load with their kinds, runtime values, paths, and device choices unchanged, and sync continues to share connections/runtime while keeping model paths and device choices local. Adding or removing plugins changes availability only. Cache identity includes provider identity/version, so a plugin-backed run never reuses vectors from a different implementation.

Acceptance for the migration:

- plugin-free run shows only Api for new connections, while existing LocalOnnx/LocalM2v entries remain readable and fall back cleanly;
- tract-only and onnx-only runs each show only their runtime option; both together show both in one LocalOnnx form;
- adding a plugin while tarpi runs follows the normal "next run" rule; disable/enable of a loaded plugin changes availability and fallback immediately;
- old and new vectors match within tolerance for fixture models; GPU paths and missing-library errors are surfaced through `/embedding`;
- the base binary no longer compiles or ships tract/ONNX/Model2Vec runtime code, and the release/install/AUR surface has a single non-variant tarpi package.

### 12.3 Git sync, the sync provider contract, and serve

#### Target and ownership split

`tarpi serve` stays in tarpi. Its protocol (`PROTO = 3`), auth/encryption/trust options, manifest/get/put/delete handlers, conflict behavior, built-in scope offer, file cleaning, and startup flow remain host-owned. It needs no plugin and must keep working under `--disable-plugins`; plugin-defined sync categories (below) are an additive, optionally negotiated extension, so a plugin-free server and older peers keep the existing wire behavior.

Git sync moves to a first-party plugin repository at `~/Dev/projects/tarpi-git-sync` (`qxb3/tarpi-git-sync`, working plugin id `dev.qxb3.tarpi-git-sync`; inferred repo path because no sync path was supplied, see section 12.0) that registers a **sync provider** with provider id `git`. The host keeps a provider-neutral **sync contract and engine** that both that plugin and the built-in server path use. Other plugins can implement the same providers or tap into sync rounds through hooks and host calls.

```text
tarpi core
  sync contract (protocol/SDK types + host SyncEngine)
    ├─ provider "server"  (built in, wraps existing connect/server protocol)
    └─ provider "git"     (plugin ~/Dev/projects/tarpi-git-sync; Git CLI, auth, remote tree, .item-settings)
  serve                  (built in; built-in scope unchanged, optional plugin categories additive)
  connect --use <id>     (host chooses a provider; server stays built in)

other plugins
  sync.provider registration (any provider id)
  sync.* worker hooks (observe/guard rounds, plans, transfers, conflicts, errors)
  host sync calls (providers/status/trigger)
```

The host engine owns everything that must behave identically for every provider:

- the fixed built-in scope categories (`chat`, `api`, `formatting`, `system`, `config`, `preset`, `command_hist`) plus registered namespaced plugin categories, path validation (scope inclusion, traversal/temp/conflict-name rules, category ownership), and `Entry`/manifest semantics;
- local scanning, hashing, content caches, debounce, periodic scheduling, pull/push/both modes, lock/single-flight behavior, cancellation, retries after conflicts, startup/status reporting, and closing;
- base/last-agreed state logic, three-way planning (`mirror::plan`), delete/change conflict policy, conflict copy creation, atomic writes, API-key cleaning, embeddings/API merge rules, and local model-path/device preservation;
- how a round result advances base state: only after the provider confirms a committed/re-headed state; a failed or partial round re-heads and re-plans instead of guessing;
- provider-neutral CLI/session integration, hooks, and diagnostics.

A provider plugin owns transport and its provider-specific state only:

- configuration parsing/validation for its own `sync.<id>` section (for Git: remote, branch, path prefix, auth mode, token env var, interval, clean-api-keys setting, etc.);
- auth and remote access (for Git: SSH/HTTPS/helper/token handling, child processes/timeouts, clone/fetch/commit/push, remote tree/blob cache, non-fast-forward detection, `.item-settings` scope file);
- translating the host's generic requests into remote operations and returning manifests, blobs, revisions, and outcomes.

Providers never write local data files directly, never apply API-key cleaning or conflict policy themselves, and never decide which local paths are in scope. The host re-validates every remote path/entry returned by a provider against the built-in and registered-category scope and path rules.

#### Provider worker operations

Sync providers implement worker ops in the plugin, not UI callbacks. They run on a dedicated `sync` worker lane, receive serialized requests with no stateful host access, may run concurrently across providers, and must be internally thread-safe. The host engine serializes calls within one provider session. The protocol types live in `tarpi-plugin-protocol` (or a sync submodule re-exported by the SDK).

```text
sync.provider.prepare(config, paths)
  -> PreparedProvider {
       workspace_key,        # stable, opaque; used for `connect --use <id>` copies
       warnings,             # non-fatal config/auth notes
       writable_scope, ...   # optional hints; host still resolves capabilities
     }

sync.provider.open(prepared_session, [scope_hint], purpose)
  -> Session {
       session_token,        # opaque provider handle for subsequent calls
       capabilities: { set_scope, status, pull, push },
       interval_secs?,       # scheduling hint (Git: sync.git.interval_secs)
       clean_api_keys?,      # policy hint; host owns and defaults to true
     }

sync.provider.head(session)
  -> RemoteHead {
       revision,             # opaque token identifying this remote state
       entries: [ { path, size, mtime, hash } ],
       unreadable: [paths],  # present remotely but unreadable: never treated as deleted
       scope?: [ScopeItem],  # provider-negotiated scope (Git: .item-settings; server: offer)
     }

sync.provider.fetch(session, revision, [paths])
  -> [ { path, bytes, mtime } ]

sync.provider.commit(session, expected_revision, [puts], [deletes])
  -> Committed { revision? } | Conflict { revision? } | Failed { retryable, message }

sync.provider.set_scope(session, [ScopeItem])    # optional, if capability set_scope
sync.provider.status(session) -> ProviderStatus # optional text/details for --status
sync.provider.close(session)                    # optional cleanup
```

Contract rules:

- `prepare` is cheap and performs no network I/O or authentication; it validates configuration shape and returns the stable `workspace_key`. For Git it reproduces today's `remote/git-<hash>` identity and `connect --use git` copy location so existing workspaces are not orphaned. The host accepts only a safe workspace key/relative path component from a provider and resolves the actual location under its local config root; a provider cannot point a workspace outside that root.
- `head` is the only way remote state enters the engine. `revision` is opaque to the host. A provider must return every readable scoped entry and list unreadable ones so the engine never treats an unreadable remote file as deleted.
- `fetch` returns bytes only for requested paths; the engine cleans/merges and writes local files itself, using the existing conflict-copy and merge rules.
- `commit` applies a batch of puts/deletes against the revision observed by the engine. If the remote moved, it returns `Conflict` (Git: non-fast-forward/rebase required; server: re-fetch needed); the engine then re-heads, re-plans, and retries within round limits. Providers may report a failure after partial application (the server provider's per-file puts/deletes can do this); the engine always re-heads after a non-clean result and never advances base from the attempted plan. A Git commit/push is atomic from the engine's point of view.
- Scope is negotiated, not assumed: `head.scope` (or a scope returned by open) is used when present; otherwise the host uses the provider's configured/static scope. `set_scope` lets a provider update a remotely stored scope (Git writes `.item-settings`); providers without the capability reject it. Built-in names keep their host-owned rules so `serve` and every provider agree on core data; namespaced plugin categories extend the set as described next.
- Provider failure, unsupported capability, invalid entry, timeout, authentication failure, or protocol violation fails the round with the local files and base unchanged. A plugin panic quarantines the plugin; the engine closes that session and reports it. Existing server sessions are unaffected.

**Plugin-defined sync categories.** To keep "everything" true for sync, plugins are not limited to syncing core tarpi data. A plugin may register categories through the same sync worker contract:

- A category has a full item name `x.<plugin-id>.<category>`, a label, and an owned root under that plugin's data directory (`plugins/data/<plugin-id>/sync/<category>/`). The reserved category name `settings` claims the host-managed settings file for that plugin instead of a subdirectory, which is the one supported way to sync declared plugin settings. The host computes and validates roots; a category cannot claim core data paths or another plugin's directory.
- It may declare worker ops for cleaning (`clean(bytes) -> bytes`) and merging (`merge(local, remote, base, clean) -> bytes`); without them the host applies generic three-way planning and conflict-copy behavior with no core-specific cleaning. Host planning, conflict copies, atomic writes, scope, and base state still apply.
- Categories are advertised in scope negotiation. The built-in server advertises only core categories unless a serving tarpi process has the same category plugin loaded; it then adds optional `extra_items` to its scope/offer messages (additive fields ignored by older peers). Clients only sync an extension category when both sides know it. Git's `.item-settings` may list extension names: the Git plugin preserves unknown `x.*` names, and a client without that category ignores the category with a warning while still syncing built-ins; malformed or unknown non-namespaced names remain errors.
- `--disable-plugins` removes plugin categories: they are not offered, not synced, and ignored if present in a remote list. Their synced files under the plugin data directory remain on disk, and plugin settings otherwise stay local unless the plugin registered a category for them.

**Provider failure/timeout rules apply to all worker ops** (provider, category clean/merge, hooks): each call has a host deadline and cooperative cancellation token as specified in section 3.2. A timed-out provider call aborts the round without advancing base; repeated abandonment or hung workers mark the provider unavailable/quarantine the plugin instead of consuming the sync lane.

The built-in `server` provider is an internal implementation of the same interface, backed by the existing connect RPC, manifest/auth/encryption logic, and server protocol. `serve` itself does not depend on plugins or on provider registration. Migrating the server client path onto the shared engine is staged after parity tests; existing messages and built-in behavior stay wire-compatible, with only the optional `extra_items` extension allowed when a category plugin is loaded on the serving side.

#### Sync hooks and host calls for all plugins

The host engine exposes sync as a contract other plugins can use without implementing a storage provider:

- **Worker hooks:** `sync.session.before/after`, `sync.round.before/after`, `sync.plan` (observe or veto/remove planned actions; cannot invent paths or alter bytes), `sync.pull.before/after`, `sync.push.before/after`, `sync.delete.before/after`, `sync.conflict`, `sync.scope.changed`, `sync.error`. They run on the sync worker lane with a read-only context and may return `Pass`, `Cancel(reason)`, or `Drop(action)` where applicable. They cannot touch app state or UI; UI observation goes through events posted to the UI thread. File bytes, cleaning, merge rules, scope, and base state are not transformable through sync hooks, so provider parity and conflict safety do not depend on hook behavior.
- **Host API from UI callbacks:** `sync.providers()` (loaded providers with capabilities), `sync.status(provider?)` (host summary plus provider status), `sync.scope(provider)`, `sync.trigger(provider, mode)` (queue once/pull/push for a configured provider; returns a request id, completion/failure arrives as an event). Triggers go through the same engine, lock, configuration, and scheduler rules as built-in sessions.
- **Notification bus:** session/round start, plan, action completion, conflict, and error events are published for UI plugins and status displays. A plugin can therefore show sync state, trigger a round, or block a path from this device without implementing transport.

Provider registration is provider-id-unique. `server` is reserved for the built-in provider; registering it from a plugin fails. `git` is the id claimed by the first-party Git provider plugin; if another active plugin already owns that id, registration fails visibly rather than replacing it.

#### Configuration, CLI, and session behavior

Existing configuration keeps working:

```yaml
sync:
  use: git          # server (default) or any loaded provider id; server stays built in
  server: ...       # host-owned, unchanged
  git:              # opaque provider section for provider "git"; preserved if plugin absent
    remote: ...
    branch: main
    path: ...
    auth: auto
    token_env: ...
    clean_api_keys: true
    interval_secs: 60
```

- The core config parser keeps `sync.server` and the global `use` selector, but stores other `sync.<id>` sections as raw YAML mappings and preserves them verbatim without validating provider keys. Provider defaults and validation move into the plugin. The list shorthand (`sync: [chat, api, ...]`) remains the server/serve form.
- Existing `sync.git` files need no rewrite. Unknown keys in provider sections survive config reads/writes, and plugin absence never deletes the section.
- `sync.use: server` is the default and works with no plugins. A selected provider id that is not loaded produces an actionable error when sync is actually requested (`tarpi connect`, `tarpi sync`, or the `tarpi git-sync` compatibility command); an ordinary chat session with a configured secondary Git provider that is not loaded skips it with a visible one-line warning instead of failing the chat. There is no silent fallback from an explicitly selected `git` to `server`.
- Core gains a generic CLI: `tarpi sync [--provider <id>] [--once|--pull|--push|--status|--set-items <items>]`. The existing `tarpi git-sync ...` command remains as a compatibility front end that selects provider `git`; the flags are host engine operations, not Git-specific code. `tarpi connect --use <id>` accepts `server` or any loaded provider id (including the existing `git`). Provider ids that are not `server` are resolved against plugins; the core no longer hardcodes `server | git` validation.
- `--status` combines host engine state (provider, mode, scope, last round, errors) with the provider's optional `status` details. Git status text such as remote/branch/last commit comes from the plugin; core no longer prints Git-specific fields.
- Background sessions: the engine starts the provider selected by `sync.use` and, as today, can run configured secondary providers alongside a `connect` session (for example server connect plus background Git sync) when their plugins are loaded. Scheduling uses the provider's interval hint and existing debounce/round behavior. A disabled or missing provider's sessions stop/skip; other providers continue.
- `connect --use git` keeps its isolated copy and seeding semantics. Its workspace location comes from the provider's stable `workspace_key`; the Git plugin reproduces today's `remote/git-<hash>` paths, adopts existing `remote/git*` caches/base state, and does not re-clone or reset last-agreed state just because sync moved into a plugin. Existing Git state files stay readable (or are migrated once under a lock, leaving a backup).

#### Migration steps and acceptance

1. **S1, host sync core and contract:** extract provider-neutral scan/plan/clean/merge/conflict/session pieces from `gitsync.rs` and `mirror.rs` into `tarpi-sync-core`; add contract wire types and SDK traits; keep server and Git behavior unchanged while both consume the shared primitives. Add golden fixtures for plan/conflict/cleaning and config round-trips. `serve` still uses the same scope/manifest/clean helpers and protocol.
2. **S2, Git plugin (start of Phase 8):** create `~/Dev/projects/tarpi-git-sync` and `qxb3/tarpi-git-sync` with `gh` per section 12.0; scaffold/pin the SDK. Move `GitClient`, Git CLI/timeout/auth/cache/remote-tree logic, `.item-settings`, scope reporting, `--status` details, and provider config parsing into that repository. Register provider `git` under the Git plugin id. Keep Git-specific state/workspace paths compatible. Add provider conformance tests in the plugin repo (manifest/fetch/commit/conflict/set_scope/close, offline/auth failure, non-fast-forward, unreadable entries, branch/path prefix, interrupted push, disabled state).
3. **S3, engine cutover and CLI:** start providers through the engine; add `tarpi sync`, compatibility `git-sync`, dynamic `connect --use`, config preservation, secondary-provider scheduling, status composition, category registration/negotiation, and hooks/host calls. Run server integration tests across `serve` and connect; add a fixture non-Git provider (local directory/HTTP stub) and a fixture plugin sync category to prove the contract is not Git-shaped, is selectable with `connect --use <id>`, and works with both server and Git providers without changing behavior for peers that do not know the category. Adapt the built-in server provider to the contract only after parity tests pass; built-in `serve` messages stay wire-compatible, with only the optional category extension.
4. **S4, docs and release:** remove Git transport code from the core crate, document plugin installation and the old-to-new CLI mapping, update `README.md`/`docs/REFERENCE.md` sync sections and `docs/plugins/SYNC_PROVIDERS.md`, and add migration notes. The plugin repository owns Git-specific docs and examples.

Acceptance:

- with no plugins, `serve`, `connect --use server`, and all server sync behavior work exactly as before, including under `--disable-plugins`;
- with the Git plugin enabled, existing `sync.git` configs, `sync.use: git`, `connect --use git`, `tarpi git-sync --status/--once/--pull/--push/--set-items`, background sync, conflict copies, cleaning, and status work without editing configuration or re-cloning existing caches;
- with the Git plugin disabled/absent, explicit Git requests fail with install/enable guidance and leave local data untouched; configured background Git sync is skipped without breaking chat or server sync;
- another provider plugin can register a different id, appear in `sync.providers()`, run rounds through the engine, be selected by `sync.use`, `connect --use <id>`, and `tarpi sync --provider <id>`, and use `set_scope` only if it declares that capability;
- sync worker hooks can observe/filter/cancel rounds and plans, `sync.trigger`/status calls work, and no hook can corrupt built-in scope rules, claim another plugin's category root, or bypass host cleaning/conflict/base rules; a registered category syncs only its owned plugin subtree;
- disabling/faulting the Git plugin stops its sessions and reports errors while server sessions and local files stay intact; re-enabling recovers on the next start/trigger.

## 13. Extensibility gap audit

This plan was re-audited against the "plugin can do everything" requirement. The gaps below were found and are fixed by the sections cited; they are not future work.

| Gap found | Why it limited plugins | Fix in this plan |
| --- | --- | --- |
| Hooks were placed at selected operations, with no guarantee every built-in action was invokable or replaceable | A plugin might find a feature it could render but not trigger, cancel, or replace; new built-ins could silently omit hooks | Universal operation registry in 3.2: every mutation is a named operation, has before/after hooks with pass/rewrite/cancel/short-circuit and result replacement, is queue-invokable, and is enforced by a coverage test and generated `reference/operations.md` |
| No durable plugin configuration or host-rendered settings | Plugins would hand-roll config files and UI and could not integrate with the settings experience | Plugin settings schema, namespaced storage, masking, validation, `/plugins` host-rendered form, and `settings.changed` in 3.6 |
| No way for a plugin to contribute persistent key actions | Only raw key hooks existed; a plugin's shortcut could not appear as an action, context, or overridable binding | Namespaced action registration, contexts, conflict resolution, override capture UI, and `action.before` in 3.6/phase 4 |
| No plugin CLI commands; sync migration needed a host command as a workaround | Non-chat tools and headless workflows were host-only | First-class CLI command providers with schema, help, args, headless host session/operations facade, output/exit codes, optional TUI launch, and `--disable-plugins` hiding in 3.6/phase 9 |
| Model backends were only reachable through interception hooks and synthetic delivery; custom protocols had no durable connection kind or `/api` support | A plugin could hack a reply but could not ship a real provider with settings, tests, model lists, and saved connections | Generation backend provider SPI, plugin connection kind/schema, probe/list/stream worker ops, dynamic `/api` fields, secret cleaning, and unavailable-when-disabled behavior in 3.3/phase 5 |
| Inter-plugin collaboration was limited to fire-and-forget events | Plugins could not offer request/response capabilities to each other through a stable call path | Named services with schema, discovery, async request ids, errors, and worker-op execution in 3.6 |
| Sync categories were fixed to core data, so plugins could not sync their own files and plugin settings stayed local | "Everything" stopped at sync boundaries | Namespaced sync category providers with owned plugin-data roots, optional clean/merge ops, negotiated support on `serve`/Git, and graceful ignoring by unaware peers in 12.3 |
| Worker ops had no deadline, abandonment, or backpressure contract | A hung plugin could wedge tool, embedding, sync, or service calls and leak threads | Host deadlines, cooperative cancellation, abandoned-invocation accounting, per-plugin/per-lane limits, timeout error paths, and quarantine in 3.2/4.2 |
| No SDK logging/diagnostics path for worker and UI code | Plugin failures would be opaque and raw printing would corrupt the TUI | Host log API, bounded per-plugin ring in `/plugins`, optional rotating log files/debug mode, and slow-callback diagnostics in 3.2 |
| Plugin artifacts assumed a single cdylib; sync/embedding plugins need provider state and some need shared libraries | ONNX Runtime/Dawn and provider resources could not ship cleanly; state placement was unclear | Declared `lib/` assets with checksums and install-dir handoff; settings/data under the plugin data directory; existing `remote/git*` state adoption; sync categories for plugin data |
| Plugin load order and dependencies were not defined beyond id order | Plugins with ordering needs (e.g. a service provider) had no deterministic startup order, while hard dependencies would needlessly block others | Optional soft `requires` ordering, ascending-id tie-break, and dynamic service discovery with graceful absence in 3.6/5.3 |
| Sync `serve` and Git behavior had to stay compatible while gaining extensibility | Adding plugin sync categories by changing/breaking the protocol would violate "serve stays in tarpi" | Built-in scope and protocol stay wire-compatible; plugin categories use optional negotiated fields, namespaced item names, and per-category ownership in 12.3 |

Not treated as gaps because they are deliberate boundaries of the trust model: plugin management (`/plugins`, plugin CLI, disable gates) is not hookable; hosted code is not unloaded or hot-reloaded; there is no permission/sandbox layer; `serve` itself remains core (though its optional category extension lets plugin data ride it); and raw native access outside the host API is unsupported but not prevented. Everything that is a tarpi action, surface, data domain, pipeline stage, provider family, or extension surface is covered by the contracts above.

## 14. Task checklist

Check these off in order. Each phase ends with its tests, docs, and acceptance checks; do not start the next phase until the current phase's boxes are checked.

### Phase 0: Contracts and fixtures

- [x] Write ADRs for native in-process trust, the C ABI/protocol boundary, no unload/hot reload, host-only management surfaces, and the plugin directory under the local XDG config root.
- [x] Create workspace crates `tarpi-plugin-protocol`, `tarpi-plugin`, and `tarpi-plugin-host`.
- [x] Define the manifest schema (`tarpi-plugin.toml`), including optional `crate`, `assets`, and soft `requires`.
- [x] Define ABI 1: exported symbol, descriptor, `create`/`dispatch`/`release`/`destroy`, host call table, buffer ownership rules, error codes, and minor-version negotiation.
- [x] Define wire types for hooks/results, operations, queues/batches, events, providers, settings schemas, key actions, CLI command descriptors, named services, sync contracts, and worker deadlines/cancellation.
- [x] Define UI wire types: surfaces, cells, styles, layers, bands, anchors, slots, hit regions, input events, cursor, images, and redraw requests.
- [x] Define the initial generated hook/operation catalog from protocol constants and add round-trip/golden tests.
- [x] Create the `tests/fixtures/` plugin repository and a build helper for cdylib artifacts.
- [x] Verify the fixture builds against the SDK and add tests for the exported symbol, descriptor fields, buffer release, and `catch_unwind` wrappers.
- [x] Write the initial `TRUST.md` and `ABI.md` drafts and publish the first SDK tag convention.

### Phase 1: Registry, installer, CLI, and disable gates

- [x] Add local `plugins_dir()` resolution from the local config root (`$XDG_CONFIG_HOME/tarpi/plugins`, platform fallback), never the shared `connect` data root.
- [x] Implement `registry.json` schema (master switch, per-plugin enabled flags, source/ref/commit, version, ABI, artifact/meta checksums, build metadata, installed time).
- [x] Implement atomic registry/artifact commits, the plugin registry lock, and stale staging cleanup.
- [x] Implement manifest/descriptor validation, ID/path validation, relative artifact validation, and SHA-256 verification for the cdylib and every declared `lib/` asset.
- [x] Implement Git resolution (`add` URL/path, `--rev`, default HEAD, commit pinning) and a unique staging build directory with archived `Cargo.lock`.
- [x] Implement Cargo build with JSON diagnostics, cdylib artifact capture, optional declared supporting assets, build logs, and failure-without-registry-change behavior.
- [x] Implement same-repo update, different-repo `--replace` conflict rules, preserve-enabled-on-update, idempotent same-commit add, and default enabled state (`--disabled` override).
- [x] Implement `remove <id>` (deactivate entry, delete artifact/meta, keep data unless `--purge`) and `list`/`ls` human and `--json` output.
- [x] Implement `enable <id>` and `disable <id>` and `--all` master-switch behavior.
- [x] Add `tarpi plugin ...` CLI parsing with complete help and error messages, and no plugin loading for management commands.
- [x] Add global `--disable-plugins` and `TARPI_DISABLE_PLUGINS` parsing/evaluation with precedence over registry/master state; add persisted master-switch field.
- [x] Add installer tests: local fixture install/update/list/disable/remove/purge, bad manifest/artifact/ABI/checksum, wrong-source id, concurrent commits, failed build, path traversal, and `--disable-plugins` management.
- [x] Write `AUTHORING.md`, `LIFECYCLE.md`, `ABI.md`, `TRUST.md`, and CLI/reference updates for phases 0-1.

### Phase 2: `/plugins` management screen

- [x] Add host-only `Screen::Plugins` to the loop-state screen manager with header, plugin list, details, build panel, filter, and mouse targets.
- [x] Render state badges: active, disabled, faulted, enabled-next-run, removed-restart-to-unload, missing artifact, incompatible ABI, and build progress/failure.
- [x] Render detail metadata: manifest, source/ref/commit, artifact checksums, build/runtime logs, registered hooks/commands/screens/tools/providers, and errors.
- [x] Add master switch (key `A`), toggle (Space/Enter), add form (URL, optional ref, initial enabled, background build), remove/purge confirmation, refresh, and filter.
- [x] Wire background installs to the manager, `Lane::Build`, and UI notifications so leaving the screen or chatting does not block the build.
- [x] Enforce that `/plugins`, its command, keys, layout, and drawing are excluded from plugin input hooks, command hooks, layers, and modals.
- [x] Add headless TUI tests for add/toggle/remove/build-complete/run-mode banners and for registry-corruption recovery messaging.
- [x] Update `README.md`/`docs/REFERENCE.md` and `TRUST.md` with `/plugins` and management behavior.

### Phase 3: Runtime core, operation registry, worker lanes, and commands

- [x] Implement the loader: gates, registry read, deterministic load order (soft `requires`, then plugin id), checksum check, symbol resolution, ABI negotiation, and init.
- [x] Implement UI-thread `PluginRuntime` instances, per-plugin state, callback dispatch, fault state, registration validation, and shutdown.
- [x] Implement the host call context: read snapshots, owned response buffers, queued operation calls, request ids, per-operation completion/failure events, ordered batch semantics, and no implicit rollback.
- [x] Implement the `OperationRegistry` with names, schemas, built-in validation, before/after hooks, pass/rewrite/cancel/handled and result replacement, and queue invocation.
- [x] Migrate every existing chat/message/composer/chat-store operation onto the operation registry; add the coverage test and generated `reference/operations.md`.
- [x] Implement hook ordering (priority, plugin id, registration), chain semantics, recursion/depth cap (64), and fallback payloads on faults.
- [x] Implement the event bus, thread-safe `post_event`, UI wake channel, and completion/notification delivery.
- [x] Implement the bounded worker-op pool: host deadlines, cooperative cancellation tokens, invocation abandonment, per-plugin/per-lane limits, timeout results, and provider-unavailable/quarantine behavior.
- [x] Implement the SDK/host log API, bounded per-plugin diagnostic ring, rotating log file, debug mode, and slow-callback diagnostics.
- [x] Implement input gateway: raw key/mouse/paste/hover/resize/focus conversion, capture hooks, `Consume`/`Replace`/`Pass`, host dispatch, and bubble hooks.
- [x] Implement chat slash-command registration, aliases, argument completions, help entries, `/` menu entries, and `command.before/after` interception (excluding `/plugins`).
- [x] Add input/action hooks, status/effects, startup/tick/quit/session hooks, and initial data operation hooks through the registry.
- [x] Implement live enable/disable/reactivate/removal gating, "next run" markers, fault quarantine, and status messages.
- [x] Add tests for wrong-thread calls, depth cap, timeout/abandonment, logs, command/operation round trips, panic quarantine, live toggling, and `--disable-plugins` callback absence.
- [x] Write `OPERATIONS.md`, `HOST_API.md`, `WORKER_OPS.md`, `HOOKS.md` foundation, and SDK rustdoc for runtime/operations.

### Phase 4: UI compositor, settings, and keybindings

- [x] Implement per-frame geometry snapshots and host layout publication for chat and built-in surfaces.
- [x] Implement layers, bands (`Overlay`, `Hud`, `PluginModal`, `Tooltip`), z-order, clipping, transparency, and frame-buffer surface primitives.
- [x] Implement anchors (surface/component/chat/relative/absolute) with missing-anchor handling, constraints, and resolution rules.
- [x] Implement slot measurement and draw passes with reserved rows/columns for title/status/chat/menu/screen/message slots.
- [x] Implement semantic render hooks for chat (messages, reasoning, tool traces, title, status, composer, menus) and manager screens.
- [x] Composite plugin layers over every built-in screen and modal without letting layers change host layout except through slots.
- [x] Implement custom screen providers, custom modal providers, plugin-modal input stack, focus scopes, cursor ownership, hit regions, hover/click/drag/scroll dispatch, and event bubbling.
- [x] Implement redraw/animation requests, tick/time delivery, existing draw coalescing, and theme token override/scoped theme.
- [x] Implement overlay/effect mapping: status, clipboard, clear, mouse mode, raw bytes, image placement, and redraw.
- [x] Implement plugin settings schema validation, namespaced `settings.json` storage, typed get/set/watch, secret masking, `settings.changed`, and host-rendered forms in `/plugins` details.
- [x] Implement namespaced keybinding action registration, defaults, contexts, conflict rules, override storage, `/plugins` capture UI, and `action.before` dispatch.
- [x] Implement SDK widgets (list/selection, text input, buttons, tabs, paged log, scroll area) and their headless event tests.
- [x] Enforce `/plugins` exemption from custom modals/layers/input even when a plugin consumes all other input.
- [x] Add frame/input/slot/geometry/widget tests across sizes, resize, unicode width, transparent cells, z-order across plugins, and anchors for off-screen targets.
- [x] Write `UI.md`, `SETTINGS_AND_KEYS.md`, UI cookbook examples, and generated `reference/surfaces.md`.

### Phase 5: Generation, backend providers, and knowledge hooks

- [x] Add prompt pipeline hooks: `prompt.build.before`, per-section filters, lore selection, history selection, formatting, `prompt.final`.
- [x] Add generation intent/request/stream/response/finish/error/cancel hooks and job-bound synthetic delivery with stale-token rejection.
- [x] Add stream and reasoning delta filters before display throttle, leak guards, tools, and persistence; add end-of-stream handling.
- [x] Implement the generation backend provider SPI: declarative settings schema, secret fields, plugin connection kind in `api.yaml`, schema-driven `/api` fields, and unavailable-when-disabled connections.
- [x] Implement backend worker ops: `probe`, `list_models`, `stream_open`, pull-based `stream_next` with deadlines/heartbeats, `stream_cancel`, `stream_close`, and optional `count_tokens`.
- [x] Map provider `GenEvent` streams into the existing prompt/tool/transform/display/leak-guard/save pipeline without bypassing stamps.
- [x] Add hooks for lorebooks, memory, embeddings, summaries, personas, system prompts, presets, regex scripts, formatting, and API connections.
- [x] Add tests for prompt-filter preview/request parity, stream transform display/save parity, backend probe/model/stream/tool events/cancel, custom connection YAML/secret cleaning, plugin-disabled preservation, and synthetic replies.
- [x] Write `GENERATION_BACKENDS.md`, prompt/generation hook guide, and a backend fixture/cookbook example.

### Phase 6: Tool system migration (repo: `~/Dev/projects/tarpi-tool-call`)

- [x] Split `tools.rs` into wire protocol types and app-independent helpers; remove production built-in tool implementations from tarpi core.
- [x] Implement `ToolRegistry`, descriptors, origin/capability metadata, duplicate-name rejection, and per-request definition assembly.
- [x] Implement the generic tool runner/state machine: non-interactive batch scheduling, input-capable calls, ordered results, result capping, error mapping, cancellation, and round cap.
- [x] Implement tool worker ops `start`/`resume`/`cancel` with the existing read-only tool context snapshot and no stateful host API; add test-only provider fixtures in core.
- [x] Convert `ask` to the generic `PendingToolInput` path and preserve existing ask UI keys/mouse/custom-answer/cancel behavior.
- [x] Add tool hooks: definitions filtering, call interception/argument rewrite/rejection, result rewrite/cap ordering, and missing-tools behavior.
- [x] Create `~/Dev/projects/tarpi-tool-call` + `qxb3/tarpi-tool-call` with `gh` per section 12.0; scaffold manifest/Cargo/SDK pin/AGENTS/README.
- [x] Port all eight legacy tools and their tests into `tarpi-tool-call` as plugin tools; include shared dice/tarot/search/card helpers and the interactive `ask` state machine.
- [x] Install the plugin from `file://$HOME/Dev/projects/tarpi-tool-call` and test legacy definition/result parity across OpenAI, Anthropic, and Gemini plus traces/rounds.
- [x] Add tests for plugin/interactive/error/large/panicking/slow/concurrent/disabled-mid-turn tools, duplicate registration, answers after cancel, plugin-free no-tools behavior, `--disable-plugins` no-tools behavior, and missing-tool error results.
- [x] Push and tag the plugin repo; update tool docs, `COOKBOOK.md`, and `MIGRATIONS.md` section 12.1 with the repo URL, add command, and no-plugin/enable/disable matrix.

### Phase 7: Embedding runtime migration to separate plugins

- [x] Add the embedding provider registry/SPI: descriptors, `(kind, runtime)` uniqueness, capabilities, field schema, provider identity/version, and provider-returned model identity.
- [x] Implement embedding worker ops `validate`, `resolve`, and `embed` on a dedicated embed lane with deadlines, cooperative cancellation, concurrent-call/thread-safety requirements, and in-flight discard on deactivation.
- [x] Keep host ownership of scope/selection, prefixes, input types, timeouts, chunking, scoring, fallback, vector cache keys (including provider identity), and sync rules.
- [x] Make `/embedding` kind/runtime lists dynamic; base exposes only `Api`; model validation/errors and unavailable messages reference providers/runtimes instead of Cargo features.
- [x] Preserve `embeddings.yaml` schema, runtime/device/path sync rules, and saved local connections; implement missing-provider unavailable state and fallback.
- [x] Create `~/Dev/projects/tarpi-tract-embed` + `qxb3/tarpi-tract-embed` with `gh` per section 12.0; scaffold manifest/Cargo/SDK pin/AGENTS/README.
- [x] Create `~/Dev/projects/tarpi-onnx-embed` + `qxb3/tarpi-onnx-embed` with `gh` per section 12.0; scaffold manifest/Cargo/SDK pin/AGENTS/README.
- [x] Create `~/Dev/projects/tarpi-m2v-embed` + `qxb3/tarpi-m2v-embed` with `gh` per section 12.0; scaffold manifest/Cargo/SDK pin/AGENTS/README.
- [x] Extract `onnxembed.rs` shared tokenization/pooling logic and tract-specific code into `tarpi-tract-embed`; extract ort-specific code and dynamic library loading into `tarpi-onnx-embed`; extract `localm2v.rs` into `tarpi-m2v-embed`.
- [x] Register provider `local_onnx/tract` from `tarpi-tract-embed` (pure Rust, tract-wgpu, Termux Vulkan setup), `local_onnx/ort` from `tarpi-onnx-embed` (ort CPU/WebGPU/CoreML, dynamic libs), and `local_m2v` from `tarpi-m2v-embed`.
- [x] Support declared plugin `lib/` assets, install-dir handoff, and checksums for ONNX Runtime/Dawn supporting libraries with system-library fallback.
- [x] Add parity fixtures/tests in the plugin repos for CPU vectors within tolerance, GPU smoke tests where available, validation/dimensions, concurrent embed calls, missing/corrupt models, missing libraries, and cache invalidation on provider/model change.
- [x] Install each plugin from its local `file://` path and verify tract-only, onnx-only, both, m2v, and no-plugin option matrices; verify disable/re-enable live behavior and `--disable-plugins` Api-only behavior.
- [x] Push/tag release the repo(s), ship the migration mapping, and only then remove legacy code; do not vendor plugin sources in tarpi.
- [x] Remove core tract/onnx/tokenizers/ndarray/localm2v dependencies and feature flags; collapse CI feature matrix, release assets, `install.sh --variant`, `release.sh` variants, and 8 AUR packages to one tarpi package.
- [x] Update README, reference manual, install docs, and `MIGRATIONS.md` section 12.2 for the new plugin repo URLs and install flow.

### Phase 8: Sync contract and Git sync provider migration

- [x] Extract provider-neutral scope/path/entry/manifest/scan/plan/clean/merge/conflict/atomic-write/base-state/session logic into `crates/tarpi-sync-core`.
- [x] Add sync wire types and SDK traits: `prepare`, `open`, `head`, `fetch`, `commit`, optional `set_scope`/`status`, `close`, deadlines/cancellation, and error/outcome rules.
- [x] Implement the host `SyncEngine`: single-flight/locks, scan/hash cache, scheduling/debounce, retries after conflict, partial-failure re-heading, base advancement rules, status composition, and session shutdown.
- [x] Add a dedicated sync worker lane and make all provider/category/hook worker calls deadline/cancellation/abandonment-aware.
- [x] Implement the built-in `server` provider on the contract, preserving `serve` protocol behavior/auth/encryption/conflict semantics and protocol compatibility; adapt it only after parity tests.
- [x] Implement generic sync CLI (`tarpi sync [--provider <id>] [--once|--pull|--push|--status|--set-items]`), dynamic `sync.use`/`connect --use <id>`, and compatibility `tarpi git-sync` routing to provider `git`.
- [x] Preserve raw `sync.<provider-id>` config sections unchanged, keep `sync.server`/list shorthand host-owned, and preserve unknown keys on reads/writes.
- [x] Implement plugin sync categories: namespaced names, owned data roots, reserved `settings` category, optional clean/merge worker ops, scope negotiation, and host path validation.
- [x] Add additive optional category negotiation to `serve`/server provider (`extra_items`) and `.item-settings` preservation/ignoring rules for unknown `x.*` names; verify old peers ignore extensions safely.
- [x] Create `~/Dev/projects/tarpi-git-sync` + `qxb3/tarpi-git-sync` with `gh` per section 12.0 (inferred repo path; confirm first); scaffold manifest/Cargo/SDK pin/AGENTS/README.
- [x] Implement the sync worker ops and provider config for provider `git` in the `tarpi-git-sync` repository: Git CLI, auth modes, branch/path prefix, remote tree/blob cache, non-fast-forward handling, `.item-settings`, and status details.
- [x] Preserve existing `remote/git*` caches, remote tree state, base maps, connect copies, seeding, and workspace keys; support one-time locked adoption/migration with backup if needed.
- [x] Install the plugin from `file://$HOME/Dev/projects/tarpi-git-sync` and test Git sync/connect/git-sync --status through the plugin; push/tag the repo and remove Git transport from tarpi core only after parity.
- [x] Implement sync worker hooks (`session/round/plan/pull/push/delete/conflict/scope/error`) and host calls (`providers`, `status`, `scope`, `trigger`) with completion events; block byte/scope bypasses in hooks while allowing category/provider transforms.
- [x] Implement missing/disabled provider behavior: explicit `git` requests fail with guidance, secondary background Git sessions skip with a warning, server sync and chat continue, no silent fallback.
- [x] Add golden tests for plan/conflict/clean/merge and server parity; provider conformance tests; Git plugin tests (auth, prefix, unreadable, offline, non-fast-forward, interrupted push, cache adoption); fixture non-Git provider; fixture plugin category; `--disable-plugins` server behavior.
- [x] Ship/update `SYNC_PROVIDERS.md`, `MIGRATIONS.md` section 12.3, README, and reference-manual sync/CLI/status documentation; document plugin install and old-to-new command mapping.

### Phase 9: Remaining modes, plugin CLI, services, docs, and examples

- [x] Add hooks for `import-st`, `serve` request handling, and server `connect`; report headless availability and test non-chat modes.
- [x] Implement plugin CLI command registration (top-level and nested names), reserved-name and duplicate checks, dynamic pre-scan/dispatch after gating, generated help listing, and declared argument/flag parsing with `--` passthrough.
- [x] Implement headless CLI host sessions with stdout/stderr capture, exit codes, deadline/cancellation, and serialized operation-registry/read-only host API access.
- [x] Implement optional interactive CLI command launch into a host terminal session using plugin screens/modals; verify `--disable-plugins` hides plugin CLI command names.
- [x] Implement named service registration/discovery/calls for plugins, async request ids/results/errors, worker-op execution, absent/faulted provider errors, schema validation, and host-service wrappers where applicable.
- [x] Expose SDK logging APIs and plugin CLI/service test fixtures; add tests for CLI args/help/exit/passthrough/disabled state, service success/error/missing/faulted/concurrent calls, and headless operation access.
- [x] Complete `docs/plugins/`: README, TRUST, AUTHORING, LIFECYCLE, ABI, HOOKS, OPERATIONS, HOST_API, UI, WORKER_OPS, SYNC_PROVIDERS, SETTINGS_AND_KEYS, CLI, GENERATION_BACKENDS, COOKBOOK, TESTING, MIGRATIONS, AGENTS.
- [x] Add all generated references (`hooks.md`, `operations.md`, `host-api.md`, `types.md`, `surfaces.md`) and CI drift checks; build SDK rustdoc and compile-check examples/doctests.
- [x] Publish the root `AGENTS.md` entry point and the canonical `docs/plugins/AGENTS.md` playbook covering hard rules, decision guide, scaffold/UI/state/async checklists, build/debug/recovery, compatibility, and completion checklist.
- [x] Add starter template and example plugins: sprite overlay, prompt filter, custom screen, tool-and-command, embedding provider, sync provider, plugin sync category, generation backend, CLI command.
- [x] Update `README.md` and `docs/REFERENCE.md` for plugin install, `/plugins`, CLI, `--disable-plugins`, plugin directory, tools/embedding/sync migration, and config-directory contents.
- [x] Add PR coverage checklist and diagnostics polish; record the feature-complete cutoff so Phase 10 starts only after every feature/migration task here is complete.

### Phase 10: Performance fixes (after all features, before bug squashing)

- [x] Record performance baselines with no plugins, registry present/all disabled, `--disable-plugins`, and representative active plugins: startup/load time, memory, binary/artifact size, draw latency/frame budget, input latency, streaming throughput, tool latency, embedding batch latency, sync round time, build/install time, and registry size.
- [x] Add a repeatable benchmark harness/scripts and store before/after results; wire critical thresholds into CI where stable.
- [x] Optimize the no-plugin and all-disabled hot paths to no measurable regression: O(1) gates, precomputed empty hook lists, no per-frame allocations/locks/JSON work, and no plugin I/O during chat/generation.
- [x] Optimize active-plugin hot paths: cache parsed schemas/protocol payloads, avoid large clones (paginated/batched reads, borrowed views), precompute hook chains/layer order, batch cell ops, and eliminate redundant redraws/requests.
- [x] Optimize provider paths: embedding model/vector cache reuse and cache-key cost, tool batch/worker-op overhead, sync scan/hash/clean/merge and Git process counts, generation backend stream polling, and CLI/service discovery.
- [x] Reduce native footprint/startup cost: lazy provider plugin loading where valid, stripped release cdylibs, no unrelated dependency bloat, correct ONNX/tract model-handle caching, and documented size/startup budgets.
- [x] Add per-plugin slow-callback/overhead diagnostics to `/plugins` and verify background tasks never contend with UI/sync/tool lanes unnecessarily.
- [x] Re-run functional tests after each optimization and remove optimizations that change semantics; document measured plugin overhead and benchmark commands in `TESTING.md`.
- [x] **Performance exit check:** no-plugin/all-disabled overhead is within budget, active-plugin hot paths show measured improvement without behavior change, and benchmarks are reproducible.

### Phase 11: Bug squashing and final acceptance (last)

- [x] Start only after Phase 10 exit check; run the full section 10 matrix across supported platforms, plugin modes, and migrations, plus stress/fault injection (worker hangs/timeouts, panics, malformed protocol, corrupt/missing registry/artifacts, disabled mid-operation, sync conflicts, interrupted builds, offline networks, tiny terminals, rapid resize/input, long sessions).
- [x] Triage every failure into fixed / documented limitation / intentional behavior; fix all correctness, data-loss, crash, deadlock, memory/thread leak, compatibility, migration, and docs bugs.
- [x] Add a regression test for every fixed bug and strengthen integration/coverage tests around each escape; no known high-severity bug remains open.
- [x] Re-run every earlier phase's "done when" criteria after the performance and bug-fix changes, including migration parity, `--disable-plugins`, `/plugins` exemption, and plugin repo install flows.
- [x] Re-check docs, generated references, repo URLs/tags/install commands, `AGENTS.md`, flags, paths, plugin IDs, and migration mappings against the final shipped build.

#### Final acceptance and gap-audit sign-off

- [x] Re-run section 10 test categories and attach evidence for every phase's "done when" criteria.
- [x] Confirm operation coverage test passes for all built-in operations and generated docs match the registry/protocol.
- [x] Confirm `--disable-plugins` and `TARPI_DISABLE_PLUGINS=1` produce a plugin-free run (no library open/init/callback), while `/plugins` and `tarpi plugin ...` management still work.
- [x] Confirm `/plugins` and all safety gates are unaffected by plugin input hooks, commands, layers, modals, or custom screens.
- [x] Confirm every item in section 13 (extensibility gap audit) has its corresponding implementation/test checked off; remove the "later" status from anything that has moved into the baseline.
- [x] Confirm manager, Git, migrations, and new provider plugins have clear recovery paths when disabled/absent/faulted and never silently fall back where explicit selection was made.
- [x] Confirm every migration repository exists at its planned GitHub/local path with a pushed, pinned SDK tag and working install command: `tarpi-tool-call`, `tarpi-tract-embed`, `tarpi-onnx-embed`, `tarpi-m2v-embed`, and `tarpi-git-sync`; confirm the tarpi repo contains no vendored copies of their moved code.
- [x] Confirm all docs and `AGENTS.md` instructions match the final shipped flags, paths (`$XDG_CONFIG_HOME/tarpi/plugins`), commands, and plugin IDs.


---

## Final sign-off evidence (implemented and verified)

- **Host/workspace tests:** `cargo test --workspace` — 1174 host tests + 21 live-harness tests + plugin crates (protocol 7, SDK 3, host 1, sync-core 3) all pass.
- **Installer/security Rust matrix:** `cargo test -p tarpi-plugin-host installer_security` — valid/idempotent/update/disabled preservation, wrong-source `--replace`, failed-build atomic rollback + staging cleanup, ABI/id/version mismatch, missing artifact, path traversal, missing manifest, checksum tamper health, remove vs purge; lock contention + stale staging cleanup. Pass.
- **Runtime/UI Rust matrix:** host runtime mid-flight disable, depth cap, slow-callback diagnostics, event dispatch; adapter wrong-thread/headless/queue/event/settings; session ordered batch/stop-on-error/drain; `/plugins` key toggles persist plugin/master switch; settings/keybinding/widgets/compositor existing tests. Pass.
- **Real plugin tool parity:** `cargo test --bin tarpi real_tarpi_tool_call_plugin_matches_legacy_definitions_and_results_across_formats -- --ignored` installs the real `dev.qxb3.tarpi-tool-call` plugin, matches all eight definitions + results against legacy, interactive ask resume, and OpenAI/Anthropic/Gemini request encoding. Pass.
- **Cross-platform Rust suite:** the installer/security matrix and runtime/UI suites pass on Linux, Windows, and macOS CI (`bfa1c49`, run `52925584819`).
- **Plugin E2E:** `tests/plugin_e2e.sh` — isolated XDG config + local `file://` fixture and git-sync repos: install/list, CLI help/args/passthrough/exit, interactive plugin CLI TUI launch (PTY render/event callbacks, rapid input+resize stress, Esc close, terminal restore), disable gates (flag/env/master/per-plugin, marker init never runs), hook/worker panic containment, worker deadline timeout + recovery, tampered artifact/checksum rejection, corrupt registry fail-closed/recovery, missing artifact, fixture sync provider/category status, built-in `serve` + `connect --use server` core + plugin category sync/clean, Git pull/push/status/compat, missing-provider guidance.
- **Fault/stress matrix:** hook panic quarantine, worker panic containment, worker deadline timeout/abandonment recovery, malformed wire-protocol hook/init responses (raw ABI fixture), corrupt registry, missing/tampered artifact, live disable/reenable during an in-flight worker op, rapid PTY input+resize for interactive TUI, long-session unit/headless UI suite, and all disable gates covered automatically above; full eight-tool OpenAI/Anthropic/Gemini definition+result parity test added; migration parity/concurrency/cache tests live in plugin repos (`tarpi-tool-call` 3 tests, tract 2, onnx 2, m2v 2, git-sync 3, including tiny ONNX/m2v models, missing/corrupt/libraries, concurrent embeds, cache invalidation, provider round-trip/conflict/auth/cache adoption).
- **Migration repos (pushed, SDK tag `plugin-sdk-v1.0.0`, runtime tag `v0.1.0`):**
  - https://github.com/qxb3/tarpi-tool-call (`~/Dev/projects/tarpi-tool-call`, main `835a3b3`)
  - https://github.com/qxb3/tarpi-tract-embed (`~/Dev/projects/tarpi-tract-embed`, main `fbf8fb0`)
  - https://github.com/qxb3/tarpi-onnx-embed (`~/Dev/projects/tarpi-onnx-embed`, main `53f3483`)
  - https://github.com/qxb3/tarpi-m2v-embed (`~/Dev/projects/tarpi-m2v-embed`, main `0dcb32d`)
  - https://github.com/qxb3/tarpi-git-sync (`~/Dev/projects/tarpi-git-sync`, main `355b1de`)
  Each repo's `cargo test` passed; `tarpi plugin add https://github.com/qxb3/tarpi-git-sync` and `.../tarpi-tool-call` installed successfully from GitHub into fresh XDG roots.
- **Generated references/examples:** `cargo run -p tarpi-plugin-protocol --example gen_docs`; drift test passes; all 9 example plugins pass tests via `cargo test --manifest-path examples/plugins/Cargo.toml`.
- **Performance:** pre-plugin baseline `9809cf2` vs current recorded in `docs/plugins/BENCHMARKS.md`: startup 1.70 ms → 1.78 ms (+0.08 ms), binary 19,159,224 → 21,573,040 bytes; zero/disabled modes 1.71–1.86 ms, fixture active 7.3–7.4 ms. `scripts/plugin_bench.sh --check` enforces zero/disabled/active budgets and runs in CI; pre-plugin comparison passed with `TARPI_BASELINE_BIN`.
- **GPU smoke:** `tarpi-tract-embed` tract-wgpu and `tarpi-onnx-embed` ORT WebGPU GPU embedding tests passed on AMD Radeon RX 6600 XT under RADV Vulkan (tiny ONNX fixture, finite vectors/dimensions checked). The `tarpi-onnx-embed` `v0.1.0` tag was retagged to `53f3483` (includes `build.rs` WebGPU cfg) and a fresh clone of that tag passed `gpu_smoke`.
- **Platform CI:** GitHub Actions run `52927042822` passed Ubuntu (including the new `Plugin performance budgets` step `/ scripts/plugin_bench.sh --check`), Windows, and macOS workspace tests and release builds for commit `5902c94`.
- **SDK tag:** `plugin-sdk-v1.0.0` pushed on `qxb3/tarpi`.
