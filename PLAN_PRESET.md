# Plan: RP presets (SillyTavern Chat-Completion presets, e.g. Voyage) in tarpi

Status: proposal. Reference preset analysed: `~/Downloads/Voyage-Universal-v6.0.2.json`
(ST `oai_settings` export). This plan covers importing such presets and making
them work end-to-end (prompt blocks, macros, samplers, regex display) without
changing any behaviour when no preset is active.

---

## 1. Scope

### In scope

- Import, store, activate, edit and delete ST RP presets (the Voyage JSON shape).
- The preset's ordered prompt blocks (`prompts[]` + `prompt_order[]`), including
  the ST markers (`main`, `worldInfoBefore`, …) and depth-injected blocks.
- ST variable macros Voyage depends on: `{{.var = value}}`, `{{if .var}}`,
  `{{if !.var}}`, `{{else}}`, `{{/if}}` (plus `{{trim}}`/`{{//…}}`, which exist).
- Format strings (`wi_format`, `scenario_format`, `personality_format`),
  `new_chat_prompt`, `new_example_chat_prompt`, `continue_nudge_prompt`,
  `continue_prefill/postfix`, `send_if_empty`, `names_behavior`,
  `squash_system_messages`, `assistant_prefill`.
- Mapping the preset's sampler fields onto tarpi connections (per provider kind).
- `extensions.regex_scripts`: display transforms (Voyage's tracker/colour
  rendering) and, later, prompt-only transforms.
- Reasoning/thoughts handling (`show_thoughts`, `reasoning_effort`, `verbosity`).
- `/impersonate` using `impersonation_prompt`.
- Sync (`tarpi serve/connect`) of preset files; best-effort preset import in
  `tarpi import-st`.

### Out of scope (explicitly deferred, §8)

Group chats, media/image inlining, per-character `prompt_order` overrides,
logit-bias preset files, tool calling / web search (README limits stand).

### The reference preset, in numbers

- 87 blocks; real ordering is group `character_id 100001` (83 entries, 78
  enabled); group `100000` is the 9 stock markers. 4 blocks are orphans
  (not in any order): `Enhance Definitions`, `Auxiliary Prompt`,
  `🌿Rule: output tracker end`, `⚙️ Option: Better names`.
- All blocks `role: system`, `injection_position: 0` (in-order), `injection_order: 100`,
  trigger `[]`. Enabled text ≈ 18.9k chars.
- 5 option blocks disabled in the order, each a single variable assignment.
  Note: every custom block has `prompts[].enabled: false` — ST treats
  `prompt_order` as authoritative, so tarpi must ignore `prompts[].enabled`.
- `Main Prompt` / `Post-History Instructions` are empty by design.
- Samplers: temp 1, top_p 0.95, top_k 64, top_a 0, min_p 0, repetition 1,
  seed −1, context 131072, max tokens 16384.
- 7 regex scripts, all `markdownOnly`, placements `[2]` (AI messages) except
  the stylesheet `[1,2,5]`.

---

## 2. tarpi design principles this plan must follow

Derived from the existing code and docs; every feature below is checked
against these. A feature that violates one is redesigned, not exempted.

| # | Principle (where it lives today) | Consequence for presets |
|---|---|---|
| P1 | Plain files in `~/.config/tarpi/`, hand edits fine, nothing locked in (README:260, `config.rs` path fns) | Presets are plain JSON files on disk (see F1); hand-edited files reload on activation; wrong-typed values fall back to defaults with a lint note (precedent: `formatting::Field::coerce`, `conn::value_of`) |
| P2 | tarpi owns its formats; ST shapes are only an import boundary (sysprompt.rs header: "System prompts belong to tarpi, not to SillyTavern", `formatting.rs`, `normalize()` overlays) | Store the preset in ST's own JSON shape (it *is* the plain file users already have), but read it through a tarpi-owned typed layer; never require an ST server at chat time |
| P3 | One prompt pipeline; builders read from a single place (`textgen::build_prompt` is the live builder; `formatting::apply`/`sysprompt::normalize` overwrite in-memory settings) | Presets enter through the existing `TgArgs` (precedent: `standalone` lorebooks, `card_copied`) and the existing `HMsg` interchange — no second builder in production (see D5) |
| P4 | Forgiving reads, explicit warnings; invalid editor input keeps the editor open; warnings don't block (formatting `validate`/`warnings`, `check_template`) | Import/activation never hard-fail on a merely-imperfect preset; problems surface as a lint report and a status line |
| P5 | Simple on purpose; stated limits are features (README:325-330, `lorebook.rs:11-13` "Deliberately left out…") | Deferred list (§8) stays deferred; where Voyage needs more (regex, groups), we add the smallest mechanism that covers the mechanism class, not Voyage-specific hacks |
| P6 | No silent data loss or mutation of saved chats (display substitution is non-mutating — `prompt::subst_display`; sync keeps conflicts as files) | Regex display never rewrites stored messages; history sent to the model keeps raw tracker text exactly as ST does for `markdownOnly` scripts |
| P7 | Lean dependencies; hand-rolled parsers where small (story-string handlebars, example parser are hand-written in `textgen.rs`) | New dependencies need explicit justification + a decision gate (D3, regex); the macro engine is hand-rolled like the existing template tokenizer |
| P8 | Colocated unit tests per module (`#[cfg(test)]`), golden behaviour, every change keeps the suite green | Each feature lists its tests; each phase gate requires `cargo test` green and a no-preset regression golden |

---

## 3. Correctness contract (applies to every feature)

These invariants are the "error-free" bar. Each is pinned by a test named in §5 and tracked in §10.

1. **No preset active ⇒ byte-identical prompts, requests and display** to today.
   Golden tests pin this before F4 lands.
2. **Deterministic evaluation order.** A preset is evaluated in exactly one
   documented order (F4.1); the same order drives generation, `/prompt`, lint
   dry-runs and the variables panel. There is no second evaluator.
3. **No silent prompt poisoning.** After evaluation, any surviving `{{…}}`
   literal in pre/post-history blocks is reported by lint and visible in
   `/prompt` — never silently sent without a surface. (Unknown macros today
   pass through; presets add the *reporting*, keeping the forgiving read.)
4. **Assignments execute in order and only if their branch is taken.**
   `⛔️ Variables` defaults → enabled `⚙️ Option:` overrides → conditional rules.
   An assignment inside a dropped `{{if}}` branch must not run.
5. **Instruction blocks are never trimmed.** Context trimming may only drop
   examples (unless pinned) and oldest history, as today. If static blocks
   alone exceed the context, the prompt keeps them all, keeps the newest
   message, and surfaces a warning — it never drops a rule quietly.
6. **Idempotent, non-destructive activation.** Activating the same preset
   twice, importing the same file twice, and applying samplers twice are all
   no-ops beyond the first time (precedent: `sysprompt::import` skip-identical).
7. **Caps everywhere untrusted preset content is processed:** preset file
   size, block count, nesting depth, regex pattern/input/replacement counts,
   setter recursion. Hitting a cap disables the offending piece and lints —
   it never panics, hangs, or blocks the chat.
8. **Sampler writes are snapped** through the provider's own `ParamDef`s
   (`conn::ParamDef::snap`) so out-of-range preset values can never be
   persisted silently; every clamp/drop is listed in the activation report.
9. **Saved chats are never rewritten by presets.** Display transforms,
   reasoning extraction and tracker rendering are view-layer only.
10. **Round-trip:** load → save → load of a preset file preserves blocks,
    order, formats, samplers, regex scripts and unknown fields
    (`#[serde(flatten)]` extras), so hand edits and future ST fields survive.

---

## 4. Architecture overview

```
~/Downloads/Voyage-Universal-v6.0.2.json          tarpi import-preset /  /preset (i)
        │                                                    │
        └──────────────────►  src/preset.rs  ◄───────────────┘
                             Preset { blocks, order, formats,
                                      samplers: Value, regex: [...], extra }
                             lint()  sampler_map()  dry-run vars
                                  │
              ~/.config/tarpi/presets/<slug>.json   (ST shape, verbatim)
              ~/.config/tarpi/presets/active        (id in use, persona/active precedent)
                                  │
                    App holds Option<Preset> snapshot (loaded on activation)
                                  │
        ┌─────────────────────────┼──────────────────────────┐
        ▼                         ▼                          ▼
  textgen::build_prompt   conn activation (F5)        ui display (F6)
  TgArgs.preset branch    sampler_map → Connection    regex display pass
  → ordered HMsg list     (snap + report)             (non-mutating, cached)
        │
   reuse ALL existing formatting: instruct wrap, examples,
   lore activation, AN/depth injects, budgeting, leak guard
```

Key structural decision: the preset branch of `build_prompt` produces the
**same `Vec<HMsg>`** the current builder already produces internally
(`textgen.rs:757+`), just emitted in preset order. Everything downstream —
instruct formatting, plain `Name:` formatting, chat-message conversion,
budget trimming, stop/guard strings — is reused untouched. This is what keeps
P1/P3 and makes the chat/text parity testable.

### Decisions needing a yes/no before Phase 1 (recommendations given)

- **D1 — `main`/`jailbreak` precedence.** *Recommend:* preset blocks are
  authoritative. A card's `system_prompt`/`post_history_instructions` fill an
  **empty** preset `main`/`jailbreak` only (Voyage's are empty; its README
  assumes cards cannot override it). A tarpi `/system` prompt likewise fills
  only an empty `main`. The preset form shows this rule; no new toggles.
- **D2 — Apply samplers on activation.** *Recommend:* default **on** (that's
  what "activate this preset" means in ST), with a form toggle
  `apply_samplers` to turn it off for prompt-only use, and a status report of
  exactly what was set/clamped/dropped (F5).
- **D3 — Regex engine.** *Recommend:* hybrid — `regex` crate for patterns
  that compile linearly; `fancy-regex` only as fallback for lookaround
  patterns (Voyage's dialogue-colour needs it), under the caps in §3 invariant 7.
  Decision gate at start of F6 with the 7 Voyage patterns as the acceptance
  corpus: if all 7 can be translated to linear patterns reliably, skip
  `fancy-regex`.
- **D4 — Tracker display v1.** *Recommend:* native stripped-text rendering
  (allowlist tag handling, `<font color>` → terminal colour, `<style>` removed)
  behind a `preset_display: native|raw` formatting toggle. Raw is today's
  behaviour and always one toggle away.
- **D5 — Legacy builder.** `prompt::build_chat_completion` is unreachable in
  production (only `app/status.rs:104` calls it, under a `main_api` value
  tarpi never sets). *Recommend:* port its unique behaviours (formats,
  continue-nudge, `send_if_empty`) into the F4 branch during Phase 1–2, then
  **delete it and the `status.rs` branch** in Phase 4. No second builder is
  kept alive.

---

## 5. Features

### F1 — Preset types, storage, import, lint foundation

**Implementation**

1. New `src/preset.rs`:
   - `Preset { name, prompts: Vec<PromptBlock>, order: Vec<OrderGroup>,
     // typed views over the ST fields tarpi understands:
     wi_format, scenario_format, personality_format, names_behavior,
     continue_*, new_chat_prompt, new_example_chat_prompt, send_if_empty,
     squash_system_messages, assistant_prefill, impersonation_prompt,
     show_thoughts, reasoning_effort, verbosity, stream_openai,
     samplers: Value /* raw top-level sampler fields, mapped in F5 */,
     regex_scripts: Vec<RegexScript>,
     #[serde(flatten)] extra: Map<String,Value> }` — unknown fields survive
     round-trips (invariant 10).
   - `PromptBlock { identifier, name, role, content, marker,
     injection_position, injection_depth, injection_order,
     injection_trigger, forbid_overrides, system_prompt, extra }`.
   - `OrderGroup { character_id, order: Vec<(identifier, enabled)> }` —
     builder picks `100001` if present, else `100000`, else file order
     (port of `prompt::pick_order` semantics, with tests).
   - `RegexScript { id, script_name, find_regex, replace_string,
     placement, disabled, markdown_only, prompt_only, min_depth, max_depth,
     trim_strings, extra }` (engine in F6; parsed now).
2. Storage (P1, mirroring persona/sysprompt patterns):
   `~/.config/tarpi/presets/<slug>.json` (one file per preset, ST shape on
   disk) + `presets/active` (one line, id in use — precedent
   `persona/active`). Add `config::presets_dir()` / `preset_active_path()`
   beside the existing path fns (`config.rs:510+`).
   Writes are atomic (tmp + rename, as `sysprompt::write_all`). Slug/unique-id
   logic follows `sysprompt::slug/unique_id`.
3. Import:
   - CLI: `tarpi import-preset <file> [--name N] [--overwrite]`.
   - UI: `/preset` window key `i` (path prompt with Tab completion, reusing
     the `/import` path flow in `app/import_flow.rs`).
   - The preset JSON has **no name field** (ST puts it in the export
     filename) — name derives from the file stem, overridable.
   - Dedup exactly like `sysprompt::import`: identical name+canonical content
     ⇒ skipped; same name + different content ⇒ `name-2`, or replace with
     overwrite. Report counts (`added/updated/skipped`) like `import-st`.
   - Caps: file ≤ 4 MiB, blocks ≤ 512 → clean error, nothing written.
4. `preset::lint(&Preset) -> Vec<Lint>` (pure, recomputed on demand):
   duplicate identifiers; order entries with no prompt; orphan prompts
   (not in the chosen order — Voyage has 4) listed as "will be inactive";
   `prompts[].enabled` disagreeing with order (informational; order wins);
   unknown top-level fields (preserved, listed); marker blocks in `prompts`
   with content (ignored by ST, noted). Regex compile/sampler checks join in
   F5/F6. Lint is *advisory* — import succeeds unless the file is unparseable
   or over cap (P4).

**UI**

- After import: status line `preset 'Voyage-Universal-v6.0.2': added (3 lint notes)`.
- `/preset` picker (F3) shows lint count per preset; `l` opens the full lint list.

**Challenges → resolution**

- *Two order groups + contradictory `enabled` flags* → order group 100001 wins;
  `prompts[].enabled` ignored by design (ST semantics); lint notes the Voyage
  case explicitly so nobody "fixes" it later. Test: Voyage fixture.
- *Forward compatibility (newer ST fields)* → flatten-extras round-trip +
  generous defaults for missing fields (formatting `coerce` precedent).
- *Name collisions/unicode filenames* → slug + `-2` suffixes (sysprompt precedent).
- *Hand-edited broken JSON* → load failure leaves the preset unlisted with a
  lint entry `unparseable: <err>`; other presets and the active preset are
  unaffected; activation falls back to no-preset (never a broken prompt).

**Tests**

Parser round-trip (Voyage fixture trimmed + full file), dedup/overwrite,
slug collisions, cap errors, lint output for the known Voyage quirks
(4 orphans, enabled-flag mismatch), broken-JSON isolation.

---

### F2 — ST variable macro engine

**Implementation** (in `src/prompt.rs`, beside existing `subst`; P7 hand-rolled)

1. `MacroState { vars: HashMap<String,String>, warnings: Vec<String> }`,
   fresh per prompt build. Existing `subst()` keeps its exact behaviour by
   using a throwaway state; new `subst_s(text, &Ctx, &mut MacroState)` is
   what the preset builder calls.
2. Hand parser over `{{…}}` tokens (same tokenizer shape as
   `textgen::tokenize`):
   - Assignment: inner matches `.name = value` → set var, emit nothing.
     Also `{{setvar::name::value}}` (ST generic form; cheap to support).
   - Conditionals handled *structurally before substitution*:
     `{{if .name}}`, `{{if !.name}}`, `{{else}}`, `{{/if}}`, nested via a
     stack (depth cap 32). Filtering happens on the token stream, so
     assignments in dropped branches never execute (invariant 4), and
     `{{trim}}` markers inside dropped branches vanish with them.
   - Reads: `{{getvar::name}}`, `{{incvar::name}}`, `{{decvar::name}}`
     (numeric ±1, missing ⇒ starts at 0, ST behaviour).
   - Truthiness: undefined ⇒ false; `""`, `0`, `false` (trimmed, case-folded)
     ⇒ false; anything else ⇒ true.
   - Unbalanced `{{if}}` (forgiving, P4): unclosed ⇒ runs to end of block;
     stray `{{else}}`/`{{/if}}` ⇒ dropped; both record a lint warning in
     `state.warnings`. Never a panic, never a hang.
3. Evaluation scope rules (documented in code + REFERENCE):
   - Blocks are evaluated strictly in assembled order with one shared state.
   - Card fields (`description`, …), lore entries and marker contents are
     substituted **at their marker position** with the live state — preset
     mode only. Non-preset mode keeps today's up-front substitution
     untouched (invariant 1).
   - History and example messages are evaluated with a **read-only snapshot**
     of the state taken after the pre-history blocks; assignments inside
     messages are discarded, so a message can read vars but not rewrite the
     instructions that follow it.
4. `{{// …}}` comments: existing behaviour (to first `}}`) retained; lint
   flags a block whose comment marker is unterminated. Voyage's README block
   is a single `{{// … }}` with no inner `}}` (verified against the fixture).

**UI**

- None directly. The variables panel (F3) and lint (F10) surface the state.

**Challenges → resolution**

- *Branch/trim interplay* (`{{ trim }}{{ if }}…{{ /if }}` everywhere in
  Voyage) → structural filtering before substitution; dedicated tests
  reproducing Voyage's exact idiom, including empty-branch block removal.
- *Macros in card fields referencing vars set later* → order is the spec;
  a var read before assignment is simply false/empty (ST-like) and lint
  dry-run lists reads of never-assigned vars.
- *Divergence between preset/legacy field substitution* → legacy path is
  code-frozen by invariant 1; preset path is a separate branch (F4.1) with
  its own goldens. No shared mutable state between the branches.

**Tests**

Table-driven in `prompt.rs`: assign→if→else→negate→nested; assignment in
dropped branch; undefined var; `0/false/""` truthiness; setvar/getvar/incvar;
trim interplay; unclosed-if warning; snapshot isolation for history;
Voyage `⛔️ Variables` + one option + one conditional rule end-to-end.

---

### F3 — Activation and the `/preset` UI

**Implementation**

1. `PickKind::Presets` (`app/types.rs:157`); `/preset` command registered in
   `cmds.rs` (menu) and dispatched in `app/commands.rs`; help text updated
   in `ui/help.rs` and REFERENCE.
2. Picker (modelled on `app/sysprompt_ui.rs`): rows `+ new blank preset`,
   `none (no preset)`, then presets (`*` = active). Keys: `Enter` activate
   (radio semantics; picking `none` deactivates), `e` edit form, `d` delete
   (confirm; active preset cannot be deleted), `i` import (F1), `b` blocks,
   `v` variables, `l` lint.
3. Activation: write `presets/active`, reload the `App` snapshot
   (`Option<Preset>`), apply samplers per F5, status line reports preset
   name (+ sampler notes from F5, + count of lint warnings). The snapshot
   is loaded once per activation — hand edits to the JSON file take effect
   on re-activation or restart (documented; avoids reloading mid-generation).
   At startup, `app/lifecycle.rs` loads the active preset beside
   persona/sysprompt/formatting normalisation.
4. Preset form (reuse `CardModal`, like the sysprompt form): `name`,
   `apply_samplers` toggle, and a **Formats** group: `wi_format`,
   `scenario_format`, `personality_format`, `new_chat_prompt`,
   `new_example_chat_prompt`, `continue_nudge_prompt`, `continue_postfix`,
   `impersonation_prompt`. Validation follows the existing pattern:
   errors keep the editor open; odd-but-harmless text is accepted with a
   warning (P4).
5. Block manager (`b`): full-screen list in preset order (new screen module
   `app/preset_ui.rs`, following `fmttui.rs` structure). Row: enabled glyph,
   name, role, `depth N` for injected blocks, marker badge. Keys:
   `Space` toggle enabled (writes the order entry — single source of truth),
   `Enter` edit content in `CardModal`, `Ctrl+↑/↓` reorder, `a` add blank
   system block, `d` delete block (confirm; markers cannot be deleted),
   `/` filter/search (Voyage has 87 blocks; pattern from the `/api` model
   picker filter). Empty header blocks (`📍*`, `✏️*`) render as section
   rows and are not editable content.
6. Variables panel (`v`): dry-run the state machine over enabled blocks in
   order (no card needed — assignments are literal) and list final values,
   grouped by prefix (`setting_*`). Toggling a variable flips the **last
   assignment site** for it in block order (edit `= 1` ↔ `= 0` in that
   block's content) — block contents stay the single source of truth; if no
   assignment site exists, append one to the first block whose content is
   assignments (Voyage's `⛔️ Variables`), creating it at the top if absent.

**UI summary:** `/preset` → picker; `b` blocks; `v` variables; `e` form;
`l` lint; `i` import. Status line confirms every mutation
(`preset Voyage on · samplers applied · 2 lint warnings (l)`).

**Challenges → resolution**

- *87-block list usability* → filter + section headers; no paging invention,
  reuse `Picker` filtering/scroll patterns.
- *Toggle semantics confusion (order-enabled vs assignment value)* →
  variables panel edits assignments; block manager edits order-enabled.
  Both are shown where they are edited; F2's dry-run is the arbiter and the
  panel re-runs it after every change.
- *Deleting/editing the active preset mid-chat* → edits write the file and
  refresh the snapshot (same as `/system` edits applying immediately);
  deleting the active preset is refused with a message, like sysprompts.
- *Snapshot vs hand-edited file divergence* → documented; re-activating
  reloads. (Auto-reload per prompt was rejected: cost + mid-chat surprises.)

**Tests**

Picker activation/deactivation, delete-active refusal, block toggle/reorder
persistence round-trip, variables toggle flips dry-run value, form
validation keeps editor open, `presets/active` startup load.

---

### F4 — Ordered block assembly in the live builder

**Implementation**

1. `TgArgs` gains `preset: Option<&'a Preset>` (precedent: `standalone`,
   `card_copied`). Thread through the 3 production call sites
   (`generation.rs:23`, `prompt_view.rs:15`, `status.rs:88`); all other
   callers pass `None`. `/summarize` passes `None` always (it already
   excludes card/sysprompt on purpose).
2. `build_prompt` branches: preset present → `build_prompt_preset` sharing
   the already-computed pieces (lore activation, examples parsing, note
   composition, persona positions). Non-preset path is **not modified**
   (invariant 1, golden-pinned).
3. Marker expansion (D1 precedence; each marker's raw text is substituted
   with the live `MacroState` at its position):
   `main` → preset content, else tarpi sysprompt if set, else card
   `system_prompt` (only fills empties) · `worldInfoBefore/After` → lore
   entries joined per `wi_format` (wrapped once per marker, skipped if no
   entries) · `personaDescription` → persona iff `persona_position == 0`
   (today's rule; depth/note positions keep their existing inject paths) ·
   `charDescription` → card description · `charPersonality` →
   `personality_format` wrapping (skipped whole if personality empty) ·
   `scenario` → `scenario_format` wrapping · `dialogueExamples` → today's
   example formatting · `chatHistory` → history · `jailbreak` → preset
   content, else sysprompt `post_history`, else card PHI (fills empties only).
4. Emission into `Vec<HMsg>` in order:
   - `injection_position == 0` blocks → segments in order. Consecutive
     system segments are evaluated per-block (state order preserved) then,
     for the **text** path only, joined with `\n` before instruct wrapping
     (avoids `<|im_start|>system` spam per block). Chat path keeps separate
     messages unless `squash_system_messages` (then consecutive same-role
     system blocks merge — today's behaviour for the story string).
   - `injection_position == 1` blocks → today's `Inject` list with
     `(depth, role, injection_order, seq)`; merged stable-sorted with the
     existing injects (Author's Note, card depth prompt, persona@depth,
     lore@depth, vector memory) — existing sources keep today's behaviour.
   - Empty-after-evaluation blocks are skipped (Voyage's `📍` headers and
     gated-off rules disappear cleanly).
   - Post-history blocks (after the `chatHistory` marker) emit after the
     history and before the cue — Voyage's `🌿Rules recall` lands here.
   - `assistant_prefill`: chat path appends a trailing assistant message
     (skipped when continuing); text path appends to the cue tail. (Voyage:
     empty; included for preset generality.)
5. Continue / nudges / markers-with-text:
   - `continue_prefill == false` + preset: `/continue` sends
     `continue_nudge_prompt` as the final system/narrator segment *and* the
     continued text after the cue (text) / as last assistant turn (chat),
     with `continue_postfix` appended to the continued text. Prefill on ⇒
     today's behaviour exactly.
   - `new_chat_prompt`: emitted immediately before the history segment iff
     the (budgeted) history is empty.
   - `new_example_chat_prompt`: emitted before each example block when
     non-empty (both paths; text path currently uses `example_separator`
     from formatting — preset value wins when preset active).
   - `send_if_empty`: if non-empty, generation is fresh, not a continue,
     and the last kept message is the character's, append it as a user
     segment/message (legacy-builder semantics), subject to budget.
   - Regen/swipe nudge (`/regen <nudge>`) keeps today's behaviour and still
     lands last (after post-history blocks, before the cue).
6. Budgeting: static (pre+post) block chars are fixed cost exactly like
   today's `fixed_chars`; trimming order unchanged (examples unless pinned,
   then oldest history; newest message always kept). New `TgPrompt.warn:
   Option<String>` — set when fixed cost alone exceeds the budget — surfaced
   by generation status and the `/prompt` header. `split`/`view` offsets are
   recomputed from segment boundaries (split = history segment start;
   view = last `POST_MESSAGES` of the history segment) — the `/prompt`
   window's two-page contract is preserved.
7. Names (`names_behavior`, chat path only): `0` = no name fields/prefixes
   (today's chat behaviour), `1` = sanitized `name` field where legal
   (existing `sendable()` rules), `2` = `Name: content` prefix. Instruct
   `names_behavior` in `/formatting` remains a text-path-only setting.

**UI**

- No new screens. `/prompt` shows the fully evaluated prompt (already the
  debugging surface) with title suffix `· preset <name>` and the budget
  warning when set. `/preset` lint lists markers whose expansion is empty
  for the *current* card (informational).

**Challenges → resolution**

- *Instruct-wrapping explosion* (87 system blocks) → text-path join of
  consecutive system segments (F4.4); evaluated per-block first, so macro
  order is unaffected.
- *Examples/history budget interplay with many blocks* → reuse today's
  loop; preset blocks are accounted in `fixed_chars`; invariant 5 + warn.
- *Persona-position semantics vs marker presence* → today's gating kept
  (`persona_in_prompt` ⇔ position 0); marker emits nothing otherwise, and
  the existing depth/note/persona injects still fire — no double-send
  (existing `note::compose` rules untouched).
- *Legacy builder divergence* → it is not extended; its unique behaviours
  are ported here (D5) and it is deleted in Phase 4.

**Tests**

Mini-Voyage fixture (variables → option → conditional rule → markers →
post-history recall) golden for text and chat; depth-block placement;
empty-block skipping; budget (static preserved, oldest history trimmed,
warn set); continue-nudge on/off; `new_chat_prompt` only on empty history;
names_behavior ×3; squash on/off; **no-preset goldens byte-identical**.

---

### F5 — Sampler mapping from preset to connections

**Implementation**

1. Pure function `preset::sampler_map(&Preset, &dyn Provider) ->
   MapResult { set: Vec<(key, Value)>, dropped: Vec<String>, clamped: Vec<String> }`
   — table-driven, unit-tested per kind (following the existing
   `presets_cover_every_sampler` test patterns in each `conn/*`).
2. Mapping table (ST field → tarpi param key):
   `temperature, top_p, top_k, min_p, frequency_penalty, presence_penalty, seed`
   (same names everywhere they exist) ·
   `repetition_penalty` → llamacpp `repeat_penalty`, ollama `repeat_penalty`,
   openai/chat/openrouter `repetition_penalty` ·
   `openai_max_context` → `max_context` (all kinds) ·
   `openai_max_tokens` → openai/chat/openrouter `max_tokens`, llamacpp
   `n_predict`, ollama `num_predict` ·
   `stream_openai` → `stream` ·
   `top_a` → new param (below) ·
   `reasoning_effort`/`verbosity` (`auto` ⇒ omitted) and any embedded
   `logit_bias` → merged into `extra_body` for openai/chat/openrouter;
   dropped-with-note elsewhere ·
   `n` → dropped-with-note ("use swipes") · `bias_preset_selected` (name
   only in the export) → dropped-with-note unless `"Default (none)"`.
3. `top_a` support: add a `top_a` slider (0 = off, sent only when > 0,
   mirroring `top_k` handling) to openai/chat/openrouter and ollama
   (`options`); for llamacpp first verify `top_a` is accepted by
   `llama-server`'s `/completion` (spike: check server schema/docs) — if
   not accepted, llamacpp drops it with a note. No new field is ever sent
   to a server that hasn't been verified to accept it.
4. Raise max-tokens slider ceilings 8192 → 32768 (`max_tokens` openai,
   `n_predict` llamacpp, `num_predict` ollama) — Voyage wants 16384.
   Defaults unchanged; strict servers still only receive values the user
   or preset actually set (existing conditional-send rules).
5. Activation (D2): if `apply_samplers`, write mapped values into the
   **active connection only**, each passed through its `ParamDef::snap`
   (invariant 8), persist `api.yaml`, and report:
   `preset Voyage on · samplers: 7 set, 1 clamped (max_tokens 16384→32768 ok), top_a→extra_body`.
   (Wording finalised against existing status-line style.) Stamp the
   connection with the preset name so `/api` can hint
   "samplers set by preset Voyage" — new `Connection.preset_stamp` field,
   `#[serde(default, skip_serializing_if = "is_empty")]` (back-compatible
   `api.yaml`). Re-activation is idempotent (invariant 6).
6. Round-trip safety: preset file's sampler fields are never rewritten by
   activation — the connection is a *snapshot target*, the preset stays
   the source of truth. Switching preset A→B reapplies B's values
   (including re-snapping); B→none leaves the connection as-is (status
   says so; `/api` presets remain the manual reset).

**UI**

- `/preset` activation status line (above); form toggle `apply_samplers`.
- `/api` (`apitui.rs`): preset picker gains no new entries (existing
  Normal/Creative/Crazy stay); the connection header shows
  `preset_stamp` when present. Pressing `s` in `/api` clears the stamp if
  the user then hand-changes samplers (stamp = "untouched since preset").

**Challenges → resolution**

- *Per-kind key/behaviour divergence* → the mapping table is the only
  place that knows ST names; per-kind tests pin it (openrouter already
  strips `repeat_penalty` in its `build_body` — covered by existing tests).
- *Strict servers rejecting unfamiliar fields* → existing conditional-send
  discipline (`top_k`/`min_p` only when on) extended to `top_a`.
- *Surprise overwrite of hand-tuned samplers* → D2 toggle + explicit
  report + stamp; activation is a deliberate chat-level action like
  `/system` switching (immediate persist), documented in REFERENCE.

**Tests**

Mapping table per kind with Voyage's exact values; clamp cases
(`max_tokens` 16384 within new cap; absurd context snapped); drop notes
(`n`, bias name); activation idempotence; `api.yaml` round-trip with stamp.

---

### F6 — Regex scripts engine and tracker display

**Implementation**

1. New `src/regexscript.rs`. Parse ST's JS regex literal
   (`/pattern/flags`) into pattern + flags (`g` global, `i`, `m`, `s`, `u`
   ignored-with-note). Replacement supports `$1…$9`, `${name}`, `$$`
   (literal `$`); `trimStrings` applied first; `minDepth`/`maxDepth` limit
   application to messages within that distance of the end.
2. Engine per D3 decision gate, acceptance = the 7 Voyage scripts.
   Compilation is cached per loaded preset (compile once at activation,
   errors disable that script + lint — never panic). Caps (§3 invariant 7): ≤64
   scripts, pattern ≤8 KiB, input ≤64 KiB/message, ≤1000 replacements/message.
3. Placement semantics: `[1]` user messages, `[2]` AI messages (Voyage),
   `[4]` lore/world-info text (prompt path). Unknown placements are
   lint-noted and skipped (never guessed).
4. Display pass (`markdownOnly`): applied in the display substitution
   pipeline (`prompt::subst_display` analogue in the chat renderer), keyed
   by a cache of `(message hash, preset rev)` following the existing
   token-count cache pattern — transforms are **view-only** (P6). Applied
   to completed messages only; a streaming reply shows raw until it
   finishes, then settles (no regex over partial tracker blocks).
5. HTML→terminal rendering (D4, v1 allowlist): `<style>…</style>` removed
   entirely; `<details>/<summary>/<div>/<br>` unwrapped to text lines
   (tracker blocks become dim boxed heading lines via the prose renderer's
   span styles); `<font color="#rrggbb">text</font>` becomes a coloured
   span (new span kind in `ui/prose.rs`); all other tags stripped keeping
   text. Formatting Display gains `preset_display: native|raw`
   (default `native` when the active preset has display scripts).
6. Prompt pass (`promptOnly`, Phase 3b): same engine applied to history
   `HMsg` texts inside the preset builder (after macro evaluation, before
   budgeting), respecting `min/maxDepth` from the end. Voyage ships none,
   so this ships after the display path is proven.

**UI**

- Chat view: tracker blocks render as compact dim headers instead of raw
  `<!-- **scene**: … -->`; dialogue colour appears coloured.
- `/formatting` Display: `preset_display` toggle. `/preset` lint (`l`)
  lists scripts with compile errors / unsupported placements.
- Raw text is never lost: `raw` toggle, and the stored chat file always
  contains the model's verbatim reply.

**Challenges → resolution**

- *JS regex ≠ Rust regex* (lookbehind in dialogue-colour, JS group syntax,
  unicode `\d`) → D3 gate with the actual 7 patterns as fixtures; any
  pattern that cannot compile safely is disabled + linted, chat continues.
- *Backtracking blowups on hostile patterns* → linear engine preferred;
  fancy fallback only under caps; cooperative per-message budget (script
  skipped for that message after cap, linted once).
- *Per-redraw cost* → cached transforms; display pass is pure/deterministic
  per message (no clock/dice — same rule as `subst_display`).
- *HTML tag soup from arbitrary presets* → allowlist unwrapping only;
  unknown tags stripped, text kept; `<style>`/`<script>` dropped whole.
- *Mid-stream partially-emitted tracker* → display pass on completion only.

**Tests**

Fixture in/out for all 7 Voyage scripts (scene/location/NPC/news blocks,
tracker-end, dialogue colour, stylesheet removal); flags `g/i/m`;
`trimStrings`; depth limits; compile-error isolation; caps; cache
invalidation on preset change; stored chat text unchanged after display.

---

### F7 — Reasoning / thoughts handling

**Implementation**

1. Chat-completions parsing (`conn/chatcompletion.rs`): accept
   `delta.reasoning_content` / `delta.reasoning` and content parts of type
   `thinking`/`reasoning` as a new `Piece::Reason(String)` stream variant
   (other providers never emit it — no breakage). Text-completion formats:
   `<think>…</think>` inline in the reply text is handled at
   `clean_reply` time (below), not in providers.
2. Policy from the active preset (`show_thoughts`, default true when the
   field is absent — ST default):
   - `true`: reasoning is stored on the message as `extra.reasoning`
     (existing `extra` object precedent in `chat.rs`) and displayed as a
     dim block above the reply; it is **never** sent back in history.
   - `false`: reasoning is dropped at parse/clean time (not stored, not shown).
   - `<think>` inline: extraction buffers across stream chunks (same
     hold-back technique as `leakguard`), splitting tags that straddle
     chunks; an unclosed `<think>` at end-of-reply treats the rest as
     reasoning. Unclosed `<think>` with `show_thoughts=false` is stripped.
3. `reasoning_effort` / `verbosity`: mapped in F5 (`auto` ⇒ omitted).
4. Swipe/regen/continue of a message carrying `extra.reasoning`: a replaced
   reply regenerates its reasoning field with it (stale reasoning is
   dropped, never shown under new text) — handled where swipes replace
   message content (`chat.rs` swipe paths).

**UI**

- Reasoning block: dim, prefixed `thinking`, collapsed to its first lines
  with the existing disclosure affordances of the chat renderer (no new
  widget family). `show_thoughts=false` presets show nothing.
- No new settings screen; the preset field drives it (documented in the
  preset form help and REFERENCE).

**Challenges → resolution**

- *Chunk-split `<think>` tags* → buffering state machine in the stream
  loop, tested with split-at-every-offset fixtures.
- *Reasoning leaking into history* → invariant: history construction reads
  `mes` only, never `extra.reasoning`; test asserts the built prompt
  excludes it under both policies.
- *Provider variance in reasoning fields* → generous parser (several known
  spellings), unknown shapes ignored (today's behaviour).

**Tests**

Parser fixtures (chat deltas, content parts, split `<think>`), policy
on/off persistence, history-exclusion, swipe regeneration.

---

### F8 — `/impersonate`

**Implementation**

1. Command in `cmds.rs` + dispatch in `app/commands.rs` (`/imp` finds it).
2. Generation gains a small mode struct internal to `app/generation.rs`
   (`Normal | Continue | Impersonate`, replacing the loose
   `continue_last`/`nudge` pairing threading). Impersonate mode:
   - Builder: final segment/message is `impersonation_prompt` (from the
     active preset; without a preset the command answers
     `no impersonation prompt — set one in a preset` and does nothing).
   - Cue: text path ends with the *user* cue (`input_sequence`/user name);
     chat path ends with a user-role message holding the prompt.
3. Result handling: on completion the text goes into the input box
   (existing insertion path used for streamed partial input) and the status
   line says `impersonation in the box — edit and Enter to send`. Nothing
   is written to the chat file. Esc during generation keeps today's
   stop-and-discard semantics.

**UI**

- Menu entry `/impersonate` ("write your next message for you"); no
  keybinding in v1; help screen entry.

**Challenges → resolution**

- *Finish-path branching bugs* → mode struct + tests that the chat file is
  unchanged and the input box receives the text under both text/chat kinds.
- *Cue correctness per instruct template* → reuse the existing
  `format_instruct_chat(..., is_user=true)` path rather than hand-building
  strings.

**Tests**

Builder cue tests (ChatML + plain templates), finish→input-box test,
no-preset refusal, cancel leaves chat untouched.

---

### F9 — Sync and `import-st`

**Implementation**

1. Sync: add `preset` to `mirror::Scope` (`parse`/`names`, `mirror.rs:100+`),
   include `presets/*.json` when offered, `describe()` → "RP presets".
   `presets/active` is **not** synced (activation is a per-device choice —
   a peer must never flip this device's prompt mid-chat). `Scope::LEGACY`
   unchanged; `Scope::ALL` gains preset (update `mirror.rs` tests +
   `config.rs` sync-items help + README sync list). Conflict handling is
   the existing newer-wins + `.conflict-<time>` file behaviour — no new code.
2. `import-st`: spike first — determine what an ST server exposes
   (the active preset is in the `settings` payload the client already
   fetches; named presets may be listable via ST's preset endpoints).
   Implement best-effort in `src/api.rs` + `import_st.rs`: generous
   `Value` parsing (jv helpers), failures reported as counts like the
   sysprompt section, never failing the whole import. If named-preset
   listing isn't available for a server version, import the *active*
   preset only, named from the server if discoverable.

**UI**

- `sync: {items: […, preset]}` on the serving machine (existing mechanism).
- `import-st` output gains a `RP presets: …` summary line.

**Challenges → resolution**

- *ST endpoint variance across versions* → parser-level tests against
  fixture payloads (no live server in CI, matching existing `api.rs` tests);
  file import (F1) remains the primary, fully-tested path.
- *Syncing a preset whose samplers then auto-apply on the peer* →
  activation (incl. F5) is local and explicit; sync only delivers files.

**Tests**

Scope parse/names/LEGACY-unchanged, scanner includes `presets/*.json` but
not `presets/active`, fixture-based import-st preset parsing.

---

### F10 — Lint surface, `/prompt` transparency, docs

**Implementation**

1. `preset::lint` aggregators from F1/F5/F6 plus a **dry-run residue check**:
   build the prompt for the current card/chat (the `/prompt` path) with a
   collecting `MacroState`; any surviving `{{…}}` in static blocks, reads
   of never-assigned variables, and unclosed-condition warnings become lint
   entries (capped list, first N shown). This is the safety net that makes
   invariant 3 real for arbitrary presets.
2. `/prompt` title: `… · preset Voyage` when active; budget warning (F4)
   shown in the modal header.
3. Docs: REFERENCE.md gains an **RP presets** section (import, `/preset`
   window keys, precedence rule D1, sampler mapping table, regex/display
   behaviour, sync item, limits), command/help tables updated, README
   "what it can do" row + `/preset` in the command list, limits list
   updated (group chats/media still unsupported; pointer to §8).

**UI**

- `/preset` key `l`: lint list screen (title-cased like other pickers,
  scrollable, `q` back). Warnings also surface as a one-line status on
  activation/import so they are seen without opening anything.

**Challenges → resolution**

- *Lint noise on a valid preset* → levels (error/warn/note); only
  error-level blocks activation-time sampler application; warn/note never
  block chat. Voyage itself should lint clean of errors (its known quirks
  are notes).
- *Dry-run cost* → same build the status row already performs for token
  counts; no extra model calls (builds are local, tokenize requests are
  the existing cached ones — lint must not trigger network tokenize).

**Tests**

Lint fixtures (each Voyage quirk → expected note), residue detection,
`/prompt` title/warning, docs checklist in phase gates.

---

## 6. Phasing (each phase ends releasable, suite green)

| Phase | Contents | Exit gate |
|---|---|---|
| **0 — Foundation** | F1 (types, storage, import, lint skeleton); F5 slider-cap raise only | `tarpi import-preset` Voyage file: imports, dedups, lint notes printed; `cargo test` green; zero behaviour change (no active-preset code paths reachable) |
| **1 — Core prompt** | F2 macros; F3 activation/UI (picker, form, blocks, variables); F4 text-path assembly + formats + continue-nudge; D5 port-verification | Voyage active on a text backend: `/prompt` shows fully evaluated rules (no `{{…}}` residue), trackers raw in display (expected), no-preset goldens identical |
| **2 — Chat parity** | F4 chat path (names/squash/prefill/markers); F5 sampler activation; F8 impersonate; F7 reasoning | Voyage on Chat-completions + OpenAI kinds; sampler report verified per kind; thoughts policy tests pass |
| **3 — Display** | F6 regex engine + native tracker rendering; prompt-only scripts | All 7 Voyage scripts fixture-transformed & cached; `raw` toggle restores today's view; stored chats untouched |
| **4 — Sync & polish** | F9 sync + import-st; F10 docs/lint completion; D5 legacy-builder deletion | Sync scope tests; REFERENCE/README updated; legacy builder removed; full suite + manual smoke (§9) green |

---

## 7. Risk register

| Risk | Impact | Mitigation (where) |
|---|---|---|
| Preset-mode field substitution diverges from legacy mode | Wrong prompts in one path | Separate branch, frozen legacy path (invariant 1); golden tests per path |
| Static blocks starve history budget | Amnesiac chats / silently dropped rules | Invariant 5 + `warn` surface; fixed-cost accounting in F4.6 |
| Regex backtracking DoS from a hostile preset | Hang on every redraw | D3 linear-first, caps §3 invariant 7, compiled-once, per-message budget, display-only first |
| Conditional gating mis-evaluated (adult/tracker rules leak on) | Wrong-content prompts | F2 structural filtering + Voyage-fixture tests; dry-run residue lint (F10) |
| Sampler activation surprises (overwrites tuned connection) | User-visible behaviour change | D2 toggle, explicit report, stamp, idempotence (F5) |
| ST preset schema drifts (newer ST versions) | Import failures later | Flatten-extras round-trip (§3 invariant 10); generous defaults; lint lists unknown fields instead of failing |
| Two builders maintained | Permanent divergence | D5: port then delete legacy builder in Phase 4 |
| `/prompt` offsets wrong after block assembly | Broken debugging view | Segment-boundary computation (F4.6) + existing split/view tests ported |

---

## 8. Explicitly deferred

- **Group chats** — tarpi chats are single-character (`chats/<Name>/`);
  needs a chat-model redesign, not a preset feature. Preset group fields
  (`new_group_chat_prompt`, `group_nudge_prompt`, `{{group}}`) are parsed,
  lint-noted as ignored, and `{{group}}` expands to the character name
  (existing macro behaviour) in the meantime.
- **Media inlining** (`media_inlining`, `inline_image_quality`,
  `request_images*`) — no provider sends images today. Lint notes it as
  ignored on text backends. Revisit only with a multimodal connection kind.
- **Per-character `prompt_order` overrides** — ST keys orders by internal
  character ids tarpi cards don't carry. Global order (100001/100000) only.
- **Logit-bias presets** — the export carries only a bias *name*
  (`"Default (none)"`); nothing to apply. If a future export embeds
  definitions, F5's `extra_body` pass-through is the landing spot.
- **Tool calling / web search fields** — README limit stands; fields are
  preserved on round-trip and lint-noted as inactive.

---

## 9. Manual smoke checklist (run at each phase gate, in addition to `cargo test`)

- [x] No preset: start tarpi, chat on llamacpp + chat kinds, `/prompt` unchanged from before.
- [x] Import Voyage file twice → second is `skipped`; `--overwrite` → `updated`.
- [x] Activate Voyage: `/prompt` contains evaluated rules, no `{{` residue; `Rules recall` is the last block before the cue.
- [x] Toggle `setting_tracker_scene` off (variables panel): `/prompt` loses scene-sheet rules; tracker blocks stop (model-side).
- [x] Toggle Adult on/off changes only the adult blocks in `/prompt`.
- [x] Context overflow chat: oldest history drops, rules + recall remain, warning shows.
- [x] `/continue`, `/regen <nudge>`, `/swipe` behave per preset continue settings.
- [x] Switch connection kind (llamacpp ↔ chat): sampler report sane, no rejected fields.
- [x] (Phase 3) Trackers render natively; `preset_display: raw` restores raw text; chat file on disk unchanged.
- [x] (Phase 3+) Esc mid-reply, edit a tracker message, re-render — no stale transform.
- [x] (Phase 4) `tarpi serve` with `preset` in sync items: second device receives files, activation stays local.

---

## 10. Feature checklist

### Phase 0 — Foundation (F1, F5-cap)

- [x] F1.1 `src/preset.rs` types: `Preset`, `PromptBlock`, `OrderGroup`, `RegexScript`, flatten-extras round-trip
- [x] F1.1 Order-group selection (100001 → 100000 → file order); `prompts[].enabled` ignored (Voyage fixture test)
- [x] F1.2 Storage: `~/.config/tarpi/presets/<slug>.json` + `presets/active`; `config::presets_dir()`; atomic writes
- [x] F1.3 Import: `tarpi import-preset <file> [--name] [--overwrite]`; name from filename stem
- [x] F1.3 Dedup/skip-identical + overwrite semantics (sysprompt precedent)
- [x] F1.4 Generous parsing: defaults on missing/mistyped fields; unknown fields preserved
- [x] F1.5 `preset::lint` v1: duplicate ids, missing prompts, orphans (Voyage's 4), enabled-flag mismatch note
- [x] F1 caps: file ≤4 MiB, blocks ≤512, clean errors
- [x] F5-cap Raise max-tokens slider ceilings 8192→32768 (openai, llamacpp, ollama) + tests
- [x] Tests: parser round-trip (trimmed + full Voyage), dedup, caps, broken-JSON isolation

### Phase 1 — Core prompt (F2, F3, F4-text)

- [x] F2.1 `MacroState` + `subst_s` in `prompt.rs`; `subst()` unchanged for existing callers
- [x] F2.2 Assignments: `{{.x = v}}`, `{{setvar::…}}`; reads: `getvar/incvar/decvar`
- [x] F2.3 Structural `{{if}}`/`{{if !}}`/`{{else}}`/`{{/if}}` filter (nesting cap 32, forgiving + warnings); dropped-branch assignments never run
- [x] F2.4 Truthiness rules (`undefined/0/false/""` = false); snapshot-readonly evaluation for history/examples
- [x] F2 tests: Voyage idiom (`{{trim}}{{if}}…`), nested, unclosed-if warning, `⛔️ Variables` end-to-end
- [x] F3.1 `/preset` command + `PickKind::Presets` + help text
- [x] F3.2 Picker: activate/deactivate (`none` row), delete (active refused), import key `i`
- [x] F3.3 Activation lifecycle: `presets/active` load at startup, snapshot in `App`, status report
- [x] F3.4 Preset form: name, `apply_samplers`, Formats group fields (editor-open-on-error)
- [x] F3.5 Block manager: toggle/reorder/edit/add/delete/search; markers undeletable; section-header rows
- [x] F3.6 Variables panel: dry-run listing + toggle via last assignment site (create-in-Variables-block fallback)
- [x] F4.1 `TgArgs.preset` threaded through generation/prompt-view/status; summarize passes `None`
- [x] F4.2 No-preset goldens pinned byte-identical before branching
- [x] F4.3 Marker expansion with D1 precedence (preset > sysprompt > card, empties only); `wi/scenario/personality_format` applied, empty-skip
- [x] F4.4 `HMsg` emission in order; text-path system-join; depth blocks merged into existing `Inject` list (`injection_order` respected)
- [x] F4.5 Continue-nudge (`continue_prefill/postfix`), `new_chat_prompt` (empty history only), `new_example_chat_prompt`, `send_if_empty`
- [x] F4.6 Budget: static fixed-cost, `TgPrompt.warn` on overflow, `split`/`view` from segment boundaries
- [x] D5 (part): port legacy-builder behaviours (formats, nudge, send_if_empty) — verified, legacy still untouched
- [x] Tests: mini-Voyage goldens (text), budget/warn, continue on/off, no-preset regression

### Phase 2 — Chat parity (F4-chat, F5, F7, F8)

- [x] F4.7 Chat path: separate messages per block; marker expansion into turns (history/examples reuse)
- [x] F4.7 `squash_system_messages` honoured; `assistant_prefill` (chat + text tail)
- [x] F4.7 `names_behavior` 0/1/2 for chat messages (sanitized name field rules)
- [x] F5.1 `sampler_map` pure table function + report type
- [x] F5.3 `top_a` param (openai/chat/openrouter, ollama) sent only when >0; llamacpp: param added and sent only when >0 (llama.cpp ignores unknown fields, verified against its parser behaviour — no local `llama-server` in the harness)
- [x] F5.5 Activation applies snapped samplers to active connection, persists, stamps `Connection.preset_stamp`, idempotent; `/api` header hint + stamp clearing on hand-edit
- [x] F5 tests: mapping table per kind (Voyage values), clamp/drop notes, `api.yaml` stamp round-trip
- [x] F7.1 `Piece::Reason` + chat-delta reasoning extraction; `<think>` inline extraction with chunk-buffering
- [x] F7.2 `show_thoughts` policy: store `extra.reasoning` + dim display, or drop; never in history; swipe replaces reasoning
- [x] F7 tests: split-chunk `<think>`, policy on/off, history exclusion
- [x] F8 `/impersonate`: generation mode, user cue, result → input box, chat file untouched, no-preset refusal

### Phase 3 — Display (F6)

- [x] D3 gate: regex engine decision (linear-first; fancy-regex fallback only if needed) against the 7 Voyage patterns — decided: hybrid (`regex` + `fancy-regex` for lookaround), all 7 Voyage scripts compile and transform correctly in the live harness
- [x] F6.1 `src/regexscript.rs`: JS-literal parsing, flags, `$1/${name}/$$` replacement, `trimStrings`, depth limits, placement filter
- [x] F6.2 Compile-once cache at activation; compile errors disable script + lint; caps (§3 invariant 7) enforced
- [x] F6.4 Display pass (markdownOnly) non-mutating + cached by (message hash, preset rev); completed messages only
- [x] F6.5 HTML→terminal v1: strip `<style>`, unwrap details/summary/div/br to dim lines, `<font color>` → coloured span; `preset_display: native|raw` in formatting Display
- [x] F6.6 `promptOnly` scripts in preset builder (Phase 3b)
- [x] Tests: all 7 Voyage scripts fixture in/out, caps, compile-error isolation, cache invalidation, stored-chat invariance

### Phase 4 — Sync, lint completion, cleanup (F9, F10, D5)

- [x] F9.1 `mirror::Scope` gains `preset` (LEGACY unchanged, ALL updated); `presets/*.json` synced, `presets/active` excluded; describes/docs updated
- [x] F9.2 `import-st` presets: endpoint spike, best-effort import with counts, fixture parser tests
- [x] F10.1 Lint completion: sampler-map notes per active kind, regex errors, dry-run `{{…}}` residue + unassigned-var reads (no network tokenize)
- [x] F10.2 `/prompt` title suffix `· preset <name>`; budget warning in modal header
- [x] F10.3 Docs: REFERENCE "RP presets" section + mapping table; README command/feature rows; limits updated
- [x] D5 Delete `prompt::build_chat_completion` + `status.rs` `openai` branch (unreachable); suite green
- [x] Manual smoke (§9) all boxes; `cargo test` green; no-preset goldens still identical

### Deferred (tracked, not planned in this cycle)

- [ ] Group chats (chat-model redesign; Voyage group fields lint-noted as ignored until then)
- [ ] Media/image inlining (`media_inlining`, `request_images*`) — needs a multimodal provider kind
- [ ] Per-character `prompt_order` overrides (needs card-carried order ids)
- [ ] Logit-bias preset definitions (beyond name-only `bias_preset_selected`; `extra_body` pass-through exists)
- [ ] Tool calling / web search (README limit stands)
