# Example plugins

Each directory is a minimal native tarpi plugin exercising one extension surface:
sprite-overlay, prompt-filter, custom-screen, tool-command, embedding-provider,
sync-provider, sync-category, generation-backend, and cli-command. `starter-template`
is a copy-ready starting point.

Build/check all examples:

```sh
cargo check --manifest-path examples/plugins/Cargo.toml
cargo test --manifest-path examples/plugins/Cargo.toml
```

Install one locally by copying its directory into a Git repo and running
`tarpi plugin add file:///path/to/that/repo` (its manifest id must match `Plugin::ID`).
