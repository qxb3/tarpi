# Wire types reference

Generated for SDK `plugin-sdk-v1.1.0`. Do not edit by hand. All types live in `tarpi_plugin_protocol`; unknown JSON fields are ignored for forward compatibility.

## ABI

`PluginDescriptor { abi_major, abi_minor, id, version, create, dispatch, release, destroy }`; `HostApi { context, abi_minor, call, release, post_event }`; `PluginBuffer { ptr, len }`.

## Manifest and registry

`ManifestFile { plugin }` -> `PluginManifest { id, name, version, abi, description, crate, requires, assets }`. A repository root may instead declare `[group]` with `PluginGroupManifest { name, description, paths }`.

`PluginRegistry { enabled, plugins }` -> `InstalledPlugin { id, version, abi, name, description, source, source_path, requested_ref, commit, artifact, artifact_sha256, assets, install_dir, installed_at, manifest, build, prebuilt, enabled }`.

`PrebuiltMetadata { schema, source_commit, plugins }` -> `PrebuiltPluginEntry { version, abi, artifacts }` -> `PrebuiltArtifact { file, sha256, size, abi_minor, sdk_tag, manifest_sha256 }`; `ArchiveBuildMeta { source_commit, target, abi_minor, sdk_tag, built_at }`; `PrebuiltOrigin { release_tag, target, archive, archive_sha256, sdk_tag, abi_minor, source_commit, offline }`.

`AssetRecord { path, sha256, size }`; `BuildMeta { target, profile, cargo_version, rustc_version, built_at, log_path, cargo_lock }`; `Health`.

## Dispatch and replies

`CallContext { plugin_id, mode, surface, headless }`; `InitRequest { plugin_id, plugin_dir, host_abi_minor }`; `InitResponse { registrations, plugin_version }`; `HookRequest { hook, payload, context }`; `HookOutcome` (`pass/changed/replace/cancel/handled/drop/consume`); `InputDecision` (`pass/consume/replace`); `PluginError { code, message }`.

## Registrations

`Registration` variants: `Hook`, `Command`, `KeyAction`, `Layer`, `Slot`, `Screen`, `Modal`, `Tool`, `EmbeddingProvider`, `GenerationBackend`, `SyncProvider`, `SyncCategory`, `CliCommand`, `Service`, `SettingsSchema`, `ThemeOverride`, `Operation`. Field names match the serde definitions in `crates/tarpi-plugin-protocol/src/lib.rs`.

## Operations, events, workers

`OperationRequest { id, name, input }`; `OperationResult { name, request_id, ok, result, error }`; `OperationBatch { id, operations }`; `OperationBatchResult { id, applied, failed_at, results }`; `PluginEvent { topic, plugin_id, payload, request_id }`; `WorkerRequest { op, payload, deadline_ms, cancel_token, context }`; `WorkerResponse { ok, result, error }`.

## Generation, embeddings, sync

Generation: `BackendProbeRequest`, `BackendListModelsRequest`, `BackendStreamOpenRequest`, `BackendStreamNextRequest`, `BackendStreamBatch`, `GenEvent` (`text/reasoning/tool_call/usage/finish/error`), `BackendCountTokensRequest`.

Embedding: `EmbedValidateRequest/Response`, `EmbedResolveRequest/Response`, `EmbedBatchRequest`, `EmbedText { text, role }`, `EmbedBatchResponse`.

Sync: `Entry { path,size,mtime,hash }`, `SyncPrepRequest`, `PreparedProvider`, `SyncOpenRequest`, `SyncSession`, `RemoteHead`, `SyncFetchRequest`, `FetchedBlob`, `SyncPut`, `SyncCommitRequest`, `CommitOutcome` (`committed/conflict/failed`), `SyncSetScopeRequest`, `ProviderStatus`, `SyncCloseRequest`, `SyncCleanRequest`, `SyncMergeRequest`.

CLI/services: `CliInvokeRequest`, `CliInvokeResponse`, `ServiceCallRequest`, `ServiceCallResponse`.

UI: `Color`, `Modifiers`, `Style`, `Cell`, `Rect`, `Constraint`, `LayerBand`, `Anchor`, `GeometrySnapshot`, `SurfaceOp`, `DrawRequest`, `DrawResponse`, `HitRegion`, `CursorRequest`, `SlotMeasureRequest/Response`, `InputEvent`, `InputReply`, `EffectRequest`, `SurfaceRequest`, `SurfaceResponse`.
