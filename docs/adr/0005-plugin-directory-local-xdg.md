# ADR 0005: Plugin directory under local XDG config root

Status: accepted

Plugins live in `$XDG_CONFIG_HOME/tarpi/plugins` (or platform local config fallback,
e.g. `~/.config/tarpi/plugins` on macOS/Termux, `%APPDATA%\tarpi\plugins` on Windows),
derived from `StorageRoot::plugins_dir()` for the local root only. They are never placed
under the shared `connect` data root and never synced. Consequences: plugin state stays
per-device; switching data roots does not move plugins; sync categories explicitly opt
in their own data paths under the local plugins data directory.
