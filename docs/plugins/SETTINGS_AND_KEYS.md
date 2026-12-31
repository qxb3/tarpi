# Settings and keybindings

## Settings

Plugins declare a schema with `SettingField` entries: `key`, `label`, `description`,
`kind` (`String`, `Bool`, `Integer`, `Number`, `Enum`, `Secret`, `Group`, `Text`), default,
options, nested fields, and `secret`. The host renders forms in `/plugins`, validates
types/options/ranges, stores values in local `plugins/data/<id>/settings.json`, masks
secrets in read-back/scrub views, and sends `settings.changed` on change. Settings survive
plugin upgrades and are not synced by default. A reserved `settings` sync category may
sync `settings.json` when both sides explicitly select it (host-managed via
`settings_for_sync`/`replace_settings_for_sync`).

## Key actions

Plugins register namespaced action ids (`<plugin-id>:<action>`), label, default key
binding, and context (`global`, `chat`, `screen:<id>`, `modal:<id>`). Built-in bindings
keep precedence over plugin defaults; explicit user overrides in
`plugins/data/_host/action_overrides.json` take precedence. `/plugins` provides an
interactive capture/reset UI. Host dispatch emits `action.before`/`action.after` and
routes matched actions to the plugin's `key_action` callback. Conflicts are reported, not
silently dropped. Action ids are reserved under plugin namespaces only.
