//! Local ONNX transformer embeddings backed by user-supplied model directories.
//!
//! The user supplies an ONNX embedding model plus its Hugging Face
//! `tokenizer.json` (and optional `config.json` / `1_Pooling/config.json`).
//! tarpi never downloads models. Two inference runtimes can be selected:
//! pure-Rust `tract` (always available) or ONNX Runtime (`ort`, with a
//! WebGPU/CoreML GPU path on supported desktop targets).
//!
//! Loaded models are cached per canonical model path and file stamps so a
//! replaced model, tokenizer, or pooling config is reloaded automatically.

use crate::embeddings::{OnnxDevice, OnnxRuntime};
use crate::localm2v::expand_path;
#[cfg(feature = "onnx")]
use ndarray::Dimension;
#[cfg(feature = "onnx")]
use ort::value::Tensor as OrtTensor;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokenizers::{EncodeOptions, Tokenizer, TruncationParams};
#[cfg(feature = "tract")]
use tract_onnx::prelude::*;
#[cfg(feature = "tract")]
use tract_onnx::tract_core::runtime::{runtime_for_name, RunOptions, Runnable};
#[cfg(feature = "tract")]
use tract_onnx::tract_core::tract_linalg::multithread::Executor;

/// Maximum tokens sent to the ONNX model per input.
pub const MAX_TOKENS: usize = 512;
/// Texts per inference batch (padded to the longest member).
const MAX_BATCH_TEXTS: usize = 8;
/// Padded token budget per batch, keeping peak activations bounded.
const MAX_BATCH_TOKENS: usize = 1024;

/// Cheap model metadata shown by the `/embedding` editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub dims: usize,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn stamp_of(meta: &std::fs::Metadata) -> Stamp {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModelStamps {
    model: Stamp,
    tokenizer: FileStamp,
    config: Option<FileStamp>,
    pooling: Option<FileStamp>,
}

#[derive(Clone, Debug)]
struct Paths {
    model: PathBuf,
    tokenizer: PathBuf,
    config: Option<PathBuf>,
    pooling: Option<PathBuf>,
}

/// ONNX files prefer quantized variants when a directory is supplied, matching
/// what users usually want on phones and laptops. An explicit file path is
/// always honored as-is.
// Candidate order is tuned per runtime/device from benchmarks. tract's CPU
// kernels are much faster on f32 weights than on dynamic-quantized or f16
// ones; ONNX Runtime's CPU kernels are fastest on int8, and its WebGPU EP is
// fastest on f16. A memory-constrained device can still point Model file
// directly at a specific .onnx file.
const TRACT_CPU_MODELS: [&str; 7] = [
    "model.onnx",
    "model_fp16.onnx",
    "model_int8.onnx",
    "model_quantized.onnx",
    "model_uint8.onnx",
    "model_q4.onnx",
    "model_bnb4.onnx",
];
const TRACT_GPU_MODELS: [&str; 7] = [
    "model_fp16.onnx",
    "model.onnx",
    "model_int8.onnx",
    "model_quantized.onnx",
    "model_uint8.onnx",
    "model_q4.onnx",
    "model_bnb4.onnx",
];
const ORT_CPU_MODELS: [&str; 7] = [
    "model_int8.onnx",
    "model_quantized.onnx",
    "model_uint8.onnx",
    "model.onnx",
    "model_fp16.onnx",
    "model_q4.onnx",
    "model_bnb4.onnx",
];
const ORT_GPU_MODELS: [&str; 7] = [
    "model_fp16.onnx",
    "model.onnx",
    "model_int8.onnx",
    "model_quantized.onnx",
    "model_uint8.onnx",
    "model_q4.onnx",
    "model_bnb4.onnx",
];

fn model_candidates(device: OnnxDevice, runtime: OnnxRuntime) -> &'static [&'static str; 7] {
    match (runtime, device) {
        (OnnxRuntime::Tract, OnnxDevice::Cpu) => &TRACT_CPU_MODELS,
        (OnnxRuntime::Tract, OnnxDevice::Gpu) => &TRACT_GPU_MODELS,
        (OnnxRuntime::Ort, OnnxDevice::Cpu) => &ORT_CPU_MODELS,
        (OnnxRuntime::Ort, OnnxDevice::Gpu) => &ORT_GPU_MODELS,
    }
}

fn find_model_in_dir(dir: &Path, device: OnnxDevice, runtime: OnnxRuntime) -> Option<PathBuf> {
    let onnx_dir = dir.join("onnx");
    let candidates = model_candidates(device, runtime);
    for base in [&onnx_dir, dir] {
        for name in candidates {
            let p = base.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for base in [&onnx_dir, dir] {
        let Ok(read) = std::fs::read_dir(base) else {
            continue;
        };
        let mut found: Vec<PathBuf> = read
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
            })
            .collect();
        found.sort();
        if let Some(p) = found.into_iter().next() {
            return Some(p);
        }
    }
    None
}

fn resolve_paths(
    raw_path: &str,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<Paths, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    let raw = expand_path(trimmed);
    let meta = std::fs::metadata(&raw).map_err(|e| format!("onnx embedding model: {e}"))?;
    let model = if meta.is_file() {
        raw.clone()
    } else if meta.is_dir() {
        find_model_in_dir(&raw, device, runtime).ok_or_else(|| {
            format!(
                "no .onnx model file found in {} (looked for onnx/model.onnx, onnx/model_fp16.onnx, onnx/model_int8.onnx, ...)",
                raw.display()
            )
        })?
    } else {
        return Err("onnx embedding model: not a file or directory".to_string());
    };

    let mut roots = Vec::new();
    let mut push_root = |p: Option<&Path>| {
        if let Some(p) = p {
            let p = p.to_path_buf();
            if !roots.iter().any(|r| r == &p) {
                roots.push(p);
            }
        }
    };
    if let Some(parent) = model.parent() {
        push_root(Some(parent));
        push_root(parent.parent());
    }
    if meta.is_dir() {
        push_root(Some(&raw));
    }

    let find = |name: &str| -> Option<PathBuf> {
        roots.iter().map(|r| r.join(name)).find(|p| p.is_file())
    };
    let tokenizer = find("tokenizer.json").ok_or_else(|| {
        let looked: Vec<String> = roots
            .iter()
            .map(|r| r.join("tokenizer.json").display().to_string())
            .collect();
        format!(
            "tokenizer.json not found for ONNX model (looked in: {})",
            looked.join(", ")
        )
    })?;
    let config = find("config.json");
    let pooling = roots
        .iter()
        .map(|r| r.join("1_Pooling").join("config.json"))
        .find(|p| p.is_file());

    Ok(Paths {
        model,
        tokenizer,
        config,
        pooling,
    })
}

fn file_stamp(path: &Path) -> Result<FileStamp, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("onnx embedding model {}: {e}", path.display()))?;
    Ok(FileStamp {
        path: std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        stamp: stamp_of(&meta),
    })
}

fn model_stamps(paths: &Paths) -> Result<ModelStamps, String> {
    let model_meta =
        std::fs::metadata(&paths.model).map_err(|e| format!("onnx embedding model: {e}"))?;
    let config = paths.config.as_deref().map(file_stamp).transpose()?;
    let pooling = paths.pooling.as_deref().map(file_stamp).transpose()?;
    Ok(ModelStamps {
        model: stamp_of(&model_meta),
        tokenizer: file_stamp(&paths.tokenizer)?,
        config,
        pooling,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PoolingPlan {
    cls: bool,
    mean: bool,
    max: bool,
    mean_sqrt_len: bool,
    last_token: bool,
}

impl PoolingPlan {
    fn from_json(v: &Value) -> Result<PoolingPlan, String> {
        let flag = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
        if flag("pooling_mode_weightedmean_tokens") {
            return Err(
                "pooling_mode_weightedmean_tokens is not supported by LocalOnnx".to_string(),
            );
        }
        let plan = PoolingPlan {
            cls: flag("pooling_mode_cls_token"),
            mean: flag("pooling_mode_mean_tokens"),
            max: flag("pooling_mode_max_tokens"),
            mean_sqrt_len: flag("pooling_mode_mean_sqrt_len_tokens"),
            last_token: flag("pooling_mode_lasttoken"),
        };
        Ok(plan)
    }

    fn is_empty(self) -> bool {
        !(self.cls || self.mean || self.max || self.mean_sqrt_len || self.last_token)
    }

    fn mode_count(self) -> usize {
        [
            self.cls,
            self.mean,
            self.max,
            self.mean_sqrt_len,
            self.last_token,
        ]
        .into_iter()
        .filter(|b| *b)
        .count()
        .max(1)
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("onnx embedding config {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "onnx embedding config {} is invalid JSON: {e}",
            path.display()
        )
    })
}

fn config_dims(paths: &Paths) -> Result<Option<usize>, String> {
    let mut dims = None;
    if let Some(plan) = &paths.pooling {
        let value = read_json(plan)?;
        if let Some(d) = value
            .get("word_embedding_dimension")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
        {
            dims = Some(d);
        }
    }
    if let Some(config) = &paths.config {
        let value = read_json(config)?;
        if dims.is_none() {
            dims = value
                .get("hidden_size")
                .or_else(|| value.get("word_embedding_dimension"))
                .or_else(|| value.get("sentence_embedding_dimension"))
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());
        }
    }
    Ok(dims)
}

fn pooling_plan(paths: &Paths) -> Result<PoolingPlan, String> {
    if let Some(pooling) = &paths.pooling {
        return PoolingPlan::from_json(&read_json(pooling)?);
    }
    Ok(PoolingPlan {
        mean: true,
        ..Default::default()
    })
}

/// Cheap, metadata-only model check for the `/embedding` manager.
///
/// Full ONNX parsing/inference happens on first use ([`resolve`]); this reads
/// the small JSON files next to the model to report the expected dimension and
/// file size without loading the weights.
pub fn validate(
    raw_path: &str,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<ModelInfo, String> {
    let paths = resolve_paths(raw_path, device, runtime)?;
    let meta = std::fs::metadata(&paths.model).map_err(|e| format!("onnx embedding model: {e}"))?;
    let plan = pooling_plan(&paths)?;
    let dims = config_dims(&paths)?
        .map(|d| d * plan.mode_count())
        .unwrap_or(0);
    Ok(ModelInfo {
        dims,
        size: meta.len(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputSlot {
    InputIds,
    AttentionMask,
    TokenTypeIds,
}

fn input_slots_from_names(names: &[String]) -> Result<Vec<InputSlot>, String> {
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let parsed: Option<Vec<InputSlot>> = lower
        .iter()
        .map(|name| match name.as_str() {
            "input_ids" => Some(InputSlot::InputIds),
            "attention_mask" => Some(InputSlot::AttentionMask),
            "token_type_ids" => Some(InputSlot::TokenTypeIds),
            _ => None,
        })
        .collect();
    let slots = match parsed {
        Some(slots) => slots,
        None if lower.iter().all(|name| {
            !matches!(
                name.as_str(),
                "input_ids" | "attention_mask" | "token_type_ids"
            )
        }) =>
        {
            // Some traced exports rename every input to `input.1`, `input.2`, ...
            // Hugging Face exports use this standard order. Only use the
            // positional fallback when no known input name is present; mixed
            // known/unknown names would otherwise misbind semantics.
            match lower.len() {
                2 => vec![InputSlot::InputIds, InputSlot::AttentionMask],
                3 => vec![
                    InputSlot::InputIds,
                    InputSlot::AttentionMask,
                    InputSlot::TokenTypeIds,
                ],
                _ => {
                    return Err(format!(
                        "unsupported ONNX inputs ({:?}); expected input_ids, attention_mask, optional token_type_ids",
                        names
                    ))
                }
            }
        }
        None => {
            return Err(format!(
                "unsupported ONNX inputs ({:?}); expected input_ids, attention_mask, optional token_type_ids",
                names
            ))
        }
    };
    if !slots.contains(&InputSlot::InputIds) {
        return Err(format!(
            "ONNX model has no input_ids input (found {:?})",
            names
        ));
    }
    Ok(slots)
}

#[cfg(feature = "tract")]
fn choose_output(model: &InferenceModel) -> Result<usize, String> {
    let outlets = model
        .output_outlets()
        .map_err(|e| format!("onnx embedding model outputs: {e}"))?;
    if outlets.is_empty() {
        return Err("ONNX model has no outputs".to_string());
    }
    let preferred = [
        "sentence_embedding",
        "last_hidden_state",
        "token_embeddings",
    ];
    for name in preferred {
        if let Some((ix, _)) = outlets.iter().enumerate().find(|(_, o)| {
            model
                .outlet_label(**o)
                .is_some_and(|l| l.eq_ignore_ascii_case(name))
        }) {
            return Ok(ix);
        }
    }
    Ok(0)
}

#[cfg(feature = "onnx")]
fn choose_output_from_names(names: &[String]) -> Result<usize, String> {
    if names.is_empty() {
        return Err("ONNX model has no outputs".to_string());
    }
    let preferred = [
        "sentence_embedding",
        "last_hidden_state",
        "token_embeddings",
    ];
    for want in preferred {
        if let Some(ix) = names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(want))
        {
            return Ok(ix);
        }
    }
    Ok(0)
}

#[cfg(feature = "tract")]
fn cpu_executor() -> Option<Executor> {
    static EXECUTOR: OnceLock<Option<Executor>> = OnceLock::new();
    EXECUTOR
        .get_or_init(|| {
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .clamp(1, 8);
            (threads > 1).then(|| Executor::multithread_with_name(threads, "tarpi-onnx"))
        })
        .clone()
}

enum Backend {
    #[cfg(feature = "tract")]
    Tract(Arc<dyn Runnable>),
    #[cfg(feature = "onnx")]
    Ort(Mutex<ort::session::Session>),
}

struct LoadedModel {
    backend: Backend,
    tokenizer: Tokenizer,
    slots: Vec<(String, InputSlot)>,
    #[cfg_attr(not(feature = "onnx"), allow(dead_code))]
    output_index: usize,
    output_rank: usize,
    pooling: PoolingPlan,
}

#[cfg(feature = "onnx")]
fn ort_environment() -> Result<&'static ort::environment::Environment, String> {
    static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    match ENV.get_or_init(|| {
        build_ort_environment().map_err(|e| format!("onnx runtime environment: {e}"))
    }) {
        Ok(env) => Ok(env),
        Err(e) => Err(e.clone()),
    }
}

#[cfg(all(feature = "onnx", not(ort_dynamic)))]
fn build_ort_environment() -> Result<ort::environment::Environment, String> {
    ort::init()
        .with_name("tarpi-onnx")
        .build()
        .map_err(|e| e.to_string())
}

/// Shared-library name ort loads dynamically (`libonnxruntime.so`,
/// `onnxruntime.dll`, ...).
#[cfg(all(feature = "onnx", ort_dynamic))]
fn ort_dylib_name() -> String {
    format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )
}

/// Candidate ONNX Runtime libraries for dynamic builds, most specific first.
/// Termux does not put `$PREFIX/lib` on the loader path, so `dlopen` by bare
/// name fails even when `pkg install onnxruntime` succeeded; look where tarpi
/// and Termux keep the library before falling back to the system loader.
#[cfg(all(feature = "onnx", ort_dynamic))]
fn ort_dylib_candidates() -> Vec<PathBuf> {
    if let Some(raw) = std::env::var_os("ORT_DYLIB_PATH") {
        if !raw.is_empty() {
            return vec![PathBuf::from(raw)];
        }
    }
    let mut out = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    let name = ort_dylib_name();
    if let Some(prefix) = std::env::var_os("PREFIX") {
        if !prefix.is_empty() {
            let p = PathBuf::from(prefix).join("lib").join(&name);
            if p.is_file() {
                push(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin) = exe.parent() {
            if let Some(prefix) = bin.parent() {
                let p = prefix.join("lib").join(&name);
                if p.is_file() {
                    push(p);
                }
            }
            let p = bin.join(&name);
            if p.is_file() {
                push(p);
            }
        }
    }
    // Let the OS loader search its standard paths / LD_LIBRARY_PATH.
    push(PathBuf::from(name));
    out
}

/// libloading's Display hides the dynamic loader's message ("library
/// \"libpython3.14.so\" not found ...") behind just "dlopen failed"; surface
/// the source error when there is one.
#[cfg(all(feature = "onnx", ort_dynamic))]
fn describe_ort_load_error(e: &ort::LoadDynamicError) -> String {
    use std::error::Error as _;
    let mut msg = e.to_string();
    if let ort::LoadDynamicError::Dlopen { error, .. } = e {
        if let Some(source) = error.source() {
            let detail = source.to_string();
            if msg.ends_with("dlopen failed") {
                if let Some(rest) = detail.strip_prefix("dlopen failed") {
                    msg.push_str(rest);
                } else {
                    msg.push_str(": ");
                    msg.push_str(&detail);
                }
            } else {
                msg.push_str(": ");
                msg.push_str(&detail);
            }
        }
    }
    msg
}

#[cfg(all(feature = "onnx", ort_dynamic))]
fn build_ort_environment() -> Result<ort::environment::Environment, String> {
    let mut failures = Vec::new();
    for path in ort_dylib_candidates() {
        if path.is_absolute() && !path.is_file() {
            continue;
        }
        match ort::init_from(&path) {
            Ok(builder) => match builder.with_name("tarpi-onnx").build() {
                Ok(env) => return Ok(env),
                Err(e) => failures.push(format!("{}: {e}", path.display())),
            },
            Err(e) => failures.push(format!(
                "{}: {}",
                path.display(),
                describe_ort_load_error(&e)
            )),
        }
    }
    if failures.is_empty() {
        Err("ONNX Runtime library not found; install onnxruntime or set ORT_DYLIB_PATH".to_string())
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(all(feature = "tract", any(target_os = "android", test)))]
fn find_turnip_icd(prefix: &Path) -> Option<PathBuf> {
    let dir = prefix.join("share").join("vulkan").join("icd.d");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.to_ascii_lowercase().contains("freedreno"))
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

#[cfg(all(feature = "tract", any(target_os = "android", test)))]
fn is_system_loader(loader: &Path, system_lib_dir: &Path) -> bool {
    let system_loader = system_lib_dir.join("libvulkan.so");
    let system_loader = std::fs::canonicalize(&system_loader).unwrap_or(system_loader);
    loader == system_loader
        || ["/system", "/vendor", "/product", "/apex"]
            .iter()
            .any(|root| loader.starts_with(root))
}

/// Select the Freedreno/Turnip ICD only when Termux's own generic Vulkan
/// loader is in front of the Android system vendor loader.
#[cfg(all(feature = "tract", any(target_os = "android", test)))]
fn select_turnip_icd(prefix: &Path, system_lib_dir: &Path) -> Option<PathBuf> {
    let loader = prefix.join("lib").join("libvulkan.so");
    if !loader.is_file() {
        return None;
    }
    let loader = std::fs::canonicalize(&loader).unwrap_or(loader);
    if is_system_loader(&loader, system_lib_dir) {
        return None;
    }
    find_turnip_icd(prefix)
}

/// Termux's generic loader lives under `$PREFIX/lib`, which is not on tarpi's
/// linker path. Re-exec once at startup with that directory in
/// `LD_LIBRARY_PATH` so wgpu/ash can find `libvulkan.so` with its normal
/// Android loader lookup. Android's system vendor loader needs no re-exec.
#[cfg(all(feature = "tract", any(target_os = "android", test)))]
fn needs_termux_ld_reexec(
    prefix: &Path,
    system_lib_dir: &Path,
    ld_library_path: Option<&std::ffi::OsStr>,
) -> bool {
    let lib_dir = prefix.join("lib");
    let loader = lib_dir.join("libvulkan.so");
    if !loader.is_file() {
        return false;
    }
    let loader = std::fs::canonicalize(&loader).unwrap_or(loader);
    if is_system_loader(&loader, system_lib_dir) {
        return false;
    }
    !ld_library_path.is_some_and(|paths| std::env::split_paths(paths).any(|path| path == lib_dir))
}

#[cfg(all(feature = "tract", target_os = "android"))]
fn termux_prefix() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("PREFIX") {
        if !raw.is_empty() {
            return Some(PathBuf::from(raw));
        }
    }
    // A Termux binary lives in $PREFIX/bin/tarpi. Only infer a prefix from
    // that layout, never from an arbitrary install directory.
    let exe = std::env::current_exe().ok()?;
    let prefix = exe.parent()?.parent()?;
    prefix
        .to_string_lossy()
        .contains("com.termux")
        .then(|| prefix.to_path_buf())
}

#[cfg(all(feature = "tract", target_os = "android"))]
fn android_system_lib_dir() -> &'static Path {
    if cfg!(target_pointer_width = "64") {
        Path::new("/system/lib64")
    } else {
        Path::new("/system/lib")
    }
}

#[cfg(all(feature = "tract", target_os = "android"))]
pub(crate) fn ensure_android_vulkan_loader() {
    use std::os::unix::process::CommandExt;

    if std::env::var_os("TARPI_VULKAN_REEXEC").is_some() {
        return;
    }
    let Some(prefix) = termux_prefix() else {
        return;
    };
    let old = std::env::var_os("LD_LIBRARY_PATH");
    if !needs_termux_ld_reexec(&prefix, android_system_lib_dir(), old.as_deref()) {
        return;
    }
    let lib_dir = prefix.join("lib");
    let mut parts = vec![lib_dir];
    if let Some(old) = old.as_ref() {
        parts.extend(std::env::split_paths(old).filter(|path| !path.as_os_str().is_empty()));
    }
    let Ok(joined) = std::env::join_paths(parts) else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let _ = std::process::Command::new(exe)
        .args(args)
        .env("LD_LIBRARY_PATH", joined)
        .env("TARPI_VULKAN_REEXEC", "1")
        .exec();
}

#[cfg(feature = "tract")]
fn prepare_tract_gpu_environment() {
    #[cfg(target_os = "android")]
    {
        static PREPARED: OnceLock<()> = OnceLock::new();
        PREPARED.get_or_init(|| {
            let env_set =
                |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
            if env_set("VK_DRIVER_FILES") || env_set("VK_ICD_FILENAMES") {
                return;
            }
            let Some(prefix) = termux_prefix() else {
                return;
            };
            if let Some(icd) = select_turnip_icd(&prefix, android_system_lib_dir()) {
                std::env::set_var("VK_DRIVER_FILES", &icd);
                std::env::set_var("VK_ICD_FILENAMES", &icd);
            }
        });
    }
}

#[cfg(feature = "tract")]
fn tract_gpu_ready() -> Result<(), String> {
    prepare_tract_gpu_environment();
    tract_wgpu::try_wgpu_context().map(|_| ()).map_err(|e| {
        #[cfg(target_os = "android")]
        {
            format!(
                "{e} (Android/Termux needs a working Vulkan driver; for Adreno install \
                 `vulkan-loader-generic` and `mesa-vulkan-icd-freedreno`, otherwise install \
                 `vulkan-loader-android` if the vendor driver is missing, then check \
                 `vulkaninfo --summary`)"
            )
        }
        #[cfg(not(target_os = "android"))]
        {
            e.to_string()
        }
    })
}

#[cfg(feature = "onnx")]
fn load_ort(
    paths: &Paths,
    tokenizer: Tokenizer,
    pooling: PoolingPlan,
    device: OnnxDevice,
) -> Result<LoadedModel, String> {
    if device == OnnxDevice::Gpu && !cfg!(ort_webgpu) {
        return Err(
            "ONNX Runtime WebGPU is not available in this build/target; use Device CPU or Runtime Tract"
                .to_string(),
        );
    }
    let env = ort_environment()?;
    let mut builder =
        ort::session::Session::builder(env).map_err(|e| format!("onnx runtime session: {e}"))?;
    #[cfg(ort_webgpu)]
    if device == OnnxDevice::Gpu {
        builder = builder
            .with_execution_providers([ort::ep::WebGPU::default().build()])
            .map_err(|e| format!("onnx runtime WebGPU provider: {e}"))?;
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8);
    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("onnx runtime threads: {e}"))?;
    let session = builder
        .commit_from_file(&paths.model)
        .map_err(|e| format!("onnx runtime load {}: {e}", paths.model.display()))?;
    let raw_names: Vec<String> = session
        .inputs()
        .iter()
        .map(|i| i.name().to_string())
        .collect();
    let slots = input_slots_from_names(&raw_names)?;
    let slots: Vec<(String, InputSlot)> = raw_names.into_iter().zip(slots).collect();
    let out_names: Vec<String> = session
        .outputs()
        .iter()
        .map(|o| o.name().to_string())
        .collect();
    let output_index = choose_output_from_names(&out_names)?;
    Ok(LoadedModel {
        backend: Backend::Ort(Mutex::new(session)),
        tokenizer,
        slots,
        output_index,
        output_rank: 0,
        pooling,
    })
}

#[cfg(feature = "tract")]
fn load_tract(
    paths: &Paths,
    tokenizer: Tokenizer,
    pooling: PoolingPlan,
    device: OnnxDevice,
) -> Result<LoadedModel, String> {
    let source = tract_onnx::onnx()
        .model_for_path(&paths.model)
        .map_err(|e| format!("onnx embedding model: {e}"))?;
    let raw_names: Vec<String> = source
        .input_outlets()
        .map_err(|e| format!("onnx embedding model inputs: {e}"))?
        .iter()
        .map(|o| source.nodes[o.node].name.clone())
        .collect();
    let slots = input_slots_from_names(&raw_names)?;
    let slots: Vec<(String, InputSlot)> = raw_names.into_iter().zip(slots).collect();
    let output_ix = choose_output(&source)?;
    let output = source
        .output_outlets()
        .map_err(|e| format!("onnx embedding model outputs: {e}"))?[output_ix];
    let mut model = source;
    model
        .select_output_outlets(&[output])
        .map_err(|e| format!("onnx embedding model outputs: {e}"))?;

    let (runnable, rank): (Arc<dyn Runnable>, usize) = match device {
        OnnxDevice::Cpu => {
            let optimized = model
                .into_optimized()
                .map_err(|e| format!("onnx embedding model optimize: {e}"))?;
            let rank = optimized
                .output_fact(0)
                .map_err(|e| format!("onnx embedding output fact: {e}"))?
                .shape
                .rank();
            let options = RunOptions {
                executor: cpu_executor(),
                ..Default::default()
            };
            let plan = optimized
                .into_runnable_with_options(&options)
                .map_err(|e| format!("onnx embedding model plan: {e}"))?;
            (Arc::new(plan) as Arc<dyn Runnable>, rank)
        }
        OnnxDevice::Gpu => {
            tract_gpu_ready().map_err(|e| format!("onnx GPU unavailable: {e}"))?;
            let runtime = runtime_for_name("wgpu")
                .map_err(|e| format!("onnx GPU runtime: {e}"))?
                .ok_or_else(|| {
                    "onnx GPU runtime (wgpu) is not compiled into this build".to_string()
                })?;
            let typed = model
                .into_typed()
                .map_err(|e| format!("onnx embedding model typing: {e}"))?;
            let rank = typed
                .output_fact(0)
                .map_err(|e| format!("onnx embedding output fact: {e}"))?
                .shape
                .rank();
            let runnable = runtime
                .prepare_with_options(typed, &RunOptions::default())
                .map_err(|e| format!("onnx GPU model plan: {e}"))?;
            (Arc::from(runnable), rank)
        }
    };
    if rank != 2 && rank != 3 {
        return Err(format!(
            "unsupported ONNX output rank {rank} (expected 2 pooled [batch, dims] or 3 token states [batch, seq, dims])"
        ));
    }
    Ok(LoadedModel {
        backend: Backend::Tract(runnable),
        tokenizer,
        slots,
        output_index: 0,
        output_rank: rank,
        pooling,
    })
}

fn load_plan(
    paths: &Paths,
    tokenizer: Tokenizer,
    pooling: PoolingPlan,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<LoadedModel, String> {
    match runtime {
        OnnxRuntime::Tract => {
            #[cfg(feature = "tract")]
            {
                load_tract(paths, tokenizer, pooling, device)
            }
            #[cfg(not(feature = "tract"))]
            {
                let _ = (paths, tokenizer, pooling, device);
                Err(
                    "Tract runtime is not available in this build; rebuild with --features tract"
                        .to_string(),
                )
            }
        }
        OnnxRuntime::Ort => {
            #[cfg(feature = "onnx")]
            {
                load_ort(paths, tokenizer, pooling, device)
            }
            #[cfg(not(feature = "onnx"))]
            {
                let _ = (paths, tokenizer, pooling, device);
                Err(
                    "ONNX Runtime is not available in this build; rebuild with --features onnx"
                        .to_string(),
                )
            }
        }
    }
}

struct ModelHandleInner {
    loaded: LoadedModel,
    version: u64,
    canonical: PathBuf,
    stamps: ModelStamps,
}

/// A resolved local ONNX model. Cloning is cheap (Arc clone).
#[derive(Clone)]
pub struct ModelHandle {
    inner: Arc<ModelHandleInner>,
}

impl ModelHandle {
    pub fn version(&self) -> u64 {
        self.inner.version
    }

    pub fn canonical_path(&self) -> &Path {
        &self.inner.canonical
    }

    fn encode_with(&self, text: &str, opts: &EncodeOptions) -> Result<Vec<u32>, String> {
        let handle = self.inner.loaded.tokenizer.encode(text, opts);
        let encoded = handle
            .into_iter()
            .next()
            .ok_or_else(|| "onnx tokenizer returned no encoding".to_string())?
            .1
            .map_err(|e| format!("onnx tokenizer: {e}"))?;
        if encoded.len() > MAX_TOKENS {
            return Err(format!(
                "tokenizer produced {} tokens (limit {MAX_TOKENS})",
                encoded.len()
            ));
        }
        Ok(encoded.ids().to_vec())
    }

    fn pool(
        data: &[f32],
        shape: &[usize],
        mask: &[i64],
        plan: PoolingPlan,
    ) -> Result<Vec<f32>, String> {
        if shape.len() == 2 {
            let dims = shape[1];
            if data.len() != dims {
                return Err("onnx embedding output shape mismatch".to_string());
            }
            let mut v = data.to_vec();
            normalize(&mut v);
            if v.iter().any(|x| !x.is_finite()) {
                return Err(non_finite_error());
            }
            return Ok(v);
        }
        if shape.len() != 3 {
            return Err(format!("unsupported onnx output shape {shape:?}"));
        }
        let batch = shape[0];
        let seq = shape[1];
        let hidden = shape[2];
        let expected = seq
            .checked_mul(hidden)
            .ok_or_else(|| format!("unexpected onnx output shape {shape:?}"))?;
        if batch != 1 || data.len() != expected {
            return Err(format!("unexpected onnx output shape {shape:?}"));
        }
        let plan = if plan.is_empty() {
            PoolingPlan {
                mean: true,
                ..Default::default()
            }
        } else {
            plan
        };
        let active: Vec<usize> = (0..seq)
            .filter(|&t| mask.get(t).copied().unwrap_or(1) != 0)
            .collect();
        if active.is_empty() {
            return Err("onnx embedding input became empty after truncation".to_string());
        }
        let mut out = Vec::with_capacity(
            hidden
                .checked_mul(plan.mode_count())
                .ok_or_else(|| format!("unexpected onnx output shape {shape:?}"))?,
        );
        // SentenceTransformers concatenates active pooling modes in this
        // order: cls, max, mean, mean_sqrt_len, last_token.
        if plan.cls {
            out.extend_from_slice(&data[..hidden]);
        }
        if plan.max {
            let first = &data[active[0] * hidden..(active[0] + 1) * hidden];
            let mut max = first.to_vec();
            for &t in active.iter().skip(1) {
                let row = &data[t * hidden..(t + 1) * hidden];
                for (a, v) in max.iter_mut().zip(row) {
                    *a = a.max(*v);
                }
            }
            out.extend_from_slice(&max);
        }
        if plan.mean || plan.mean_sqrt_len {
            // Vector-major accumulation keeps each output row in cache instead
            // of striding through every token row for each hidden unit.
            let mut sum = vec![0.0f32; hidden];
            for &t in &active {
                let row = &data[t * hidden..(t + 1) * hidden];
                for (a, v) in sum.iter_mut().zip(row) {
                    *a += *v;
                }
            }
            if plan.mean {
                let n = active.len() as f32;
                out.extend(sum.iter().map(|v| *v / n));
            }
            if plan.mean_sqrt_len {
                let n = (active.len() as f32).sqrt();
                out.extend(sum.iter().map(|v| *v / n));
            }
        }
        if plan.last_token {
            let t = *active.last().unwrap();
            out.extend_from_slice(&data[t * hidden..(t + 1) * hidden]);
        }
        normalize(&mut out);
        if out.iter().any(|x| !x.is_finite()) {
            return Err(non_finite_error());
        }
        Ok(out)
    }

    fn collect_batch(
        &self,
        data: &[f32],
        shape: &[usize],
        batch: usize,
        seq: usize,
        mask_flat: &[i64],
        picked: &[usize],
    ) -> Result<Vec<Vec<f32>>, String> {
        let expected_rank = self.inner.loaded.output_rank;
        if expected_rank != 0
            && shape.len() != expected_rank
            && !(expected_rank == 3 && shape.len() == 2)
        {
            return Err(format!(
                "onnx output shape {shape:?} does not match expected rank {expected_rank}"
            ));
        }
        if shape.len() == 2 {
            let b = shape[0];
            let dims = shape[1];
            let expected = b
                .checked_mul(dims)
                .ok_or_else(|| format!("unexpected onnx output shape {shape:?}"))?;
            if b != batch || data.len() != expected {
                return Err(format!("unexpected onnx output shape {shape:?}"));
            }
            (0..batch)
                .map(|bi| {
                    Self::pool(
                        &data[bi * dims..(bi + 1) * dims],
                        &[1, dims],
                        &[],
                        self.inner.loaded.pooling,
                    )
                })
                .collect()
        } else if shape.len() == 3 {
            let b = shape[0];
            let out_seq = shape[1];
            let hidden = shape[2];
            let expected = b
                .checked_mul(out_seq)
                .and_then(|n| n.checked_mul(hidden))
                .ok_or_else(|| format!("unexpected onnx output shape {shape:?}"))?;
            if b != batch || out_seq != seq || data.len() != expected {
                return Err(format!("unexpected onnx output shape {shape:?}"));
            }
            (0..batch)
                .map(|bi| {
                    let off = bi * out_seq * hidden;
                    Self::pool(
                        &data[off..off + out_seq * hidden],
                        &[1, out_seq, hidden],
                        &mask_flat[bi * seq..(bi + 1) * seq],
                        self.inner.loaded.pooling,
                    )
                })
                .collect()
        } else {
            let _ = picked;
            Err(format!("unsupported onnx output shape {shape:?}"))
        }
    }

    fn max_batch_size(slots: &[(String, InputSlot)]) -> usize {
        // Without an attention_mask input, padded tokens cannot be masked out
        // of self-attention. Run such models one input at a time so a batch
        // never changes another input's embedding.
        if slots
            .iter()
            .any(|(_, slot)| *slot == InputSlot::AttentionMask)
        {
            MAX_BATCH_TEXTS
        } else {
            1
        }
    }

    pub fn embed_vecs(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let opts = EncodeOptions::default()
            .without_padding()
            .with_truncation(TruncationParams::new(MAX_TOKENS));
        let mut encoded = Vec::with_capacity(texts.len());
        for text in texts {
            encoded.push(self.encode_with(text, &opts)?);
        }
        if encoded.iter().any(|ids| ids.is_empty()) {
            return Err("onnx tokenizer produced an empty sequence".to_string());
        }

        // Group similarly sized inputs so padding waste stays small, while
        // preserving the caller's original order in the returned vector.
        let mut order: Vec<usize> = (0..encoded.len()).collect();
        order.sort_by_key(|&i| encoded[i].len());
        let mut out: Vec<Option<Vec<f32>>> = (0..encoded.len()).map(|_| None).collect();

        #[cfg(feature = "tract")]
        let mut tract_state = match &self.inner.loaded.backend {
            #[cfg(feature = "tract")]
            Backend::Tract(runnable) => {
                Some(runnable.spawn().map_err(|e| format!("onnx state: {e}"))?)
            }
            #[cfg(feature = "onnx")]
            Backend::Ort(_) => None,
        };
        #[cfg(feature = "onnx")]
        let mut ort_session = match &self.inner.loaded.backend {
            #[cfg(feature = "onnx")]
            Backend::Ort(session) => Some(session.lock().unwrap_or_else(|e| e.into_inner())),
            #[cfg(feature = "tract")]
            Backend::Tract(_) => None,
        };

        let max_batch = Self::max_batch_size(&self.inner.loaded.slots);
        let mut pos = 0usize;
        while pos < order.len() {
            let mut picked: Vec<usize> = Vec::with_capacity(max_batch);
            let mut max_len = 0usize;
            while pos < order.len() && picked.len() < max_batch {
                let idx = order[pos];
                let len = encoded[idx].len();
                let new_max = max_len.max(len);
                let new_count = picked.len() + 1;
                if !picked.is_empty() && new_max.saturating_mul(new_count) > MAX_BATCH_TOKENS {
                    break;
                }
                picked.push(idx);
                max_len = new_max;
                pos += 1;
            }
            let batch = picked.len();
            let seq = max_len;
            let mut ids_flat = vec![0i64; batch * seq];
            let mut mask_flat = vec![0i64; batch * seq];
            for (bi, &idx) in picked.iter().enumerate() {
                let ids = &encoded[idx];
                let off = bi * seq;
                for (k, &id) in ids.iter().enumerate() {
                    ids_flat[off + k] = id as i64;
                    mask_flat[off + k] = 1;
                }
            }
            let type_flat = vec![0i64; batch * seq];
            let vectors = match &self.inner.loaded.backend {
                #[cfg(feature = "tract")]
                Backend::Tract(_) => {
                    let state = tract_state
                        .as_mut()
                        .ok_or_else(|| "onnx state missing".to_string())?;
                    let mut tensors: TVec<Tensor> = tvec!();
                    for (_, slot) in &self.inner.loaded.slots {
                        let values = match slot {
                            InputSlot::InputIds => &ids_flat,
                            InputSlot::AttentionMask => &mask_flat,
                            InputSlot::TokenTypeIds => &type_flat,
                        };
                        let array =
                            tract_ndarray::Array2::from_shape_vec((batch, seq), values.clone())
                                .map_err(|e| format!("onnx input tensor: {e}"))?;
                        tensors.push(array.into());
                    }
                    let inputs: TVec<TValue> = tensors.into_iter().map(TValue::from).collect();
                    let outputs = state
                        .run(inputs)
                        .map_err(|e| format!("onnx inference: {e}"))?;
                    let output = outputs
                        .first()
                        .ok_or_else(|| "onnx inference returned no output".to_string())?;
                    let cast = output
                        .cast_to::<f32>()
                        .map_err(|e| format!("onnx output cast: {e}"))?;
                    let view = cast
                        .to_plain_array_view::<f32>()
                        .map_err(|e| format!("onnx output tensor: {e}"))?;
                    let shape: Vec<usize> = view.shape().to_vec();
                    let owned;
                    let data: &[f32] = match view.as_slice() {
                        Some(slice) => slice,
                        None => {
                            owned = view.iter().copied().collect::<Vec<f32>>();
                            &owned
                        }
                    };
                    self.collect_batch(data, &shape, batch, seq, &mask_flat, &picked)?
                }
                #[cfg(feature = "onnx")]
                Backend::Ort(_) => {
                    let session = ort_session
                        .as_mut()
                        .ok_or_else(|| "onnx runtime session missing".to_string())?;
                    let mut feed: Vec<(String, OrtTensor<i64>)> =
                        Vec::with_capacity(self.inner.loaded.slots.len());
                    for (name, slot) in &self.inner.loaded.slots {
                        let values = match slot {
                            InputSlot::InputIds => &ids_flat,
                            InputSlot::AttentionMask => &mask_flat,
                            InputSlot::TokenTypeIds => &type_flat,
                        };
                        let tensor =
                            OrtTensor::from_array((vec![batch as i64, seq as i64], values.clone()))
                                .map_err(|e| format!("onnx runtime input tensor: {e}"))?;
                        feed.push((name.clone(), tensor));
                    }
                    let outputs = session
                        .run(feed)
                        .map_err(|e| format!("onnx runtime inference: {e}"))?;
                    let output = &outputs[self.inner.loaded.output_index];
                    let (shape_ref, data) = output
                        .try_extract_tensor::<f32>()
                        .map_err(|e| format!("onnx runtime output tensor: {e}"))?;
                    let shape: Vec<usize> = shape_ref.to_ixdyn().slice().to_vec();
                    self.collect_batch(data, &shape, batch, seq, &mask_flat, &picked)?
                }
            };
            for (bi, &idx) in picked.iter().enumerate() {
                out[idx] = Some(vectors[bi].clone());
            }
        }
        out.into_iter()
            .enumerate()
            .map(|(i, v)| v.ok_or_else(|| format!("missing onnx embedding {i}")))
            .collect()
    }

    pub fn embed_arcs(&self, texts: &[&str]) -> Result<Vec<Arc<[f32]>>, String> {
        Ok(self
            .embed_vecs(texts)?
            .into_iter()
            .map(|v| Arc::from(v.into_boxed_slice()))
            .collect())
    }
}

fn non_finite_error() -> String {
    "onnx inference produced non-finite embeddings; if Device is GPU, this GPU/backend may not support the model's operators — switch Device to CPU".to_string()
}

fn normalize(v: &mut [f32]) {
    let max_abs = v.iter().fold(0.0f32, |acc, x| acc.max(x.abs()));
    if !max_abs.is_finite() || max_abs == 0.0 {
        return;
    }
    let scaled_norm = v
        .iter()
        .map(|x| {
            let y = *x / max_abs;
            y * y
        })
        .sum::<f32>()
        .sqrt();
    if scaled_norm > 0.0 && scaled_norm.is_finite() {
        for x in v {
            *x = (*x / max_abs) / scaled_norm;
        }
    }
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const MAX_MODELS: usize = 4;

fn cache() -> &'static Mutex<HashMap<(PathBuf, OnnxDevice, OnnxRuntime), CachedHandle>> {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, OnnxDevice, OnnxRuntime), CachedHandle>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

struct CachedHandle {
    handle: ModelHandle,
    checked_at: Instant,
}

fn cache_lock(
) -> std::sync::MutexGuard<'static, HashMap<(PathBuf, OnnxDevice, OnnxRuntime), CachedHandle>> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn hash_bytes(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    }
}

fn hash_stamp(h: &mut u64, stamp: &Stamp) {
    hash_bytes(h, &stamp.len.to_le_bytes());
    if let Some(m) = stamp.modified {
        if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
            hash_bytes(h, &d.as_nanos().to_le_bytes());
        }
    }
    #[cfg(unix)]
    {
        hash_bytes(h, &stamp.dev.to_le_bytes());
        hash_bytes(h, &stamp.ino.to_le_bytes());
    }
}

fn model_version(
    canonical: &Path,
    stamps: &ModelStamps,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    hash_bytes(&mut h, canonical.as_os_str().as_encoded_bytes());
    hash_bytes(&mut h, device.label().as_bytes());
    hash_bytes(&mut h, runtime.label().as_bytes());
    hash_stamp(&mut h, &stamps.model);
    hash_stamp(&mut h, &stamps.tokenizer.stamp);
    if let Some(config) = &stamps.config {
        hash_stamp(&mut h, &config.stamp);
    }
    if let Some(pooling) = &stamps.pooling {
        hash_stamp(&mut h, &pooling.stamp);
    }
    h
}

fn insert_handle(key: (PathBuf, OnnxDevice, OnnxRuntime), cached: CachedHandle) {
    let mut map = cache_lock();
    if !map.contains_key(&key) && map.len() >= MAX_MODELS {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, c)| c.checked_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, cached);
}

fn load_blocking(
    raw_path: &str,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<ModelHandle, String> {
    let paths = resolve_paths(raw_path, device, runtime)?;
    let stamps = model_stamps(&paths)?;
    let canonical = std::fs::canonicalize(&paths.model).unwrap_or_else(|_| paths.model.clone());
    let key = (canonical.clone(), device, runtime);
    {
        let mut map = cache_lock();
        if let Some(cached) = map.get(&key) {
            if cached.handle.inner.stamps == stamps {
                if cached.checked_at.elapsed() < REFRESH_INTERVAL {
                    return Ok(cached.handle.clone());
                }
                let handle = cached.handle.clone();
                map.insert(
                    key.clone(),
                    CachedHandle {
                        handle: handle.clone(),
                        checked_at: Instant::now(),
                    },
                );
                return Ok(handle);
            }
            map.remove(&key);
        }
    }
    let tokenizer = tokenizers::from_file(&paths.tokenizer).map_err(|e| {
        format!(
            "onnx embedding tokenizer {}: {e}",
            paths.tokenizer.display()
        )
    })?;
    let plan = pooling_plan(&paths)?;
    let loaded = match load_plan(&paths, tokenizer, plan, device, runtime) {
        Ok(loaded) => loaded,
        Err(e) => {
            cache_lock().remove(&key);
            return Err(e);
        }
    };
    let version = model_version(&canonical, &stamps, device, runtime);
    let handle = ModelHandle {
        inner: Arc::new(ModelHandleInner {
            loaded,
            version,
            canonical: canonical.clone(),
            stamps,
        }),
    };
    insert_handle(
        key,
        CachedHandle {
            handle: handle.clone(),
            checked_at: Instant::now(),
        },
    );
    Ok(handle)
}

/// Resolve a local ONNX model for async callers. Loading is moved to a
/// blocking worker; cache hits only stat the small metadata files.
pub async fn resolve(
    raw_path: &str,
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<ModelHandle, String> {
    let raw = raw_path.to_string();
    tokio::task::spawn_blocking(move || load_blocking(&raw, device, runtime))
        .await
        .map_err(|e| format!("onnx embedding task: {e}"))?
}

#[cfg(test)]
pub fn embed_texts(
    path: &str,
    texts: &[&str],
    device: OnnxDevice,
    runtime: OnnxRuntime,
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let handle = load_blocking(path, device, runtime)?;
    handle.embed_vecs(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_FILES: [(&str, &[u8]); 4] = [
        (
            "onnx/model.onnx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/onnx-tiny/onnx/model.onnx"
            )),
        ),
        (
            "tokenizer.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/onnx-tiny/tokenizer.json"
            )),
        ),
        (
            "config.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/onnx-tiny/config.json"
            )),
        ),
        (
            "1_Pooling/config.json",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/onnx-tiny/1_Pooling/config.json"
            )),
        ),
    ];

    fn write_fixture() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("tarpi-onnxembed-{}", uuid::Uuid::new_v4()));
        for (rel, bytes) in FIXTURE_FILES {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let model = dir.join("onnx/model.onnx");
        (dir, model)
    }

    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }

    fn test_runtime() -> OnnxRuntime {
        if cfg!(feature = "tract") {
            OnnxRuntime::Tract
        } else {
            OnnxRuntime::Ort
        }
    }

    #[cfg(feature = "tract")]
    #[test]
    fn turnip_icd_is_selected_for_a_termux_generic_loader() {
        let root = std::env::temp_dir().join(format!("tarpi-vk-{}", uuid::Uuid::new_v4()));
        let prefix = root.join("prefix");
        let system_lib = root.join("system/lib");
        std::fs::create_dir_all(prefix.join("lib")).unwrap();
        std::fs::create_dir_all(prefix.join("share/vulkan/icd.d")).unwrap();
        std::fs::create_dir_all(&system_lib).unwrap();
        std::fs::write(prefix.join("lib/libvulkan.so"), b"termux loader").unwrap();
        let icd = prefix.join("share/vulkan/icd.d/freedreno_icd.aarch64.json");
        std::fs::write(&icd, b"{}").unwrap();
        std::fs::write(system_lib.join("libvulkan.so"), b"system loader").unwrap();

        assert_eq!(select_turnip_icd(&prefix, &system_lib), Some(icd));
        assert!(needs_termux_ld_reexec(&prefix, &system_lib, None));
        let ld = std::env::join_paths([prefix.join("lib")]).unwrap();
        assert!(!needs_termux_ld_reexec(
            &prefix,
            &system_lib,
            Some(ld.as_os_str())
        ));

        // Without a Termux loader, leave the system vendor loader and its ICD
        // selection to Android.
        std::fs::remove_file(prefix.join("lib/libvulkan.so")).unwrap();
        assert_eq!(select_turnip_icd(&prefix, &system_lib), None);
        assert!(!needs_termux_ld_reexec(&prefix, &system_lib, None));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(all(feature = "tract", unix))]
    #[test]
    fn system_loader_symlink_skips_turnip_icd_and_reexec() {
        let root = std::env::temp_dir().join(format!("tarpi-vk-{}", uuid::Uuid::new_v4()));
        let prefix = root.join("prefix");
        let system_lib = root.join("system/lib");
        std::fs::create_dir_all(prefix.join("lib")).unwrap();
        std::fs::create_dir_all(prefix.join("share/vulkan/icd.d")).unwrap();
        std::fs::create_dir_all(&system_lib).unwrap();
        std::fs::write(system_lib.join("libvulkan.so"), b"system loader").unwrap();
        std::os::unix::fs::symlink(
            system_lib.join("libvulkan.so"),
            prefix.join("lib/libvulkan.so"),
        )
        .unwrap();
        std::fs::write(
            prefix.join("share/vulkan/icd.d/freedreno_icd.aarch64.json"),
            b"{}",
        )
        .unwrap();

        assert_eq!(select_turnip_icd(&prefix, &system_lib), None);
        assert!(!needs_termux_ld_reexec(&prefix, &system_lib, None));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn validate_reports_dims_and_size_without_loading_model() {
        let (dir, model) = write_fixture();
        let info = validate(dir.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap();
        assert_eq!(info.dims, 8);
        assert_eq!(info.size, std::fs::metadata(&model).unwrap().len());
        let file_info = validate(model.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap();
        assert_eq!(file_info, info);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn embeds_directory_and_file_paths_with_mean_pooling_and_normalization() {
        let (dir, model) = write_fixture();
        for path in [dir.to_str().unwrap(), model.to_str().unwrap()] {
            let vecs = embed_texts(
                path,
                &["dragon silver accordion", "dragon", "noodle"],
                OnnxDevice::Cpu,
                test_runtime(),
            )
            .unwrap();
            assert_eq!(vecs.len(), 3);
            assert_eq!(vecs[0].len(), 8);
            for v in &vecs {
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                assert!((norm - 1.0).abs() < 1e-4, "norm {norm}");
            }
            // Mean pooling over [CLS, dragon, silver, accordion, SEP]:
            // the three axes are equal after normalization.
            assert!((vecs[0][0] - vecs[0][1]).abs() < 1e-5);
            assert!((vecs[0][1] - vecs[0][2]).abs() < 1e-5);
            assert!(vecs[0][3].abs() < 1e-6);
            assert!(cosine(&vecs[0], &vecs[1]) > 0.5);
            assert!(cosine(&vecs[0], &vecs[2]).abs() < 1e-5);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_selects_fastest_model_per_device_and_parent_tokenizer() {
        let (dir, _model) = write_fixture();
        std::fs::copy(
            dir.join("onnx/model.onnx"),
            dir.join("onnx/model_int8.onnx"),
        )
        .unwrap();
        std::fs::copy(
            dir.join("onnx/model.onnx"),
            dir.join("onnx/model_fp16.onnx"),
        )
        .unwrap();
        // Tract CPU prefers full f32 weights, Tract GPU the smaller f16
        // weights; ORT CPU prefers int8, ORT GPU f16.
        let cpu_paths =
            resolve_paths(dir.to_str().unwrap(), OnnxDevice::Cpu, OnnxRuntime::Tract).unwrap();
        assert!(cpu_paths.model.ends_with("onnx/model.onnx"));
        let gpu_paths =
            resolve_paths(dir.to_str().unwrap(), OnnxDevice::Gpu, OnnxRuntime::Tract).unwrap();
        assert!(gpu_paths.model.ends_with("onnx/model_fp16.onnx"));
        let ort_cpu =
            resolve_paths(dir.to_str().unwrap(), OnnxDevice::Cpu, OnnxRuntime::Ort).unwrap();
        assert!(ort_cpu.model.ends_with("onnx/model_int8.onnx"));
        let ort_gpu =
            resolve_paths(dir.to_str().unwrap(), OnnxDevice::Gpu, OnnxRuntime::Ort).unwrap();
        assert!(ort_gpu.model.ends_with("onnx/model_fp16.onnx"));
        let info = validate(dir.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap();
        assert_eq!(info.dims, 8);
        #[cfg(feature = "tract")]
        {
            let handle =
                load_blocking(dir.to_str().unwrap(), OnnxDevice::Cpu, OnnxRuntime::Tract).unwrap();
            assert!(handle.canonical_path().ends_with("model.onnx"));
        }
        #[cfg(feature = "onnx")]
        {
            let handle =
                load_blocking(dir.to_str().unwrap(), OnnxDevice::Cpu, OnnxRuntime::Ort).unwrap();
            assert!(handle.canonical_path().ends_with("model_int8.onnx"));
        }
        // An explicit file path is always honored, including quantized ones.
        let explicit = load_blocking(
            dir.join("onnx/model_int8.onnx").to_str().unwrap(),
            OnnxDevice::Cpu,
            test_runtime(),
        )
        .unwrap();
        assert!(explicit.canonical_path().ends_with("model_int8.onnx"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn device_serializes_and_changes_cache_identity() {
        assert_eq!(OnnxDevice::default(), OnnxDevice::Cpu);
        let gpu: OnnxDevice = serde_json::from_str("\"gpu\"").unwrap();
        assert_eq!(gpu, OnnxDevice::Gpu);
        assert_eq!(serde_json::to_string(&gpu).unwrap(), "\"gpu\"");
        assert_eq!(OnnxDevice::Cpu.label(), "CPU");
        assert_eq!(OnnxDevice::Gpu.label(), "GPU");
        let expected_default = if cfg!(feature = "tract") || !cfg!(feature = "onnx") {
            OnnxRuntime::Tract
        } else {
            OnnxRuntime::Ort
        };
        assert_eq!(OnnxRuntime::default(), expected_default);
        let ort: OnnxRuntime = serde_json::from_str("\"ort\"").unwrap();
        assert_eq!(ort, OnnxRuntime::Ort);
        assert_eq!(serde_json::to_string(&ort).unwrap(), "\"ort\"");
        assert_eq!(OnnxRuntime::Tract.label(), "Tract");
        assert_eq!(OnnxRuntime::Ort.label(), "ONNX Runtime");
        assert_eq!(OnnxRuntime::Tract.supported(), cfg!(feature = "tract"));
        assert_eq!(OnnxRuntime::Ort.supported(), cfg!(feature = "onnx"));
    }

    #[test]
    fn cache_version_changes_when_pooling_config_changes() {
        let (dir, model) = write_fixture();
        let first =
            load_blocking(model.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap();
        let mut pooling = read_json(&dir.join("1_Pooling/config.json")).unwrap();
        pooling["pooling_mode_mean_tokens"] = Value::Bool(false);
        pooling["pooling_mode_cls_token"] = Value::Bool(true);
        std::fs::write(
            dir.join("1_Pooling/config.json"),
            serde_json::to_vec(&pooling).unwrap(),
        )
        .unwrap();
        let second =
            load_blocking(model.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap();
        assert_ne!(first.version(), second.version());
        let out = second.embed_vecs(&["dragon"]).unwrap();
        // CLS row is zero in the tiny fixture; a zero vector stays zero.
        assert!(out[0].iter().all(|v| v.abs() < 1e-6));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_files_report_clear_errors() {
        let err = validate(
            "/definitely/missing/onnx-model",
            OnnxDevice::Cpu,
            test_runtime(),
        )
        .unwrap_err();
        assert!(err.contains("onnx embedding model"), "{err}");

        let (dir, model) = write_fixture();
        std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
        let err = validate(model.to_str().unwrap(), OnnxDevice::Cpu, test_runtime()).unwrap_err();
        assert!(err.contains("tokenizer.json not found"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(all(feature = "onnx", not(ort_dynamic)))]
    #[test]
    fn ort_fixture_matches_tract_on_cpu_and_gpu_when_available() {
        let (dir, _model) = write_fixture();
        let path = dir.to_str().unwrap();
        let texts = ["dragon silver accordion", "dragon", "noodle"];
        let ort_cpu = embed_texts(path, &texts, OnnxDevice::Cpu, OnnxRuntime::Ort).unwrap();
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!(dot(&ort_cpu[0], &ort_cpu[1]) > 0.5);
        assert!(dot(&ort_cpu[0], &ort_cpu[2]).abs() < 1e-4);
        #[cfg(feature = "tract")]
        {
            let tract = embed_texts(path, &texts, OnnxDevice::Cpu, OnnxRuntime::Tract).unwrap();
            for (a, b) in tract.iter().zip(ort_cpu.iter()) {
                assert!(cosine(a, b) > 0.999, "ORT CPU cosine {}", cosine(a, b));
            }
        }
        #[cfg(feature = "tract")]
        if OnnxRuntime::Ort.gpu_supported() && tract_gpu_ready().is_ok() {
            let ort_gpu = embed_texts(path, &texts, OnnxDevice::Gpu, OnnxRuntime::Ort).unwrap();
            for (a, b) in ort_cpu.iter().zip(ort_gpu.iter()) {
                assert!(cosine(a, b) > 0.99, "ORT GPU cosine {}", cosine(a, b));
            }
        }
        #[cfg(not(feature = "tract"))]
        if OnnxRuntime::Ort.gpu_supported() {
            if let Ok(ort_gpu) = embed_texts(path, &texts, OnnxDevice::Gpu, OnnxRuntime::Ort) {
                for (a, b) in ort_cpu.iter().zip(ort_gpu.iter()) {
                    assert!(cosine(a, b) > 0.99, "ORT GPU cosine {}", cosine(a, b));
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "tract")]
    #[test]
    fn gpu_fixture_matches_cpu_when_a_gpu_is_available() {
        if tract_gpu_ready().is_err() {
            return;
        }
        let (dir, _model) = write_fixture();
        let path = dir.to_str().unwrap();
        let cpu = embed_texts(
            path,
            &["dragon silver accordion", "dragon", "noodle"],
            OnnxDevice::Cpu,
            OnnxRuntime::Tract,
        )
        .unwrap();
        let gpu = embed_texts(
            path,
            &["dragon silver accordion", "dragon", "noodle"],
            OnnxDevice::Gpu,
            OnnxRuntime::Tract,
        )
        .unwrap();
        assert_eq!(cpu.len(), gpu.len());
        for (a, b) in cpu.iter().zip(gpu.iter()) {
            assert_eq!(a.len(), b.len());
            assert!(cosine(a, b) > 0.99, "cosine {}", cosine(a, b));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Optional real-model smoke test for local verification:
    /// `TARPI_ONNX_TEST_MODEL=~/.../gte-base-en-v1.5 cargo test --release onnxembed::tests::real_model`
    #[test]
    fn real_model_env_smoke_if_configured() {
        let Ok(path) = std::env::var("TARPI_ONNX_TEST_MODEL") else {
            return;
        };
        let device = match std::env::var("TARPI_ONNX_TEST_DEVICE")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("gpu") => OnnxDevice::Gpu,
            _ => OnnxDevice::Cpu,
        };
        let runtime = match std::env::var("TARPI_ONNX_TEST_RUNTIME")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("ort") | Some("onnxruntime") | Some("onnx_runtime") => OnnxRuntime::Ort,
            _ => OnnxRuntime::Tract,
        };
        let info = validate(&path, device, runtime).expect("validate real ONNX model");
        assert!(info.dims > 0, "expected dimensions from metadata");
        let vecs = embed_texts(
            &path,
            &["dragon silver accordion", "dragon", "noodle rain"],
            device,
            runtime,
        )
        .expect("embed with real ONNX model");
        assert_eq!(vecs.len(), 3);
        assert_eq!(vecs[0].len(), info.dims);
        for v in &vecs {
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-3, "norm {norm}");
        }
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!(dot(&vecs[0], &vecs[1]) > dot(&vecs[0], &vecs[2]));
    }

    /// Manual benchmark (ignored by default):
    /// `TARPI_ONNX_BENCH_MODEL=~/.../gte-base-en-v1.5 cargo test --release --bin tarpi \
    ///   onnxembed::tests::benchmark_real_model_manual -- --ignored --nocapture`
    /// Set `TARPI_ONNX_BENCH_DEVICE=gpu` to benchmark GPU instead of CPU.
    #[test]
    #[ignore = "manual benchmark; set TARPI_ONNX_BENCH_MODEL"]
    fn benchmark_real_model_manual() {
        let Ok(path) = std::env::var("TARPI_ONNX_BENCH_MODEL") else {
            return;
        };
        let device = match std::env::var("TARPI_ONNX_BENCH_DEVICE")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("gpu") => OnnxDevice::Gpu,
            _ => OnnxDevice::Cpu,
        };
        let runtime = match std::env::var("TARPI_ONNX_BENCH_RUNTIME")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("ort") | Some("onnxruntime") | Some("onnx_runtime") => OnnxRuntime::Ort,
            _ => OnnxRuntime::Tract,
        };
        let t0 = Instant::now();
        let handle = load_blocking(&path, device, runtime).expect("load benchmark model");
        println!("device={:?} load={:?}", device, t0.elapsed());
        let short = "dragon".to_string();
        let medium = "The silver accordion dragon danced at dawn over the harbour while the noodle stall opened.".to_string();
        let long = "The silver accordion dragon danced at dawn over the harbour while the noodle stall opened and the rain fell on the cobblestones. ".repeat(8);
        let opts = EncodeOptions::default()
            .without_padding()
            .with_truncation(TruncationParams::new(MAX_TOKENS));
        for (label, text) in [("short", &short), ("medium", &medium), ("long", &long)] {
            let tokens = handle.encode_with(text, &opts).unwrap().len();
            let _ = handle.embed_vecs(&[text.as_str()]).unwrap();
            let reps = if label == "long" { 2 } else { 5 };
            let t1 = Instant::now();
            for _ in 0..reps {
                let _ = handle.embed_vecs(&[text.as_str()]).unwrap();
            }
            let single_ms = t1.elapsed().as_secs_f64() * 1000.0 / reps as f64;
            let batch: Vec<&str> = (0..8).map(|_| text.as_str()).collect();
            let _ = handle.embed_vecs(&batch).unwrap();
            let t2 = Instant::now();
            for _ in 0..reps {
                let _ = handle.embed_vecs(&batch).unwrap();
            }
            let batch_ms = t2.elapsed().as_secs_f64() * 1000.0 / reps as f64;
            println!(
                "{label:6} tokens={tokens:3} single={single_ms:8.2} ms  batch8={batch_ms:8.2} ms ({:.2} ms/text)",
                batch_ms / 8.0
            );
        }
    }

    #[test]
    fn non_finite_model_outputs_are_rejected() {
        let plan = PoolingPlan {
            cls: true,
            ..Default::default()
        };
        let err = ModelHandle::pool(&[f32::NAN, 0.0], &[1, 2], &[1], plan).unwrap_err();
        assert!(err.contains("non-finite"), "{err}");
        let err = ModelHandle::pool(&[f32::NAN, 1.0], &[1, 2], &[], plan).unwrap_err();
        assert!(err.contains("Device"), "{err}");
    }

    #[test]
    fn input_slots_preserve_known_order_and_reject_mixed_unknown_names() {
        let names = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert_eq!(
            input_slots_from_names(&names(&["attention_mask", "input_ids"])).unwrap(),
            vec![InputSlot::AttentionMask, InputSlot::InputIds]
        );
        assert_eq!(
            input_slots_from_names(&names(&["input.1", "input.2"])).unwrap(),
            vec![InputSlot::InputIds, InputSlot::AttentionMask]
        );
        assert!(input_slots_from_names(&names(&["input_ids", "position_ids"])).is_err());
        assert!(input_slots_from_names(&names(&["attention_mask", "extra"])).is_err());
    }

    #[test]
    fn batch_size_falls_back_to_one_without_attention_mask() {
        let slots = |names: &[InputSlot]| {
            names
                .iter()
                .map(|slot| (String::new(), *slot))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ModelHandle::max_batch_size(&slots(&[InputSlot::InputIds, InputSlot::AttentionMask])),
            MAX_BATCH_TEXTS
        );
        assert_eq!(
            ModelHandle::max_batch_size(&slots(&[InputSlot::InputIds])),
            1
        );
    }

    #[test]
    fn multi_mode_pooling_matches_sentence_transformers_concatenation_order() {
        let plan = PoolingPlan {
            cls: true,
            max: true,
            mean: true,
            mean_sqrt_len: true,
            last_token: true,
        };
        // shape [1, 2, 2]: token rows [1, 2] and [3, 4].
        let out = ModelHandle::pool(&[1.0, 2.0, 3.0, 4.0], &[1, 2, 2], &[1, 1], plan).unwrap();
        let sqrt2 = 2.0f32.sqrt();
        let mut expected = vec![
            1.0,
            2.0, // cls
            3.0,
            4.0, // max
            2.0,
            3.0, // mean
            4.0 / sqrt2,
            6.0 / sqrt2, // mean_sqrt_len = sum / sqrt(len)
            3.0,
            4.0, // last_token
        ];
        normalize(&mut expected);
        assert_eq!(out.len(), expected.len());
        for (got, want) in out.iter().zip(&expected) {
            assert!((got - want).abs() < 1e-5, "{got} != {want} in {out:?}");
        }
    }

    #[test]
    fn malformed_output_shapes_are_rejected_without_overflow() {
        let plan = PoolingPlan {
            mean: true,
            ..Default::default()
        };
        assert!(ModelHandle::pool(&[], &[1, usize::MAX, 2], &[1], plan).is_err());
        assert!(ModelHandle::pool(&[], &[1, usize::MAX], &[1], plan).is_err());
    }
}
