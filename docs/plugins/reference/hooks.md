# Hook reference

Generated from `tarpi-plugin-protocol` (SDK `plugin-sdk-v1.0.0`). Do not edit by hand.

Hooks run by descending priority, then ascending plugin id, then registration order. Filters receive the current payload and may return `pass`, `changed`, `cancel`, `handled`, or `drop`. Notifications observe the result. Every built-in operation also has `operation.<name>.before` and `operation.<name>.after` hooks (see [operations](operations.md)), registered with priority 0 or a wildcard such as `operation.*.before`.

| Hook | Kind | Cancelable | Description |
| --- | --- | --- | --- |
| `app.start.before` | filter | yes | Before plugin runtime initialization completes; may observe startup context. |
| `app.start.after` | notification | no | After plugin runtime initialization. |
| `app.ready` | notification | no | The UI is ready for input. |
| `app.tick` | notification | no | Periodic UI tick with monotonic time and elapsed interval. |
| `app.quit.before` | filter | yes | Before the process exits; may cancel exit. |
| `app.quit.after` | notification | no | During shutdown after callbacks stop. |
| `session.open.before` | filter | yes | Before a chat session opens. |
| `session.open.after` | notification | no | After a chat session opens. |
| `session.close.before` | filter | yes | Before a chat session closes. |
| `session.close.after` | notification | no | After a chat session closes. |
| `mode.change` | notification | no | Process mode or screen changed. |
| `job.start` | notification | no | A background job started. |
| `job.finish` | notification | no | A background job finished. |
| `timer.fire` | notification | no | A plugin timer fired. |
| `input.key.capture` | input | yes | Capture a key event before the host handler. |
| `input.key.bubble` | notification | no | Observe a key event the host did not consume. |
| `input.mouse.capture` | input | yes | Capture a mouse event before the host handler. |
| `input.mouse.bubble` | notification | no | Observe a mouse event the host did not consume. |
| `input.paste.capture` | input | yes | Capture a paste event before the host handler. |
| `input.paste.bubble` | notification | no | Observe a paste event the host did not consume. |
| `input.hover` | input | yes | Mouse hover event. |
| `input.drag` | input | yes | Mouse drag event. |
| `input.release` | input | yes | Mouse release event. |
| `input.focus` | input | yes | Focus changed. |
| `input.resize` | notification | no | Terminal resized; geometry regenerated. |
| `action.before` | filter | yes | Before a built-in or plugin key action runs. |
| `action.after` | notification | no | After an action runs. |
| `command.before` | filter | yes | Before a slash command dispatches; may rewrite, cancel, or handle. |
| `command.after` | notification | no | After a slash command runs. |
| `composer.edit.before` | filter | no | Filter draft text edits. |
| `composer.submit.before` | filter | yes | Filter a submitted draft before dispatch. |
| `composer.submit.after` | notification | no | After a draft is submitted. |
| `theme.resolve` | filter | no | Resolve a theme token color/modifier. |
| `theme.changed` | notification | no | Active theme changed. |
| `settings.changed` | notification | no | A plugin setting changed. |
| `character.list` | filter | no | Observe/filter listed characters. |
| `character.read` | filter | no | Observe/filter a character card read. |
| `character.create.before` | filter | yes | Before a character is created. |
| `character.create.after` | notification | no | After a character is created. |
| `character.update.before` | filter | yes | Before a character card update. |
| `character.update.after` | notification | no | After a character card update. |
| `character.delete.before` | filter | yes | Before a character is deleted. |
| `character.delete.after` | notification | no | After a character is deleted. |
| `character.switch.before` | filter | yes | Before switching active character. |
| `character.switch.after` | notification | no | After switching active character. |
| `greeting.before` | filter | yes | Before a greeting is added or selected. |
| `greeting.after` | notification | no | After a greeting changes. |
| `import.before` | filter | yes | Before an import operation. |
| `import.after` | notification | no | After an import operation. |
| `avatar.load` | filter | no | Observe/filter a character avatar load. |
| `chat.open.before` | filter | yes | Before a chat opens. |
| `chat.open.after` | notification | no | After a chat opens. |
| `chat.create.before` | filter | yes | Before a chat is created. |
| `chat.create.after` | notification | no | After a chat is created. |
| `chat.delete.before` | filter | yes | Before a chat is deleted. |
| `chat.delete.after` | notification | no | After a chat is deleted. |
| `chat.save.before` | filter | yes | Before a chat snapshot is saved. |
| `chat.save.after` | notification | no | After a chat snapshot is saved. |
| `chat.change` | notification | no | Chat metadata or message list changed. |
| `chat.summary.before` | filter | yes | Before a summary is applied. |
| `chat.summary.after` | notification | no | After a summary is applied. |
| `message.before` | filter | yes | Before a message is inserted or updated. |
| `message.after` | notification | no | After a message is inserted or updated. |
| `message.insert.before` | filter | yes | Before a message is inserted into a chat. |
| `message.insert.after` | notification | no | After a message is inserted into a chat. |
| `message.edit.before` | filter | yes | Before a message edit is committed. |
| `message.edit.after` | notification | no | After a message edit is committed. |
| `message.delete.before` | filter | yes | Before a message is deleted. |
| `message.delete.after` | notification | no | After a message is deleted. |
| `swipe.before` | filter | yes | Before a swipe is created, selected, or deleted. |
| `swipe.after` | notification | no | After a swipe changes. |
| `branch.before` | filter | yes | Before a branch is created or selected. |
| `branch.after` | notification | no | After a branch changes. |
| `search.before` | filter | yes | Before a chat search runs. |
| `search.after` | notification | no | After a chat search runs. |
| `generation.before` | filter | yes | Generation intent filter: kind, nudge, prompt snapshot, connection, flags. |
| `generation.request.before` | filter | yes | Before a provider HTTP request is sent; may rewrite or cancel. |
| `generation.request.after` | notification | no | After a provider request is dispatched. |
| `generation.stream.chunk` | filter | no | Filter each streamed text delta before display, leak guards, and persistence. |
| `generation.stream.reasoning` | filter | no | Filter each streamed reasoning delta. |
| `generation.stream.end` | notification | no | The provider stream ended. |
| `generation.response.before_finish` | filter | no | Before assembled text/reasoning/tool calls commit. |
| `generation.deliver` | filter | yes | Synthetic streamed delivery for the current job token. |
| `generation.finish` | filter | no | Rewrite the final result before message insertion and save. |
| `generation.complete` | notification | no | Generation committed. |
| `generation.error` | notification | no | Generation failed. |
| `generation.cancelled` | notification | no | Generation cancelled. |
| `generation.stop` | notification | no | Stop requested. |
| `generation.retry` | notification | no | Retry requested. |
| `prompt.build.before` | filter | yes | Before prompt assembly. |
| `prompt.section.system` | filter | no | Filter the system prompt section. |
| `prompt.section.persona` | filter | no | Filter the persona section. |
| `prompt.section.world_info` | filter | no | Filter the world-info section. |
| `prompt.section.examples` | filter | no | Filter the examples section. |
| `prompt.section.chat_history` | filter | no | Filter the chat history section. |
| `prompt.section.tools` | filter | no | Filter the tool definitions section. |
| `prompt.section.post_history` | filter | no | Filter the post-history section. |
| `prompt.lore.select` | filter | no | Observe/filter selected lore entries and insertion order. |
| `prompt.history.select` | filter | no | Observe/filter included/trimmed history. |
| `prompt.format` | filter | no | Filter instruct/story formatting. |
| `prompt.final` | filter | no | Filter the complete built prompt/request. |
| `lore.list` | filter | no | Observe/filter lorebook list. |
| `lore.read` | filter | no | Observe/filter a lorebook read. |
| `lore.create.before` | filter | yes | Before lorebook creation. |
| `lore.create.after` | notification | no | After lorebook creation. |
| `lore.update.before` | filter | yes | Before lorebook entry update. |
| `lore.update.after` | notification | no | After lorebook entry update. |
| `lore.delete.before` | filter | yes | Before lorebook deletion. |
| `lore.delete.after` | notification | no | After lorebook deletion. |
| `lore.select` | filter | no | Lore entry activation selection. |
| `memory.before` | filter | yes | Before vector memory recall/update. |
| `memory.after` | notification | no | After vector memory changes. |
| `embedding.validate.before` | filter | yes | Before embedding model validation. |
| `embedding.validate.after` | notification | no | After embedding model validation. |
| `embedding.embed.before` | filter | yes | Before an embedding batch runs. |
| `embedding.embed.after` | notification | no | After an embedding batch runs. |
| `embedding.connection.test` | notification | no | Embedding connection test. |
| `summary.before` | filter | yes | Before a summary pass. |
| `summary.after` | notification | no | After a summary pass. |
| `persona.before` | filter | yes | Before a persona mutation. |
| `persona.after` | notification | no | After a persona mutation. |
| `system.before` | filter | yes | Before a system prompt mutation. |
| `system.after` | notification | no | After a system prompt mutation. |
| `formatting.before` | filter | yes | Before a formatting mutation. |
| `formatting.after` | notification | no | After a formatting mutation. |
| `preset.before` | filter | yes | Before a preset mutation/activation. |
| `preset.after` | notification | no | After a preset mutation/activation. |
| `regex.before` | filter | yes | Before regex script execution. |
| `regex.after` | notification | no | After regex script execution. |
| `config.before` | filter | yes | Before config mutation. |
| `config.after` | notification | no | After config mutation. |
| `keybind.before` | filter | yes | Before keybinding mutation. |
| `keybind.after` | notification | no | After keybinding mutation. |
| `connection.before` | filter | yes | Before API connection mutation. |
| `connection.after` | notification | no | After API connection mutation. |
| `connection.probe` | notification | no | Connection probe completed. |
| `store.before` | filter | yes | Before a storage write. |
| `store.after` | notification | no | After a storage write. |
| `save.before` | filter | yes | Before a file save. |
| `save.after` | notification | no | After a file save. |
| `serve.request.before` | filter | yes | Before a serve request is handled. |
| `serve.request.after` | notification | no | After a serve request is handled. |
| `serve.manifest` | notification | no | Serve manifest response. |
| `connect.before` | filter | yes | Before connect starts. |
| `connect.after` | notification | no | After connect completes. |
| `import_st.before` | filter | yes | Before an import-st request. |
| `import_st.after` | notification | no | After an import-st request. |
| `sync.session.before` | filter | yes | Before a sync session starts (worker lane). |
| `sync.session.after` | notification | no | After a sync session ends (worker lane). |
| `sync.round.before` | filter | yes | Before a sync round (worker lane). |
| `sync.round.after` | notification | no | After a sync round (worker lane). |
| `sync.plan` | filter | yes | Observe or drop planned sync actions (worker lane). |
| `sync.pull.before` | filter | yes | Before pulling remote entries. |
| `sync.pull.after` | notification | no | After pulling remote entries. |
| `sync.push.before` | filter | yes | Before pushing local entries. |
| `sync.push.after` | notification | no | After pushing local entries. |
| `sync.delete.before` | filter | yes | Before deleting a remote entry. |
| `sync.delete.after` | notification | no | After deleting a remote entry. |
| `sync.conflict` | notification | no | A sync conflict was detected. |
| `sync.scope.changed` | notification | no | Sync scope changed. |
| `sync.error` | notification | no | A sync round failed. |
| `tool.definitions` | filter | no | Filter provider tool definitions per request. |
| `tool.call.before` | filter | yes | Intercept/rewrite/reject a model tool call before dispatch. |
| `tool.call.after` | notification | no | After a model tool call completes. |
| `tool.result` | filter | no | Rewrite a tool result before recording/capping. |
| `ask.before` | filter | yes | Before an interactive tool ask is shown. |
| `ask.after` | notification | no | After an interactive tool ask is answered. |
| `surface.open.before` | filter | yes | Before a screen/modal opens. |
| `surface.open.after` | notification | no | After a screen/modal opens. |
| `surface.close.before` | filter | yes | Before a screen/modal closes. |
| `surface.close.after` | notification | no | After a screen/modal closes. |
| `surface.render.before` | filter | no | Filter the semantic render model of a surface. |
| `chat.render.before` | filter | no | Filter the semantic chat render model. |
| `surface.focus` | notification | no | Focus changed between surfaces/layers. |
| `ui.redraw` | notification | no | A plugin requested a redraw. |
| `cli.dispatch.before` | filter | yes | Before a plugin CLI command handler runs. |
| `cli.dispatch.after` | notification | no | After a plugin CLI command handler runs. |
| `service.call.before` | filter | yes | Before a named service call. |
| `service.call.after` | notification | no | After a named service call. |
| `bus.emit` | notification | no | A plugin event was emitted. |

## Operation hook names

- `ui.status`: `operation.ui.status.before`, `operation.ui.status.after`
- `ui.redraw`: `operation.ui.redraw.before`, `operation.ui.redraw.after`
- `ui.effect`: `operation.ui.effect.before`, `operation.ui.effect.after`
- `ui.open_screen`: `operation.ui.open_screen.before`, `operation.ui.open_screen.after`
- `ui.close_screen`: `operation.ui.close_screen.before`, `operation.ui.close_screen.after`
- `ui.open_modal`: `operation.ui.open_modal.before`, `operation.ui.open_modal.after`
- `ui.close_modal`: `operation.ui.close_modal.before`, `operation.ui.close_modal.after`
- `ui.set_input`: `operation.ui.set_input.before`, `operation.ui.set_input.after`
- `ui.set_mouse`: `operation.ui.set_mouse.before`, `operation.ui.set_mouse.after`
- `composer.submit`: `operation.composer.submit.before`, `operation.composer.submit.after`
- `composer.edit`: `operation.composer.edit.before`, `operation.composer.edit.after`
- `chat.open`: `operation.chat.open.before`, `operation.chat.open.after`
- `chat.create`: `operation.chat.create.before`, `operation.chat.create.after`
- `chat.delete`: `operation.chat.delete.before`, `operation.chat.delete.after`
- `chat.rename`: `operation.chat.rename.before`, `operation.chat.rename.after`
- `chat.save`: `operation.chat.save.before`, `operation.chat.save.after`
- `chat.set_one_shot`: `operation.chat.set_one_shot.before`, `operation.chat.set_one_shot.after`
- `chat.snapshot`: `operation.chat.snapshot.before`, `operation.chat.snapshot.after`
- `message.insert`: `operation.message.insert.before`, `operation.message.insert.after`
- `message.update`: `operation.message.update.before`, `operation.message.update.after`
- `message.delete`: `operation.message.delete.before`, `operation.message.delete.after`
- `message.edit`: `operation.message.edit.before`, `operation.message.edit.after`
- `message.swipe_next`: `operation.message.swipe_next.before`, `operation.message.swipe_next.after`
- `message.swipe_prev`: `operation.message.swipe_prev.before`, `operation.message.swipe_prev.after`
- `message.swipe_add`: `operation.message.swipe_add.before`, `operation.message.swipe_add.after`
- `message.swipe_delete`: `operation.message.swipe_delete.before`, `operation.message.swipe_delete.after`
- `message.branch`: `operation.message.branch.before`, `operation.message.branch.after`
- `message.undo`: `operation.message.undo.before`, `operation.message.undo.after`
- `chat.summary`: `operation.chat.summary.before`, `operation.chat.summary.after`
- `memory.update`: `operation.memory.update.before`, `operation.memory.update.after`
- `generation.start`: `operation.generation.start.before`, `operation.generation.start.after`
- `generation.regenerate`: `operation.generation.regenerate.before`, `operation.generation.regenerate.after`
- `generation.swipe`: `operation.generation.swipe.before`, `operation.generation.swipe.after`
- `generation.continue`: `operation.generation.continue.before`, `operation.generation.continue.after`
- `generation.impersonate`: `operation.generation.impersonate.before`, `operation.generation.impersonate.after`
- `generation.cancel`: `operation.generation.cancel.before`, `operation.generation.cancel.after`
- `generation.deliver`: `operation.generation.deliver.before`, `operation.generation.deliver.after`
- `prompt.build`: `operation.prompt.build.before`, `operation.prompt.build.after`
- `prompt.preview`: `operation.prompt.preview.before`, `operation.prompt.preview.after`
- `character.list`: `operation.character.list.before`, `operation.character.list.after`
- `character.read`: `operation.character.read.before`, `operation.character.read.after`
- `character.create`: `operation.character.create.before`, `operation.character.create.after`
- `character.update`: `operation.character.update.before`, `operation.character.update.after`
- `character.delete`: `operation.character.delete.before`, `operation.character.delete.after`
- `character.switch`: `operation.character.switch.before`, `operation.character.switch.after`
- `character.import`: `operation.character.import.before`, `operation.character.import.after`
- `character.export`: `operation.character.export.before`, `operation.character.export.after`
- `greeting.add`: `operation.greeting.add.before`, `operation.greeting.add.after`
- `greeting.select`: `operation.greeting.select.before`, `operation.greeting.select.after`
- `greeting.delete`: `operation.greeting.delete.before`, `operation.greeting.delete.after`
- `lore.list`: `operation.lore.list.before`, `operation.lore.list.after`
- `lore.read`: `operation.lore.read.before`, `operation.lore.read.after`
- `lore.create`: `operation.lore.create.before`, `operation.lore.create.after`
- `lore.update`: `operation.lore.update.before`, `operation.lore.update.after`
- `lore.delete`: `operation.lore.delete.before`, `operation.lore.delete.after`
- `lore.import`: `operation.lore.import.before`, `operation.lore.import.after`
- `preset.list`: `operation.preset.list.before`, `operation.preset.list.after`
- `preset.select`: `operation.preset.select.before`, `operation.preset.select.after`
- `preset.save`: `operation.preset.save.before`, `operation.preset.save.after`
- `preset.delete`: `operation.preset.delete.before`, `operation.preset.delete.after`
- `persona.list`: `operation.persona.list.before`, `operation.persona.list.after`
- `persona.select`: `operation.persona.select.before`, `operation.persona.select.after`
- `persona.save`: `operation.persona.save.before`, `operation.persona.save.after`
- `persona.delete`: `operation.persona.delete.before`, `operation.persona.delete.after`
- `system.read`: `operation.system.read.before`, `operation.system.read.after`
- `system.write`: `operation.system.write.before`, `operation.system.write.after`
- `formatting.read`: `operation.formatting.read.before`, `operation.formatting.read.after`
- `formatting.write`: `operation.formatting.write.before`, `operation.formatting.write.after`
- `config.read`: `operation.config.read.before`, `operation.config.read.after`
- `config.write`: `operation.config.write.before`, `operation.config.write.after`
- `keybind.read`: `operation.keybind.read.before`, `operation.keybind.read.after`
- `keybind.write`: `operation.keybind.write.before`, `operation.keybind.write.after`
- `theme.read`: `operation.theme.read.before`, `operation.theme.read.after`
- `theme.write`: `operation.theme.write.before`, `operation.theme.write.after`
- `connection.list`: `operation.connection.list.before`, `operation.connection.list.after`
- `connection.read`: `operation.connection.read.before`, `operation.connection.read.after`
- `connection.create`: `operation.connection.create.before`, `operation.connection.create.after`
- `connection.update`: `operation.connection.update.before`, `operation.connection.update.after`
- `connection.delete`: `operation.connection.delete.before`, `operation.connection.delete.after`
- `connection.select`: `operation.connection.select.before`, `operation.connection.select.after`
- `connection.probe`: `operation.connection.probe.before`, `operation.connection.probe.after`
- `embedding.config.read`: `operation.embedding.config.read.before`, `operation.embedding.config.read.after`
- `embedding.config.write`: `operation.embedding.config.write.before`, `operation.embedding.config.write.after`
- `embedding.test`: `operation.embedding.test.before`, `operation.embedding.test.after`
- `embedding.embed`: `operation.embedding.embed.before`, `operation.embedding.embed.after`
- `tool.list`: `operation.tool.list.before`, `operation.tool.list.after`
- `tool.call`: `operation.tool.call.before`, `operation.tool.call.after`
- `store.read`: `operation.store.read.before`, `operation.store.read.after`
- `store.write`: `operation.store.write.before`, `operation.store.write.after`
- `import.start`: `operation.import.start.before`, `operation.import.start.after`
- `sync.providers`: `operation.sync.providers.before`, `operation.sync.providers.after`
- `sync.status`: `operation.sync.status.before`, `operation.sync.status.after`
- `sync.scope`: `operation.sync.scope.before`, `operation.sync.scope.after`
- `sync.trigger`: `operation.sync.trigger.before`, `operation.sync.trigger.after`
- `sync.set_items`: `operation.sync.set_items.before`, `operation.sync.set_items.after`
- `plugin.settings.get`: `operation.plugin.settings.get.before`, `operation.plugin.settings.get.after`
- `plugin.settings.set`: `operation.plugin.settings.set.before`, `operation.plugin.settings.set.after`
- `plugin.settings.read`: `operation.plugin.settings.read.before`, `operation.plugin.settings.read.after`
- `serve.manifest`: `operation.serve.manifest.before`, `operation.serve.manifest.after`
- `session.quit`: `operation.session.quit.before`, `operation.session.quit.after`
- `session.tick`: `operation.session.tick.before`, `operation.session.tick.after`
