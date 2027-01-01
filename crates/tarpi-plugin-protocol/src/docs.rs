//! Generators for `docs/plugins/reference/*.md` derived from the protocol
//! definitions so the reference cannot drift from code.

use crate::{
    Anchor, HookKind, BUILTIN_MODALS, BUILTIN_SCREENS, BUILTIN_SLOTS,
    HOOK_SPECS, OPERATION_SPECS, SDK_TAG,
};

pub fn hooks_md() -> String {
    let mut s = format!(
        "# Hook reference\n\nGenerated from `tarpi-plugin-protocol` (SDK `{SDK_TAG}`). Do not edit by hand.\n\n\
         Hooks run by descending priority, then ascending plugin id, then registration order. \
         Filters receive the current payload and may return `pass`, `changed`, `cancel`, `handled`, or `drop`. \
         Notifications observe the result. Every built-in operation also has \
         `operation.<name>.before` and `operation.<name>.after` hooks (see [operations](operations.md)), \
         registered with priority 0 or a wildcard such as `operation.*.before`.\n\n\
         | Hook | Kind | Cancelable | Description |\n| --- | --- | --- | --- |\n"
    );
    for h in HOOK_SPECS {
        let kind = match h.kind {
            HookKind::Filter => "filter",
            HookKind::Notification => "notification",
            HookKind::Input => "input",
            HookKind::Provider => "provider",
        };
        s.push_str(&format!(
            "| `{}` | {kind} | {} | {} |\n",
            h.name,
            if h.cancelable { "yes" } else { "no" },
            h.description
        ));
    }
    s.push_str("\n## Operation hook names\n\n");
    for op in OPERATION_SPECS {
        s.push_str(&format!(
            "- `{}`: `operation.{}.before`, `operation.{}.after`\n",
            op.name, op.name, op.name
        ));
    }
    s
}

pub fn operations_md() -> String {
    let mut s = format!(
        "# Operations reference\n\nGenerated from the universal operation registry in `tarpi-plugin-protocol` (SDK `{SDK_TAG}`). Do not edit by hand.\n\n\
         Every operation accepts an object input, has a JSON schema derived from the catalog, runs \
         `operation.<name>.before` (rewrite/cancel/handled) and `operation.<name>.after` \
         (observe/replace result), validates input/output, and is invokable through the queued \
         API (`operation.queue` / `operation.batch`). Plugin-registered operations are added at \
         runtime; they cannot replace built-ins.\n\n\
         | Operation | Domain | Mutates | Description |\n| --- | --- | --- | --- |\n"
    );
    for o in OPERATION_SPECS {
        s.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            o.name,
            o.domain,
            if o.mutating { "yes" } else { "no" },
            o.description
        ));
    }
    s
}

pub fn host_api_md() -> String {
    format!(
        "# Host API reference\n\nGenerated for SDK `{SDK_TAG}`. Do not edit by hand.\n\n\
## Plugin -> host (`Api::host_call` / `Api::call`)\n\n\
| Method | Lane | Purpose |\n| --- | --- | --- |\n\
| `read` | UI | Read a snapshot domain (`app`, `chat`, `character`, `composer`, `config`, `tools`, `plugins`); optional dotted `path`. |\n\
| `operation.queue` / `operation.invoke` | UI | Queue one registered operation; returns `request_id`; completion arrives as event `operation.complete`. |\n\
| `operation.batch` | UI | Queue ordered operations (max 256); stops at first failure; completion event `operation.batch.complete`. |\n\
| `event.emit` | UI | Publish a fire-and-forget event on the plugin bus. |\n\
| `settings.get` / `settings.set` | UI | Read/write host-managed plugin settings validated against the declared schema. |\n\
| `ui.redraw`, `ui.status`, `ui.set_input`, `ui.effect`, `ui.open_screen`, `ui.close_screen`, `ui.open_modal`, `ui.close_modal`, `ui.set_mouse` | UI | Queue UI effects; unavailable in headless mode (`unavailable`). |\n\
| `service.call` | UI or worker | Queue a named cross-plugin service call; completion arrives as event `service.complete`. |\n\
| `log` | any | Append a diagnostic line to the bounded ring and rotating log file. |\n\
| `worker.cancelled` | worker | Query cancellation/abandonment for a worker token. |\n\
\n## Host -> plugin dispatch opcodes\n\n\
`init=1`, `hook=2`, `command=3`, `input=4`, `key_action=5`, `surface=6`, `worker=7`, \
`event=8`, `tick=9`, `deactivate=10`, `activate=11`, `shutdown=12`, `service=13`, `cli=14`, \
`settings_changed=15`. Payloads are JSON; responses are JSON; non-zero status carries a `PluginError` JSON body.\n\
\n## Worker ops\n\n\
Tool: `tool.start`, `tool.resume`, `tool.cancel`. Embedding: `embedding.validate`, \
`embedding.resolve`, `embedding.embed`. Generation backend: `generation.probe`, \
`generation.list_models`, `generation.stream_open`, `generation.stream_next`, \
`generation.stream_cancel`, `generation.stream_close`, `generation.count_tokens`. \
Sync provider: `sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`, \
`sync.set_scope`, `sync.status`, `sync.close`. Sync category: `sync.category.clean`, \
`sync.category.merge`. Services: `service.call`. CLI: `cli.invoke`. Custom operations: `operation.call`.\n"
    )
}

pub fn types_md() -> String {
    format!(
        "# Wire types reference\n\nGenerated for SDK `{SDK_TAG}`. Do not edit by hand. \
         All types live in `tarpi_plugin_protocol`; unknown JSON fields are ignored for forward compatibility.\n\n\
## ABI\n\n\
`PluginDescriptor {{ abi_major, abi_minor, id, version, create, dispatch, release, destroy }}`; \
`HostApi {{ context, abi_minor, call, release, post_event }}`; `PluginBuffer {{ ptr, len }}`.\n\n\
## Manifest and registry\n\n\
`ManifestFile {{ plugin }}` -> `PluginManifest {{ id, name, version, abi, description, crate, requires, assets }}`. \
A repository root may instead declare `[group]` with `PluginGroupManifest {{ name, description, paths }}`.\n\n\
`PluginRegistry {{ enabled, plugins }}` -> `InstalledPlugin {{ id, version, abi, name, description, source, source_path, requested_ref, commit, artifact, artifact_sha256, assets, install_dir, installed_at, manifest, build, prebuilt, enabled }}`.\n\n\
`PrebuiltMetadata {{ schema, source_commit, plugins }}` -> `PrebuiltPluginEntry {{ version, abi, artifacts }}` -> `PrebuiltArtifact {{ file, sha256, size, abi_minor, sdk_tag, manifest_sha256 }}`; `ArchiveBuildMeta {{ source_commit, target, abi_minor, sdk_tag, built_at }}`; `PrebuiltOrigin {{ release_tag, target, archive, archive_sha256, sdk_tag, abi_minor, source_commit, offline }}`.\n\n\
`AssetRecord {{ path, sha256, size }}`; `BuildMeta {{ target, profile, cargo_version, rustc_version, built_at, log_path, cargo_lock }}`; `Health`.\n\n\
## Dispatch and replies\n\n\
`CallContext {{ plugin_id, mode, surface, headless }}`; `InitRequest {{ plugin_id, plugin_dir, host_abi_minor }}`; \
`InitResponse {{ registrations, plugin_version }}`; `HookRequest {{ hook, payload, context }}`; \
`HookOutcome` (`pass/changed/replace/cancel/handled/drop/consume`); `InputDecision` (`pass/consume/replace`); \
`PluginError {{ code, message }}`.\n\n\
## Registrations\n\n\
`Registration` variants: `Hook`, `Command`, `KeyAction`, `Layer`, `Slot`, `Screen`, `Modal`, `Tool`, \
`EmbeddingProvider`, `GenerationBackend`, `SyncProvider`, `SyncCategory`, `CliCommand`, `Service`, \
`SettingsSchema`, `ThemeOverride`, `Operation`. Field names match the serde definitions in \
`crates/tarpi-plugin-protocol/src/lib.rs`.\n\n\
## Operations, events, workers\n\n\
`OperationRequest {{ id, name, input }}`; `OperationResult {{ name, request_id, ok, result, error }}`; \
`OperationBatch {{ id, operations }}`; `OperationBatchResult {{ id, applied, failed_at, results }}`; \
`PluginEvent {{ topic, plugin_id, payload, request_id }}`; `WorkerRequest {{ op, payload, deadline_ms, cancel_token, context }}`; \
`WorkerResponse {{ ok, result, error }}`.\n\n\
## Generation, embeddings, sync\n\n\
Generation: `BackendProbeRequest`, `BackendListModelsRequest`, `BackendStreamOpenRequest`, \
`BackendStreamNextRequest`, `BackendStreamBatch`, `GenEvent` (`text/reasoning/tool_call/usage/finish/error`), \
`BackendCountTokensRequest`.\n\n\
Embedding: `EmbedValidateRequest/Response`, `EmbedResolveRequest/Response`, `EmbedBatchRequest`, \
`EmbedText {{ text, role }}`, `EmbedBatchResponse`.\n\n\
Sync: `Entry {{ path,size,mtime,hash }}`, `SyncPrepRequest`, `PreparedProvider`, `SyncOpenRequest`, \
`SyncSession`, `RemoteHead`, `SyncFetchRequest`, `FetchedBlob`, `SyncPut`, `SyncCommitRequest`, \
`CommitOutcome` (`committed/conflict/failed`), `SyncSetScopeRequest`, `ProviderStatus`, `SyncCloseRequest`, \
`SyncCleanRequest`, `SyncMergeRequest`.\n\n\
CLI/services: `CliInvokeRequest`, `CliInvokeResponse`, `ServiceCallRequest`, `ServiceCallResponse`.\n\n\
UI: `Color`, `Modifiers`, `Style`, `Cell`, `Rect`, `Constraint`, `LayerBand`, `Anchor`, \
`GeometrySnapshot`, `SurfaceOp`, `DrawRequest`, `DrawResponse`, `HitRegion`, `CursorRequest`, \
`SlotMeasureRequest/Response`, `InputEvent`, `InputReply`, `EffectRequest`, `SurfaceRequest`, `SurfaceResponse`.\n"
    )
}

pub fn surfaces_md() -> String {
    let mut s = format!(
        "# Surfaces reference\n\nGenerated for SDK `{SDK_TAG}`. Do not edit by hand.\n\n\
## Built-in screen ids\n\n"
    );
    for x in BUILTIN_SCREENS {
        s.push_str(&format!("- `{x}`\n"));
    }
    s.push_str("\n`plugins` is host-only and exempt from all plugin hooks, layers, modals and input capture.\n\n## Built-in modal ids\n\n");
    for x in BUILTIN_MODALS {
        s.push_str(&format!("- `{x}`\n"));
    }
    s.push_str("\n## Built-in slots\n\n");
    for x in BUILTIN_SLOTS {
        s.push_str(&format!("- `{x}`\n"));
    }
    s.push_str("\nCustom slot names are allowed inside plugin screens/modals (`slot.<name>`).\n\n## Anchors\n\n");
    for a in [
        "Screen", "Content", "ChatViewport", "Title", "Status", "Composer", "Menu",
        "Modal { id }", "ScreenId { id }", "Message { index }", "AfterMessage { index }",
        "MessageLine { index, line }", "BeforeComposer", "AfterComposer", "ScrollIndicator",
        "Absolute { x, y }", "Relative { base, dx, dy }",
    ] {
        s.push_str(&format!("- `{a}`\n"));
    }
    let _ = Anchor::Screen;
    s.push_str("\n## Bands and ordering\n\n`Overlay` < `Hud` < `PluginModal` < `Tooltip`; within a band, higher `z_index` draws later, then plugin id, then registration order.\n");
    s
}

pub fn all() -> Vec<(&'static str, String)> {
    vec![
        ("hooks.md", hooks_md()),
        ("operations.md", operations_md()),
        ("host-api.md", host_api_md()),
        ("types.md", types_md()),
        ("surfaces.md", surfaces_md()),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn reference_files_match_generator() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/plugins/reference");
        for (name, text) in super::all() {
            let path = dir.join(name);
            assert!(path.exists(), "missing generated reference file: {}", path.display());
            let on_disk = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
            assert_eq!(on_disk, text, "generated reference drift: {}", path.display());
        }
    }
}
