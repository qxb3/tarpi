# Surfaces reference

Generated for SDK `plugin-sdk-v1.0.0`. Do not edit by hand.

## Built-in screen ids

- `chat`
- `startup_pick`
- `api`
- `formatting`
- `lore`
- `embedding`
- `presets`
- `char`
- `pick`
- `note`
- `memory`
- `summarize_prompt`
- `config`
- `models`
- `plugins`

`plugins` is host-only and exempt from all plugin hooks, layers, modals and input capture.

## Built-in modal ids

- `import_ask`
- `lore_ask`
- `greet_ask`
- `greet_edit`
- `image_modal`
- `card_modal`
- `pos_edit`
- `picker`
- `search`
- `prompt_view`
- `help`
- `persona_edit`
- `sys_edit`
- `note_edit`
- `vector_edit`
- `config_edit`
- `ask`

## Built-in slots

- `title.left`
- `title.right`
- `status.left`
- `status.right`
- `chat.before_messages`
- `chat.after_messages`
- `chat.before_message`
- `chat.after_message`
- `chat.before_composer`
- `chat.after_composer`
- `menu.footer`
- `screen.before_content`
- `screen.after_content`

Custom slot names are allowed inside plugin screens/modals (`slot.<name>`).

## Anchors

- `Screen`
- `Content`
- `ChatViewport`
- `Title`
- `Status`
- `Composer`
- `Menu`
- `Modal { id }`
- `ScreenId { id }`
- `Message { index }`
- `AfterMessage { index }`
- `MessageLine { index, line }`
- `BeforeComposer`
- `AfterComposer`
- `ScrollIndicator`
- `Absolute { x, y }`
- `Relative { base, dx, dy }`

## Bands and ordering

`Overlay` < `Hud` < `PluginModal` < `Tooltip`; within a band, higher `z_index` draws later, then plugin id, then registration order.
