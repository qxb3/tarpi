//! Plugin install transaction: resolve a Git repository or local source folder,
//! build one cdylib into a staging directory, capture checksums and metadata,
//! then commit the registry entry under the registry lock.

use crate::registry::{
    cache_root, clean_stale_staging, data_root, ensure_layout, gc_store, load_registry,
    now_unix_string, registry_path, save_registry, store_root, RegistryLock,
};
use crate::sha256::{hex, sha256_file, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::ffi::CStr;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use tarpi_plugin_protocol::{
    error_code, validate_plugin_id, validate_relative_path, AssetRecord, BuildMeta, Health,
    InstalledPlugin, PluginError, PluginManifest, PluginGroupManifest, PluginRegistry,
    PrebuiltOrigin, RepoManifest, ABI_MAJOR, ABI_MINOR,
};

#[derive(Clone, Debug, Default)]
pub struct InstallOptions {
    pub repo: String,
    pub rev: Option<String>,
    pub disabled: bool,
    pub replace: bool,
    /// Opt into prebuilt release/archive installation instead of source build.
    pub prebuilt: bool,
}

/// Installer progress and cargo build output events. Callers can print or
/// ignore build lines; quiet CLI mode simply drops both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallEvent {
    Progress(String),
    Build(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    Installed,
    Updated,
    Replaced,
    Idempotent,
}

impl InstallKind {
    pub fn label(self) -> &'static str {
        match self {
            InstallKind::Installed => "installed",
            InstallKind::Updated => "updated",
            InstallKind::Replaced => "replaced",
            InstallKind::Idempotent => "already installed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct InstallOutcome {
    pub id: String,
    pub version: String,
    pub commit: String,
    pub kind: InstallKind,
    pub source: String,
    pub source_path: Option<String>,
    pub prebuilt: Option<PrebuiltOrigin>,
}

/// A member plugin listed by a grouped repository.
#[derive(Clone, Debug)]
pub struct GroupMember {
    pub path: String,
    pub manifest: PluginManifest,
}

/// Parsed root repository manifest: a single plugin or a group of plugins.
#[derive(Clone, Debug)]
pub enum RepoManifestInfo {
    Plugin(PluginManifest),
    Group {
        name: Option<String>,
        description: String,
        members: Vec<GroupMember>,
    },
}

fn is_github_shorthand(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty()
        || s.contains("://")
        || s.starts_with("git@")
        || s.starts_with('/')
        || s.starts_with('.')
        || s.starts_with('~')
        || s.contains(':')
        || s.contains('\\')
        || s.chars().any(char::is_whitespace)
    {
        return false;
    }
    if Path::new(s).exists() {
        return false;
    }
    let mut parts = s.split('/');
    let Some(owner) = parts.next() else { return false; };
    let Some(repo) = parts.next() else { return false; };
    if parts.next().is_some() || owner.is_empty() || repo.is_empty() {
        return false;
    }
    let ok_owner = owner
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let ok_repo = !repo.is_empty()
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok_owner && ok_repo
}

/// Expand `owner/repo` to its GitHub URL. Full URLs and local paths are
/// returned unchanged.
pub fn resolve_repo_spec(input: &str) -> Result<String, PluginError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "repository URL, GitHub `owner/repo`, or local path is required",
        ));
    }
    if is_github_shorthand(raw) {
        return Ok(format!("https://github.com/{}", raw.trim_end_matches(".git")));
    }
    Ok(raw.to_string())
}

/// Normalize a repository specification for source identity/conflict checks.
pub fn normalize_source(repo: &str) -> String {
    let r0 = resolve_repo_spec(repo).unwrap_or_else(|_| repo.trim().to_string());
    let r = r0.trim();
    if let Some(path) = r.strip_prefix("file://") {
        if let Ok(c) = fs::canonicalize(path) {
            return format!("file://{}", c.display());
        }
        return format!("file://{}", path.trim_end_matches('/'));
    }
    if Path::new(r).exists() {
        if let Ok(c) = fs::canonicalize(r) {
            return format!("file://{}", c.display());
        }
    }
    let mut s = r.trim_end_matches('/').to_string();
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_string();
    }
    s
}

/// Display identifier for CLI/UI: full GitHub URLs become `owner/repo`, and
/// grouped members append their repository path.
pub fn display_source(repo: &str, path: Option<&str>) -> String {
    let normalized = repo.trim().trim_end_matches('/');
    let base = normalized
        .strip_prefix("https://github.com/")
        .or_else(|| normalized.strip_prefix("http://github.com/"))
        .map(|s| s.trim_end_matches(".git"))
        .unwrap_or(normalized);
    match path {
        Some(path) if !path.is_empty() => {
            let sep = if base.contains("://")
                || base.starts_with('/')
                || base.starts_with('.')
                || base.starts_with('~')
            {
                "#"
            } else {
                "/"
            };
            format!("{base}{sep}{path}")
        }
        _ => base.to_string(),
    }
}

fn split_repo_ref(opts: &InstallOptions) -> (String, Option<String>) {
    if opts.rev.is_some() {
        return (opts.repo.trim().to_string(), opts.rev.clone());
    }
    // `repo#ref` is accepted as an alternative to `--rev` for remote URLs and
    // local paths alike (the last `#` separates the ref).
    if let Some((repo, r)) = opts.repo.rsplit_once('#') {
        if !r.is_empty() && !repo.ends_with('/') && repo.contains('/') {
            return (repo.to_string(), Some(r.to_string()));
        }
    }
    (opts.repo.trim().to_string(), None)
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, PluginError> {
    let mut cmd = Command::new("git");
    cmd.args(args).env("GIT_TERMINAL_PROMPT", "0");
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let out = cmd.output().map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("cannot run git (is Git installed?): {e}"),
        )
    })?;
    if !out.status.success() {
        return Err(PluginError::new(
            error_code::LOAD_FAILED,
            format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(crate) fn install_root_name() -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("stage-{pid}-{nanos}")
}

fn read_root_manifest_text(clone_dir: &Path) -> Result<String, PluginError> {
    for name in ["tarpi-plugin.toml", "tarpi-plugins.toml"] {
        let path = clone_dir.join(name);
        if path.is_file() {
            return fs::read_to_string(&path).map_err(|e| {
                PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("cannot read {}: {e}", path.display()),
                )
            });
        }
    }
    Err(PluginError::new(
        error_code::INVALID_MANIFEST,
        "missing readable tarpi-plugin.toml in repository",
    ))
}

fn load_group_members(
    clone_dir: &Path,
    group: &PluginGroupManifest,
) -> Result<Vec<GroupMember>, PluginError> {
    let clone_abs = fs::canonicalize(clone_dir).unwrap_or_else(|_| clone_dir.to_path_buf());
    let mut seen_ids = HashSet::new();
    let mut members = Vec::new();
    for raw in &group.paths {
        let path = raw.replace('\\', "/").trim_end_matches('/').to_string();
        let full = clone_dir.join(&path);
        let canon = fs::canonicalize(&full).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("group member `{path}` is missing: {e}"),
            )
        })?;
        if !canon.starts_with(&clone_abs) || !canon.is_dir() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("group member `{path}` is not a directory inside the repository"),
            ));
        }
        let manifest_path = canon.join("tarpi-plugin.toml");
        let text = fs::read_to_string(&manifest_path).map_err(|e| {
            PluginError::new(
                error_code::INVALID_MANIFEST,
                format!("group member `{path}` has no readable tarpi-plugin.toml: {e}"),
            )
        })?;
        let parsed = RepoManifest::parse_toml(&text)?;
        let manifest = match parsed {
            RepoManifest::Plugin(m) => m,
            RepoManifest::Group(_) => {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("group member `{path}` may not be another group"),
                ))
            }
        };
        if !seen_ids.insert(manifest.id.clone()) {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "group contains duplicate plugin id `{}` (member `{path}`)",
                    manifest.id
                ),
            ));
        }
        members.push(GroupMember { path, manifest });
    }
    Ok(members)
}

pub(crate) struct StagingCleanup(pub(crate) PathBuf);
impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A cloned repository staging directory ready for one or more member builds.
pub struct ClonedRepo {
    pub(crate) plugins_dir: PathBuf,
    pub(crate) clone_dir: PathBuf,
    pub(crate) stage_root: PathBuf,
    pub(crate) repo: String,
    pub(crate) rev: Option<String>,
    pub(crate) commit: String,
    pub(crate) short_commit: String,
    pub(crate) manifest: RepoManifestInfo,
    _cleanup: StagingCleanup,
}

impl ClonedRepo {
    pub fn manifest(&self) -> &RepoManifestInfo {
        &self.manifest
    }
    pub fn repo(&self) -> &str {
        &self.repo
    }
    pub fn commit(&self) -> &str {
        &self.commit
    }
    pub fn short_commit(&self) -> &str {
        &self.short_commit
    }
}

/// A local directory source (`file:///...` or an existing path) to copy as
/// the working tree, without requiring a committed Git repository.
fn local_source_dir(repo: &str) -> Option<PathBuf> {
    let raw = repo.strip_prefix("file://").unwrap_or(repo);
    let path = PathBuf::from(raw);
    if !path.is_dir() {
        return None;
    }
    fs::canonicalize(&path).ok().or(Some(path))
}

fn copy_local_entry(src: &Path, dst: &Path) -> Result<(), PluginError> {
    let meta = fs::symlink_metadata(src).map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("read {}: {e}", src.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("read link {}: {e}", src.display()),
            )
        })?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PluginError::new(error_code::PLUGIN_FAULT, format!("create dir: {e}"))
            })?;
        }
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, dst);
        #[cfg(windows)]
        let made = if fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false) {
            std::os::windows::fs::symlink_dir(&target, dst)
        } else {
            std::os::windows::fs::symlink_file(&target, dst)
        };
        made.map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("copy link {} -> {}: {e}", src.display(), dst.display()),
            )
        })
    } else if meta.is_file() {
        copy_file(src, dst)
    } else {
        Ok(())
    }
}

fn copy_local_tree(src_root: &Path, dst_root: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(dst_root).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create staging {}: {e}", dst_root.display()),
        )
    })?;
    copy_local_dir_recursive(src_root, src_root, dst_root)
}

fn copy_local_dir_recursive(
    src_root: &Path,
    dir: &Path,
    dst_root: &Path,
) -> Result<(), PluginError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("read directory {}: {e}", dir.display()),
            )
        })?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let name = ent.file_name();
        if matches!(name.to_str(), Some(".git" | "target")) {
            continue;
        }
        let src = ent.path();
        let rel = src.strip_prefix(src_root).unwrap_or(&src);
        let meta = fs::symlink_metadata(&src).map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("read {}: {e}", src.display()),
            )
        })?;
        if meta.is_dir() {
            copy_local_dir_recursive(src_root, &src, dst_root)?;
        } else {
            copy_local_entry(&src, &dst_root.join(rel))?;
        }
    }
    Ok(())
}

fn collect_local_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), PluginError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("read staging {}: {e}", dir.display()),
            )
        })?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let path = ent.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("read staging {}: {e}", path.display()),
            )
        })?;
        if meta.is_dir() {
            collect_local_files(root, &path, out)?;
        } else if meta.is_file() || meta.file_type().is_symlink() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    Ok(())
}

/// A deterministic content id for a copied local working tree (40 hex chars,
/// shaped like a Git commit id so registry and store paths stay uniform).
fn local_tree_commit(root: &Path) -> Result<String, PluginError> {
    let mut files = Vec::new();
    collect_local_files(root, root, &mut files)?;
    files.sort();
    let mut sha = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    for rel in files {
        let rel_text = rel.to_string_lossy().replace('\\', "/");
        sha.update(rel_text.as_bytes());
        sha.update(&[0]);
        let full = root.join(&rel);
        let meta = fs::symlink_metadata(&full).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("read staging {}: {e}", full.display()),
            )
        })?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&full).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("read staging link {}: {e}", full.display()),
                )
            })?;
            sha.update(b"link:");
            sha.update(target.to_string_lossy().as_bytes());
        } else {
            sha.update(b"file:");
            let mut f = fs::File::open(&full).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("open staging {}: {e}", full.display()),
                )
            })?;
            loop {
                let n = f.read(&mut buf).map_err(|e| {
                    PluginError::new(
                        error_code::PLUGIN_FAULT,
                        format!("read staging {}: {e}", full.display()),
                    )
                })?;
                if n == 0 {
                    break;
                }
                sha.update(&buf[..n]);
            }
        }
        sha.update(&[0]);
    }
    Ok(hex(&sha.finish())[..40].to_string())
}

/// Clone a repository once, resolve its commit, and parse its root manifest.
pub fn clone_plugin_repo(
    plugins_dir: &Path,
    opts: &InstallOptions,
    events: &mut dyn FnMut(InstallEvent),
) -> Result<ClonedRepo, PluginError> {
    if opts.repo.trim().is_empty() {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "repository URL, GitHub `owner/repo`, or local path is required",
        ));
    }
    ensure_layout(plugins_dir).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("create plugin dirs: {e}"))
    })?;
    let _ = clean_stale_staging(plugins_dir);

    let (raw_repo, rev) = split_repo_ref(opts);
    if raw_repo.starts_with('-') || raw_repo.contains("::") || raw_repo.chars().any(char::is_control) {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            format!("unsupported repository specification `{raw_repo}`"),
        ));
    }
    if let Some(r) = &rev {
        if r.starts_with('-') || r.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(PluginError::new(
                error_code::INVALID_REQUEST,
                format!("unsupported revision `{r}`"),
            ));
        }
    }
    let repo = resolve_repo_spec(&raw_repo)?;
    let local_src = if !opts.prebuilt {
        local_source_dir(&repo)
    } else {
        None
    };
    if let (Some(_), Some(_)) = (&local_src, &rev) {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "local directory installs do not support --rev; clone it as a Git repository URL to select a revision",
        ));
    }
    let stage_root = cache_root(plugins_dir)
        .join("staging")
        .join(install_root_name());
    let clone_dir = stage_root.join("repo");
    fs::create_dir_all(&stage_root).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create staging {}: {e}", stage_root.display()),
        )
    })?;
    let cleanup = StagingCleanup(stage_root.clone());

    let commit = if let Some(src) = local_src {
        events(InstallEvent::Progress(format!(
            "copying local source {}",
            src.display()
        )));
        copy_local_tree(&src, &clone_dir)?;
        local_tree_commit(&clone_dir)?
    } else {
        events(InstallEvent::Progress(format!("cloning {repo}")));
        git(&["clone", "--quiet", &repo, &clone_dir.to_string_lossy()], None)?;
        if let Some(r) = &rev {
            events(InstallEvent::Progress(format!("checking out {r}")));
            git(&["checkout", "--quiet", r], Some(&clone_dir))?;
        }
        git(&["rev-parse", "HEAD"], Some(&clone_dir))?
    };
    if commit.len() < 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PluginError::new(
            error_code::LOAD_FAILED,
            format!("resolved an invalid source commit `{commit}`"),
        ));
    }
    let short_commit = commit[..12.min(commit.len())].to_string();
    let manifest_text = read_root_manifest_text(&clone_dir)?;
    let parsed = RepoManifest::parse_toml(&manifest_text)?;
    let manifest = match parsed {
        RepoManifest::Plugin(m) => RepoManifestInfo::Plugin(m),
        RepoManifest::Group(g) => {
            let members = load_group_members(&clone_dir, &g)?;
            RepoManifestInfo::Group {
                name: g.name,
                description: g.description,
                members,
            }
        }
    };
    Ok(ClonedRepo {
        plugins_dir: plugins_dir.to_path_buf(),
        clone_dir,
        stage_root,
        repo,
        rev,
        commit,
        short_commit,
        manifest,
        _cleanup: cleanup,
    })
}

/// Install one member from a cloned repository.
pub fn install_cloned_plugin(
    cloned: &ClonedRepo,
    member_path: Option<&str>,
    manifest: &PluginManifest,
    opts: &InstallOptions,
    events: &mut dyn FnMut(InstallEvent),
) -> Result<InstallOutcome, PluginError> {
    let plugins_dir = &cloned.plugins_dir;
    let clone_dir = &cloned.clone_dir;
    let plugin_dir = match member_path {
        Some(path) => clone_dir.join(path),
        None => clone_dir.clone(),
    };
    validate_plugin_id(&manifest.id)?;
    let build_dir = if plugin_dir.join("Cargo.toml").is_file() {
        plugin_dir.clone()
    } else if member_path.is_none() && clone_dir.join("Cargo.toml").is_file() {
        clone_dir.clone()
    } else {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            match member_path {
                Some(path) => format!("group member `{path}` has no Cargo.toml"),
                None => "repository has no Cargo.toml".to_string(),
            },
        ));
    };

    let log_rel = format!("cache/logs/{}-{}.log", manifest.id, cloned.short_commit);
    let log_path = plugins_dir.join(&log_rel);
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut log_file = fs::File::create(&log_path).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create build log {}: {e}", log_path.display()),
        )
    })?;

    events(InstallEvent::Progress(format!(
        "building {} {} ({})",
        manifest.id, manifest.version, cloned.short_commit
    )));
    // Group members can share Cargo package names, so each gets its own
    // target directory to avoid cdylib filename collisions.
    let target_dir = if member_path.is_some() {
        cache_root(plugins_dir)
            .join("targets")
            .join(&manifest.id)
    } else {
        cache_root(plugins_dir).join("target")
    };
    let mut cmd = Command::new("cargo");
    cmd.current_dir(&build_dir)
        .arg("build")
        .arg("--release")
        .arg("--message-format=json-render-diagnostics")
        .env("CARGO_TARGET_DIR", &target_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(crate_name) = &manifest.crate_name {
        cmd.arg("-p").arg(crate_name);
    }
    let mut child = cmd.spawn().map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("cannot run cargo (is Cargo installed?): {e}"),
        )
    })?;
    // Drain the JSON stdout on a helper thread while streaming cargo's
    // human-readable stderr build log line by line to the caller.
    let mut stdout_pipe = child.stdout.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let mut stderr_bytes = Vec::new();
    let mut stderr_read_err = None;
    if let Some(pipe) = child.stderr.take() {
        let mut reader = BufReader::new(pipe);
        let mut line_bytes = Vec::new();
        loop {
            line_bytes.clear();
            match reader.read_until(b'\n', &mut line_bytes) {
                Ok(0) => break,
                Ok(_) => {
                    stderr_bytes.extend_from_slice(&line_bytes);
                    let text = String::from_utf8_lossy(&line_bytes);
                    let line = text.trim_end_matches(['\r', '\n']);
                    events(InstallEvent::Build(line.to_string()));
                }
                Err(e) => {
                    stderr_read_err = Some(e);
                    break;
                }
            }
        }
    }
    let status = child.wait().map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("wait for cargo build: {e}"),
        )
    })?;
    let stdout_bytes = stdout_reader.join().map_err(|_| {
        PluginError::new(
            error_code::LOAD_FAILED,
            "cargo stdout reader thread panicked",
        )
    })?;
    if let Some(e) = stderr_read_err {
        return Err(PluginError::new(
            error_code::LOAD_FAILED,
            format!("read cargo build output: {e}"),
        ));
    }
    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let stderr = String::from_utf8_lossy(&stderr_bytes);
    let _ = writeln!(log_file, "stdout:\n{stdout}\nstderr:\n{stderr}");
    if !status.success() {
        let _ = writeln!(
            log_file,
            "build failed with status {}; log: {}",
            status,
            log_path.display()
        );
        return Err(PluginError::new(
            error_code::LOAD_FAILED,
            format!(
                "cargo build failed for {}; see {}: {}",
                manifest.id,
                log_path.display(),
                stderr
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("build failed")
            ),
        ));
    }

    // Locate the cdylib compiler artifact.
    let mut cdylibs: Vec<PathBuf> = Vec::new();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-artifact") {
            continue;
        }
        let kinds = v
            .pointer("/target/kind")
            .and_then(|k| k.as_array())
            .cloned()
            .unwrap_or_default();
        if !kinds.iter().any(|k| k.as_str() == Some("cdylib")) {
            continue;
        }
        if let Some(files) = v.get("filenames").and_then(|f| f.as_array()) {
            for f in files {
                if let Some(s) = f.as_str() {
                    let p = PathBuf::from(s);
                    if is_dylib(&p) {
                        cdylibs.push(p);
                    }
                }
            }
        }
    }
    cdylibs.sort();
    cdylibs.dedup();
    let artifact = if cdylibs.len() == 1 {
        cdylibs.remove(0)
    } else if cdylibs.is_empty() {
        return Err(PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("cargo build produced no cdylib artifact for {}", manifest.id),
        ));
    } else {
        return Err(PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!(
                "cargo build produced multiple cdylib artifacts for {}; set `crate = \"...\"` in tarpi-plugin.toml",
                manifest.id
            ),
        ));
    };

    // Manifest/descriptor match before touching the registry.
    verify_descriptor(&artifact, manifest)?;

    let install_stage = cloned.stage_root.join(format!("install-{}", manifest.id));
    let _ = fs::remove_dir_all(&install_stage);
    fs::create_dir_all(install_stage.join("lib")).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create install staging: {e}"),
        )
    })?;
    let lib_ext = artifact
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("so");
    let artifact_name = format!("plugin.{lib_ext}");
    let staged_artifact = install_stage.join(&artifact_name);
    copy_file(&artifact, &staged_artifact)?;
    let artifact_sha = sha256_file(&staged_artifact).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("checksum artifact: {e}"),
        )
    })?;

    // Copy declared assets into lib/ beside the artifact.
    let build_out_dir = artifact.parent().unwrap_or(Path::new("."));
    let release_dir = target_dir.join("release");
    let roots: [(&Path, bool); 5] = [
        (&plugin_dir, false),
        (clone_dir, false),
        (build_out_dir, true),
        (&release_dir, true),
        (&target_dir, true),
    ];
    let mut assets: Vec<AssetRecord> = Vec::new();
    for decl in &manifest.assets {
        validate_relative_path(decl)?;
        let normalized = decl.replace('\\', "/");
        let wildcard = normalized.contains(['*', '?']);
        let mut matched: Vec<(PathBuf, String)> = Vec::new();
        for (root, follow_symlinks) in roots {
            let found = expand_asset_matches(root, &normalized, wildcard, follow_symlinks)?;
            if !found.is_empty() {
                matched = found;
                break;
            }
        }
        if matched.is_empty() && !wildcard {
            return Err(PluginError::new(
                error_code::MISSING_ARTIFACT,
                format!("declared asset `{decl}` was not produced by the build"),
            ));
        }
        for (src, dest_rel) in matched {
            if assets.iter().any(|a| a.path == dest_rel) {
                continue;
            }
            validate_relative_path(&dest_rel)?;
            let dest = install_stage.join(&dest_rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    PluginError::new(error_code::PLUGIN_FAULT, format!("asset dir: {e}"))
                })?;
            }
            copy_file(&src, &dest)?;
            let sha = sha256_file(&dest).map_err(|e| {
                PluginError::new(error_code::PLUGIN_FAULT, format!("checksum asset: {e}"))
            })?;
            let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            assets.push(AssetRecord {
                path: dest_rel,
                sha256: sha,
                size,
            });
        }
    }

    let cargo_version = Command::new("cargo")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let rustc_version = Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let build_meta = BuildMeta {
        target: host_target_triple(),
        profile: "release".into(),
        cargo_version,
        rustc_version,
        built_at: now_unix_string(),
        log_path: Some(log_rel.clone()),
        cargo_lock: Some("Cargo.lock".into()),
    };
    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("serialize manifest: {e}"),
        )
    })?;
    fs::write(install_stage.join("manifest.json"), manifest_json).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("write manifest.json: {e}"))
    })?;
    let build_json = serde_json::to_string_pretty(&build_meta).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("serialize build metadata: {e}"),
        )
    })?;
    fs::write(install_stage.join("build.json"), build_json).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("write build.json: {e}"))
    })?;
    let lock_src = if build_dir.join("Cargo.lock").is_file() {
        build_dir.join("Cargo.lock")
    } else {
        clone_dir.join("Cargo.lock")
    };
    if lock_src.is_file() {
        copy_file(&lock_src, &install_stage.join("Cargo.lock"))?;
    }

    let prebuilt = None;
    let outcome = commit_staged_install(
        plugins_dir,
        manifest,
        &cloned.repo,
        member_path,
        cloned.rev.as_deref(),
        &cloned.commit,
        install_stage,
        &artifact_name,
        &artifact_sha,
        assets,
        build_meta,
        prebuilt,
        opts,
    )?;
    let _ = writeln!(
        log_file,
        "installed {} {} commit {}",
        manifest.id, manifest.version, cloned.commit
    );
    Ok(outcome)
}

/// Commit an already staged install directory (`plugin.<ext>`, `lib/`,
/// `manifest.json`, `build.json`) into the registry, preserving the existing
/// conflict/idempotency/replace/rollback semantics for all install paths.
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_staged_install(
    plugins_dir: &Path,
    manifest: &PluginManifest,
    source: &str,
    source_path: Option<&str>,
    requested_ref: Option<&str>,
    commit: &str,
    install_stage: PathBuf,
    artifact_name: &str,
    artifact_sha: &str,
    assets: Vec<AssetRecord>,
    build_meta: BuildMeta,
    prebuilt: Option<PrebuiltOrigin>,
    opts: &InstallOptions,
) -> Result<InstallOutcome, PluginError> {
    let source_key = normalize_source(source);
    let short_commit = commit[..12.min(commit.len())].to_string();
    let lock = RegistryLock::acquire(plugins_dir)?;
    let mut reg = load_registry(plugins_dir)?;
    let existing = reg.plugins.get(&manifest.id).cloned();
    let mut kind = InstallKind::Installed;
    let mut enabled = !opts.disabled;
    if let Some(existing) = &existing {
        let old_key = normalize_source(&existing.source);
        let same_source =
            old_key == source_key && existing.source_path.as_deref() == source_path;
        if !same_source && !opts.replace {
            return Err(PluginError::new(
                error_code::CONFLICT,
                format!(
                    "plugin `{}` is already installed from {}; pass --replace to replace it from {}",
                    manifest.id,
                    display_source(&existing.source, existing.source_path.as_deref()),
                    display_source(source, source_path)
                ),
            ));
        }
        if !same_source {
            kind = InstallKind::Replaced;
        } else if existing.commit == commit
            && existing.version == manifest.version
            && existing.prebuilt == prebuilt
        {
            kind = InstallKind::Idempotent;
        } else {
            kind = InstallKind::Updated;
        }
        enabled = existing.enabled;
    }
    let version_dir = format!("{}-{}", manifest.version, short_commit);
    let install_rel = format!("store/{}/{}", manifest.id, version_dir);
    let artifact_rel = format!("{}/{}", install_rel, artifact_name);
    let install_abs = plugins_dir.join(&install_rel);
    if let Some(parent) = install_abs.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PluginError::new(error_code::PLUGIN_FAULT, format!("create store: {e}"))
        })?;
    }

    let entry = InstalledPlugin {
        id: manifest.id.clone(),
        version: manifest.version.clone(),
        abi: manifest.abi,
        name: manifest.name.clone(),
        description: manifest.description.clone(),
        source: source.to_string(),
        source_path: source_path.map(str::to_string),
        requested_ref: requested_ref.map(str::to_string),
        commit: commit.to_string(),
        artifact: artifact_rel.clone(),
        artifact_sha256: artifact_sha.to_string(),
        assets: assets.clone(),
        install_dir: install_rel.clone(),
        installed_at: now_unix_string(),
        manifest: manifest.clone(),
        build: build_meta,
        prebuilt: prebuilt.clone(),
        enabled,
    };

    let mut replaced_store = false;
    let mut backup_abs: Option<PathBuf> = None;
    if kind == InstallKind::Idempotent
        && existing.as_ref().is_some_and(|e| {
            e.artifact == artifact_rel
                && e.artifact_sha256 == artifact_sha
                && e.install_dir == install_rel
                && e.assets.len() == assets.len()
                && e.assets.iter().zip(&assets).all(|(a, b)| {
                    a.path == b.path && a.sha256 == b.sha256 && a.size == b.size
                })
                && e.build.profile == entry.build.profile
                && e.build.target == entry.build.target
                && crate::registry::verify_entry(plugins_dir, e).is_ok()
        })
    {
        // keep existing files
    } else {
        if install_abs.exists() {
            let backup = install_abs.with_file_name(format!(
                ".{}.bak-{}-{}",
                install_abs
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin"),
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            fs::rename(&install_abs, &backup).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("stage existing artifact dir aside: {e}"),
                )
            })?;
            backup_abs = Some(backup);
        }
        if let Err(e) = move_dir(&install_stage, &install_abs) {
            if let Some(backup) = backup_abs.take() {
                let _ = fs::rename(&backup, &install_abs);
            }
            return Err(e);
        }
        replaced_store = true;
    }
    let verify_target = if replaced_store {
        &entry
    } else {
        existing.as_ref().unwrap_or(&entry)
    };
    let restore_backup = |backup_abs: &mut Option<PathBuf>, install_abs: &Path| {
        let _ = fs::remove_dir_all(install_abs);
        if let Some(backup) = backup_abs.take() {
            let _ = fs::rename(&backup, install_abs);
        }
    };
    if let Err(e) = crate::registry::verify_entry(plugins_dir, verify_target) {
        if replaced_store {
            restore_backup(&mut backup_abs, &install_abs);
        }
        return Err(e);
    }

    reg.plugins.insert(manifest.id.clone(), entry.clone());
    if let Err(e) = save_registry(plugins_dir, &mut reg) {
        if replaced_store {
            restore_backup(&mut backup_abs, &install_abs);
        }
        return Err(e);
    }
    if let Some(backup) = backup_abs.take() {
        let _ = fs::remove_dir_all(&backup);
    }
    let _ = gc_store(plugins_dir, &reg);
    drop(lock);

    Ok(InstallOutcome {
        id: manifest.id.clone(),
        version: manifest.version.clone(),
        commit: commit.to_string(),
        kind,
        source: source.to_string(),
        source_path: source_path.map(str::to_string),
        prebuilt,
    })
}

/// Install a single-plugin repository. Grouped repositories must be selected
/// through the CLI (`tarpi plugin add <repo>`).
pub fn install_plugin(
    plugins_dir: &Path,
    opts: &InstallOptions,
    events: &mut dyn FnMut(InstallEvent),
) -> Result<InstallOutcome, PluginError> {
    if opts.prebuilt {
        if let Some(archive) = crate::prebuilt::local_prebuilt_archive(&opts.repo)? {
            return crate::prebuilt::install_offline_prebuilt_archive(
                plugins_dir,
                &archive,
                opts,
                events,
            );
        }
    }
    let cloned = clone_plugin_repo(plugins_dir, opts, events)?;
    match cloned.manifest().clone() {
        RepoManifestInfo::Plugin(manifest) => {
            if opts.prebuilt {
                crate::prebuilt::install_cloned_plugin_prebuilt(
                    &cloned, None, &manifest, opts, events,
                )
            } else {
                install_cloned_plugin(&cloned, None, &manifest, opts, events)
            }
        }
        RepoManifestInfo::Group { .. } => Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "repository is a grouped plugin repository; run `tarpi plugin add <repo>` from the CLI to choose plugins",
        )),
    }
}

fn is_dylib(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("so") | Some("dylib") | Some("dll")
    )
}

pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn asset_dest_rel(normalized: &str, filename: &str) -> String {
    if normalized.starts_with("lib/") {
        let parent = normalized.rsplit_once('/').map(|(p, _)| p).unwrap_or("lib");
        format!("{parent}/{filename}")
    } else if let Some((parent, _)) = normalized.rsplit_once('/') {
        format!("lib/{parent}/{filename}")
    } else {
        format!("lib/{filename}")
    }
}

/// Resolve a candidate asset file. Source repositories must contain only
/// regular files; build output directories are allowed to expose symlinks
/// produced by build tooling (for example `ort-sys`'s `copy-dylibs`), which
/// are resolved to the real regular file before copying.
fn resolve_asset_file(path: &Path, follow_symlinks: bool) -> Option<PathBuf> {
    if follow_symlinks {
        if !fs::metadata(path).map(|m| m.is_file()).unwrap_or(false) {
            return None;
        }
        fs::canonicalize(path).ok().filter(|p| p.is_file())
    } else if fs::symlink_metadata(path).map(|m| m.is_file()).unwrap_or(false) {
        Some(path.to_path_buf())
    } else {
        None
    }
}

fn expand_asset_matches(
    root: &Path,
    normalized: &str,
    wildcard: bool,
    follow_symlinks: bool,
) -> Result<Vec<(PathBuf, String)>, PluginError> {
    if !wildcard {
        let src = root.join(normalized);
        let Some(src) = resolve_asset_file(&src, follow_symlinks) else {
            return Ok(Vec::new());
        };
        let dest_rel = if normalized.starts_with("lib/") {
            normalized.to_string()
        } else {
            format!("lib/{}", normalized.trim_start_matches('/'))
        };
        return Ok(vec![(src, dest_rel)]);
    }
    let (parent, pattern) = match normalized.rsplit_once('/') {
        Some((p, f)) => (p, f),
        None => ("", normalized),
    };
    if parent.contains(['*', '?']) {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            format!("asset wildcard is only supported in the file name: `{normalized}`"),
        ));
    }
    let dir = if parent.is_empty() {
        root.to_path_buf()
    } else {
        root.join(parent)
    };
    let Ok(read) = fs::read_dir(&dir) else {
        return Ok(Vec::new());
    };
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for ent in read.flatten() {
        let path = ent.path();
        let Some(path) = resolve_asset_file(&path, follow_symlinks) else {
            continue;
        };
        let Some(name) = ent.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if matches!(name.as_str(), "manifest.json" | "build.json" | "Cargo.lock" | "plugin.so") {
            continue;
        }
        if wildcard_match(pattern, &name) {
            names.push((name, path));
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(names
        .into_iter()
        .map(|(name, path)| {
            let dest = asset_dest_rel(normalized, &name);
            (path, dest)
        })
        .collect())
}

fn copy_file(src: &Path, dst: &Path) -> Result<(), PluginError> {
    if !fs::symlink_metadata(src).map(|m| m.is_file()).unwrap_or(false) {
        return Err(PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("refusing to copy non-regular or symlinked file {}", src.display()),
        ));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("create dir: {e}")))?;
    }
    fs::copy(src, dst).map(|_| ()).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("copy {} -> {}: {e}", src.display(), dst.display()),
        )
    })
}

pub(crate) fn move_dir(src: &Path, dst: &Path) -> Result<(), PluginError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("create dir: {e}")))?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_dir_recursive(src, dst)?;
            fs::remove_dir_all(src).ok();
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(dst)
        .map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("create dir: {e}")))?;
    for ent in fs::read_dir(src)
        .map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("read dir: {e}")))?
    {
        let ent = ent.map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("dir entry: {e}")))?;
        let ty = ent.file_type().map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string()))?;
        if ty.is_dir() {
            copy_dir_recursive(&ent.path(), &dst.join(ent.file_name()))?;
        } else if ty.is_file() {
            copy_file(&ent.path(), &dst.join(ent.file_name()))?;
        }
    }
    Ok(())
}

pub(crate) fn verify_descriptor(path: &Path, manifest: &PluginManifest) -> Result<(), PluginError> {
    unsafe {
        let lib = libloading::Library::new(path).map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("built cdylib cannot be opened: {e}"),
            )
        })?;
        let sym: libloading::Symbol<unsafe extern "C" fn() -> *const tarpi_plugin_protocol::PluginDescriptor> =
            lib.get(b"tarpi_plugin_v1\0").map_err(|e| {
                PluginError::new(
                    error_code::MISSING_SYMBOL,
                    format!("built cdylib has no tarpi_plugin_v1 export: {e}"),
                )
            })?;
        let desc = sym();
        if desc.is_null() {
            return Err(PluginError::new(
                error_code::MISSING_SYMBOL,
                "tarpi_plugin_v1 returned a null descriptor",
            ));
        }
        let d = &*desc;
        if d.abi_major != ABI_MAJOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "descriptor ABI major {} does not match host ABI {}",
                    d.abi_major, ABI_MAJOR
                ),
            ));
        }
        if d.abi_minor > ABI_MINOR {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "plugin requires ABI minor {} but host supports {}",
                    d.abi_minor, ABI_MINOR
                ),
            ));
        }
        let id = CStr::from_ptr(d.id).to_string_lossy();
        let version = CStr::from_ptr(d.version).to_string_lossy();
        if id != manifest.id {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "manifest id `{}` does not match descriptor id `{id}`",
                    manifest.id
                ),
            ));
        }
        if version != manifest.version {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "manifest version `{}` does not match descriptor version `{version}`",
                    manifest.version
                ),
            ));
        }
        if manifest.abi != d.abi_major {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "manifest ABI {} does not match descriptor ABI {}",
                    manifest.abi, d.abi_major
                ),
            ));
        }
    }
    Ok(())
}

pub fn host_target_triple() -> String {
    crate::prebuilt::host_target_triple()
}

/// Remove a plugin entry and artifact; keep data unless `purge`.
pub fn remove_plugin(
    plugins_dir: &Path,
    id: &str,
    purge: bool,
) -> Result<InstalledPlugin, PluginError> {
    validate_plugin_id(id)?;
    let _lock = RegistryLock::acquire(plugins_dir)?;
    let mut reg = load_registry(plugins_dir)?;
    let Some(entry) = reg.plugins.remove(id) else {
        return Err(PluginError::new(
            error_code::NOT_FOUND,
            format!("plugin `{id}` is not installed"),
        ));
    };
    save_registry(plugins_dir, &mut reg)?;
    if let Ok(dir) = crate::registry::resolve_relative(plugins_dir, &entry.install_dir, "store/") {
        let _ = fs::remove_dir_all(&dir);
    }
    if purge {
        let data = data_root(plugins_dir).join(id);
        if data.exists() {
            fs::remove_dir_all(&data).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("purge plugin data {}: {e}", data.display()),
                )
            })?;
        }
    }
    let _ = gc_store(plugins_dir, &reg);
    Ok(entry)
}

pub fn set_master_enabled(plugins_dir: &Path, enabled: bool) -> Result<(), PluginError> {
    let _lock = RegistryLock::acquire(plugins_dir)?;
    let mut reg = load_registry(plugins_dir)?;
    reg.enabled = enabled;
    save_registry(plugins_dir, &mut reg)?;
    Ok(())
}

pub fn set_plugin_enabled(
    plugins_dir: &Path,
    id: &str,
    enabled: bool,
) -> Result<InstalledPlugin, PluginError> {
    validate_plugin_id(id)?;
    let _lock = RegistryLock::acquire(plugins_dir)?;
    let mut reg = load_registry(plugins_dir)?;
    let Some(entry) = reg.plugins.get_mut(id) else {
        return Err(PluginError::new(
            error_code::NOT_FOUND,
            format!("plugin `{id}` is not installed"),
        ));
    };
    entry.enabled = enabled;
    let out = entry.clone();
    save_registry(plugins_dir, &mut reg)?;
    Ok(out)
}

pub fn list_with_health(
    plugins_dir: &Path,
) -> Result<Vec<(InstalledPlugin, Health)>, PluginError> {
    let reg = load_registry(plugins_dir)?;
    Ok(reg
        .plugins
        .values()
        .map(|e| (e.clone(), crate::registry::entry_health(plugins_dir, e)))
        .collect())
}

/// Ensure a plugin data directory exists and return it.
pub fn plugin_data_dir(plugins_dir: &Path, id: &str) -> Result<PathBuf, PluginError> {
    validate_plugin_id(id)?;
    let dir = data_root(plugins_dir).join(id);
    fs::create_dir_all(&dir).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create plugin data dir {}: {e}", dir.display()),
        )
    })?;
    Ok(dir)
}

/// Read the raw registry source path for diagnostics.
pub fn registry_display(plugins_dir: &Path) -> String {
    registry_path(plugins_dir).display().to_string()
}

/// Sort install metadata for deterministic list output.
pub fn sorted_entries(reg: &PluginRegistry) -> Vec<&InstalledPlugin> {
    let mut v: Vec<&InstalledPlugin> = reg.plugins.values().collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

/// Build a map of installed plugins for callers that need lookup.
pub fn entries_map(reg: &PluginRegistry) -> BTreeMap<String, InstalledPlugin> {
    reg.plugins.clone()
}

/// Remove all files under cache/staging (used by tests and recovery).
pub fn clear_staging(plugins_dir: &Path) -> usize {
    let dir = cache_root(plugins_dir).join("staging");
    let mut n = 0;
    if let Ok(rd) = fs::read_dir(&dir) {
        for ent in rd.flatten() {
            if fs::remove_dir_all(ent.path()).is_ok() {
                n += 1;
            }
        }
    }
    n
}

// Public helper used by tests and the CLI install path.
pub fn plugins_store_root(plugins_dir: &Path) -> PathBuf {
    store_root(plugins_dir)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entry_health, verify_entry};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "tarpi-install-test-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn protocol_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tarpi-plugin-protocol")
    }

    fn raw_lib(id: &str, version: &str, abi_major: u32) -> String {
        format!(r#"use std::ffi::c_void;
use tarpi_plugin_protocol::*;
unsafe extern "C" fn create(_h: *const HostApi, _d: *const std::ffi::c_char, out: *mut *mut c_void) -> i32 {{
    if out.is_null() {{ return status::BAD_REQUEST; }} else {{ unsafe {{ *out = std::ptr::null_mut(); }}; status::OK }}
}}
unsafe extern "C" fn dispatch(_i: *mut c_void, _o: u32, _p: *const u8, _l: usize, out: *mut PluginBuffer) -> i32 {{
    if out.is_null() {{ return status::BAD_REQUEST; }}
    unsafe {{ *out = PluginBuffer::empty(); }}
    status::OK
}}
unsafe extern "C" fn release(_i: *mut c_void, p: *mut u8, l: usize) {{ unsafe {{ free_bytes(p, l) }} }}
unsafe extern "C" fn destroy(_i: *mut c_void) {{}}
static ID: &[u8] = b"{id}\0";
static VERSION: &[u8] = b"{version}\0";
static DESC: PluginDescriptor = PluginDescriptor {{
    abi_major: {abi_major}, abi_minor: ABI_MINOR,
    id: ID.as_ptr() as *const std::ffi::c_char,
    version: VERSION.as_ptr() as *const std::ffi::c_char,
    create, dispatch, release, destroy,
}};
#[no_mangle]
pub extern "C" fn tarpi_plugin_v1() -> *const PluginDescriptor {{ &DESC }}
"#)
    }

    fn write_plugin_repo(
        dir: &Path,
        manifest_id: &str,
        version: &str,
        _desc_id: &str,
        _desc_version: &str,
        _desc_abi: u32,
        crate_type: &str,
        lib_rs: &str,
        assets: &[&str],
    ) {
        fs::create_dir_all(dir.join("src")).unwrap();
        let dep = protocol_path().to_string_lossy().replace('\\', "/");
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"hosttest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"{crate_type}\"]\n\n[workspace]\n\n[dependencies]\ntarpi-plugin-protocol = {{ path = \"{dep}\" }}\n"
            ),
        )
        .unwrap();
        let assets_line = if assets.is_empty() {
            String::new()
        } else {
            format!(
                "assets = [{}]\n",
                assets
                    .iter()
                    .map(|a| format!("\"{a}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        fs::write(
            dir.join("tarpi-plugin.toml"),
            format!(
                "[plugin]\nid = \"{manifest_id}\"\nname = \"Host Test\"\nversion = \"{version}\"\nabi = 1\ndescription = \"installer security test\"\n{assets_line}"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    fn init_commit(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.email=t@e", "-c", "user.name=T", "commit", "-qm", "init"]);
    }

    fn commit_all(dir: &Path, msg: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.email=t@e", "-c", "user.name=T", "commit", "-qm", msg]);
    }

    fn repo_url(dir: &Path) -> String {
        format!("file://{}", dir.display())
    }

    fn install_with(
        plugins: &Path,
        repo: &Path,
        replace: bool,
        disabled: bool,
    ) -> Result<InstallOutcome, PluginError> {
        install_plugin(
            plugins,
            &InstallOptions {
                repo: repo_url(repo),
                rev: None,
                disabled,
                replace,
                prebuilt: false,
            },
            &mut |_| {},
        )
    }

    #[test]
    fn local_source_install_rejects_rev_selector() {
        let base = unique_dir("local-rev");
        let plugins = base.join("plugins");
        let src = base.join("plugin");
        let id = "org.example.localrev";
        write_plugin_repo(
            &src,
            id,
            "0.1.0",
            id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(id, "0.1.0", 1),
            &[],
        );
        let opts = InstallOptions {
            repo: src.display().to_string(),
            rev: Some("main".into()),
            disabled: false,
            replace: false,
            prebuilt: false,
        };
        let err = install_plugin(&plugins, &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_REQUEST);
        assert!(err.message.contains("--rev"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_source_directory_installs_working_tree_without_git_or_commit() {
        let base = unique_dir("local-src");
        let plugins = base.join("plugins");
        let src = base.join("plugin");
        let id = "org.example.localsrc";
        write_plugin_repo(
            &src,
            id,
            "0.1.0",
            id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(id, "0.1.0", 1),
            &[],
        );
        // Not a Git repository at all; ignored build output should not be
        // copied (it would otherwise pollute the local source tree).
        fs::create_dir_all(src.join("target/release")).unwrap();
        fs::write(src.join("target/release/junk"), b"ignored").unwrap();
        let opts = InstallOptions {
            repo: src.display().to_string(),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: false,
        };
        let first = install_plugin(&plugins, &opts, &mut |_| {}).unwrap();
        assert_eq!(first.version, "0.1.0");
        assert_eq!(first.commit.len(), 40);
        assert!(first.commit.chars().all(|c| c.is_ascii_hexdigit()));
        verify_entry(&plugins, &load_registry(&plugins).unwrap().plugins[id]).unwrap();

        // Unchanged working tree is idempotent with the same content id.
        let again = install_plugin(&plugins, &opts, &mut |_| {}).unwrap();
        assert_eq!(again.kind, InstallKind::Idempotent);
        assert_eq!(again.commit, first.commit);

        // Editing an uncommitted source file updates the same-version install.
        fs::write(src.join("NOTES.txt"), b"changed without a commit").unwrap();
        let changed = install_plugin(&plugins, &opts, &mut |_| {}).unwrap();
        assert_eq!(changed.kind, InstallKind::Updated);
        assert_ne!(changed.commit, first.commit);
        verify_entry(&plugins, &load_registry(&plugins).unwrap().plugins[id]).unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_git_repo_copies_untracked_group_member_before_commit() {
        let base = unique_dir("local-uncommitted-group");
        let plugins = base.join("plugins");
        let repo = base.join("group");
        fs::create_dir_all(&repo).unwrap();
        let one_id = "org.example.groupone";
        write_plugin_repo(
            &repo.join("one"),
            one_id,
            "0.1.0",
            one_id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(one_id, "0.1.0", 1),
            &[],
        );
        fs::write(
            repo.join("tarpi-plugin.toml"),
            "[group]\nname = \"Group\"\npaths = [\"one\"]\n",
        )
        .unwrap();
        init_commit(&repo);

        // Add a second member and update the root manifest in the working tree
        // without committing either.
        let two_id = "org.example.grouptwo";
        write_plugin_repo(
            &repo.join("two"),
            two_id,
            "0.1.0",
            two_id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(two_id, "0.1.0", 1),
            &[],
        );
        fs::write(
            repo.join("tarpi-plugin.toml"),
            "[group]\nname = \"Group\"\npaths = [\"one\", \"two\"]\n",
        )
        .unwrap();
        let opts = InstallOptions {
            repo: repo_url(&repo),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: false,
        };
        let cloned = clone_plugin_repo(&plugins, &opts, &mut |_| {}).unwrap();
        let members = match cloned.manifest() {
            RepoManifestInfo::Group { members, .. } => members.clone(),
            RepoManifestInfo::Plugin(_) => panic!("expected group"),
        };
        assert_eq!(
            members.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        let two = members.iter().find(|m| m.path == "two").unwrap();
        let outcome = install_cloned_plugin(
            &cloned,
            Some("two"),
            &two.manifest,
            &opts,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.version, "0.1.0");
        assert!(load_registry(&plugins)
            .unwrap()
            .plugins
            .contains_key(two_id));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn source_specs_support_github_shorthand_and_normalize_identically() {
        assert_eq!(
            resolve_repo_spec("acme/plugins").unwrap(),
            "https://github.com/acme/plugins"
        );
        assert_eq!(
            resolve_repo_spec("acme/plugins.git").unwrap(),
            "https://github.com/acme/plugins"
        );
        assert_eq!(
            resolve_repo_spec("https://github.com/acme/plugins").unwrap(),
            "https://github.com/acme/plugins"
        );
        assert_eq!(resolve_repo_spec("file:///tmp/plugin").unwrap(), "file:///tmp/plugin");
        assert_eq!(
            normalize_source("acme/plugins"),
            normalize_source("https://github.com/acme/plugins.git/")
        );
        assert_eq!(
            display_source("https://github.com/acme/plugins", None),
            "acme/plugins"
        );
        assert_eq!(
            display_source("https://github.com/acme/plugins", Some("plugin1")),
            "acme/plugins/plugin1"
        );
        assert_eq!(
            display_source("file:///tmp/tarpi-plugins", Some("plugin1")),
            "file:///tmp/tarpi-plugins#plugin1"
        );
    }

    #[test]
    fn grouped_repository_selects_member_plugins() {
        let base = unique_dir("group");
        let plugins = base.join("plugins");
        let repo = base.join("group-repo");
        fs::create_dir_all(&repo).unwrap();
        for (name, id) in [("one", "org.example.groupone"), ("two", "org.example.grouptwo")] {
            write_plugin_repo(
                &repo.join(name),
                id,
                "0.1.0",
                id,
                "0.1.0",
                1,
                "cdylib",
                &raw_lib(id, "0.1.0", 1),
                &[],
            );
        }
        fs::write(
            repo.join("tarpi-plugin.toml"),
            format!(
                "[group]\nname = \"Group Test\"\npaths = [\"one\", \"two\"]\n"
            ),
        )
        .unwrap();
        init_commit(&repo);
        let opts = InstallOptions {
            repo: repo_url(&repo),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: false,
        };
        // The plain single-plugin API refuses groups with guidance.
        let err = install_plugin(&plugins, &opts, &mut |_| {}).unwrap_err();
        assert!(err.message.contains("grouped plugin repository"), "{err}");
        let cloned = clone_plugin_repo(&plugins, &opts, &mut |_| {}).unwrap();
        let members = match cloned.manifest() {
            RepoManifestInfo::Group { name, members, .. } => {
                assert_eq!(name.as_deref(), Some("Group Test"));
                members.clone()
            }
            RepoManifestInfo::Plugin(_) => panic!("expected group"),
        };
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].path, "one");
        assert_eq!(members[1].path, "two");
        let one = install_cloned_plugin(&cloned, Some("one"), &members[0].manifest, &opts, &mut |_| {})
            .unwrap();
        assert_eq!(one.source_path.as_deref(), Some("one"));
        assert!(load_registry(&plugins).unwrap().plugins.contains_key("org.example.groupone"));
        assert!(!load_registry(&plugins).unwrap().plugins.contains_key("org.example.grouptwo"));
        // No backwards-compatible id selector: callers resolve by source identity.
        let two = install_cloned_plugin(&cloned, Some("two"), &members[1].manifest, &opts, &mut |_| {})
            .unwrap();
        assert_eq!(two.source_path.as_deref(), Some("two"));
        assert!(load_registry(&plugins).unwrap().plugins.contains_key("org.example.grouptwo"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn asset_wildcards_match_platform_libraries_and_normalize_dest_paths() {
        assert!(wildcard_match("*webgpu_dawn*", "libwebgpu_dawn.so"));
        assert!(wildcard_match("*webgpu_dawn*", "libwebgpu_dawn.dylib"));
        assert!(wildcard_match("*webgpu_dawn*", "webgpu_dawn.dll"));
        assert!(wildcard_match("libwebgpu_dawn.?o", "libwebgpu_dawn.so"));
        assert!(!wildcard_match("*webgpu_dawn*", "other.so"));
        assert_eq!(
            asset_dest_rel("*webgpu_dawn*", "libwebgpu_dawn.so"),
            "lib/libwebgpu_dawn.so"
        );
        assert_eq!(asset_dest_rel("lib/*.so", "foo.so"), "lib/foo.so");
        assert_eq!(asset_dest_rel("vendor/*.so", "foo.so"), "lib/vendor/foo.so");

        let root = unique_dir("asset-glob");
        fs::write(root.join("libwebgpu_dawn.so"), b"x").unwrap();
        fs::write(root.join("manifest.json"), b"{}").unwrap();
        fs::write(root.join("other.txt"), b"x").unwrap();
        let found = expand_asset_matches(&root, "*webgpu_dawn*", true, false).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "lib/libwebgpu_dawn.so");
        assert!(expand_asset_matches(&root, "*missing*", true, false).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installer_security_atomicity_replace_purge_and_conflict_matrix() {
        let base = unique_dir("matrix");
        let plugins = base.join("plugins");
        let repo_a = base.join("repo-a");
        let id = "org.example.installtest";
        write_plugin_repo(
            &repo_a,
            id,
            "0.1.0",
            id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(id, "0.1.0", 1),
            &[],
        );
        init_commit(&repo_a);

        // Install, idempotent re-add, preserve disabled flags on update.
        let first = install_with(&plugins, &repo_a, false, false).unwrap();
        assert_eq!(first.kind, InstallKind::Installed);
        let entry = load_registry(&plugins).unwrap().plugins.get(id).unwrap().clone();
        verify_entry(&plugins, &entry).unwrap();
        assert_eq!(install_with(&plugins, &repo_a, false, false).unwrap().kind, InstallKind::Idempotent);
        set_plugin_enabled(&plugins, id, false).unwrap();
        assert_eq!(install_with(&plugins, &repo_a, false, false).unwrap().kind, InstallKind::Idempotent);
        assert!(!load_registry(&plugins).unwrap().plugins[id].enabled, "idempotent add preserves disabled");

        write_plugin_repo(
            &repo_a,
            id,
            "0.2.0",
            id,
            "0.2.0",
            1,
            "cdylib",
            &raw_lib(id, "0.2.0", 1),
            &[],
        );
        commit_all(&repo_a, "v0.2.0");
        let updated = install_with(&plugins, &repo_a, false, false).unwrap();
        assert_eq!(updated.kind, InstallKind::Updated);
        assert_eq!(updated.version, "0.2.0");
        assert!(!load_registry(&plugins).unwrap().plugins[id].enabled, "update preserves disabled");
        let old_entry = load_registry(&plugins).unwrap().plugins[id].clone();
        verify_entry(&plugins, &old_entry).unwrap();

        // Different source for the same id needs --replace; conflict leaves registry untouched.
        let repo_b = base.join("repo-b");
        write_plugin_repo(
            &repo_b,
            id,
            "0.1.0",
            id,
            "0.1.0",
            1,
            "cdylib",
            &raw_lib(id, "0.1.0", 1),
            &[],
        );
        init_commit(&repo_b);
        let err = install_with(&plugins, &repo_b, false, false).unwrap_err();
        assert_eq!(err.code, error_code::CONFLICT);
        let after_conflict = load_registry(&plugins).unwrap().plugins[id].clone();
        assert_eq!(after_conflict.commit, old_entry.commit, "conflict leaves registry unchanged");
        let replaced = install_with(&plugins, &repo_b, true, false).unwrap();
        assert_eq!(replaced.kind, InstallKind::Replaced);
        assert!(load_registry(&plugins).unwrap().plugins[id].source.contains("repo-b"));

        // Failed build is atomic: no registry/artifact change and staging cleaned.
        let before_fail = load_registry(&plugins).unwrap().plugins[id].clone();
        write_plugin_repo(&repo_b, id, "0.3.0", id, "0.3.0", 1, "cdylib", "this is not rust", &[]);
        commit_all(&repo_b, "broken");
        let err = install_with(&plugins, &repo_b, true, false).unwrap_err();
        assert_eq!(err.code, error_code::LOAD_FAILED);
        let after_fail = load_registry(&plugins).unwrap().plugins[id].clone();
        assert_eq!(after_fail.commit, before_fail.commit);
        assert_eq!(after_fail.version, before_fail.version);
        verify_entry(&plugins, &after_fail).unwrap();
        assert_eq!(clear_staging(&plugins), 0, "failed build staging cleaned");

        // ABI mismatch.
        let repo_abi = base.join("repo-abi");
        let abi_id = "org.example.abimismatch";
        write_plugin_repo(&repo_abi, abi_id, "0.1.0", abi_id, "0.1.0", 2, "cdylib", &raw_lib(abi_id, "0.1.0", 2), &[]);
        init_commit(&repo_abi);
        let err = install_with(&plugins, &repo_abi, false, false).unwrap_err();
        assert_eq!(err.code, error_code::ABI_MISMATCH, "{err}");

        // Descriptor id mismatch.
        let repo_id = base.join("repo-mismatch");
        let bad_id = "org.example.mismatch";
        write_plugin_repo(&repo_id, bad_id, "0.1.0", "org.example.other", "0.1.0", 1, "cdylib", &raw_lib("org.example.other", "0.1.0", 1), &[]);
        init_commit(&repo_id);
        let err = install_with(&plugins, &repo_id, false, false).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");

        // Missing cdylib artifact.
        let repo_missing = base.join("repo-missing");
        let missing_id = "org.example.missingartifact";
        write_plugin_repo(&repo_missing, missing_id, "0.1.0", missing_id, "0.1.0", 1, "rlib", "pub fn x() {}", &[]);
        init_commit(&repo_missing);
        let err = install_with(&plugins, &repo_missing, false, false).unwrap_err();
        assert_eq!(err.code, error_code::MISSING_ARTIFACT, "{err}");

        // Path traversal in manifest id and declared asset.
        let repo_trav = base.join("repo-trav");
        write_plugin_repo(&repo_trav, "../escape", "0.1.0", "../escape", "0.1.0", 1, "cdylib", &raw_lib("../escape", "0.1.0", 1), &[]);
        init_commit(&repo_trav);
        let err = install_with(&plugins, &repo_trav, false, false).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");
        assert!(!plugins.parent().unwrap().join("escape").exists());
        let repo_asset = base.join("repo-asset-trav");
        let asset_id = "org.example.assettrav";
        write_plugin_repo(&repo_asset, asset_id, "0.1.0", asset_id, "0.1.0", 1, "cdylib", &raw_lib(asset_id, "0.1.0", 1), &["../escape.so"]);
        init_commit(&repo_asset);
        let err = install_with(&plugins, &repo_asset, false, false).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");

        // Missing manifest / missing Cargo.toml.
        let repo_nomani = base.join("repo-nomani");
        fs::create_dir_all(&repo_nomani).unwrap();
        fs::write(repo_nomani.join("Cargo.toml"), "[package]\nname=\"x\"\nversion=\"0.1.0\"\nedition=\"2021\"\n").unwrap();
        init_commit(&repo_nomani);
        assert_eq!(install_with(&plugins, &repo_nomani, false, false).unwrap_err().code, error_code::INVALID_MANIFEST);

        // Checksum mismatch after tampering is detected by verify_entry/health.
        set_plugin_enabled(&plugins, id, true).unwrap();
        let entry = load_registry(&plugins).unwrap().plugins[id].clone();
        let artifact = plugins.join(&entry.artifact);
        let mut bytes = fs::read(&artifact).unwrap();
        bytes.push(0);
        fs::write(&artifact, bytes).unwrap();
        let err = verify_entry(&plugins, &entry).unwrap_err();
        assert_eq!(err.code, error_code::CHECKSUM_MISMATCH);
        assert_eq!(entry_health(&plugins, &entry), Health::ChecksumMismatch);

        // Remove keeps data; --purge removes it; artifact/store entry goes away.
        let repo_rm = base.join("repo-remove");
        let rm_id = "org.example.removetest";
        write_plugin_repo(&repo_rm, rm_id, "0.1.0", rm_id, "0.1.0", 1, "cdylib", &raw_lib(rm_id, "0.1.0", 1), &[]);
        init_commit(&repo_rm);
        install_with(&plugins, &repo_rm, false, false).unwrap();
        let data_dir = plugins.join("data").join(rm_id);
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("keep.txt"), b"data").unwrap();
        let removed = remove_plugin(&plugins, rm_id, false).unwrap();
        assert_eq!(removed.id, rm_id);
        assert!(!load_registry(&plugins).unwrap().plugins.contains_key(rm_id));
        assert!(data_dir.join("keep.txt").is_file(), "remove keeps data without purge");
        assert!(!plugins.join(&removed.install_dir).exists(), "artifact dir removed");
        install_with(&plugins, &repo_rm, false, false).unwrap();
        remove_plugin(&plugins, rm_id, true).unwrap();
        assert!(!data_dir.exists(), "remove --purge deletes data");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn registry_lock_contention_and_stale_staging_cleanup() {
        let base = unique_dir("lock");
        let plugins = base.join("plugins");
        ensure_layout(&plugins).unwrap();
        let held = RegistryLock::acquire(&plugins).unwrap();
        let p = plugins.clone();
        let err = std::thread::spawn(move || RegistryLock::acquire_timeout(&p, Duration::from_millis(80)))
            .join()
            .unwrap()
            .err()
            .expect("lock must contend");
        assert_eq!(err.code, error_code::BUSY, "{err}");
        drop(held);
        let _ = RegistryLock::acquire(&plugins).expect("lock released after drop");

        let staging = cache_root(&plugins).join("staging");
        fs::create_dir_all(staging.join("stage-0-stale")).unwrap();
        fs::create_dir_all(staging.join(format!("stage-{}-live", std::process::id()))).unwrap();
        let removed = clean_stale_staging(&plugins).unwrap();
        assert!(removed >= 1);
        assert!(!staging.join("stage-0-stale").exists());
        assert!(staging.join(format!("stage-{}-live", std::process::id())).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn registry_lock_timeout_does_not_spin_and_drop_respects_replacement() {
        let base = unique_dir("lockdir");
        let plugins = base.join("plugins");
        ensure_layout(&plugins).unwrap();
        let lock_path = plugins.join(crate::registry::LOCK_FILE);
        fs::create_dir_all(&lock_path).unwrap();
        let started = std::time::Instant::now();
        let res = RegistryLock::acquire_timeout(&plugins, Duration::from_millis(60));
        assert!(res.is_err(), "unremovable lock must time out");
        assert!(started.elapsed() < Duration::from_secs(2), "must not spin forever");
        fs::remove_dir_all(&lock_path).unwrap();
        let held = RegistryLock::acquire(&plugins).unwrap();
        fs::write(&lock_path, "different-owner").unwrap();
        drop(held);
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), "different-owner");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn asset_scanning_skips_symlinks_and_rejects_option_like_sources() {
        use std::os::unix::fs::symlink;
        let root = unique_dir("symlink");
        fs::write(root.join("ok.so"), b"x").unwrap();
        symlink("/etc/hostname", root.join("leak.so")).unwrap();
        assert!(expand_asset_matches(&root, "leak.so", false, false).unwrap().is_empty());
        let wild = expand_asset_matches(&root, "*.so", true, false).unwrap();
        assert_eq!(wild.len(), 1);
        assert!(wild[0].1.ends_with("ok.so"));

        // Build output symlinks (e.g. ort-sys copy-dylibs) are followed and
        // copied as the resolved regular file's contents; repo symlinks stay
        // rejected above.
        let target = root.join("real-dawn.so");
        fs::write(&target, b"dawn-bytes").unwrap();
        symlink(&target, root.join("libwebgpu_dawn.so")).unwrap();
        symlink(root.join("missing.so"), root.join("broken.so")).unwrap();
        symlink(&target, root.join("link.so")).unwrap();
        let direct = expand_asset_matches(&root, "libwebgpu_dawn.so", false, true).unwrap();
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].1, "lib/libwebgpu_dawn.so");
        assert_eq!(fs::canonicalize(&direct[0].0).unwrap(), fs::canonicalize(&target).unwrap());
        assert!(fs::symlink_metadata(&direct[0].0).unwrap().is_file());
        let copied = root.join("out").join("libwebgpu_dawn.so");
        copy_file(&direct[0].0, &copied).unwrap();
        assert_eq!(fs::read(&copied).unwrap(), b"dawn-bytes");
        assert!(fs::symlink_metadata(&copied).unwrap().is_file());
        let wild_follow = expand_asset_matches(&root, "*.so", true, true).unwrap();
        let names: Vec<&str> = wild_follow.iter().map(|(_, d)| d.as_str()).collect();
        assert!(names.contains(&"lib/libwebgpu_dawn.so"));
        assert!(!names.contains(&"lib/broken.so"));

        let plugins = root.join("plugins");
        ensure_layout(&plugins).unwrap();
        let err = clone_plugin_repo(
            &plugins,
            &InstallOptions { repo: "--upload-pack=evil".into(), ..Default::default() },
            &mut |_| {},
        )
        .err()
        .unwrap();
        assert_eq!(err.code, error_code::INVALID_REQUEST);
        let _ = fs::remove_dir_all(&root);
    }
}