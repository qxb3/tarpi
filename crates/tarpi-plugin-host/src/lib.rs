//! Host-side plugin support: registry, installer, loader, ABI dispatch,
//! hook chains, provider indexes, worker pool, and diagnostics. No dependency
//! on tarpi's `App`; the binary supplies a [`HostBridge`] for host calls.

pub mod install;
pub mod prebuilt;
pub mod registry;
pub mod runtime;
pub mod sha256;
pub mod worker;

pub use install::{
    clone_plugin_repo, display_source, host_target_triple, install_cloned_plugin, install_plugin,
    list_with_health, normalize_source, plugin_data_dir, remove_plugin, resolve_repo_spec,
    set_master_enabled, set_plugin_enabled, ClonedRepo, GroupMember, InstallEvent, InstallKind,
    InstallOptions, InstallOutcome, RepoManifestInfo,
};
pub use prebuilt::{
    install_cloned_plugin_prebuilt, install_offline_prebuilt_archive, local_prebuilt_archive,
    release_download_base,
};
pub use registry::{
    atomic_write, cache_root, clean_stale_staging, data_root, entry_health, ensure_layout,
    gc_store, load_registry, now_unix_string, registry_path, save_registry, store_root,
    verify_entry, RegistryLock,
};
pub use runtime::{
    load_instance, HookResult, HostBridge, LoadError, LoadOptions, LogStore, PluginInstance,
    PluginRuntime, PluginSlot, ToggleOutcome,
};
pub use tarpi_plugin_protocol::CallContext;
pub use worker::{CancelRegistry, WorkerHandle, WorkerLimits, WorkerPool, WorkerStats};
