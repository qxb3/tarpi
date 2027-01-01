# Operations reference

Generated from the universal operation registry in `tarpi-plugin-protocol` (SDK `plugin-sdk-v1.1.0`). Do not edit by hand.

Every operation accepts an object input, has a JSON schema derived from the catalog, runs `operation.<name>.before` (rewrite/cancel/handled) and `operation.<name>.after` (observe/replace result), validates input/output, and is invokable through the queued API (`operation.queue` / `operation.batch`). Plugin-registered operations are added at runtime; they cannot replace built-ins.

| Operation | Domain | Mutates | Description |
| --- | --- | --- | --- |
| `ui.status` | ui | yes | Set a transient status line. |
| `ui.redraw` | ui | yes | Request a redraw. |
| `ui.effect` | ui | yes | Queue a host effect (clipboard, mouse, clear, bytes). |
| `ui.open_screen` | ui | yes | Open a built-in manager screen. |
| `ui.close_screen` | ui | yes | Close the current manager screen. |
| `ui.open_modal` | ui | yes | Open a built-in modal. |
| `ui.close_modal` | ui | yes | Close the active modal. |
| `ui.set_input` | composer | yes | Replace the composer draft. |
| `ui.set_mouse` | ui | yes | Enable/disable mouse reporting. |
| `composer.submit` | composer | yes | Submit the current draft. |
| `composer.edit` | composer | yes | Edit the composer draft. |
| `chat.open` | chat | yes | Open a chat by file id. |
| `chat.create` | chat | yes | Create a new chat for a character. |
| `chat.delete` | chat | yes | Delete a chat. |
| `chat.rename` | chat | yes | Rename a chat. |
| `chat.save` | chat | yes | Save the current chat through the writer path. |
| `chat.set_one_shot` | chat | yes | Set the one-shot mode flag. |
| `chat.snapshot` | chat | no | Read a paginated chat/message snapshot. |
| `message.insert` | message | yes | Insert a message at an index. |
| `message.update` | message | yes | Update message fields. |
| `message.delete` | message | yes | Delete a message. |
| `message.edit` | message | yes | Commit an edit to a message. |
| `message.swipe_next` | swipe | yes | Select the next swipe. |
| `message.swipe_prev` | swipe | yes | Select the previous swipe. |
| `message.swipe_add` | swipe | yes | Add a swipe. |
| `message.swipe_delete` | swipe | yes | Delete a swipe. |
| `message.branch` | branch | yes | Create or select a branch. |
| `message.undo` | message | yes | Delete the last message(s). |
| `chat.summary` | summary | yes | Run a summary pass. |
| `memory.update` | memory | yes | Update vector memory state. |
| `generation.start` | generation | yes | Start a generation request. |
| `generation.regenerate` | generation | yes | Regenerate the last reply. |
| `generation.swipe` | generation | yes | Generate a new swipe. |
| `generation.continue` | generation | yes | Continue the last reply. |
| `generation.impersonate` | generation | yes | Generate the user's next message. |
| `generation.cancel` | generation | yes | Stop the current generation. |
| `generation.deliver` | generation | yes | Deliver a synthetic stream to a job. |
| `prompt.build` | prompt | yes | Build the prompt for the current chat. |
| `prompt.preview` | prompt | no | Read the built prompt preview. |
| `character.list` | character | no | List character cards. |
| `character.read` | character | no | Read a character card. |
| `character.create` | character | yes | Create a character card. |
| `character.update` | character | yes | Update a character card. |
| `character.delete` | character | yes | Delete a character card. |
| `character.switch` | character | yes | Switch active character. |
| `character.import` | character | yes | Import a character card. |
| `character.export` | character | no | Export a character card. |
| `greeting.add` | greeting | yes | Add an alternate greeting. |
| `greeting.select` | greeting | yes | Select a greeting. |
| `greeting.delete` | greeting | yes | Delete a greeting. |
| `lore.list` | lore | no | List lorebooks. |
| `lore.read` | lore | no | Read a lorebook. |
| `lore.create` | lore | yes | Create a lorebook. |
| `lore.update` | lore | yes | Update a lorebook or entry. |
| `lore.delete` | lore | yes | Delete a lorebook or entry. |
| `lore.import` | lore | yes | Import a lorebook. |
| `preset.list` | preset | no | List presets. |
| `preset.select` | preset | yes | Activate a preset. |
| `preset.save` | preset | yes | Save a preset. |
| `preset.delete` | preset | yes | Delete a preset. |
| `persona.list` | persona | no | List personas. |
| `persona.select` | persona | yes | Select the active persona. |
| `persona.save` | persona | yes | Save a persona. |
| `persona.delete` | persona | yes | Delete a persona. |
| `system.read` | system | no | Read the system prompt. |
| `system.write` | system | yes | Write the system prompt. |
| `formatting.read` | formatting | no | Read formatting settings. |
| `formatting.write` | formatting | yes | Write formatting settings. |
| `config.read` | config | no | Read config.yaml. |
| `config.write` | config | yes | Write config.yaml. |
| `keybind.read` | keybind | no | Read keybinding overrides. |
| `keybind.write` | keybind | yes | Write keybinding overrides. |
| `theme.read` | theme | no | Read active theme tokens. |
| `theme.write` | theme | yes | Set theme overrides. |
| `connection.list` | connection | no | List API connections. |
| `connection.read` | connection | no | Read an API connection. |
| `connection.create` | connection | yes | Create an API connection. |
| `connection.update` | connection | yes | Update an API connection. |
| `connection.delete` | connection | yes | Delete an API connection. |
| `connection.select` | connection | yes | Select the active connection. |
| `connection.probe` | connection | yes | Probe a connection. |
| `embedding.config.read` | embedding | no | Read embeddings.yaml. |
| `embedding.config.write` | embedding | yes | Write embeddings.yaml. |
| `embedding.test` | embedding | yes | Test an embedding connection. |
| `embedding.embed` | embedding | yes | Embed texts through the provider registry. |
| `tool.list` | tool | no | List available model tools. |
| `tool.call` | tool | yes | Invoke a model tool. |
| `store.read` | store | no | Read a domain store value through the host. |
| `store.write` | store | yes | Write a domain store value through the writer path. |
| `import.start` | import | yes | Start a character/lorebook/preset import. |
| `sync.providers` | sync | no | List sync providers. |
| `sync.status` | sync | no | Read sync status. |
| `sync.scope` | sync | no | Read sync scope. |
| `sync.trigger` | sync | yes | Trigger a sync round. |
| `sync.set_items` | sync | yes | Set sync items. |
| `plugin.settings.get` | settings | no | Read plugin settings. |
| `plugin.settings.set` | settings | yes | Write plugin settings. |
| `plugin.settings.read` | settings | no | Read all declared settings schemas. |
| `serve.manifest` | serve | no | Read the serve manifest. |
| `session.quit` | lifecycle | yes | Request process quit. |
| `session.tick` | lifecycle | yes | Advance the UI tick. |
