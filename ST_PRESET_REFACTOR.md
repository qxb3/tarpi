# ST Preset Refactor

## What is this document?

This document is an audit of tarpi's RP preset implementation (`src/preset.rs`, `src/textgen/preset.rs`, `src/regexscript.rs`, `src/prompt.rs`, `src/presetstui.rs`, and related prompt/formatting code) against SillyTavern's Chat Completion preset and Prompt Manager implementation (SillyTavern 1.18.0, inspected at `/usr/share/sillytavern`, mainly `public/scripts/openai.js`, `PromptManager.js`, `script.js`, `extensions/regex/engine.js`, `world-info.js`, and the macro engine).

An RP preset in tarpi is meant to be a SillyTavern Chat Completion preset file (like Voyage): ordered prompt blocks, markers, format strings, behaviour switches, sampler fields, and regex scripts. This document records where tarpi currently diverges from SillyTavern, where tarpi's behaviour is broken on its own terms, and what needs to change to align or explicitly document intentional deviations.

## Why is it needed?

Presets imported from SillyTavern are the main way tarpi users bring over complex prompt setups. Small semantic differences (marker roles, example-message shape, new-chat prompts, continuation handling, regex placement numbers, persistent variables) change the actual prompt sent to the model and can make a preset that works well in SillyTavern behave very differently in tarpi, often silently.

The goal of the refactor is:

1. Make imported SillyTavern Chat Completion presets build the same prompt, as closely as the supported feature set allows.
2. Fix outright bugs in tarpi's own preset builder, parser, regex engine, macro engine, and UI.
3. Make remaining unsupported SillyTavern features explicit in lint/docs rather than silently ignored.
4. Keep existing tests green or intentionally update tests that currently encode divergent behaviour.

## High-impact prompt mismatches (`src/textgen/preset.rs`)

### 1. `new_chat_prompt` is only sent on an empty history

- Tarpi: `src/textgen/preset.rs:398-408` only inserts `new_chat_prompt` when `hist_was_empty`.
- SillyTavern: `populateChatHistory` in `openai.js:875-1080` always inserts a `system` message with `new_chat_prompt` at the **start of chat history**, whether history is empty or not.
- Effect: tarpi omits `[Start a new Chat]` from every non-empty conversation, which is the normal case.

### 2. Disabled or missing `chatHistory` does not disable history

- Tarpi: `src/textgen/preset.rs:309-312` appends `Seg::History` at the end if `chatHistory` was never seen, even if it is disabled or absent.
- SillyTavern: `populateChatHistory` returns early when `chatHistory` is not in the active prompt collection, so no chat history is sent.
- Effect: turning `chatHistory` off in a preset has no effect.

### 3. Dialogue examples are built in the wrong shape

- Tarpi: `src/textgen/preset.rs:529-549`, `src/textgen/chat_format.rs:36-99`.
- SillyTavern (`openai.js:646-662`, `1090-1127`):
  - each example block is preceded by a separate `system` message containing `new_example_chat_prompt` (default `[Example Chat]`);
  - every example line is a `system` message with `name` set to `example_user` or `example_assistant`.
- Tarpi:
  - turns examples into `user` / `assistant` messages with no names;
  - uses `new_example_chat_prompt` as a heading line that is stripped by `example_turn_blocks`, so `[Example Chat]` is never sent;
  - falls back to `power_user.context.example_separator` when `new_example_chat_prompt` is empty, whereas ST Chat Completion never uses `context.example_separator`.

### 4. `pin_examples` trimming priority is inverted

- Tarpi: `src/textgen/preset.rs:721-746`.
- SillyTavern:
  - with `pin_examples` **false**, history is added first and examples only get leftover budget;
  - with `pin_examples` **true**, examples are added before history (`openai.js:1326-1333`).
- Tarpi: whenever `pin_examples` is false, it drops **all examples before dropping any history**, keeping the opposite of ST's priority.

### 5. Markers ignore `role` and absolute/depth positioning

- Tarpi: `src/textgen/preset.rs:193-207`, `245-289`.
- SillyTavern merges marker prompts with the preset's marker entry and applies its `role`, `injection_position`, `injection_depth`, and `injection_order` (`openai.js:1465-1486`).
- Tarpi:
  - always creates `charDescription`, `charPersonality`, `scenario`, `personaDescription`, and World Info markers as `system` messages, ignoring the marker block's `role`;
  - excludes markers from depth injection via `!is_marker`, so a marker with `injection_position: 1` is emitted in order instead of injected at depth.
- SillyTavern also allows marker roles to be `user` or `assistant`, and absolute markers are injected through `populationInjectionPrompts`.

### 6. Card overrides and `forbid_overrides` are not implemented

- Tarpi: `src/textgen/preset.rs:51-76`, `210-244`.
- SillyTavern applies the card's `system_prompt` / `post_history_instructions` as overrides of `main` / `jailbreak` when `prefer_character_*` is true and `forbid_overrides` is false (`openai.js:1488-1503`).
- Tarpi:
  - ignores `forbid_overrides` completely;
  - only uses the card when the preset block's content is **empty**; a non-empty preset `main` never gets the card override;
  - sets `{{original}}` to the chosen prompt itself instead of the original preset prompt text.

### 7. Depth injection ignores `injection_order` and merges differently

- Tarpi: `src/textgen/instruct.rs:566-612`.
- SillyTavern groups injections by `injection_order` and emits separate messages per order group, processing higher orders first (`openai.js:793-866`).
- Tarpi flattens all blocks with the same `(depth, role)` into one message and sorts by ascending `injection_order`.
- SillyTavern appends extension prompts (Author's Note, lore depth, persona depth, depth prompt, vector memory) only into the order-`100` group, after preset blocks of that order; tarpi appends them indiscriminately to the same merged message.
- SillyTavern trims the final joined injection; tarpi only `trim_start()`s it.

### 8. Continuation / prefill / impersonation behavior differs from SillyTavern

- Tarpi: `src/textgen/preset.rs:468-516`, `561-579`, `678-696`.
- **Continue nudge role:** ST sends the continued message then a `system` continue-nudge message (`openai.js:898-917`). Tarpi sends the partial as `assistant` and the nudge as a **`user`** message for chat connections.
- **Continue postfix:** ST only appends `continue_postfix` in `script.js:4918-4920`, and only when the message does not already end in a space; it is not appended to the prompt's message content. Tarpi unconditionally appends it to `cont_text` (`preset.rs:561-569`).
- **`continue_prefill`:** ST prepends `assistant_prefill` to the continued message content in `continue_prefill` mode (and only for Claude). Tarpi suppresses `assistant_prefill` whenever continuing and sends continuation text without it.
- **Normal `assistant_prefill`:** ST only sends it as a separate request field for Claude (`openai.js:2816-2820`). Tarpi appends it as a trailing assistant message on all chat-completion backends.
- **`assistant_impersonation`:** not parsed into `Preset` and never used. ST uses it for Claude impersonation prefill.
- **Impersonation prompt:** ST sends `impersonation_prompt` as a **`system`** control message (`openai.js:1215-1217`, `1373`). Tarpi sends it as a **`user`** message (`preset.rs:510-511`).

### 9. `squash_system_messages` does not match SillyTavern

- Tarpi: `src/textgen/preset.rs:637-648`.
- SillyTavern squashes the flattened message list after assembly, excludes `newMainChat` / `newChat` / `groupNudge`, requires no `name`, and drops empty system messages (`openai.js:3827-3860`).
- Tarpi:
  - only squashes `Seg::Fixed` system messages before history;
  - never squashes system messages inside history / depth injections;
  - can squash `new_chat_prompt` with an adjacent system block;
  - does not apply ST's exclusion/name checks.
- SillyTavern also applies squashing only on live requests, not during dry-run prompt inspection.

### 10. `names_behavior` is applied to more than history and is not sanitized

- Tarpi: `src/textgen/chat_format.rs:100-132`, `src/textgen/preset.rs:650-677`.
- SillyTavern applies names behaviour in `setOpenAIMessages` only to chat history (`openai.js:586-636`); prompt blocks and injected messages are not prefixed or renamed.
- Tarpi calls `hmsg_to_chat` for fixed blocks, injected messages, and history, so:
  - `names_behavior == 2` prefixes fixed `user`/`assistant` prompt blocks and depth injections with `Name:`;
  - `names_behavior == 1` adds `name` to fixed blocks/depth messages;
  - names are sent unsanitized, while ST sanitizes via `sanitizeName()` (`[^a-zA-Z0-9_]` → `_`, max 64);
  - ST sends `name` for all history messages in COMPLETION mode, while tarpi only does so for user/character names and prefixes third-party names;
  - `names_behavior == -1` (ST's NONE) is not accepted by the UI and is conflated with other fallback behaviour.

### 11. All chat content is `trim_end()`-ed

- Tarpi: `src/textgen/chat_format.rs:101`.
- SillyTavern preserves message/block content whitespace exactly (except explicit cleanup).
- Tarpi strips trailing whitespace/newlines from every history message and fixed block, including preset prompt text.

## Format / World Info / marker bugs

### 12. `wi_format` replacement is wrong

- Tarpi: `src/textgen/preset.rs:161-167`.
- SillyTavern `formatWorldInfo` uses `stringFormat(format, value)`: replaces **all** `{n}` occurrences with the value, and if the format is non-empty without `{0}` it returns the format only.
- Tarpi replaces only the first literal `{0}` and, if `{0}` is absent, appends the entries after a newline.

### 13. `scenario_format` / `personality_format` and `/system` fallback differ

- Tarpi: `src/textgen/preset.rs:51-76`, `251-273`.
- SillyTavern applies the card system prompt override to `main` regardless of whether the preset's `main` is non-empty (subject to `forbid_overrides` / `prefer_character_prompt`).
- Tarpi only falls back to `/system`/card when `main`/`jailbreak` is empty.
- SillyTavern Chat Completion does not use `power_user.sysprompt`; tarpi does fall back to it for empty blocks.
- `prefer_character_prompt` / `prefer_character_jailbreak` semantics are reversed relative to ST: in ST they control card override of preset content; in tarpi they only choose the fallback when preset content is empty.

### 14. Author's Note "before prompt" placement is wrong for presets

- Tarpi: `src/textgen/preset.rs:323-331`.
- SillyTavern inserts a `BEFORE_PROMPT` note at the start of the `main` collection (`injectToMain`), immediately before `main`, after any earlier blocks such as World Info.
- Tarpi inserts it at index 0 of all segments, before everything.
- For `IN_PROMPT`, if `main` is empty/disabled, ST still inserts relative to `main`'s position; tarpi falls back to right before history.

## Preset loading / defaults / storage

### 15. Wrong defaults for SillyTavern settings

- Tarpi: `src/preset.rs:35-37`, `142`, `342-355`, `622-638`.
- `continue_nudge_prompt` defaults to tarpi's long custom prompt; ST default is `[Continue your last message without repeating its original content.]`.
- `continue_postfix` defaults to `""`; ST default is `" "`.
- `DEFAULT_IMPERSONATION_PROMPT` has an extra `Write 1 reply only.` not present in ST's default.
- `wi_format` / `scenario_format` / `personality_format` default to `""` instead of ST's `"{0}"`, `"{{scenario}}"`, `"{{personality}}"`.

### 16. Missing `prompt_order` is handled oppositely

- Tarpi: `src/preset.rs:710-742`, `src/preset.rs:1096-1100`.
- SillyTavern sanitizes to its default prompt order (`promptManagerDefaultPromptOrder`) and adds missing default system prompts (`sanitizeServiceSettings`, `checkForMissingPrompts`).
- Tarpi treats all prompt blocks in file order as enabled when no order exists. The lint message ("blocks run in file order") is therefore wrong relative to ST.

### 17. Stock marker set differs in `starter()` / `none_preset()`

- Tarpi: `src/preset.rs:51-120`.
- `starter_blocks()` sets `marker: true` on `main` and `jailbreak`.
- SillyTavern's default `main` / `jailbreak` are editable system prompts with no marker flag.
- Because `presetstui.rs:1434` refuses to edit any `marker` block, users cannot edit `main` or `jailbreak` in the built-in `none` preset or newly created presets.
- Tarpi also writes `marker: true` on `main`/`jailbreak` when saving/exporting, which is not ST's shape.

### 18. ST fields parsed but unused / unsupported without lint clarity

- `forbid_overrides` is parsed but never checked in the builder.
- `assistant_impersonation` is not represented in `Preset` (only preserved in `extra`) and is never used.
- `injection_trigger` blocks are skipped entirely rather than filtered by generation type.
- `delete_block` (`src/preset.rs:842-854`) allows deleting a custom `system_prompt: true` block; ST only allows deletion when `system_prompt === false`.

### 19. Lint noise / false claims

- Tarpi: `src/preset.rs:1120-1139`.
- Stock ST `Default.json` contains non-empty `new_group_chat_prompt` and `group_nudge_prompt`, so tarpi warns "group-chat prompts present" on the standard ST default preset.
- `media_inlining: true` is the ST default and likewise gets warned on stock presets.
- The `no prompt_order` note claims file order, contrary to ST's default-order sanitization.

## Regex-script mismatches (`src/regexscript.rs`)

### 20. World Info placement is the wrong number

- Tarpi: `src/textgen/preset.rs:149`, `446` uses placement `4`.
- SillyTavern: `regex_placement.WORLD_INFO = 5` (`extensions/regex/engine.js:281-292`); placement `4` is legacy `sendAs`.
- Effect: scripts targeting World Info never run, and legacy placement-4 scripts wrongly run on lore.

### 21. Depth filtering semantics differ

- Tarpi: `src/regexscript.rs:386-393`.
- SillyTavern only checks `minDepth` / `maxDepth` when `depth` is a number; when depth is null it runs the script.
- Tarpi returns `false` for depth-limited scripts when `depth_from_end` is `None`. Tarpi passes `None` for all lore entries, so depth-limited regex scripts never run on World Info/lore.
- SillyTavern passes the lore entry's depth for `atDepth` entries and null for before/after entries.

### 22. Macro substitution is missing in regex scripts

- Tarpi: `src/regexscript.rs:270+`.
- SillyTavern supports `substituteRegex` (`NONE` / `RAW` / `ESCAPED`) for `findRegex`, substitutes macros in `replaceString` after group expansion, and substitutes macros in `trimStrings` (`extensions/regex/engine.js:391-465`).
- Tarpi ignores `substituteRegex`, does not expand macros in replacement output, and does not expand macros in trim strings.

### 23. `markdownOnly` / `promptOnly` gating is wrong

- Tarpi: `src/regexscript.rs:481-509`.
- SillyTavern runs a script when:
  - `markdownOnly && isMarkdown`;
  - `promptOnly && isPrompt`;
  - or neither flag, and neither context.
- Tarpi skips any `promptOnly` script in display, even when `markdownOnly` is also true; ST runs a both-flags script in both display and prompt.
- Tarpi runs plain scripts in both display and prompt; ST only runs those when neither `isMarkdown` nor `isPrompt` (they transform stored content at generation/input time).
- `runOnEdit` is ignored.

## Macros / variables (`src/prompt.rs`)

### 24. Variables are ephemeral, while SillyTavern variables persist

- Tarpi: `src/prompt.rs:250-312`.
- SillyTavern local variables are stored in `chat_metadata.variables` and global variables in `extension_settings.variables.global`; assignments persist across prompt builds and even when the assigning prompt is later disabled.
- Tarpi's `MacroState` is created fresh for every prompt build and discarded; assignments in history are explicitly discarded via `snapshot()`.
- Consequence: presets relying on persistent state (`setvar` in one generation, read in a later generation/history) behave differently.

### 25. Missing SillyTavern macro features

- Tarpi: `src/prompt.rs:387-442`.
- Tarpi supports `.var`, `setvar/getvar/incvar/decvar`, and simple `{{if .x}}` / `{{if !.x}}`.
- SillyTavern also supports `$globalVar`, `setglobalvar/getglobalvar/incglobalvar/decglobalvar`, `addvar/addglobalvar`, `hasvar/deletevar`, comparisons/compound operators in variable shorthand, nested/recursive conditions, inline `{{if cond::then}}`, and many character/context macros (`charPrompt`, `charInstruction`, `charDepthPrompt`, `firstMessage`, `greeting`, etc.).
- Unknown macros are left literally in tarpi prompts; ST resolves or strips many of them.

## Chat stop strings / budgeting

### 26. Chat Completion stop strings include settings SillyTavern does not send

- Tarpi: `src/textgen/preset.rs:587-604`.
- SillyTavern Chat Completion requests use only `getCustomStoppingStrings()`, capped per provider (e.g. 4 for OpenAI), with source-specific handling (`openai.js:2753` etc.).
- Tarpi also adds `names_as_stop_strings` and `single_line` stops for chat requests, and does not apply ST's provider caps. (ST's `getStoppingStrings` early-returns `getCustomStoppingStrings()` for `main_api === 'openai'`.)

### 27. Budget source and overflow behavior differ

- Tarpi: `src/textgen/preset.rs:552-560`, `721-747`.
- SillyTavern uses the preset's `openai_max_context` / `openai_max_tokens` directly for `setTokenBudget`.
- Tarpi uses the active connection's `context_window()` / `reply_budget()`, which only matches if sampler application succeeded and was not clamped/dropped.
- SillyTavern throws `TokenBudgetExceededError` when mandatory prompts exceed the budget; tarpi warns and still sends an over-budget prompt.
- Tarpi always keeps at least one history message (`hist_from + 1 < hist_chat.len()`); ST can drop the history entirely if the newest message does not fit.

## UI bugs (`src/presetstui.rs`)

### 28. All text fields are trimmed on save

- Tarpi: `src/presetstui.rs:189-214`, `329-349`.
- `PresetField::set` does `let t = text.trim().to_string()` for every field. This makes it impossible to set `continue_postfix` to `" "` or `"\n"` — the exact ST values it is meant to hold.
- `BlockField::Content` and `save_block` also `trim()` block content (`presetstui.rs:332`, `1347`), silently removing leading/trailing whitespace/newlines from prompt blocks.

### 29. New preset starts with uneditable `main` / `jailbreak`

- Tarpi: `src/presetstui.rs:843`, `1434-1440`; root cause in `Preset::starter()` above.
- A newly created preset (and the built-in `none` preset) uses marker blocks for `main` and `jailbreak`, but the block editor refuses to edit any marker block.

### 30. `names_behavior` UI only permits 0–2

- Tarpi: `src/presetstui.rs:204-210`, `224-227`.
- SillyTavern supports `-1` (`NONE`) as well as `0` / `1` / `2`.

### 31. No form field for `show_thoughts`

- `PRESET_FIELDS` omits it even though the builder / reasoning path reads it.

### 32. Preset variable panel is not SillyTavern local-variable editing

- Tarpi: `src/preset.rs:856-921`, `presetstui.rs:1675-1710`.
- It rewrites literal `{{ .var = ... }}` assignments in preset blocks.
- In SillyTavern those assignments operate on persistent chat/global variables, not on preset text.

## Smaller issues

### 33. Unbounded injection depth can hang a prompt build

- Tarpi: `src/textgen/instruct.rs:570-573`.
- `max_depth` comes from `block.injection_depth.max(0) as usize`; a hand-edited or hostile preset with a huge `injection_depth` loops up to that value.
- The UI accepts any non-negative `i64`.
- SillyTavern bounds depth by `MAX_INJECTION_DEPTH` (10000).

### 34. `clear_preset_samplers` fallback leaves some preset effects behind

- Tarpi: `src/preset.rs:1708-1776`.
- When the old preset file is gone, `KNOWN_SAMPLER_KEYS` omits `stream`, `verbosity`, `logit_bias` / `extra_body`, and provider-specific predict keys such as `num_predict` / `n_predict`.
- Old stream/extra-body settings can survive a preset switch.
- It also finds the old preset by display name (`p.name == old_name`), which fails after a rename or with duplicate names.

### 35. Sampler/preset fields not mapped

- Tarpi: `src/preset.rs:1571-1655`.
- ST presets also carry connection/model selection, `max_context_unlocked`, `show_thoughts`, `media_inlining`, etc.
- Tarpi intentionally drops most of them, but `show_thoughts` behaves differently: ST uses it as request `include_reasoning`; tarpi uses it to decide whether to store/display reasoning.
- `max_context_unlocked` is ignored.

## Implementation status

All findings below have been addressed in code and covered by unit tests (`cargo test`, 814 tests) and the live PTY harness (`cargo run -p live-harness -- --suite all`). The checkbox list at the end tracks the completed work.

## Documented deviations and remaining field mapping

A few SillyTavern behaviours are intentionally mapped to tarpi's architecture rather than copied byte-for-byte:

- **Mandatory-prompt overflow:** ST throws `TokenBudgetExceededError` when mandatory prompts exceed the context budget. tarpi drops all trimmable history/examples first, then warns on the prompt's warn line and still sends the prompt (there is no failed-generation path in the builder). This is the warning-and-send deviation allowed by item 27.
- **Built-in `none` preset:** `none` is tarpi's classic prompt expressed as a preset. Imported presets no longer fall back to `power_user.sysprompt` for an empty `main` / `jailbreak`, but `none` deliberately keeps the old `/system` + card fallback so the classic experience is unchanged.
- **Preset budget source:** `openai_max_context` / `openai_max_tokens` are used when present in the preset (ST-compatible); when absent the active connection's `context_window()` / `reply_budget()` are used, so presets without ST's budget fields still work with `/api`.
- **Continue postfix:** the field is parsed, preserved and now only applied to continuation output when continuing and the continued message does not end in a space (matching ST's `script.js` condition). It is not inserted into prompt message content; continuation joining still uses tarpi's overlap/word-boundary logic.
- **Claude prefill detection:** tarpi has no separate Anthropic connection kind; `assistant_prefill` / `continue_prefill` / `assistant_impersonation` use the ST Claude request-field path (`assistant_prefill` top-level field) when the active model or URL identifies Claude/Anthropic, and send no trailing assistant message otherwise.
- **Provider stop-string caps:** Chat Completion requests use custom stopping strings only. Non-Claude Chat requests cap at OpenAI's 4 strings; Claude-style endpoints are uncapped.
- **`show_thoughts`:** mapped to tarpi's reasoning retention/display switch (with the `/formatting` thinking-display setting deciding visibility), not an `include_reasoning` request field; the form now exposes it.
- **`max_context_unlocked`:** ST uses this only for its UI slider cap; tarpi documents this with a lint note when true and continues to use the connection/preset context limit.
- **Connection/model/media/tool fields:** ST preset fields such as model selectors, `media_inlining`, `function_calling`, `enable_web_search`, `request_*`, and `bias_preset_selected` remain preserved verbatim in the preset's `extra` map for round-tripping. Stock defaults (`media_inlining: true`, default group prompts) are no longer lint noise; non-default unsupported flags are reported by lint. `stream_openai`, `reasoning_effort`, `verbosity`, `logit_bias` and sampler fields are mapped through `sampler_map` where the provider supports them.
- **Regex variable macros:** regex find/replace/trim macros run through the stateful macro engine (including `{{getvar}}`, conditionals, and variable shorthand) seeded from the chat/global variable maps; `substituteRegex` uses the effective expanded flags, and macro escaping is supported for literal `\{{...}}` text.
- **Unknown macro stripping:** the preset builder strips unresolved `{{...}}` syntax so it cannot leak to the model, while `\\{{...}}` is supported as an escaped literal. Scripts remain linted for residue before stripping.

## Checklist

### Prompt assembly

- [x] Send `new_chat_prompt` at the start of chat history on every request, not only when history is empty.
- [x] Respect a disabled or missing `chatHistory` marker (send no chat history instead of appending it at the end).
- [x] Build chat-completion examples as SillyTavern does: separate `new_example_chat_prompt` system message before each block, and `system` example messages named `example_user` / `example_assistant`.
- [x] Stop using `power_user.context.example_separator` in Chat Completion preset example parsing.
- [x] Match SillyTavern's `pin_examples` budget priority: with pinning off, history gets budget first and examples fit in leftovers; with pinning on, examples are added first.
- [x] Apply marker block `role` to `charDescription`, `charPersonality`, `scenario`, `personaDescription`, and World Info markers.
- [x] Support absolute/depth-position marker blocks instead of excluding markers from depth injection.
- [x] Implement character card `main` / `jailbreak` overrides with `forbid_overrides` and `prefer_character_*` semantics matching ST.
- [x] Pass the original preset prompt to `{{original}}` when applying card overrides.
- [x] Stop falling back to `power_user.sysprompt` for empty `main` / `jailbreak` in preset Chat Completion mode (or document as intentional deviation).
- [x] Rework depth injection to preserve `injection_order` groups and emit separate role/order messages as ST does.
- [x] Merge extension prompts (Author's Note, lore depth, persona depth, depth prompt, vector memory) only into the order-100 group and trim like ST.
- [x] Fix continuation: send continue nudge as a `system` message, apply `continue_postfix` only under ST's conditions, and handle `continue_prefill` / `assistant_prefill` / `assistant_impersonation` per provider.
- [x] Send `impersonation_prompt` as a `system` control message for Chat Completion presets; support `assistant_impersonation` where applicable.
- [x] Implement `squash_system_messages` on the flattened final message list with ST's exclusions and no-name rule, and only on live requests.
- [x] Restrict `names_behavior` to chat history; do not prefix/rename fixed prompt blocks or injected messages.
- [x] Sanitize `name` fields and handle all history speakers according to ST's COMPLETION/DEFAULT/CONTENT modes.
- [x] Stop `trim_end()`-ing chat message and fixed-block content.

### Formats / markers / notes

- [x] Replace `wi_format` `{0}` handling with ST's global `{n}` replacement semantics and no-`{0}` behavior.
- [x] Align `scenario_format` / `personality_format` application with ST.
- [x] Fix Author's Note `BEFORE_PROMPT` placement to insert before `main` (in the main collection), and keep `IN_PROMPT` relative to `main` even when `main` is empty.

### Loading / defaults / storage

- [x] Fix default `continue_nudge_prompt`, `continue_postfix`, impersonation prompt, and format strings to match ST.
- [x] When `prompt_order` is missing, apply ST's default prompt order and missing-prompt sanitization instead of file-order-all-enabled.
- [x] Remove `marker: true` from `main` and `jailbreak` in `starter_blocks()` / `none_preset()` and preserve ST's editable prompt shape.
- [x] Implement or explicitly lint `forbid_overrides`, `injection_trigger`, and `assistant_impersonation`.
- [x] Restrict block deletion to match ST (`system_prompt === false` only).
- [x] Fix lint false positives for stock ST defaults (`group_nudge_prompt`, `new_group_chat_prompt`, `media_inlining`, missing `prompt_order` message).

### Regex scripts

- [x] Use placement `5` for World Info / lore regex scripts, not `4`.
- [x] Match ST's depth filtering semantics (no depth checks when depth is `None`/null; pass at-depth lore depth for at-depth entries).
- [x] Implement `substituteRegex` (`NONE` / `RAW` / `ESCAPED`) and macro substitution in regex find/replacement/trim strings.
- [x] Fix `markdownOnly` / `promptOnly` / plain-script selection to match `getRegexedString`.
- [x] Implement `runOnEdit` behavior or document the limitation.

### Macros / variables

- [x] Decide and implement the variable model: persistent chat/global variables like ST, or an explicitly documented preset-local model.
- [x] Add missing ST variable and macro features (global `$var`, `setglobalvar` / `getglobalvar` / `incglobalvar` / `decglobalvar`, `addvar`, `hasvar`, `deletevar`, compound variable expressions, nested/inline conditionals, character/context macros).
- [x] Stop sending unknown macros literally to the model (strip/warn or expand).

### Stop strings / budget

- [x] Send only custom stopping strings for Chat Completion requests, respecting provider-specific caps and source behavior.
- [x] Use preset `openai_max_context` / `openai_max_tokens` for preset budgeting, or explicitly map and document the connection-budget model.
- [x] Match ST's mandatory-prompt overflow behavior (or document the warning-and-send deviation).

### UI

- [x] Do not trim preset form fields on save; in particular preserve whitespace in `continue_postfix` and prompt blocks.
- [x] Allow editing `main` / `jailbreak` in `none` and newly created presets.
- [x] Allow `names_behavior == -1` in the UI.
- [x] Add a `show_thoughts` form control.
- [x] Align or relabel the variables panel so it is clear whether it edits preset text assignments or persistent ST-style variables.

### Robustness / samplers

- [x] Cap or clamp `injection_depth` in the builder and UI to avoid unbounded loops/hangs.
- [x] Clear all previously applied sampler keys on fallback, including stream/verbosity/extra-body/provider-specific predict keys, and resolve the old preset by ID rather than display name.
- [x] Map or explicitly document remaining preset fields (`max_context_unlocked`, `show_thoughts`, connection/model fields, media/tool flags).

## Verification

- Unit tests: `cargo test` (814 tests, all passing), including new coverage for ST examples, card overrides, depth order groups, marker roles/depth, continuation/prefill/impersonation, squashing dry-run exclusions, names behavior sanitization, whitespace preservation, WI formats, note placement, persistent variables/macros, regex placement/macros/depth/gating/runOnEdit, UI whitespace/depth/names/show_thoughts, missing prompt_order sanitization, lint defaults, sampler clearing, and preset budgeting.
- Live harness: `cargo run -p live-harness -- --suite all` (all scenarios passing).
