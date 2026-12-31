# ADR 0004: Host-only management surfaces and gates

Status: accepted

`/plugins`, `tarpi plugin ...`, the loader, registry, build pipeline, and safety gates
(`--disable-plugins`, `TARPI_DISABLE_PLUGINS`, master/per-plugin flags) are host-only.
Plugins cannot register commands named for reserved management commands, receive input
on `/plugins`, draw layers/modals over it, or intercept its operations. This ensures a
broken or input-grabbing plugin can always be disabled or removed and guarantees
plugin-free runs.
