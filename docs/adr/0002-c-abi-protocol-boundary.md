# ADR 0002: C ABI + JSON protocol boundary

Status: accepted

Expose a stable `tarpi_plugin_v1` symbol with a `PluginDescriptor` (create/dispatch/
release/destroy) and host call table. Payloads are JSON using shared serde types from
`tarpi-plugin-protocol`; opcodes are stable integers; minor versions negotiate downward;
unknown fields are ignored. Rust ABI is never exposed. The SDK wraps callbacks in
`catch_unwind`, owns buffer release rules, and provides typed helpers. This trades some
marshalling overhead (mitigated by fast paths/batching) for cross-compiler/toolchain
stability and a simple authoring surface.
