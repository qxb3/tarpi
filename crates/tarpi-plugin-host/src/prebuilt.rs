//! Prebuilt plugin distribution: release metadata lookup, bounded streaming
//! downloads, strict archive extraction, verification, and offline archive
//! install. Prebuilt installs never invoke cargo or rustc.

use crate::install::{
    commit_staged_install, install_root_name, wildcard_match, ClonedRepo, InstallEvent,
    InstallOptions, InstallOutcome, StagingCleanup,
};
use crate::registry::{cache_root, clean_stale_staging, ensure_layout};
use crate::sha256::{sha256_file, Sha256};
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tar::Archive;
use tarpi_plugin_protocol::{
    error_code, prebuilt_release_tag, validate_plugin_id, validate_relative_path, AssetRecord,
    ArchiveBuildMeta, BuildMeta, PluginError, PluginManifest, PrebuiltArtifact, PrebuiltMetadata,
    PrebuiltOrigin, ABI_MAJOR, ABI_MINOR,
};

/// Hard cap for a downloaded prebuilt archive.
pub const MAX_ARCHIVE_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;
/// Hard cap for `prebuilt.json`.
pub const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
/// Bounded extraction limits.
pub const MAX_ARCHIVE_ENTRIES: usize = 10_000;
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Host target triple baked in at compile time. `TARPI_TARGET_TRIPLE` remains
/// an explicit test/debug override seam for cross-target packaging harnesses.
pub fn host_target_triple() -> String {
    if let Ok(v) = std::env::var("TARPI_TARGET_TRIPLE") {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    env!("TARPI_BUILD_TARGET").to_string()
}

pub fn dylib_extension_for_target(target: &str) -> &'static str {
    if target.contains("windows") {
        "dll"
    } else if target.contains("darwin") || target.contains("apple") {
        "dylib"
    } else {
        "so"
    }
}

fn github_repo_slug(source: &str) -> Option<String> {
    let mut s = source.trim().trim_end_matches('/').to_string();
    if let Some(rest) = s.strip_suffix(".git") {
        s = rest.to_string();
    }
    let rest = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))
        .or_else(|| s.strip_prefix("git@github.com:"))?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    if !parts.iter().all(|p| {
        p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    }) {
        return None;
    }
    Some(rest.to_string())
}

/// Resolve the release asset download base URL for `tag`.
///
/// `TARPI_PREBUILT_RELEASE_BASE_URL` is a test/debug seam: when set to
/// `http(s)://host/prefix`, assets resolve under `{prefix}/{tag}/...` so local
/// HTTP fixtures can serve releases without GitHub.
pub fn release_download_base(source: &str, tag: &str) -> Result<String, PluginError> {
    if let Ok(base) = std::env::var("TARPI_PREBUILT_RELEASE_BASE_URL") {
        let b = base.trim().trim_end_matches('/');
        if !b.is_empty() {
            if !(b.starts_with("http://") || b.starts_with("https://")) {
                return Err(PluginError::new(
                    error_code::INVALID_REQUEST,
                    "TARPI_PREBUILT_RELEASE_BASE_URL must be an http(s) URL",
                ));
            }
            return Ok(format!("{b}/{tag}"));
        }
    }
    let slug = github_repo_slug(source).ok_or_else(|| {
        PluginError::new(
            error_code::INVALID_REQUEST,
            format!(
                "prebuilt install requires a GitHub repository source (or local .tar.gz archive); `{source}` is not a supported release host"
            ),
        )
    })?;
    Ok(format!("https://github.com/{slug}/releases/download/{tag}"))
}

fn http_timeout() -> Duration {
    let secs = std::env::var("TARPI_PREBUILT_HTTP_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(120);
    Duration::from_secs(secs)
}

fn run_http<F, T>(fut: F) -> Result<T, PluginError>
where
    F: std::future::Future<Output = Result<T, PluginError>> + Send + 'static,
    T: Send + 'static,
{
    let handle = std::thread::spawn(move || -> Result<T, PluginError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, format!("http runtime: {e}")))?;
        rt.block_on(fut)
    });
    handle.join().map_err(|_| {
        PluginError::new(error_code::PLUGIN_FAULT, "prebuilt download thread panicked")
    })?
}

fn http_client() -> Result<reqwest::Client, PluginError> {
    reqwest::Client::builder()
        .timeout(http_timeout())
        .connect_timeout(Duration::from_secs(10).min(http_timeout()))
        .build()
        .map_err(|e| PluginError::new(error_code::LOAD_FAILED, format!("http client: {e}")))
}

fn fetch_metadata(url: &str) -> Result<PrebuiltMetadata, PluginError> {
    let url_owned = url.to_string();
    let bytes = run_http(async move {
        let client = http_client()?;
        let mut resp = client.get(&url_owned).send().await.map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("download prebuilt metadata {url_owned}: {e}"),
            )
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(PluginError::new(
                error_code::NOT_FOUND,
                format!("prebuilt metadata {url_owned} returned HTTP {status}"),
            ));
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("read prebuilt metadata {url_owned}: {e}"),
            )
        })? {
            if (buf.len() as u64).saturating_add(chunk.len() as u64) > MAX_METADATA_BYTES {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("prebuilt metadata {url_owned} exceeds {MAX_METADATA_BYTES} bytes"),
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("prebuilt metadata {url} is not UTF-8"),
        )
    })?;
    PrebuiltMetadata::parse_json(&text)
}

/// Stream a release asset to `dest`, enforcing the exact expected byte size
/// and SHA-256 digest while hashing incrementally.
fn download_verified(
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), PluginError> {
    if expected_size == 0 || expected_size > MAX_ARCHIVE_DOWNLOAD_BYTES {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!(
                "prebuilt archive size {expected_size} is outside the allowed bound ({MAX_ARCHIVE_DOWNLOAD_BYTES} bytes)"
            ),
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PluginError::new(error_code::PLUGIN_FAULT, format!("create download dir: {e}"))
        })?;
    }
    let url_owned = url.to_string();
    let dest_owned = dest.to_path_buf();
    let expected_sha = expected_sha256.to_ascii_lowercase();
    let expected_sha256_owned = expected_sha256.to_string();
    let result = run_http(async move {
        let client = http_client()?;
        let mut resp = client.get(&url_owned).send().await.map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("download prebuilt archive {url_owned}: {e}"),
            )
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(PluginError::new(
                error_code::NOT_FOUND,
                format!("prebuilt archive {url_owned} returned HTTP {status}"),
            ));
        }
        let mut out = File::create(&dest_owned).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("create {}: {e}", dest_owned.display()),
            )
        })?;
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("download prebuilt archive {url_owned}: {e}"),
            )
        })? {
            total = total.saturating_add(chunk.len() as u64);
            if total > expected_size || total > MAX_ARCHIVE_DOWNLOAD_BYTES {
                return Err(PluginError::new(
                    error_code::CHECKSUM_MISMATCH,
                    format!(
                        "prebuilt archive {url_owned} exceeded expected size {expected_size} bytes"
                    ),
                ));
            }
            hasher.update(&chunk);
            out.write_all(&chunk).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("write {}: {e}", dest_owned.display()),
                )
            })?;
        }
        out.flush().map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("flush {}: {e}", dest_owned.display()),
            )
        })?;
        if total != expected_size {
            return Err(PluginError::new(
                error_code::CHECKSUM_MISMATCH,
                format!(
                    "prebuilt archive {url_owned} size mismatch: got {total} bytes, expected {expected_size}"
                ),
            ));
        }
        let got = crate::sha256::hex(&hasher.finish());
        if !got.eq_ignore_ascii_case(&expected_sha) {
            return Err(PluginError::new(
                error_code::CHECKSUM_MISMATCH,
                format!(
                    "prebuilt archive {url_owned} sha256 mismatch: got {got}, expected {expected_sha256_owned}"
                ),
            ));
        }
        Ok(())
    });
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

fn invalid_archive(msg: impl Into<String>) -> PluginError {
    PluginError::new(error_code::INVALID_MANIFEST, msg)
}

fn archive_entry_rel(entry: &tar::Entry<'_, GzDecoder<File>>) -> Result<String, PluginError> {
    let ty = entry.header().entry_type();
    let is_dir = ty.is_dir();
    if !is_dir && !ty.is_file() {
        return Err(invalid_archive(format!(
            "archive contains unsupported entry type {:?}",
            ty
        )));
    }
    let path = entry
        .path()
        .map_err(|e| invalid_archive(format!("archive entry path is invalid: {e}")))?;
    let raw = path
        .to_str()
        .ok_or_else(|| invalid_archive("archive entry path is not UTF-8"))?;
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(invalid_archive(format!(
            "archive entry `{raw}` uses forbidden path characters"
        )));
    }
    let rel = if is_dir { raw.trim_end_matches('/') } else { raw };
    if rel.len() != raw.len() && !is_dir {
        return Err(invalid_archive(format!(
            "archive file entry `{raw}` has a trailing slash"
        )));
    }
    validate_relative_path(rel)
        .map_err(|e| invalid_archive(format!("unsafe archive entry `{raw}`: {}", e.message)))?;
    let parts: Vec<&str> = rel.split('/').collect();
    let top = parts[0];
    match top {
        "manifest.json" | "build.json" | "plugin.so" | "plugin.dylib" | "plugin.dll" => {
            if parts.len() != 1 || is_dir {
                return Err(invalid_archive(format!(
                    "archive top-level metadata/artifact entry `{raw}` must be a single file"
                )));
            }
        }
        "lib" => {
            if parts.len() == 1 && !is_dir {
                return Err(invalid_archive("archive `lib` must be a directory"));
            }
        }
        other => {
            return Err(invalid_archive(format!(
                "unexpected archive top-level entry `{other}` (allowed: plugin, lib/, manifest.json, build.json)"
            )));
        }
    }
    Ok(rel.to_string())
}

/// Strictly extract a `.tar.gz` plugin archive into an empty staging directory.
/// Rejects path traversal, links, special files, unexpected top-level entries,
/// duplicate entries, excessive entry counts, and unbounded total size.
pub fn safe_extract_tar_gz(archive_path: &Path, dest: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(dest).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("create staging dir: {e}"))
    })?;
    let file = File::open(archive_path).map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("open archive {}: {e}", archive_path.display()),
        )
    })?;
    let mut ar = Archive::new(GzDecoder::new(file));
    let mut entries = ar
        .entries()
        .map_err(|e| invalid_archive(format!("read archive entries: {e}")))?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut count = 0usize;
    let mut total_declared = 0u64;
    let mut total_written = 0u64;
    while let Some(entry) = entries.next() {
        let mut entry =
            entry.map_err(|e| invalid_archive(format!("read archive entry: {e}")))?;
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            return Err(invalid_archive(format!(
                "archive has more than {MAX_ARCHIVE_ENTRIES} entries"
            )));
        }
        let is_dir = entry.header().entry_type().is_dir();
        let rel = archive_entry_rel(&entry)?;
        if !seen.insert(rel.clone()) {
            return Err(invalid_archive(format!(
                "archive contains duplicate entry `{rel}`"
            )));
        }
        let declared = entry.header().size().map_err(|e| {
            invalid_archive(format!("archive entry `{rel}` has invalid size: {e}"))
        })?;
        if is_dir && declared != 0 {
            return Err(invalid_archive(format!(
                "archive directory `{rel}` has non-zero size"
            )));
        }
        total_declared = total_declared.saturating_add(declared);
        if total_declared > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
            return Err(invalid_archive(format!(
                "archive expands beyond {MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        let target = dest.join(&rel);
        if is_dir {
            fs::create_dir_all(&target).map_err(|e| {
                PluginError::new(
                    error_code::PLUGIN_FAULT,
                    format!("create extracted dir {}: {e}", target.display()),
                )
            })?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PluginError::new(error_code::PLUGIN_FAULT, format!("create dir: {e}"))
            })?;
        }
        let mut out = File::create(&target).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("create extracted file {}: {e}", target.display()),
            )
        })?;
        let mut limited = (&mut entry).take(declared.saturating_add(1));
        let written = io::copy(&mut limited, &mut out).map_err(|e| {
            invalid_archive(format!("extract `{rel}`: {e}"))
        })?;
        out.flush().map_err(|e| {
            PluginError::new(error_code::PLUGIN_FAULT, format!("flush extracted file: {e}"))
        })?;
        if written != declared {
            return Err(invalid_archive(format!(
                "archive entry `{rel}` is truncated (got {written} of {declared} bytes)"
            )));
        }
        total_written = total_written.saturating_add(written);
        if total_written > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
            return Err(invalid_archive(format!(
                "archive expands beyond {MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes"
            )));
        }
    }
    if count == 0 {
        return Err(invalid_archive("archive is empty"));
    }
    Ok(())
}

fn collect_files(root: &Path, rel_prefix: &str, out: &mut Vec<String>) -> Result<(), PluginError> {
    let dir = if rel_prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel_prefix)
    };
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("read {}: {e}", dir.display()),
            ))
        }
    };
    for ent in rd {
        let ent = ent.map_err(|e| PluginError::new(error_code::PLUGIN_FAULT, e.to_string()))?;
        let name = ent
            .file_name()
            .into_string()
            .map_err(|_| invalid_archive("archive contained a non-UTF-8 asset name"))?;
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        let meta = fs::symlink_metadata(ent.path()).map_err(|e| {
            PluginError::new(error_code::PLUGIN_FAULT, format!("stat {}: {e}", rel))
        })?;
        if meta.file_type().is_symlink() {
            return Err(invalid_archive(format!(
                "extracted archive contains symlink `{rel}`"
            )));
        }
        if meta.is_dir() {
            collect_files(root, &rel, out)?;
        } else if meta.is_file() {
            out.push(rel);
        } else {
            return Err(invalid_archive(format!(
                "extracted archive contains special file `{rel}`"
            )));
        }
    }
    Ok(())
}

/// Validate that the archive's `lib/` files exactly satisfy the manifest asset
/// declarations and compute deterministic per-file records.
fn validate_archive_assets(
    install_stage: &Path,
    manifest: &PluginManifest,
) -> Result<Vec<AssetRecord>, PluginError> {
    let mut files = Vec::new();
    collect_files(install_stage, "lib", &mut files)?;
    files.sort();
    // (pattern in lib-space, is_wildcard)
    let mut decls: Vec<(String, bool)> = Vec::new();
    for decl in &manifest.assets {
        validate_relative_path(decl)?;
        let normalized = decl.replace('\\', "/");
        let wildcard = normalized.contains(['*', '?']);
        let lib_pattern = if normalized.starts_with("lib/") {
            normalized
        } else {
            format!("lib/{normalized}")
        };
        if wildcard {
            let (parent, pat) = lib_pattern
                .rsplit_once('/')
                .ok_or_else(|| invalid_archive(format!("invalid asset pattern `{decl}`")))?;
            if parent.contains(['*', '?']) || pat.is_empty() {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!("asset wildcard is only supported in the file name: `{decl}`"),
                ));
            }
        }
        decls.push((lib_pattern, wildcard));
    }
    for file in &files {
        let matched = decls.iter().any(|(pat, wildcard)| {
            if !*wildcard {
                return pat == file;
            }
            let Some((parent, glob)) = pat.rsplit_once('/') else {
                return false;
            };
            let Some((file_parent, file_name)) = file.rsplit_once('/') else {
                return false;
            };
            file_parent == parent && wildcard_match(glob, file_name)
        });
        if !matched {
            return Err(invalid_archive(format!(
                "archive contains undeclared lib asset `{file}` (manifest assets: {:?})",
                manifest.assets
            )));
        }
    }
    for (pat, wildcard) in &decls {
        if !*wildcard && !files.iter().any(|f| f == pat) {
            return Err(PluginError::new(
                error_code::MISSING_ARTIFACT,
                format!("declared asset `{pat}` is missing from prebuilt archive"),
            ));
        }
    }
    let mut records = Vec::with_capacity(files.len());
    for rel in files {
        validate_relative_path(&rel)?;
        let path = install_stage.join(&rel);
        let sha = sha256_file(&path).map_err(|e| {
            PluginError::new(
                error_code::PLUGIN_FAULT,
                format!("checksum asset {}: {e}", path.display()),
            )
        })?;
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        records.push(AssetRecord {
            path: rel,
            sha256: sha,
            size,
        });
    }
    Ok(records)
}

struct VerifiedArchive {
    manifest: PluginManifest,
    build: ArchiveBuildMeta,
    assets: Vec<AssetRecord>,
    artifact_name: String,
    artifact_sha: String,
}

fn verify_extracted_archive(
    install_stage: &Path,
    expected_manifest: Option<&PluginManifest>,
    expected_target: &str,
    expected_artifact: Option<&PrebuiltArtifact>,
    expected_commit: Option<&str>,
) -> Result<VerifiedArchive, PluginError> {
    let manifest_path = install_stage.join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|e| {
        PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("prebuilt archive is missing manifest.json: {e}"),
        )
    })?;
    let manifest: PluginManifest = serde_json::from_str(&manifest_text).map_err(|e| {
        PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("prebuilt archive manifest.json is malformed: {e}"),
        )
    })?;
    manifest.validate()?;
    if let Some(expected) = expected_manifest {
        if expected.id != manifest.id
            || expected.version != manifest.version
            || expected.abi != manifest.abi
        {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "prebuilt archive manifest mismatch: archive has `{}` {} ABI {}, source manifest has `{}` {} ABI {}",
                    manifest.id, manifest.version, manifest.abi,
                    expected.id, expected.version, expected.abi
                ),
            ));
        }
        if expected != &manifest {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "prebuilt archive manifest.json does not match the source manifest",
            ));
        }
    }
    let build_path = install_stage.join("build.json");
    let build_text = fs::read_to_string(&build_path).map_err(|e| {
        PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("prebuilt archive is missing build.json: {e}"),
        )
    })?;
    let build = ArchiveBuildMeta::parse_json(&build_text)?;
    if build.target != expected_target {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!(
                "prebuilt archive target `{}` does not match host target `{expected_target}`",
                build.target
            ),
        ));
    }
    let expected_ext = dylib_extension_for_target(expected_target);
    for ext in ["so", "dylib", "dll"] {
        let p = install_stage.join(format!("plugin.{ext}"));
        let exists = fs::symlink_metadata(&p).is_ok();
        if ext != expected_ext && exists {
            return Err(invalid_archive(format!(
                "prebuilt archive contains unexpected artifact plugin.{ext} for target {expected_target}"
            )));
        }
    }
    let artifact_name = format!("plugin.{expected_ext}");
    let artifact_path = install_stage.join(&artifact_name);
    if !fs::symlink_metadata(&artifact_path)
        .map(|m| m.is_file() && !m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(PluginError::new(
            error_code::MISSING_ARTIFACT,
            format!("prebuilt archive is missing {artifact_name}"),
        ));
    }
    if let Some(art) = expected_artifact {
        let manifest_sha = sha256_file(&manifest_path).map_err(|e| {
            PluginError::new(error_code::PLUGIN_FAULT, format!("checksum manifest.json: {e}"))
        })?;
        if !manifest_sha.eq_ignore_ascii_case(&art.manifest_sha256) {
            return Err(PluginError::new(
                error_code::CHECKSUM_MISMATCH,
                format!(
                    "prebuilt manifest.json sha256 mismatch: got {manifest_sha}, expected {}",
                    art.manifest_sha256
                ),
            ));
        }
        if build.abi_minor != art.abi_minor {
            return Err(PluginError::new(
                error_code::ABI_MISMATCH,
                format!(
                    "archive build.json ABI minor {} does not match prebuilt.json ABI minor {}",
                    build.abi_minor, art.abi_minor
                ),
            ));
        }
        if build.sdk_tag != art.sdk_tag {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                format!(
                    "archive build.json SDK tag `{}` does not match prebuilt.json `{}`",
                    build.sdk_tag, art.sdk_tag
                ),
            ));
        }
    }
    if let Some(commit) = expected_commit {
        if build.source_commit.is_empty() {
            return Err(PluginError::new(
                error_code::INVALID_MANIFEST,
                "archive build.json is missing source_commit for a release prebuilt",
            ));
        }
        if !build.source_commit.eq_ignore_ascii_case(commit) {
            return Err(PluginError::new(
                error_code::CONFLICT,
                format!(
                    "archive build.json source_commit `{}` does not match source checkout `{commit}`",
                    build.source_commit
                ),
            ));
        }
    }
    crate::install::verify_descriptor(&artifact_path, &manifest)?;
    let assets = validate_archive_assets(install_stage, &manifest)?;
    let artifact_sha = sha256_file(&artifact_path).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("checksum plugin artifact: {e}"))
    })?;
    Ok(VerifiedArchive {
        manifest,
        build,
        assets,
        artifact_name,
        artifact_sha,
    })
}

fn prebuilt_build_meta(build: &ArchiveBuildMeta) -> BuildMeta {
    BuildMeta {
        target: build.target.clone(),
        profile: "prebuilt".into(),
        cargo_version: None,
        rustc_version: None,
        built_at: build.built_at.clone(),
        log_path: None,
        cargo_lock: None,
    }
}

fn git_tag_commit(clone_dir: &Path, tag: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}^{{commit}}")])
        .current_dir(clone_dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if commit.len() >= 40 && commit.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(commit)
    } else {
        None
    }
}

fn manifest_at_commit(
    clone_dir: &Path,
    member_path: Option<&str>,
    commit: &str,
) -> Result<PluginManifest, PluginError> {
    let manifest_rel = match member_path {
        Some(path) => {
            let normalized = path.replace('\\', "/").trim_matches('/').to_string();
            format!("{normalized}/tarpi-plugin.toml")
        }
        None => "tarpi-plugin.toml".to_string(),
    };
    let spec = format!("{commit}:{manifest_rel}");
    let out = std::process::Command::new("git")
        .args(["show", &spec])
        .current_dir(clone_dir)
        .output()
        .map_err(|e| {
            PluginError::new(
                error_code::LOAD_FAILED,
                format!("cannot run git to read release manifest: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!(
                "cannot read {manifest_rel} at release commit {commit}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    let text = String::from_utf8(out.stdout).map_err(|_| {
        PluginError::new(error_code::INVALID_MANIFEST, "release manifest is not UTF-8")
    })?;
    match tarpi_plugin_protocol::RepoManifest::parse_toml(&text)? {
        tarpi_plugin_protocol::RepoManifest::Plugin(m) => Ok(m),
        tarpi_plugin_protocol::RepoManifest::Group(_) => Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!("release manifest `{manifest_rel}` is a group manifest, not a plugin manifest"),
        )),
    }
}

/// Install one selected plugin from a cloned repository using the release's
/// combined `prebuilt.json` + target `.tar.gz` asset.
pub fn install_cloned_plugin_prebuilt(
    cloned: &ClonedRepo,
    member_path: Option<&str>,
    manifest: &PluginManifest,
    opts: &InstallOptions,
    events: &mut dyn FnMut(InstallEvent),
) -> Result<InstallOutcome, PluginError> {
    validate_plugin_id(&manifest.id)?;
    manifest.validate()?;
    let target = host_target_triple();
    let tag = prebuilt_release_tag(&manifest.version, member_path)?;
    // Prebuilt release metadata is bound to the release tag's source commit.
    // When no explicit `--rev` was requested and the derived release tag exists
    // locally (cloned from the repository), use that tag's commit/manifest so a
    // later default-branch commit does not break installing an older release.
    let (source_commit, manifest_owned, requested_tag) = if opts.rev.is_none() {
        if let Some(tag_commit) = git_tag_commit(&cloned.clone_dir, &tag) {
            let tag_manifest = manifest_at_commit(&cloned.clone_dir, member_path, &tag_commit)?;
            if tag_manifest.id != manifest.id || tag_manifest.version != manifest.version {
                return Err(PluginError::new(
                    error_code::INVALID_MANIFEST,
                    format!(
                        "release tag `{tag}` manifest `{}` {} does not match selected plugin `{}` {}",
                        tag_manifest.id, tag_manifest.version, manifest.id, manifest.version
                    ),
                ));
            }
            (tag_commit, tag_manifest, Some(tag.clone()))
        } else {
            (cloned.commit.clone(), manifest.clone(), None)
        }
    } else {
        (cloned.commit.clone(), manifest.clone(), None)
    };
    let manifest = &manifest_owned;
    let base = release_download_base(&cloned.repo, &tag)?;
    events(InstallEvent::Progress(format!(
        "fetching prebuilt metadata {} for {} {} ({target})",
        tag, manifest.id, manifest.version
    )));
    let meta = fetch_metadata(&format!("{base}/prebuilt.json"))?;
    if !meta.source_commit.eq_ignore_ascii_case(&source_commit) {
        return Err(PluginError::new(
            error_code::CONFLICT,
            format!(
                "prebuilt.json source_commit {} does not match source checkout {}",
                meta.source_commit, source_commit
            ),
        ));
    }
    let (_entry, artifact) = meta.select(&manifest.id, &manifest.version, &target)?;
    let artifact = artifact.clone();
    let archive_url = format!("{base}/{}", artifact.file);
    let download_path = cloned
        .stage_root
        .join(format!("prebuilt-{}-{tag}.tar.gz", manifest.id));
    events(InstallEvent::Progress(format!(
        "downloading prebuilt {} ({})",
        artifact.file, target
    )));
    let cleanup_download = RemoveFile(download_path.clone());
    download_verified(&archive_url, &download_path, artifact.size, &artifact.sha256)?;
    let install_stage = cloned.stage_root.join(format!("prebuilt-install-{}", manifest.id));
    let _ = fs::remove_dir_all(&install_stage);
    events(InstallEvent::Progress(format!(
        "extracting prebuilt {}",
        artifact.file
    )));
    safe_extract_tar_gz(&download_path, &install_stage)?;
    let verified = verify_extracted_archive(
        &install_stage,
        Some(manifest),
        &target,
        Some(&artifact),
        Some(&source_commit),
    )?;
    drop(cleanup_download);
    let origin = PrebuiltOrigin {
        release_tag: Some(tag),
        target: target.clone(),
        archive: artifact.file.clone(),
        archive_sha256: artifact.sha256.clone(),
        sdk_tag: artifact.sdk_tag.clone(),
        abi_minor: artifact.abi_minor,
        source_commit: Some(source_commit.clone()),
        offline: false,
    };
    let build_meta = prebuilt_build_meta(&verified.build);
    commit_staged_install(
        &cloned.plugins_dir,
        &verified.manifest,
        &cloned.repo,
        member_path,
        cloned.rev.as_deref().or(requested_tag.as_deref()),
        &source_commit,
        install_stage,
        &verified.artifact_name,
        &verified.artifact_sha,
        verified.assets,
        build_meta,
        Some(origin),
        opts,
    )
}

struct RemoveFile(PathBuf);
impl Drop for RemoveFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Detect an explicitly requested local prebuilt archive path. Returns `None`
/// for repository specs (GitHub shorthand, URLs, directories) so `--prebuilt`
/// keeps the normal clone/metadata flow.
pub fn local_prebuilt_archive(input: &str) -> Result<Option<PathBuf>, PluginError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let (candidate, from_file_url) = if let Some(path) = raw.strip_prefix("file://") {
        (PathBuf::from(path), true)
    } else {
        (PathBuf::from(raw), false)
    };
    let suffix_archive = raw.ends_with(".tar.gz") || raw.ends_with(".tgz");
    let metadata = fs::symlink_metadata(&candidate).ok();
    let is_file = metadata.as_ref().is_some_and(|m| m.is_file());
    if is_file || (suffix_archive && (from_file_url || !raw.contains("://"))) {
        if let Some(m) = &metadata {
            if !m.is_file() && !m.file_type().is_symlink() {
                return Err(PluginError::new(
                    error_code::INVALID_REQUEST,
                    format!("prebuilt archive {} is not a regular file", candidate.display()),
                ));
            }
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

/// Install a local prebuilt `.tar.gz` archive without cloning or network
/// access. Provenance comes from the archive's `manifest.json`/`build.json`.
pub fn install_offline_prebuilt_archive(
    plugins_dir: &Path,
    archive: &Path,
    opts: &InstallOptions,
    events: &mut dyn FnMut(InstallEvent),
) -> Result<InstallOutcome, PluginError> {
    if opts.rev.is_some() {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            "--rev cannot be used with an offline prebuilt archive",
        ));
    }
    let canonical = fs::canonicalize(archive).map_err(|e| {
        PluginError::new(
            error_code::NOT_FOUND,
            format!("prebuilt archive {}: {e}", archive.display()),
        )
    })?;
    let meta = fs::metadata(&canonical).map_err(|e| {
        PluginError::new(
            error_code::LOAD_FAILED,
            format!("stat prebuilt archive {}: {e}", canonical.display()),
        )
    })?;
    if !meta.is_file() {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            format!("prebuilt archive {} is not a regular file", canonical.display()),
        ));
    }
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PluginError::new(error_code::INVALID_REQUEST, "archive filename is not valid UTF-8"))?
        .to_string();
    if !(name.ends_with(".tar.gz") || name.ends_with(".tgz")) {
        return Err(PluginError::new(
            error_code::INVALID_REQUEST,
            format!("prebuilt archive `{name}` must end in .tar.gz"),
        ));
    }
    if meta.len() == 0 || meta.len() > MAX_ARCHIVE_DOWNLOAD_BYTES {
        return Err(PluginError::new(
            error_code::INVALID_MANIFEST,
            format!(
                "prebuilt archive size {} is outside the allowed bound ({MAX_ARCHIVE_DOWNLOAD_BYTES} bytes)",
                meta.len()
            ),
        ));
    }
    ensure_layout(plugins_dir).map_err(|e| {
        PluginError::new(error_code::PLUGIN_FAULT, format!("create plugin dirs: {e}"))
    })?;
    let _ = clean_stale_staging(plugins_dir);
    events(InstallEvent::Progress(format!(
        "installing offline prebuilt archive {}",
        name
    )));
    let archive_sha = sha256_file(&canonical).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("checksum archive {}: {e}", canonical.display()),
        )
    })?;
    let stage_root = cache_root(plugins_dir)
        .join("staging")
        .join(install_root_name());
    fs::create_dir_all(&stage_root).map_err(|e| {
        PluginError::new(
            error_code::PLUGIN_FAULT,
            format!("create staging {}: {e}", stage_root.display()),
        )
    })?;
    let _cleanup = StagingCleanup(stage_root.clone());
    let install_stage = stage_root.join("install");
    let target = host_target_triple();
    safe_extract_tar_gz(&canonical, &install_stage)?;
    let verified = verify_extracted_archive(&install_stage, None, &target, None, None)?;
    let commit = if verified.build.source_commit.is_empty() {
        archive_sha.clone()
    } else {
        verified.build.source_commit.clone()
    };
    let origin = PrebuiltOrigin {
        release_tag: None,
        target: target.clone(),
        archive: name,
        archive_sha256: archive_sha,
        sdk_tag: verified.build.sdk_tag.clone(),
        abi_minor: verified.build.abi_minor,
        source_commit: if verified.build.source_commit.is_empty() {
            None
        } else {
            Some(verified.build.source_commit.clone())
        },
        offline: true,
    };
    let build_meta = prebuilt_build_meta(&verified.build);
    let source = format!("file://{}", canonical.display());
    commit_staged_install(
        plugins_dir,
        &verified.manifest,
        &source,
        None,
        None,
        &commit,
        install_stage,
        &verified.artifact_name,
        &verified.artifact_sha,
        verified.assets,
        build_meta,
        Some(origin),
        opts,
    )
}

// Keep referenced constants/imports explicit for clarity when validating
// protocol compatibility; these guards also make unused-import drift visible.
const _: () = {
    assert!(ABI_MAJOR == 1);
    assert!(ABI_MINOR >= 2);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entry_health, load_registry, remove_plugin, verify_entry};
    use tarpi_plugin_protocol::Health;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    static SEQ: AtomicU64 = AtomicU64::new(0);
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn unique_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "tarpi-prebuilt-test-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct EnvGuard {
        key: &'static str,
        old: Option<String>,
    }
    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let old = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, old }
        }
        fn remove(key: &'static str) -> Self {
            let old = std::env::var(key).ok();
            std::env::remove_var(key);
            Self { key, old }
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn raw_lib(id: &str, version: &str) -> String {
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
    abi_major: 1, abi_minor: ABI_MINOR,
    id: ID.as_ptr() as *const std::ffi::c_char,
    version: VERSION.as_ptr() as *const std::ffi::c_char,
    create, dispatch, release, destroy,
}};
#[no_mangle]
pub extern "C" fn tarpi_plugin_v1() -> *const PluginDescriptor {{ &DESC }}
"#)
    }

    fn build_plugin_binary(base: &Path, id: &str, version: &str) -> Vec<u8> {
        let dir = base.join(format!("build-{id}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        let protocol = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tarpi-plugin-protocol")
            .to_string_lossy()
            .replace('\\', "/");
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"hosttest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[workspace]\n\n[dependencies]\ntarpi-plugin-protocol = {{ path = \"{protocol}\" }}\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), raw_lib(id, version)).unwrap();
        let target = base.join("build-target");
        let out = Command::new("cargo")
            .args(["build", "--release"])
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .expect("run cargo");
        assert!(
            out.status.success(),
            "cargo build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let name = if cfg!(target_os = "windows") {
            "hosttest.dll"
        } else if cfg!(target_os = "macos") {
            "libhosttest.dylib"
        } else {
            "libhosttest.so"
        };
        fs::read(target.join("release").join(name)).unwrap()
    }

    fn write_repo(dir: &Path, id: &str, version: &str, assets: &[&str]) -> String {
        fs::create_dir_all(dir.join("src")).unwrap();
        let protocol = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tarpi-plugin-protocol")
            .to_string_lossy()
            .replace('\\', "/");
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"hosttest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[workspace]\n\n[dependencies]\ntarpi-plugin-protocol = {{ path = \"{protocol}\" }}\n"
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
                "[plugin]\nid = \"{id}\"\nname = \"Host Test\"\nversion = \"{version}\"\nabi = 1\ndescription = \"prebuilt test\"\n{assets_line}"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), raw_lib(id, version)).unwrap();
        for asset in assets {
            if !asset.contains(['*', '?']) && !asset.starts_with('/') && !asset.contains("..") {
                let p = dir.join(asset);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(p, b"asset-bytes").unwrap();
            }
        }
        let git = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "-A"]);
        git(&["-c", "user.email=t@e", "-c", "user.name=T", "commit", "-qm", "init"]);
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn manifest_json(id: &str, version: &str, assets: &[&str]) -> Vec<u8> {
        let v = serde_json::json!({
            "id": id,
            "name": "Host Test",
            "version": version,
            "abi": 1,
            "description": "prebuilt test",
            "crate": null,
            "requires": [],
            "assets": assets,
        });
        (serde_json::to_string_pretty(&v).unwrap() + "\n").into_bytes()
    }

    fn build_json(commit: &str, target: &str, abi_minor: u32, built_at: &str) -> Vec<u8> {
        let v = serde_json::json!({
            "source_commit": commit,
            "target": target,
            "abi_minor": abi_minor,
            "sdk_tag": tarpi_plugin_protocol::SDK_TAG,
            "built_at": built_at,
        });
        (serde_json::to_string_pretty(&v).unwrap() + "\n").into_bytes()
    }

    fn append_entry(
        builder: &mut tar::Builder<Vec<u8>>,
        name: &str,
        ty: tar::EntryType,
        data: &[u8],
        link: Option<&str>,
        size_override: Option<u64>,
    ) {
        let mut header = tar::Header::new_gnu();
        {
            let gnu = header.as_gnu_mut().unwrap();
            let nb = name.as_bytes();
            assert!(nb.len() < gnu.name.len());
            gnu.name[..nb.len()].copy_from_slice(nb);
            if let Some(link) = link {
                let lb = link.as_bytes();
                assert!(lb.len() < gnu.linkname.len());
                gnu.linkname[..lb.len()].copy_from_slice(lb);
            }
        }
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(ty);
        header.set_size(size_override.unwrap_or(data.len() as u64));
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }

    fn make_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, data) in entries {
            append_entry(&mut builder, name, tar::EntryType::Regular, data, None, None);
        }
        let tar = builder.into_inner().unwrap();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    fn package_archive(
        binary: &[u8],
        manifest: &[u8],
        build: &[u8],
        assets: &[(&str, &[u8])],
    ) -> Vec<u8> {
        let ext = dylib_extension_for_target(&host_target_triple());
        let plugin_name = format!("plugin.{ext}");
        let mut builder = tar::Builder::new(Vec::new());
        append_entry(&mut builder, &plugin_name, tar::EntryType::Regular, binary, None, None);
        for (name, data) in assets {
            append_entry(&mut builder, name, tar::EntryType::Regular, data, None, None);
        }
        append_entry(&mut builder, "manifest.json", tar::EntryType::Regular, manifest, None, None);
        append_entry(&mut builder, "build.json", tar::EntryType::Regular, build, None, None);
        let tar = builder.into_inner().unwrap();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    #[derive(Clone)]
    struct Route {
        status: u16,
        body: Vec<u8>,
        delay_ms: u64,
    }

    struct TestServer {
        addr: String,
        routes: Arc<Mutex<HashMap<String, Route>>>,
        stop: Arc<AtomicBool>,
        requests: Arc<AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = format!("http://{}", listener.local_addr().unwrap());
            listener.set_nonblocking(true).unwrap();
            let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::new(Mutex::new(HashMap::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(AtomicUsize::new(0));
            let r2 = routes.clone();
            let s2 = stop.clone();
            let c2 = requests.clone();
            let handle = std::thread::spawn(move || {
                while !s2.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            c2.fetch_add(1, Ordering::SeqCst);
                            // Accepted sockets can inherit nonblocking mode on
                            // some platforms; force blocking reads and read the
                            // full request headers before parsing.
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = Vec::new();
                            let mut chunk = [0u8; 4096];
                            loop {
                                match stream.read(&mut chunk) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        buf.extend_from_slice(&chunk[..n]);
                                        if buf.windows(4).any(|w| w == b"\r\n\r\n")
                                            || buf.len() >= 16 * 1024
                                        {
                                            break;
                                        }
                                    }
                                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                                    Err(_) => break,
                                }
                            }
                            let req = String::from_utf8_lossy(&buf);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            let route = r2.lock().unwrap().get(&path).cloned();
                            match route {
                                Some(r) if r.status == 200 => {
                                    if r.delay_ms > 0 {
                                        std::thread::sleep(Duration::from_millis(r.delay_ms));
                                    }
                                    let head = format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        r.body.len()
                                    );
                                    let _ = stream.write_all(head.as_bytes());
                                    let _ = stream.write_all(&r.body);
                                    let _ = stream.flush();
                                }
                                Some(r) => {
                                    let head = format!(
                                        "HTTP/1.1 {} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                        r.status
                                    );
                                    let _ = stream.write_all(head.as_bytes());
                                }
                                None => {
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                }
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                routes,
                stop,
                requests,
                handle: Some(handle),
            }
        }
        fn set(&self, path: &str, body: Vec<u8>) {
            self.routes.lock().unwrap().insert(
                path.to_string(),
                Route {
                    status: 200,
                    body,
                    delay_ms: 0,
                },
            );
        }
        fn set_delay(&self, path: &str, body: Vec<u8>, delay_ms: u64) {
            self.routes.lock().unwrap().insert(
                path.to_string(),
                Route {
                    status: 200,
                    body,
                    delay_ms,
                },
            );
        }
        fn remove(&self, path: &str) {
            self.routes.lock().unwrap().remove(path);
        }
    }
    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn meta_doc(
        commit: &str,
        id: &str,
        version: &str,
        target: &str,
        file: &str,
        archive: &[u8],
        manifest: &[u8],
    ) -> Vec<u8> {
        let v = serde_json::json!({
            "schema": 1,
            "source_commit": commit,
            "plugins": {
                id: {
                    "version": version,
                    "abi": 1,
                    "artifacts": {
                        target: {
                            "file": file,
                            "sha256": crate::sha256::sha256_bytes(archive),
                            "size": archive.len(),
                            "abi_minor": tarpi_plugin_protocol::ABI_MINOR,
                            "sdk_tag": tarpi_plugin_protocol::SDK_TAG,
                            "manifest_sha256": crate::sha256::sha256_bytes(manifest),
                        }
                    }
                }
            }
        });
        serde_json::to_vec_pretty(&v).unwrap()
    }

    #[test]
    fn host_target_triple_comes_from_build_time() {
        assert_eq!(host_target_triple(), env!("TARPI_BUILD_TARGET"));
        assert!(!host_target_triple().is_empty());
    }

    #[test]
    fn archive_extraction_rejects_unsafe_or_malformed_archives() {
        let base = unique_dir("extract");
        let archive_dir = base.join("archives");
        fs::create_dir_all(&archive_dir).unwrap();

        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "traversal",
                make_archive(&[("../evil", b"x")]),
            ),
            ("absolute", make_archive(&[("/evil", b"x")])),
            ("backslash", make_archive(&[("lib\\evil.so", b"x")])),
            ("unexpected-top", make_archive(&[("extra.txt", b"x")])),
            ("nested-top", make_archive(&[("nested/plugin.so", b"x")])),
            (
                "duplicate",
                make_archive(&[("manifest.json", b"a"), ("manifest.json", b"b")]),
            ),
            ("lib-file", make_archive(&[("lib", b"x")])),
            ("dot-component", make_archive(&[("./plugin.so", b"x")])),
            ("empty-dir-path", make_archive(&[("lib//x.so", b"x")])),
        ];
        let mut symlink = tar::Builder::new(Vec::new());
        append_entry(
            &mut symlink,
            "plugin.so",
            tar::EntryType::Symlink,
            b"",
            Some("/etc/passwd"),
            None,
        );
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&symlink.into_inner().unwrap()).unwrap();
        let symlink_bytes = gz.finish().unwrap();

        let mut hardlink = tar::Builder::new(Vec::new());
        append_entry(
            &mut hardlink,
            "plugin.so",
            tar::EntryType::Link,
            b"",
            Some("manifest.json"),
            None,
        );
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&hardlink.into_inner().unwrap()).unwrap();
        let hardlink_bytes = gz.finish().unwrap();

        let mut huge_declared = tar::Builder::new(Vec::new());
        append_entry(
            &mut huge_declared,
            "plugin.so",
            tar::EntryType::Regular,
            b"",
            None,
            Some(MAX_ARCHIVE_UNCOMPRESSED_BYTES + 1),
        );
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&huge_declared.into_inner().unwrap()).unwrap();
        let huge_bytes = gz.finish().unwrap();

        for (idx, (name, bytes)) in cases
            .into_iter()
            .chain([
                ("symlink", symlink_bytes),
                ("hardlink", hardlink_bytes),
                ("huge", huge_bytes),
                ("empty", make_archive(&[])),
                ("not-gzip", b"not a gzip archive".to_vec()),
            ])
            .enumerate()
        {
            let archive = archive_dir.join(format!("{idx}-{name}.tar.gz"));
            fs::write(&archive, bytes).unwrap();
            let dest = base.join(format!("dest-{idx}-{name}"));
            let err = safe_extract_tar_gz(&archive, &dest).unwrap_err();
            assert_eq!(err.code, error_code::INVALID_MANIFEST, "{name}: {err}");
            assert!(!base.join("evil").exists(), "{name} escaped staging");
            if dest.exists() {
                let _ = fs::remove_dir_all(&dest);
            }
        }
        // Entry count bound: one over the configured cap.
        let mut over = tar::Builder::new(Vec::new());
        for i in 0..=MAX_ARCHIVE_ENTRIES {
            let name = format!("lib/f{i}.txt");
            // repeat a tiny file entry with unique names
            let mut header = tar::Header::new_gnu();
            {
                let gnu = header.as_gnu_mut().unwrap();
                let b = name.as_bytes();
                gnu.name[..b.len()].copy_from_slice(b);
            }
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(0);
            header.set_cksum();
            over.append(&header, &[][..]).unwrap();
        }
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&over.into_inner().unwrap()).unwrap();
        let archive = archive_dir.join("overflow.tar.gz");
        fs::write(&archive, gz.finish().unwrap()).unwrap();
        let err = safe_extract_tar_gz(&archive, &base.join("dest-overflow")).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST);
        assert!(err.message.contains("entries"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prebuilt_install_remote_offline_and_failure_matrix() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = unique_dir("matrix");
        let repo = base.join("repo");
        let id = "org.example.prebuilt";
        let version = "0.1.0";
        let commit = write_repo(&repo, id, version, &["extra.dat"]);
        let binary = build_plugin_binary(&base, id, version);
        let other_binary = build_plugin_binary(&base, "org.example.other", version);
        let manifest = manifest_json(id, version, &["extra.dat"]);
        let build = build_json(&commit, &host_target_triple(), tarpi_plugin_protocol::ABI_MINOR, "1700000000");
        let archive = package_archive(&binary, &manifest, &build, &[("lib/extra.dat", b"asset-bytes")]);
        let archive_name = format!("{id}-{version}-{}.tar.gz", host_target_triple());
        let archive_path = base.join(&archive_name);
        fs::write(&archive_path, &archive).unwrap();

        let server = TestServer::start();
        let tag = format!("v{version}");
        let meta_path = format!("/releases/{tag}/prebuilt.json");
        let art_path = format!("/releases/{tag}/{archive_name}");
        let meta = meta_doc(
            &commit,
            id,
            version,
            &host_target_triple(),
            &archive_name,
            &archive,
            &manifest,
        );
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());
        let _base_env = EnvGuard::set(
            "TARPI_PREBUILT_RELEASE_BASE_URL",
            &format!("{}/releases", server.addr),
        );
        let _timeout_env = EnvGuard::remove("TARPI_PREBUILT_HTTP_TIMEOUT_SECS");

        // Remote success + idempotency + provenance metadata.
        let plugins = base.join("plugins-remote");
        let opts = InstallOptions {
            repo: format!("file://{}", repo.display()),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: true,
        };
        let outcome = crate::install_plugin(&plugins, &opts, &mut |_| {}).unwrap();
        assert_eq!(outcome.kind, crate::InstallKind::Installed);
        let origin = outcome.prebuilt.as_ref().expect("prebuilt origin");
        assert_eq!(origin.release_tag.as_deref(), Some(tag.as_str()));
        assert_eq!(origin.target, host_target_triple());
        assert_eq!(origin.archive, archive_name);
        assert!(!origin.offline);
        assert_eq!(origin.source_commit.as_deref(), Some(commit.as_str()));
        let entry = load_registry(&plugins).unwrap().plugins.get(id).unwrap().clone();
        assert_eq!(entry.origin(), "prebuilt");
        assert_eq!(entry.prebuilt.as_ref().unwrap().archive_sha256, crate::sha256::sha256_bytes(&archive));
        assert_eq!(entry.build.profile, "prebuilt");
        assert!(entry.build.cargo_version.is_none());
        assert_eq!(entry.assets.len(), 1);
        assert_eq!(entry.assets[0].path, "lib/extra.dat");
        verify_entry(&plugins, &entry).unwrap();
        assert_eq!(entry_health(&plugins, &entry), Health::Ok);
        assert_eq!(crate::install::clear_staging(&plugins), 0, "staging cleaned");
        let again = crate::install_plugin(&plugins, &opts, &mut |_| {}).unwrap();
        assert_eq!(again.kind, crate::InstallKind::Idempotent);
        assert!(server.requests.load(Ordering::SeqCst) >= 4);

        // Offline archive install: provenance from build.json/source commit.
        let plugins_off = base.join("plugins-offline");
        let off_opts = InstallOptions {
            repo: archive_path.to_string_lossy().to_string(),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: true,
        };
        let off = crate::install_plugin(&plugins_off, &off_opts, &mut |_| {}).unwrap();
        assert_eq!(off.kind, crate::InstallKind::Installed);
        let off_origin = off.prebuilt.as_ref().unwrap();
        assert!(off_origin.offline);
        assert!(off_origin.release_tag.is_none());
        assert_eq!(off_origin.source_commit.as_deref(), Some(commit.as_str()));
        assert_eq!(off.source, format!("file://{}", fs::canonicalize(&archive_path).unwrap().display()));
        assert_eq!(off.commit, commit);
        let off_entry = load_registry(&plugins_off).unwrap().plugins.get(id).unwrap().clone();
        verify_entry(&plugins_off, &off_entry).unwrap();
        let off_again = crate::install_plugin(&plugins_off, &off_opts, &mut |_| {}).unwrap();
        assert_eq!(off_again.kind, crate::InstallKind::Idempotent);
        // Remove --purge works for prebuilt entries too.
        let data = plugins_off.join("data").join(id);
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("keep"), b"x").unwrap();
        remove_plugin(&plugins_off, id, false).unwrap();
        assert!(data.join("keep").is_file());
        assert!(!load_registry(&plugins_off).unwrap().plugins.contains_key(id));
        remove_plugin(&plugins_off, id, true).unwrap_err();
        // Fresh offline install with empty source_commit falls back to archive SHA key.
        let build_nocommit = build_json("", &host_target_triple(), tarpi_plugin_protocol::ABI_MINOR, "1700000001");
        let archive_nocommit = package_archive(&binary, &manifest, &build_nocommit, &[("lib/extra.dat", b"asset-bytes")]);
        let archive_nocommit_path = base.join("nocommit.tar.gz");
        fs::write(&archive_nocommit_path, &archive_nocommit).unwrap();
        let plugins_nc = base.join("plugins-nocommit");
        let nc_opts = InstallOptions {
            repo: archive_nocommit_path.to_string_lossy().to_string(),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: true,
        };
        let nc = crate::install_plugin(&plugins_nc, &nc_opts, &mut |_| {}).unwrap();
        let nc_sha = crate::sha256::sha256_bytes(&archive_nocommit);
        assert_eq!(nc.commit, nc_sha);
        assert!(nc.prebuilt.as_ref().unwrap().source_commit.is_none());
        let nc_entry = load_registry(&plugins_nc).unwrap().plugins.get(id).unwrap().clone();
        assert!(nc_entry.install_dir.ends_with(&format!("-{}", &nc_sha[..12])));
        verify_entry(&plugins_nc, &nc_entry).unwrap();

        // Mixed source/prebuilt updates on the same source preserve enabled state
        // and switch origin in both directions.
        let plugins_mixed = base.join("plugins-mixed");
        let source_opts = InstallOptions {
            repo: format!("file://{}", repo.display()),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: false,
        };
        let src_first = crate::install_plugin(&plugins_mixed, &source_opts, &mut |_| {}).unwrap();
        assert_eq!(src_first.kind, crate::InstallKind::Installed);
        assert!(src_first.prebuilt.is_none());
        crate::install::set_plugin_enabled(&plugins_mixed, id, false).unwrap();
        let to_prebuilt = crate::install_plugin(&plugins_mixed, &opts, &mut |_| {}).unwrap();
        assert_eq!(to_prebuilt.kind, crate::InstallKind::Updated);
        assert!(to_prebuilt.prebuilt.is_some());
        let mixed_entry = load_registry(&plugins_mixed).unwrap().plugins.get(id).unwrap().clone();
        assert!(!mixed_entry.enabled, "mixed update preserves disabled flag");
        assert_eq!(mixed_entry.origin(), "prebuilt");
        verify_entry(&plugins_mixed, &mixed_entry).unwrap();
        let back_to_source = crate::install_plugin(&plugins_mixed, &source_opts, &mut |_| {}).unwrap();
        assert_eq!(back_to_source.kind, crate::InstallKind::Updated);
        assert!(back_to_source.prebuilt.is_none());
        let mixed_entry = load_registry(&plugins_mixed).unwrap().plugins.get(id).unwrap().clone();
        assert_eq!(mixed_entry.origin(), "source");
        assert!(!mixed_entry.enabled);
        verify_entry(&plugins_mixed, &mixed_entry).unwrap();

        // A later default-branch commit must not break installing an existing
        // release: prebuilt resolution checks out the release tag's commit and
        // manifest when no --rev was requested.
        let git_repo = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_repo(&["tag", &tag]);
        fs::write(repo.join("README.extra"), b"post-release docs commit").unwrap();
        git_repo(&["add", "-A"]);
        git_repo(&["-c", "user.email=t@e", "-c", "user.name=T", "commit", "-qm", "post-release"]);
        let head_after = String::from_utf8_lossy(
            &Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&repo).output().unwrap().stdout,
        )
        .trim()
        .to_string();
        assert_ne!(head_after, commit);
        let plugins_tag = base.join("plugins-tag");
        let tagged = crate::install_plugin(&plugins_tag, &opts, &mut |_| {}).unwrap();
        assert_eq!(tagged.commit, commit);
        assert_eq!(tagged.kind, crate::InstallKind::Installed);
        assert_eq!(tagged.prebuilt.as_ref().unwrap().source_commit.as_deref(), Some(commit.as_str()));
        let tagged_entry = load_registry(&plugins_tag).unwrap().plugins.get(id).unwrap().clone();
        assert_eq!(tagged_entry.requested_ref.as_deref(), Some(tag.as_str()));
        verify_entry(&plugins_tag, &tagged_entry).unwrap();

        // Wrong source_commit metadata is rejected before download.
        let bad_commit = "f".repeat(40);
        server.set(
            &meta_path,
            meta_doc(&bad_commit, id, version, &host_target_triple(), &archive_name, &archive, &manifest),
        );
        let err = crate::install_plugin(&base.join("plugins-badcommit"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::CONFLICT, "{err}");
        server.set(&meta_path, meta.clone());

        // Wrong target lists available targets and fails clearly.
        server.set(
            &meta_path,
            meta_doc(&commit, id, version, "aarch64-linux-android", &archive_name, &archive, &manifest),
        );
        let err = crate::install_plugin(&base.join("plugins-badtarget"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::NOT_FOUND, "{err}");
        assert!(err.message.contains("x86_64") || err.message.contains(&host_target_triple()), "{err}");
        server.set(&meta_path, meta.clone());

        // Checksum mismatch removes temp download and staging.
        let mut bad_meta: serde_json::Value = serde_json::from_slice(&meta).unwrap();
        let target = host_target_triple();
        bad_meta["plugins"][id]["artifacts"][&target]["sha256"] = serde_json::Value::String("0".repeat(64));
        server.set(&meta_path, serde_json::to_vec_pretty(&bad_meta).unwrap());
        let plugins_badsha = base.join("plugins-badsha");
        let err = crate::install_plugin(&plugins_badsha, &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::CHECKSUM_MISMATCH, "{err}");
        assert_eq!(crate::install::clear_staging(&plugins_badsha), 0, "failed download staging cleaned");
        server.set(&meta_path, meta.clone());

        // Partial download (short body) fails size verification and cleans up.
        server.set(&art_path, archive[..archive.len() / 2].to_vec());
        let plugins_partial = base.join("plugins-partial");
        let err = crate::install_plugin(&plugins_partial, &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::CHECKSUM_MISMATCH, "{err}");
        assert_eq!(crate::install::clear_staging(&plugins_partial), 0);
        server.set(&art_path, archive.clone());

        // Truncated gzip with updated metadata reaches extraction and fails safely.
        let truncated = archive[..archive.len() / 2].to_vec();
        server.set(&meta_path, meta_doc(&commit, id, version, &target, &archive_name, &truncated, &manifest));
        server.set(&art_path, truncated.clone());
        let err = crate::install_plugin(&base.join("plugins-truncated"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Archive manifest mismatch vs source manifest.
        let wrong_manifest = manifest_json(id, version, &["other.dat"]);
        let wrong_archive = package_archive(&binary, &wrong_manifest, &build, &[("lib/extra.dat", b"asset-bytes")]);
        server.set(&meta_path, meta_doc(&commit, id, version, &target, &archive_name, &wrong_archive, &wrong_manifest));
        server.set(&art_path, wrong_archive.clone());
        let err = crate::install_plugin(&base.join("plugins-wrongmanifest"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Descriptor id mismatch (archive binary built for another id).
        let bad_desc_archive = package_archive(&other_binary, &manifest, &build, &[("lib/extra.dat", b"asset-bytes")]);
        server.set(&meta_path, meta_doc(&commit, id, version, &target, &archive_name, &bad_desc_archive, &manifest));
        server.set(&art_path, bad_desc_archive.clone());
        let err = crate::install_plugin(&base.join("plugins-baddesc"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Undeclared lib asset in archive is rejected.
        let extra_archive = package_archive(
            &binary,
            &manifest,
            &build,
            &[("lib/extra.dat", b"asset-bytes"), ("lib/undeclared.so", b"nope")],
        );
        server.set(&meta_path, meta_doc(&commit, id, version, &target, &archive_name, &extra_archive, &manifest));
        server.set(&art_path, extra_archive.clone());
        let err = crate::install_plugin(&base.join("plugins-extraasset"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");
        assert!(err.message.contains("undeclared"), "{err}");
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Wrong archive target in offline archive.
        let wrong_target_build = build_json(&commit, "aarch64-linux-android", tarpi_plugin_protocol::ABI_MINOR, "1700000000");
        let wrong_target_archive = package_archive(&binary, &manifest, &wrong_target_build, &[("lib/extra.dat", b"asset-bytes")]);
        let wrong_target_path = base.join("wrong-target.tar.gz");
        fs::write(&wrong_target_path, &wrong_target_archive).unwrap();
        let wt_opts = InstallOptions {
            repo: wrong_target_path.to_string_lossy().to_string(),
            ..off_opts.clone()
        };
        let err = crate::install_plugin(&base.join("plugins-wrongtarget"), &wt_opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::INVALID_MANIFEST, "{err}");

        // Missing declared lib asset in archive.
        let missing_asset_archive = package_archive(&binary, &manifest, &build, &[]);
        server.set(&meta_path, meta_doc(&commit, id, version, &target, &archive_name, &missing_asset_archive, &manifest));
        server.set(&art_path, missing_asset_archive.clone());
        let err = crate::install_plugin(&base.join("plugins-missingasset"), &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::MISSING_ARTIFACT, "{err}");
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Grouped repository member tag derivation and combined metadata lookup.
        let group = base.join("group");
        let member_repo = group.join("member-one");
        write_repo(&member_repo, id, version, &["extra.dat"]);
        // The member repo's own .git must not become a gitlink in the group repo.
        let _ = fs::remove_dir_all(member_repo.join(".git"));
        fs::write(group.join("tarpi-plugin.toml"), "[group]\npaths = [\"member-one\"]\n").unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(&group).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "-A"]);
        git(&["-c", "user.email=t@e", "-c", "user.name=T", "commit", "-qm", "init"]);
        let group_commit = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&group)
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        let group_tag = format!("member-one-v{version}");
        let group_archive = package_archive(
            &binary,
            &manifest,
            &build_json(&group_commit, &target, tarpi_plugin_protocol::ABI_MINOR, "1700000000"),
            &[("lib/extra.dat", b"asset-bytes")],
        );
        let group_archive_name = format!("member-one-{version}-{target}.tar.gz");
        server.set(
            &format!("/releases/{group_tag}/prebuilt.json"),
            meta_doc(&group_commit, id, version, &target, &group_archive_name, &group_archive, &manifest),
        );
        server.set(&format!("/releases/{group_tag}/{group_archive_name}"), group_archive);
        let plugins_group = base.join("plugins-group");
        let group_opts = InstallOptions {
            repo: format!("file://{}", group.display()),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: true,
        };
        let cloned = crate::install::clone_plugin_repo(&plugins_group, &group_opts, &mut |_| {}).unwrap();
        let members = match cloned.manifest() {
            crate::RepoManifestInfo::Group { members, .. } => members.clone(),
            _ => panic!("expected group"),
        };
        let outcome = install_cloned_plugin_prebuilt(
            &cloned,
            Some(&members[0].path),
            &members[0].manifest,
            &group_opts,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(outcome.source_path.as_deref(), Some("member-one"));
        assert_eq!(
            outcome.prebuilt.as_ref().unwrap().release_tag.as_deref(),
            Some(group_tag.as_str())
        );
        assert!(load_registry(&plugins_group).unwrap().plugins.contains_key(id));

        // Different source for the same plugin id requires --replace and leaves
        // the registry untouched on conflict; replace atomically switches source.
        let repo2 = base.join("repo2");
        let commit_repo2 = write_repo(&repo2, id, version, &["extra.dat"]);
        let archive2 = package_archive(
            &binary,
            &manifest,
            &build_json(&commit_repo2, &target, tarpi_plugin_protocol::ABI_MINOR, "1700000002"),
            &[("lib/extra.dat", b"asset-bytes")],
        );
        server.set(&meta_path, meta_doc(&commit_repo2, id, version, &target, &archive_name, &archive2, &manifest));
        server.set(&art_path, archive2.clone());
        let opts_repo2 = InstallOptions {
            repo: format!("file://{}", repo2.display()),
            rev: None,
            disabled: false,
            replace: false,
            prebuilt: true,
        };
        let before_conflict = load_registry(&plugins).unwrap().plugins.get(id).unwrap().clone();
        let err = crate::install_plugin(&plugins, &opts_repo2, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::CONFLICT, "{err}");
        let after_conflict = load_registry(&plugins).unwrap().plugins.get(id).unwrap().clone();
        assert_eq!(after_conflict.source, before_conflict.source);
        assert_eq!(after_conflict.commit, before_conflict.commit);
        let replace_opts = InstallOptions { replace: true, ..opts_repo2.clone() };
        let replaced = crate::install_plugin(&plugins, &replace_opts, &mut |_| {}).unwrap();
        assert_eq!(replaced.kind, crate::InstallKind::Replaced);
        assert_eq!(replaced.source, format!("file://{}", repo2.display()));
        assert_eq!(replaced.prebuilt.as_ref().unwrap().source_commit.as_deref(), Some(commit_repo2.as_str()));
        let replaced_entry = load_registry(&plugins).unwrap().plugins.get(id).unwrap().clone();
        verify_entry(&plugins, &replaced_entry).unwrap();
        server.set(&meta_path, meta.clone());
        server.set(&art_path, archive.clone());

        // Registry validation rejects inconsistent prebuilt metadata.
        let bad_reg_dir = base.join("bad-registry");
        ensure_layout(&bad_reg_dir).unwrap();
        let mut bad_entry = replaced_entry.clone();
        bad_entry.prebuilt.as_mut().unwrap().target = "aarch64-linux-android".into();
        let mut bad_reg = tarpi_plugin_protocol::PluginRegistry::default();
        bad_reg.plugins.insert(id.to_string(), bad_entry);
        crate::registry::save_registry(&bad_reg_dir, &mut bad_reg).unwrap();
        let err = load_registry(&bad_reg_dir).unwrap_err();
        assert_eq!(err.code, error_code::MALFORMED_REGISTRY, "{err}");

        // Disk error setup (plugin store path is a file) fails cleanly with no
        // registry commit.
        let disk_err_plugins = base.join("plugins-diskerr");
        fs::create_dir_all(&disk_err_plugins).unwrap();
        fs::write(disk_err_plugins.join("store"), b"not a directory").unwrap();
        let err = crate::install_plugin(&disk_err_plugins, &off_opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::PLUGIN_FAULT, "{err}");
        assert!(!disk_err_plugins.join("registry.json").exists());

        // Timeout error path (short timeout override for the test).
        let _timeout = EnvGuard::set("TARPI_PREBUILT_HTTP_TIMEOUT_SECS", "1");
        server.set_delay(&meta_path, meta.clone(), 2500);
        let plugins_timeout = base.join("plugins-timeout");
        let started = std::time::Instant::now();
        let err = crate::install_plugin(&plugins_timeout, &opts, &mut |_| {}).unwrap_err();
        assert_eq!(err.code, error_code::LOAD_FAILED, "{err}");
        assert!(started.elapsed() < Duration::from_secs(6));
        assert_eq!(crate::install::clear_staging(&plugins_timeout), 0);
        server.remove(&meta_path);

        let _ = fs::remove_dir_all(&base);
    }
}
