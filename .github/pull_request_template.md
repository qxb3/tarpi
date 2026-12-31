## Summary

## Plugin surface checklist

- [ ] New/changed hook names are added to `HOOK_SPECS`, documented, and generated reference regenerated.
- [ ] New/changed operation is in `OPERATION_SPECS` and has `operation.<name>.before/after` coverage.
- [ ] New/changed provider contract types are additive and documented in `docs/plugins/`.
- [ ] `--disable-plugins` / `TARPI_DISABLE_PLUGINS` still produce a plugin-free run; management surfaces remain host-only.
- [ ] `/plugins` exemption and safety gates are unchanged.
- [ ] Config/sync compatibility preserved (`embeddings.yaml`, `api.yaml`, `sync.git`, `remote/git*`, server sync).
- [ ] Tests added/updated (unit, fixture/headless, E2E where relevant); `cargo test --workspace` passes.
- [ ] Generated references current (`cargo run -p tarpi-plugin-protocol --example gen_docs`) and drift test passes.
- [ ] Docs/AGENTS updated; migration repo pins/tags and commands updated if needed.
