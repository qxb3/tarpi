# ADR 0001: Native in-process trusted plugins

Status: accepted

tarpi plugins are native Rust cdylibs loaded into the host process. The host provides
no permissions, capability prompts, sandbox, or signature verification. This matches the
project's "everything is a plugin" requirement and keeps all surfaces extensible without
IPC complexity. Consequences: a malicious/buggy plugin can crash or compromise the
process; recovery is via disable gates, quarantine, and management UI. The C ABI/JSON
protocol bounds compatibility and memory ownership, not security.
