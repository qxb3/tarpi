//! Local plugin registry, process lock, atomic writes, and path/checksum
//! validation. Everything lives under `<local config>/tarpi/plugins` and is
//! never synced.

use crate::sha256::sha256_file;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tarpi_plugin_protocol::{
    error_code, validate_plugin_id, validate_relative_path, AssetRecord, Health, InstalledPlugin,
    PluginError, PluginRegistry, ABI_MAJOR, REGISTRY_VERSION,
};

pub const REGISTRY_FILE: &str = "registry.json";
pub const LOCK_FILE: &str = "lock";

pub fn now_unix_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

pub fn registry_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join(REGISTRY_FILE)
}

pub fn store_root(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("store")
}

pub fn cache_root(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("cache")
}

pub fn data_root(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("data")
}

pub fn ensure_layout(plugins_dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(store_root(plugins_dir))?;
    fs::create_dir_all(cache_root(plugins_dir).join("git"))?;
    fs::create_dir_all(cache_root(plugins_dir).join("target"))?;
    fs::create_dir_all(cache_root(plugins_dir).join("logs"))?;
    fs::create_dir_all(cache_root(plugins_dir).join("staging"))?;
    fs::create_dir_all(data_root(plugins_dir))?;
    Ok(())
}

/// Load the registry. Missing file -> default empty registry. Malformed or
/// unreadable file fails closed with `malformed_registry`; callers must never
/// silently overwrite it.
pub fn load_registry(plugins_dir: &Path) -> Result<PluginRegistry, PluginError> {
    let path = registry_path(plugins_dir);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PluginRegistry::default()),
        Err(e) => {
            return Err(PluginError::new(
                error_code::MALFORMED_REGISTRY,
                format!("cannot read {}: {e}", path.display()),
            ))
        }
    };
    let reg: PluginRegistry = serde_json::from_str(&text).map_err(|e| {
        PluginError::new(
            error_code::MALFORMED_REGISTRY,
            format!("malformed registry {}: {e}", path.display()),
        )
    })?;
    if let Some(v) = value_version(&text) {
        if v != REGISTRY_VERSION as u64 {
            return Err(PluginError::new(
                error_code::MALFORMED_REGISTRY,
                format!(
                    "registry {} has unsupported version {v} (expected {REGISTRY_VERSION})",
                    path.display()
                ),
            ));
        }
    }
    // Validate map keys, ids, and stored relative paths before anything uses them.
    for (id, entry) in &reg.plugins {
        if id != &entry.id {
            return Err(PluginError::new(
                error_code::MALFORMED_REGISTRY,
                format!("registry key `{id}` does not match entry id `{}`", entry.id),
            ));
        }
        validate_plugin_id(id).map_err(|e| {
            PluginError::new(
                error_code::MALFORMED_REGISTRY,
                format!("registry entry `{id}`: {}", e.message),
            )
        })?;
        for (label, rel) in [
            ("artifact", entry.artifact.as_str()),
            ("install_dir", entry.install_dir.as_str()),
        ] {
            validate_relative_path(rel).map_err(|e| {
                PluginError::new(
                    error_code::MALFORMED_REGISTRY,
                    format!("registry entry `{id}` has unsafe {label} `{rel}`: {}", e.message),
                )
            })?;
        }
        if let Some(prebuilt) = &entry.prebuilt {
            prebuilt.validate().map_err(|e| {
                PluginError::new(
                    error_code::MALFORMED_REGISTRY,
                    format!("registry entry `{id}` has invalid prebuilt metadata: {}", e.message),
                )
            })?;
            if !prebuilt.target.is_empty() && prebuilt.target != entry.build.target {
                return Err(PluginError::new(
                    error_code::MALFORMED_REGISTRY,
                    format!(
                        "registry entry `{id}` prebuilt target `{}` does not match build target `{}`",
                        prebuilt.target, entry.build.target
                    ),
                ));
            }
        }
        for asset in &entry.assets {
            validate_relative_path(&asset.path).map_err(|e| {
                PluginError::new(
                    error_code::MALFORMED_REGISTRY,
                    format!(
                        "registry entry `{id}` has unsafe asset path `{}`: {}",
                        asset.path, e.message
                    ),
                )
            })?;
        }
    }
    Ok(reg)
}

fn value_version(text: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    v.get("version")?.as_u64()
}

/// Serialize and atomically replace `registry.json` (write temp + rename).
pub fn save_registry(plugins_dir: &Path, reg: &mut PluginRegistry) -> Result<(), PluginError> {
    ensure_layout(plugins_dir).map_err(io_err)?;
    reg.updated_at = Some(now_unix_string());
    let mut value = serde_json::to_value(&*reg).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("serialize registry: {e}"),
        )
    })?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("version".into(), serde_json::Value::from(REGISTRY_VERSION));
    }
    let mut text = serde_json::to_string_pretty(&value).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("serialize registry: {e}"),
        )
    })?;
    text.push('\n');
    atomic_write(&registry_path(plugins_dir), text.as_bytes()).map_err(io_err)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let unique = format!(
        "{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp = path.with_file_name(unique);
    let write_result = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn io_err(e: std::io::Error) -> PluginError {
    PluginError::new(error_code::PLUGIN_FAULT, format!("plugin storage: {e}"))
}

/// Exclusive process lock around registry/artifact commits. Uses an atomic
/// `create_new` lock file containing an ownership token; stale locks older
/// than 5 minutes are removed. Drop only removes a lock that still carries
/// this holder's token.
pub struct RegistryLock {
    path: PathBuf,
    token: String,
    held: bool,
}

impl RegistryLock {
    pub fn acquire(plugins_dir: &Path) -> Result<RegistryLock, PluginError> {
        Self::acquire_timeout(plugins_dir, Duration::from_secs(15))
    }

    pub fn acquire_timeout(plugins_dir: &Path, timeout: Duration) -> Result<RegistryLock, PluginError> {
        ensure_layout(plugins_dir).map_err(io_err)?;
        let path = plugins_dir.join(LOCK_FILE);
        let token = format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let start = Instant::now();
        loop {
            if start.elapsed() >= timeout {
                return Err(PluginError::new(
                    error_code::BUSY,
                    format!(
                        "plugin registry is locked ({}); another plugin operation is running",
                        path.display()
                    ),
                ));
            }
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    f.write_all(token.as_bytes()).map_err(io_err)?;
                    let _ = f.sync_all();
                    return Ok(RegistryLock {
                        path,
                        token,
                        held: true,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Break a stale lock left by a crashed process, but never
                    // spin if removal fails.
                    let stale = fs::metadata(&path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .is_some_and(|m| m.elapsed().unwrap_or_default() > Duration::from_secs(300));
                    if stale {
                        let _ = fs::remove_file(&path);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(io_err(e)),
            }
        }
    }
}

impl Drop for RegistryLock {
    fn drop(&mut self) {
        if self.held {
            // Do not unlink a lock another process acquired after ours went
            // stale or was replaced.
            if fs::read_to_string(&self.path)
                .map(|text| text == self.token)
                .unwrap_or(false)
            {
                let _ = fs::remove_file(&self.path);
            }
            self.held = false;
        }
    }
}

/// Remove abandoned staging directories. A staging dir is abandoned when its
/// recorded pid is no longer alive or it is older than 24h. Live concurrent
/// builds are never touched.
pub fn clean_stale_staging(plugins_dir: &Path) -> Result<usize, PluginError> {
    let staging = cache_root(plugins_dir).join("staging");
    let Ok(rd) = fs::read_dir(&staging) else {
        return Ok(0);
    };
    let mut removed = 0;
    let now = SystemTime::now();
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let mut stale = false;
        if let Some(rest) = name.strip_prefix("stage-") {
            if let Some(pid_txt) = rest.split('-').next() {
                if let Ok(pid) = pid_txt.parse::<u32>() {
                    if !pid_alive(pid) {
                        stale = true;
                    }
                }
            }
        }
        if !stale {
            if let Ok(meta) = ent.metadata() {
                if let Ok(modified) = meta.modified() {
                    if now.duration_since(modified).unwrap_or_default()
                        > Duration::from_secs(24 * 60 * 60)
                    {
                        stale = true;
                    }
                }
            }
        }
        if stale && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        true
    }
}

/// Validate a relative path from a registry entry and return the absolute
/// path joined under `plugins_dir`.
pub fn resolve_relative(plugins_dir: &Path, rel: &str, allowed_prefix: &str) -> Result<PathBuf, PluginError> {
    validate_relative_path(rel).map_err(|e| {
        PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("unsafe relative path `{rel}`: {}", e.message),
        )
    })?;
    let normalized = rel.replace('\\', "/");
    if !allowed_prefix.is_empty() {
        let prefix = allowed_prefix.trim_end_matches('/');
        if normalized != prefix && !normalized.starts_with(&format!("{prefix}/")) {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("path `{rel}` must live under `{allowed_prefix}`"),
            ));
        }
    }
    Ok(plugins_dir.join(normalized))
}

/// Verify manifest, ABI, artifact and asset existence and checksums.
pub fn verify_entry(plugins_dir: &Path, entry: &InstalledPlugin) -> Result<(), PluginError> {
    entry.manifest.validate()?;
    if entry.id != entry.manifest.id {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("registry id `{}` does not match manifest id `{}`", entry.id, entry.manifest.id),
        ));
    }
    if entry.version != entry.manifest.version {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!(
                "registry version `{}` does not match manifest version `{}`",
                entry.version, entry.manifest.version
            ),
        ));
    }
    if entry.abi != ABI_MAJOR || entry.manifest.abi != ABI_MAJOR {
        return Err(PluginError::new(
            error_code::ABI_MISMATCH,
            format!(
                "{} requires ABI {} (host supports {})",
                entry.id, entry.abi, ABI_MAJOR
            ),
        ));
    }
    let artifact = resolve_relative(plugins_dir, &entry.artifact, "store/")?;
    if !fs::symlink_metadata(&artifact).map(|m| m.is_file()).unwrap_or(false) {
        return Err(PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("missing artifact {}", artifact.display()),
        ));
    }
    let got = sha256_file(&artifact).map_err(|e| {
        PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("cannot read artifact {}: {e}", artifact.display()),
        )
    })?;
    if got != entry.artifact_sha256 {
        return Err(PluginError::new(
            error_code::CHECKSUM_MISMATCH,
            format!("artifact checksum mismatch for {}", entry.id),
        ));
    }
    let install_dir = resolve_relative(plugins_dir, &entry.install_dir, "store/")?;
    if !fs::symlink_metadata(&install_dir).map(|m| m.is_dir()).unwrap_or(false) {
        return Err(PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("missing install directory {}", install_dir.display()),
        ));
    }
    if !artifact.starts_with(&install_dir) {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("artifact {} must live inside install directory {}", artifact.display(), install_dir.display()),
        ));
    }
    for asset in &entry.assets {
        validate_relative_path(&asset.path)?;
        let p = install_dir.join(&asset.path);
        if !fs::symlink_metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
            return Err(PluginError::new(
                error_code::MISSING_ARTIFACT,
                format!("missing plugin asset {}", p.display()),
            ));
        }
        let got = sha256_file(&p).map_err(|e| {
            PluginError::new(
                error_code::MISSING_ARTIFACT,
                format!("cannot read asset {}: {e}", p.display()),
            )
        })?;
        if got != asset.sha256 {
            return Err(PluginError::new(
                error_code::CHECKSUM_MISMATCH,
                format!("asset checksum mismatch for {} ({})", entry.id, asset.path),
            ));
        }
    }
    Ok(())
}

/// Health classification without loading the library.
pub fn entry_health(plugins_dir: &Path, entry: &InstalledPlugin) -> Health {
    if !entry.enabled {
        return Health::Disabled;
    }
    match verify_entry(plugins_dir, entry) {
        Ok(()) => Health::Ok,
        Err(e) if e.code == error_code::ABI_MISMATCH => Health::IncompatibleAbi,
        Err(e) if e.code == error_code::CHECKSUM_MISMATCH => Health::ChecksumMismatch,
        Err(e) if e.code == error_code::INVALID_MANIFEST => Health::InvalidManifest,
        Err(_) => Health::MissingArtifact,
    }
}

/// Remove unreferenced artifact directories under `store/`.
pub fn gc_store(plugins_dir: &Path, reg: &PluginRegistry) -> usize {
    let keep: std::collections::HashSet<String> = reg
        .plugins
        .values()
        .map(|p| p.install_dir.replace('\\', "/"))
        .collect();
    let mut removed = 0;
    let store = store_root(plugins_dir);
    let Ok(rd) = fs::read_dir(&store) else {
        return 0;
    };
    for id_dir in rd.flatten() {
        let id_path = id_dir.path();
        if !id_path.is_dir() {
            continue;
        }
        let id_name = id_dir.file_name().to_string_lossy().to_string();
        let Ok(versions) = fs::read_dir(&id_path) else {
            continue;
        };
        for v in versions.flatten() {
            let vp = v.path();
            if !vp.is_dir() {
                continue;
            }
            let rel = format!("store/{id_name}/{}", v.file_name().to_string_lossy());
            if !keep.contains(&rel) {
                if fs::remove_dir_all(&vp).is_ok() {
                    removed += 1;
                }
            }
        }
        let _ = fs::remove_dir(&id_path);
    }
    removed
}

pub fn asset_records_for_entry(entry: &InstalledPlugin) -> Vec<AssetRecord> {
    entry.assets.clone()
}
