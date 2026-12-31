//! Plugin runtime integration for tarpi.
//!
//! The plugin registry/installer/loader live in the `tarpi-plugin-host`
//! crate. This module owns the process gates, the process-wide
//! [`PluginManager`], the host bridge, operation registry, UI compositor,
//! CLI management, and the host-only `/plugins` screen.

pub mod adapter;
pub mod backend;
pub mod embedding;
pub mod cli;
pub mod hooks;
pub mod keybindings;
pub mod operations;
pub mod screen;
pub mod session;
pub mod plugin_cli;
pub mod plugin_cli_tui;
pub mod services;
pub mod settings;
pub mod sync;
pub mod tools;
pub mod ui;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tarpi_plugin_host::{
    install_plugin, InstallOptions, InstallOutcome, LogStore,
};
use tarpi_plugin_protocol::{PluginError, PluginEvent, PluginRegistry};

static FLAG_DISABLED: AtomicBool = AtomicBool::new(false);
static ENV_DISABLED: AtomicBool = AtomicBool::new(false);

/// Evaluate truthiness for `TARPI_DISABLE_PLUGINS`.
pub fn env_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Evaluate process gates before argument parsing / registry loading. The CLI
/// also honors `--disable-plugins` via clap, but pre-scanning guarantees the
/// gate works in every argv position including after `Rest` subcommands.
pub fn evaluate_process_gates_from_argv<I, S>(args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut flag = false;
    for a in args {
        let s = a.as_ref();
        if s == "--disable-plugins" {
            flag = true;
        }
        if let Some(v) = s.strip_prefix("--disable-plugins=") {
            if !matches!(v, "false" | "0" | "no" | "off") {
                flag = true;
            }
        }
    }
    if flag {
        FLAG_DISABLED.store(true, Ordering::SeqCst);
    }
    if let Ok(v) = std::env::var("TARPI_DISABLE_PLUGINS") {
        if env_truthy(&v) {
            ENV_DISABLED.store(true, Ordering::SeqCst);
        }
    }
}

pub fn set_flag_disabled(flag: bool) {
    if flag {
        FLAG_DISABLED.store(true, Ordering::SeqCst);
    }
}

pub fn init_gates(flag: bool) {
    FLAG_DISABLED.store(flag, Ordering::SeqCst);
    let env = std::env::var("TARPI_DISABLE_PLUGINS")
        .map(|v| env_truthy(&v))
        .unwrap_or(false);
    ENV_DISABLED.store(env, Ordering::SeqCst);
}

pub fn flag_disabled() -> bool {
    FLAG_DISABLED.load(Ordering::SeqCst)
}

pub fn env_disabled() -> bool {
    ENV_DISABLED.load(Ordering::SeqCst)
}

/// True when this process must run without opening or calling any plugin.
pub fn process_disabled() -> bool {
    flag_disabled() || env_disabled()
}

pub fn process_gate_reason() -> Option<String> {
    if flag_disabled() {
        Some("all plugins disabled by --disable-plugins".to_string())
    } else if env_disabled() {
        Some("all plugins disabled by TARPI_DISABLE_PLUGINS".to_string())
    } else {
        None
    }
}

/// Messages posted from plugin build jobs, plugin threads, and callbacks into
/// the single UI inbox.
#[derive(Debug)]
pub enum PluginUiMsg {
    BuildProgress { label: String },
    BuildDone { result: Result<InstallOutcome, String> },
    Notice { message: String, error: bool },
    Redraw,
    Event(PluginEvent),
    ServiceDone {
        request_id: String,
        result: Result<serde_json::Value, String>,
    },
    WorkerDone {
        token: u64,
        result: Result<serde_json::Value, String>,
    },
}

/// Process-wide plugin state owned by `Services`. It is thread-safe and does
/// not load plugin code; the UI thread owns the loaded runtime separately.
pub struct PluginManager {
    dir: PathBuf,
    flag: bool,
    env: bool,
    debug: bool,
    registry_error: Mutex<Option<String>>,
}

impl PluginManager {
    pub fn new(root: &crate::config::StorageRoot) -> Arc<Self> {
        let dir = root
            .plugins_dir()
            .unwrap_or_else(|| std::env::temp_dir().join("tarpi-plugins"));
        Arc::new(Self {
            dir,
            flag: flag_disabled(),
            env: env_disabled(),
            debug: std::env::var("TARPI_PLUGIN_DEBUG").is_ok(),
            registry_error: Mutex::new(None),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The gate state captured when the manager was created. Plugin code
    /// cannot mutate these fields.
    pub fn gate_disabled(&self) -> bool {
        self.flag || self.env
    }

    pub fn gate_reason(&self) -> Option<String> {
        if self.flag {
            Some("all plugins disabled by --disable-plugins".into())
        } else if self.env {
            Some("all plugins disabled by TARPI_DISABLE_PLUGINS".into())
        } else {
            None
        }
    }

    pub fn debug_logs(&self) -> bool {
        self.debug
    }

    /// Read the registry, retaining the last malformed error for `/plugins`.
    /// A malformed registry fails closed; it is never rewritten here.
    pub fn load_registry(&self) -> Result<PluginRegistry, PluginError> {
        match tarpi_plugin_host::load_registry(&self.dir) {
            Ok(r) => {
                *self.registry_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Ok(r)
            }
            Err(e) => {
                *self.registry_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(e.message.clone());
                Err(e)
            }
        }
    }

    pub fn registry_error(&self) -> Option<String> {
        self.registry_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn master_enabled(&self) -> Result<bool, PluginError> {
        Ok(self.load_registry()?.enabled)
    }

    pub fn list_with_health(
        &self,
    ) -> Result<Vec<(tarpi_plugin_protocol::InstalledPlugin, tarpi_plugin_protocol::Health)>, PluginError>
    {
        tarpi_plugin_host::list_with_health(&self.dir)
    }

    pub fn install_blocking(
        &self,
        opts: InstallOptions,
        progress: &mut dyn FnMut(&str),
    ) -> Result<InstallOutcome, String> {
        install_plugin(&self.dir, &opts, progress).map_err(|e| e.message)
    }

    /// Start an install on the Build lane without blocking the UI. Progress
    /// and completion are sent to the UI inbox and survive leaving `/plugins`.
    pub fn spawn_install(
        self: &Arc<Self>,
        services: Arc<crate::services::Services>,
        inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        opts: InstallOptions,
    ) {
        let manager = self.clone();
        let svc = services.clone();
        let inbox2 = inbox.clone();
        services.spawn_service(async move {
            let permit = svc
                .lanes
                .acquire(crate::services::Lane::Build, &svc.stats)
                .await;
            let tx = inbox2.clone();
            let mgr = manager.clone();
            let res = tokio::task::spawn_blocking(move || {
                let mut progress = |line: &str| {
                    let _ = tx.try_send(crate::services::UiMsg::Plugin(
                        PluginUiMsg::BuildProgress {
                            label: line.to_string(),
                        },
                    ));
                };
                mgr.install_blocking(opts, &mut progress)
            })
            .await;
            let result = match res {
                Ok(Ok(outcome)) => Ok(outcome),
                Ok(Err(e)) => Err(e),
                Err(e) => Err(format!(
                    "install task {}",
                    crate::services::describe_join_failure(e)
                )),
            };
            drop(permit);
            let _ = inbox2
                .send(crate::services::UiMsg::Plugin(PluginUiMsg::BuildDone {
                    result,
                }))
                .await;
        });
    }
}

/// `plugins_dir()` from the process-local config root.
pub fn plugins_dir() -> Option<PathBuf> {
    crate::config::storage_root()
        .plugins_dir()
}

/// Health wrapper for the TUI.
pub fn entry_health(
    plugins_dir: &Path,
    entry: &tarpi_plugin_protocol::InstalledPlugin,
) -> tarpi_plugin_protocol::Health {
    tarpi_plugin_host::entry_health(plugins_dir, entry)
}

/// `<plugins>/data/<plugin-id>`; ids are validated registry ids, and the
/// fallback sanitizes defensively for malformed callers.
pub fn plugins_data_dir(plugins_dir: &Path, plugin_id: &str) -> PathBuf {
    let safe: String = if tarpi_plugin_protocol::validate_plugin_id(plugin_id).is_ok() {
        plugin_id.to_string()
    } else {
        plugin_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    plugins_dir.join("data").join(safe)
}

/// Shared log store accessor for diagnostics (used by `/plugins`).
pub fn log_store(plugins_dir: &Path, debug: bool) -> Arc<LogStore> {
    Arc::new(LogStore::new(
        Some(plugins_dir.join("cache").join("logs")),
        debug,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_truthy_values() {
        for v in ["1", "true", "TRUE", "yes", "On", " on "] {
            assert!(env_truthy(v), "{v}");
        }
        for v in ["0", "false", "no", "off", "", "maybe"] {
            assert!(!env_truthy(v), "{v}");
        }
    }
}
