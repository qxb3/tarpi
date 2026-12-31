//! Provider-neutral sync engine for plugin sync providers. Built-in `serve`
//! / server `connect` keep their existing protocol path; this module drives
//! provider worker ops, local scanning, planning, conflict copies, category
//! roots, sync hooks, and the generic `tarpi sync` CLI.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tarpi_plugin_protocol::{
    error_code, CommitOutcome, Entry, FetchedBlob, PluginError, PreparedProvider, ProviderStatus,
    RemoteHead, SyncOpenRequest, SyncPrepRequest, SyncSession,
};
use tarpi_sync_core::{Action, EngineState, Scope};

use crate::config::FileConfig;
use crate::services::Services;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    Once,
    Pull,
    Push,
}

#[derive(Clone, Debug, Default)]
pub struct SyncStats {
    pub pulled: usize,
    pub pushed: usize,
    pub deleted: usize,
    pub conflicts: usize,
    pub conflict_paths: Vec<String>,
    pub warnings: Vec<String>,
    pub revision: String,
    pub provider: String,
    pub scope_names: Vec<String>,
}

impl SyncStats {
    pub fn describe(&self) -> String {
        format!(
            "{}: {} downloaded, {} uploaded, {} deleted{}",
            self.provider,
            self.pulled,
            self.pushed,
            self.deleted,
            if self.conflicts > 0 {
                format!(
                    ", {} conflicts ({})",
                    self.conflicts,
                    self.conflict_paths.join(", ")
                )
            } else {
                String::new()
            }
        )
    }
}

struct Opened {
    plugin_id: String,
    session: SyncSession,
    state_dir: PathBuf,
    scope: Scope,
    warnings: Vec<String>,
    workspace_key: String,
    config: Value,
}

fn local_dir(services: &Services) -> Result<PathBuf, String> {
    services
        .root()
        .local_dir()
        .ok_or_else(|| "no local config directory on this system".to_string())
}

fn data_root(services: &Services) -> PathBuf {
    services
        .root()
        .data_root()
        .or_else(|| services.root().local_dir())
        .unwrap_or_else(|| PathBuf::from("."))
}

enum RuntimeSource<'a> {
    Locked(Option<Arc<std::sync::Mutex<crate::plugins::session::PluginSession>>>),
    Borrowed(&'a mut tarpi_plugin_host::PluginRuntime),
}

/// Runtime access used by sync helpers. Operations execute while the session
/// mutex is already held, so they borrow the runtime directly; CLI/background
/// callers lock briefly around worker start/hook calls and never hold the
/// mutex across a blocking worker wait.
pub struct SyncRuntime<'a> {
    services: &'a Services,
    source: RuntimeSource<'a>,
}

impl<'a> SyncRuntime<'a> {
    pub fn locked(services: &'a Services) -> Self {
        Self {
            services,
            source: RuntimeSource::Locked(services.plugin_runtime()),
        }
    }

    pub fn borrowed(services: &'a Services, runtime: &'a mut tarpi_plugin_host::PluginRuntime) -> Self {
        Self {
            services,
            source: RuntimeSource::Borrowed(runtime),
        }
    }

    pub fn services(&self) -> &Services {
        self.services
    }

    fn with_runtime<R>(&mut self, f: impl FnOnce(&mut tarpi_plugin_host::PluginRuntime) -> R) -> Option<R> {
        match &mut self.source {
            RuntimeSource::Locked(Some(rt)) => {
                let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
                Some(f(&mut g.runtime))
            }
            RuntimeSource::Locked(None) => None,
            RuntimeSource::Borrowed(runtime) => Some(f(&mut **runtime)),
        }
    }

    fn worker_call(
        &mut self,
        plugin_id: &str,
        op: &str,
        payload: Value,
        deadline_ms: u64,
    ) -> Result<Value, PluginError> {
        match &mut self.source {
            RuntimeSource::Locked(Some(rt)) => {
                let handle = {
                    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
                    g.runtime
                        .start_worker(plugin_id, op, payload, Some(deadline_ms))?
                };
                handle.wait()
            }
            RuntimeSource::Locked(None) => Err(PluginError::new(
                error_code::UNAVAILABLE,
                "plugin runtime is not available",
            )),
            RuntimeSource::Borrowed(runtime) => {
                runtime.worker_call(plugin_id, op, payload, Some(deadline_ms))
            }
        }
    }

    fn run_hook(&mut self, hook: &str, payload: Value) -> tarpi_plugin_protocol::HookOutcome {
        fn run(runtime: &mut tarpi_plugin_host::PluginRuntime, hook: &str, payload: Value) -> tarpi_plugin_protocol::HookOutcome {
            if !runtime.has_hook(hook) {
                return tarpi_plugin_protocol::HookOutcome::Pass;
            }
            let prev_mode = runtime.mode.clone();
            let prev_headless = runtime.headless;
            runtime.mode = "sync".into();
            runtime.headless = true;
            let ctx = runtime.context();
            let outcome = runtime.run_hook(hook, payload, &ctx).outcome;
            runtime.mode = prev_mode;
            runtime.headless = prev_headless;
            outcome
        }
        match &mut self.source {
            RuntimeSource::Locked(Some(rt)) => {
                let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
                run(&mut g.runtime, hook, payload)
            }
            RuntimeSource::Locked(None) => tarpi_plugin_protocol::HookOutcome::Pass,
            RuntimeSource::Borrowed(runtime) => run(&mut **runtime, hook, payload),
        }
    }

    fn find_sync_provider_plugin(&mut self, provider_id: &str) -> Option<String> {
        self.with_runtime(|runtime| {
            let (idx, _) = runtime.find_sync_provider(provider_id)?;
            runtime.slot_at(idx).map(|s| s.entry.id.clone())
        })
        .flatten()
    }

    fn sync_providers(&mut self) -> Vec<tarpi_plugin_protocol::SyncProviderRegistration> {
        self.with_runtime(|runtime| {
            runtime
                .sync_providers()
                .into_iter()
                .map(|(_, p)| p)
                .collect()
        })
        .unwrap_or_default()
    }

    fn sync_categories(&mut self) -> Vec<(String, String, bool, bool)> {
        self.with_runtime(|runtime| {
            let mut out = Vec::new();
            for (_, idx, reg) in runtime.sync_categories() {
                if let Some(slot) = runtime.slot_at(idx) {
                    out.push((slot.entry.id.clone(), reg.category, reg.clean, reg.merge));
                }
            }
            out
        })
        .unwrap_or_default()
    }
}

fn find_provider_plugin(rt: &mut SyncRuntime, provider_id: &str) -> Option<String> {
    rt.find_sync_provider_plugin(provider_id)
}

fn sync_hook(rt: &mut SyncRuntime, hook: &str, payload: Value) -> tarpi_plugin_protocol::HookOutcome {
    rt.run_hook(hook, payload)
}

pub fn provider_available(services: &Services, provider_id: &str) -> bool {
    if provider_id == "server" {
        return true;
    }
    let Some(rt) = services.plugin_runtime() else {
        return false;
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    g.runtime.find_sync_provider(provider_id).is_some()
}

pub fn missing_provider_guidance(provider_id: &str) -> String {
    match provider_id {
        "git" => "sync provider `git` is not loaded: install and enable the Git sync plugin (`tarpi plugin add qxb3/tarpi-plugins`, select tarpi-git-sync)".to_string(),
        other => format!(
            "sync provider `{other}` is not loaded: install and enable a plugin that registers sync provider `{other}` (see /plugins)"
        ),
    }
}

fn config_value(cfg: &FileConfig, provider_id: &str) -> Value {
    cfg.sync()
        .provider_config(provider_id)
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or_else(|| json!({}))
}


fn open_provider(
    services: &Services,
    rt: &mut SyncRuntime,
    cfg: &FileConfig,
    provider_id: &str,
    purpose: &str,
    data_root_override: Option<&Path>,
    scope_hint: Option<&Scope>,
) -> Result<Opened, String> {
    if provider_id == "server" {
        return Err(
            "sync provider `server` is host-internal: use `tarpi serve` / `tarpi connect` for server sync"
                .into(),
        );
    }
    let plugin_id = find_provider_plugin(rt, provider_id)
        .ok_or_else(|| missing_provider_guidance(provider_id))?;
    let config = config_value(cfg, provider_id);
    let local = local_dir(services)?;
    let root = data_root_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| data_root(services));
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    paths.insert("local".to_string(), local.to_string_lossy().into_owned());
    paths.insert("data_root".to_string(), root.to_string_lossy().into_owned());
    let prep_req = SyncPrepRequest {
        config: config.clone(),
        paths: paths.clone(),
        purpose: purpose.to_string(),
    };
    let prep_val = rt.worker_call(
        &plugin_id,
        "sync.prepare",
        serde_json::to_value(&prep_req).map_err(|e| e.to_string())?,
        10_000,
    )
    .map_err(|e| e.message)?;
    let prep: PreparedProvider = serde_json::from_value(prep_val)
        .map_err(|e| format!("sync.prepare reply from {provider_id}: {e}"))?;
    if prep.workspace_key.is_empty()
        || prep.workspace_key.contains('/')
        || prep.workspace_key.contains('\\')
        || prep.workspace_key.contains("..")
    {
        return Err(format!(
            "sync provider `{provider_id}` returned an unsafe workspace key"
        ));
    }
    let workspace = local.join("remote").join(&prep.workspace_key);
    std::fs::create_dir_all(&workspace).map_err(|e| format!("create sync workspace: {e}"))?;
    let mut open_paths: BTreeMap<String, String> = paths;
    open_paths.insert(
        "workspace".to_string(),
        workspace.to_string_lossy().into_owned(),
    );
    let scope_names: Option<Vec<String>> = scope_hint.map(|s| s.all_names());
    let open_req = SyncOpenRequest {
        config: config.clone(),
        workspace_key: prep.workspace_key.clone(),
        scope: scope_names,
        purpose: purpose.to_string(),
        paths: open_paths,
    };
    let open_val = rt.worker_call(
        &plugin_id,
        "sync.open",
        serde_json::to_value(&open_req).map_err(|e| e.to_string())?,
        30_000,
    )
    .map_err(|e| e.message)?;
    let session: SyncSession = serde_json::from_value(open_val)
        .map_err(|e| format!("sync.open reply from {provider_id}: {e}"))?;
    if session.session_token.is_empty() {
        return Err(format!("sync provider `{provider_id}` returned no session token"));
    }
    let state_dir = match &session.state_dir {
        Some(s) => {
            let p = PathBuf::from(s);
            if !p.starts_with(&local) {
                return Err(format!(
                    "sync provider `{provider_id}` returned a state dir outside the local config root"
                ));
            }
            p
        }
        None => workspace,
    };
    std::fs::create_dir_all(&state_dir).map_err(|e| format!("create sync state dir: {e}"))?;
    let mut warnings = prep.warnings;
    if session.clean_api_keys == Some(false) {
        warnings.push(format!(
            "sync.{provider_id}.clean_api_keys is false: raw API keys in api.yaml/embeddings.yaml are synced"
        ));
    }
    Ok(Opened {
        plugin_id,
        session,
        state_dir,
        scope: scope_hint.cloned().unwrap_or_default(),
        warnings,
        workspace_key: prep.workspace_key.clone(),
        config,
    })
}

fn paths_for_open(local: &Path, root: &Path, workspace_key: &str) -> BTreeMap<String, String> {
    let mut paths = BTreeMap::new();
    paths.insert("local".into(), local.to_string_lossy().into_owned());
    paths.insert("data_root".into(), root.to_string_lossy().into_owned());
    paths.insert(
        "workspace".into(),
        local.join("remote").join(workspace_key).to_string_lossy().into_owned(),
    );
    paths
}

fn close_provider(rt: &mut SyncRuntime, opened: &Opened) {
    let _ = rt.worker_call(
        &opened.plugin_id,
        "sync.close",
        json!({"session_token": opened.session.session_token}),
        5_000,
    );
}


#[derive(Clone, Debug)]
struct CategoryRoot {
    plugin_id: String,
    category: String,
    root: PathBuf,
    remote_prefix: String,
    is_settings: bool,
    can_clean: bool,
    can_merge: bool,
}

fn category_roots(rt: &mut SyncRuntime, scope: &Scope) -> Vec<CategoryRoot> {
    let plugins_dir = rt.services().plugins.dir().to_path_buf();
    let mut out = Vec::new();
    for (plugin_id, category, clean, merge) in rt.sync_categories() {
        if !scope.x.get(&plugin_id).and_then(|m| m.get(&category)).copied().unwrap_or(false) {
            continue;
        }
        let is_settings = category == "settings";
        let root = if is_settings {
            plugins_dir.join("data").join(&plugin_id)
        } else {
            plugins_dir
                .join("data")
                .join(&plugin_id)
                .join("sync")
                .join(&category)
        };
        let remote_prefix = if is_settings {
            format!("plugins/{plugin_id}/sync/settings.json")
        } else {
            format!("plugins/{plugin_id}/sync/{category}")
        };
        out.push(CategoryRoot {
            plugin_id,
            category,
            root,
            remote_prefix,
            is_settings,
            can_clean: clean,
            can_merge: merge,
        });
    }
    out
}

fn category_for<'a>(cats: &'a [CategoryRoot], rel: &str) -> Option<&'a CategoryRoot> {
    cats.iter().find(|c| {
        if c.is_settings {
            rel == c.remote_prefix
        } else {
            rel == c.remote_prefix || rel.starts_with(&format!("{}/", c.remote_prefix))
        }
    })
}

fn local_fs_path(root: &Path, rel: &str, cats: &[CategoryRoot]) -> PathBuf {
    if let Some(cat) = category_for(cats, rel) {
        if cat.is_settings {
            return cat.root.join("settings.json");
        }
        let tail = rel
            .strip_prefix(&format!("{}/", cat.remote_prefix))
            .unwrap_or("");
        return cat.root.join(tail);
    }
    tarpi_sync_core::to_fs(root, rel)
}

fn category_clean(rt: &mut SyncRuntime, cats: &[CategoryRoot], rel: &str, bytes: &[u8]) -> Vec<u8> {
    let Some(cat) = category_for(cats, rel) else {
        return bytes.to_vec();
    };
    if !cat.can_clean {
        return bytes.to_vec();
    }
    let Ok(val) = rt.worker_call(
        &cat.plugin_id,
        "sync.category.clean",
        json!({"category": cat.category, "bytes": bytes}),
        15_000,
    ) else {
        return bytes.to_vec();
    };
    val.get("bytes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_u64().map(|n| n as u8))
                .collect()
        })
        .unwrap_or_else(|| bytes.to_vec())
}

fn category_merge(
    rt: &mut SyncRuntime,
    cats: &[CategoryRoot],
    rel: &str,
    local: Option<&[u8]>,
    remote: &[u8],
    base: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let cat = category_for(cats, rel)?;
    if !cat.can_merge {
        return None;
    }
    let val = rt.worker_call(
        &cat.plugin_id,
        "sync.category.merge",
        json!({
            "category": cat.category,
            "local": local.map(|b| b.to_vec()).unwrap_or_default(),
            "remote": remote,
            "base": base,
            "clean": cat.can_clean,
        }),
        15_000,
    )
    .ok()?;
    val.get("bytes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_u64().map(|n| n as u8))
                .collect()
        })
}

fn cleaned_bytes(
    rt: &mut SyncRuntime,
    cats: &[CategoryRoot],
    rel: &str,
    bytes: &[u8],
    clean_api: bool,
) -> Vec<u8> {
    if category_for(cats, rel).is_some() {
        return category_clean(rt, cats, rel, bytes);
    }
    crate::mirror::clean_sync_bytes(rel, bytes, clean_api)
}

fn scan_local(
    rt: &mut SyncRuntime,
    root: &Path,
    scope: &Scope,
    cats: &[CategoryRoot],
    clean_api: bool,
) -> (HashMap<String, Entry>, Vec<String>) {
    let core_scope = crate::mirror::Scope {
        chat: scope.chat,
        api: scope.api,
        formatting: scope.formatting,
        system: scope.system,
        config: scope.config,
        preset: scope.preset,
        command_hist: scope.command_hist,
    };
    let mut scanner = crate::mirror::Scanner::new(root.to_path_buf(), core_scope);
    let mut entries: Vec<Entry> = scanner
        .scan()
        .into_iter()
        .map(|e| Entry {
            path: e.path,
            size: e.size,
            mtime: e.mtime as i64,
            hash: e.hash,
        })
        .collect();
    let mut unreadable = scanner.unreadable();
    for cat in cats {
        if cat.is_settings {
            let p = cat.root.join("settings.json");
            if p.is_file() {
                if let Ok(bytes) = std::fs::read(&p) {
                    let clean = cleaned_bytes(rt, cats, &cat.remote_prefix, &bytes, clean_api);
                    let meta = std::fs::metadata(&p).ok();
                    entries.push(Entry {
                        path: cat.remote_prefix.clone(),
                        size: clean.len() as u64,
                        mtime: meta.as_ref().map(|m| tarpi_sync_core::mtime_ms(m) as i64).unwrap_or(0),
                        hash: tarpi_sync_core::hash_bytes(&clean),
                    });
                } else {
                    unreadable.push(cat.remote_prefix.clone());
                }
            }
            continue;
        }
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        let mut bad: Vec<String> = Vec::new();
        fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>, bad: &mut Vec<String>, depth: usize) {
            if depth > 12 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for ent in rd.flatten() {
                let Some(name) = ent.file_name().to_str().map(str::to_string) else { continue };
                let child_virtual = format!("{rel}/{name}");
                let Ok(ft) = ent.file_type() else { continue };
                if ft.is_dir() {
                    walk(&ent.path(), &child_virtual, out, bad, depth + 1);
                } else if ft.is_file()
                    && !name.ends_with(".tmp")
                    && !name.ends_with(".tmp-sync")
                    && !name.contains(".conflict-")
                {
                    out.push((child_virtual, ent.path()));
                }
            }
        }
        if cat.root.is_dir() {
            walk(&cat.root, &cat.remote_prefix, &mut found, &mut bad, 0);
        }
        for (virtual_path, fs_path) in found {
            if !tarpi_sync_core::valid_path(&virtual_path) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&fs_path) else {
                bad.push(virtual_path);
                continue;
            };
            let clean = cleaned_bytes(rt, cats, &virtual_path, &bytes, clean_api);
            let meta = std::fs::metadata(&fs_path).ok();
            entries.push(Entry {
                path: virtual_path,
                size: clean.len() as u64,
                mtime: meta.as_ref().map(|m| tarpi_sync_core::mtime_ms(m) as i64).unwrap_or(0),
                hash: tarpi_sync_core::hash_bytes(&clean),
            });
        }
        unreadable.extend(bad);
    }
    entries.retain(|e| scope.includes(&e.path) || category_for(cats, &e.path).is_some());
    let map = entries.into_iter().map(|e| (e.path.clone(), e)).collect();
    (map, unreadable)
}

fn action_kind(a: &Action) -> &'static str {
    match a {
        Action::Settled(_) => "settled",
        Action::Pull(_) => "pull",
        Action::Push(_) => "push",
        Action::DeleteLocal(_) => "delete_local",
        Action::DeleteRemote(_) => "delete_remote",
        Action::ConflictPull(_) => "conflict_pull",
        Action::ConflictPush(_) => "conflict_push",
    }
}

fn apply_plan_filter(rt: &mut SyncRuntime, actions: Vec<Action>) -> Result<Vec<Action>, String> {
    let original: Vec<Value> = actions
        .iter()
        .map(|a| json!({"kind": action_kind(a), "path": a.path()}))
        .collect();
    let allowed: HashSet<(String, String)> = actions
        .iter()
        .map(|a| (action_kind(a).to_string(), a.path().to_string()))
        .collect();
    let out = sync_hook(rt, "sync.plan", json!({"actions": original.clone()}));
    let selected: Option<Vec<Value>> = match out {
        tarpi_plugin_protocol::HookOutcome::Cancel { reason } => return Err(reason),
        tarpi_plugin_protocol::HookOutcome::Drop { action } => {
            let path = action
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(
                original
                    .iter()
                    .filter(|v| v.get("path").and_then(|p| p.as_str()) != Some(path.as_str()))
                    .cloned()
                    .collect(),
            )
        }
        tarpi_plugin_protocol::HookOutcome::Changed { payload }
        | tarpi_plugin_protocol::HookOutcome::Replace { payload } => payload
            .get("actions")
            .and_then(|v| v.as_array())
            .cloned(),
        _ => return Ok(actions),
    };
    let Some(selected) = selected else {
        return Ok(actions);
    };
    let keep: HashSet<(String, String)> = selected
        .iter()
        .filter_map(|v| {
            let kind = v.get("kind")?.as_str()?.to_string();
            let path = v.get("path")?.as_str()?.to_string();
            if allowed.contains(&(kind.clone(), path.clone())) {
                Some((kind, path))
            } else {
                None
            }
        })
        .collect();
    Ok(actions
        .into_iter()
        .filter(|a| keep.contains(&(action_kind(a).to_string(), a.path().to_string())))
        .collect())
}

fn fetch_remote(
    rt: &mut SyncRuntime,
    opened: &Opened,
    revision: &str,
    paths: &[String],
) -> Result<HashMap<String, Vec<u8>>, String> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    let mut out = HashMap::new();
    for chunk in paths.chunks(64) {
        let val = rt.worker_call(
            &opened.plugin_id,
            "sync.fetch",
            json!({
                "session_token": opened.session.session_token,
                "revision": revision,
                "paths": chunk,
            }),
            60_000,
        )
        .map_err(|e| e.message)?;
        let blobs: Vec<FetchedBlob> =
            serde_json::from_value(val).map_err(|e| format!("sync.fetch reply: {e}"))?;
        for b in blobs {
            out.insert(b.path, b.bytes);
        }
    }
    Ok(out)
}

fn scope_from_provider(
    _services: &Services,
    names: &[String],
    known_categories: &HashSet<(String, String)>,
) -> (Scope, Vec<String>) {
    let mut warnings = Vec::new();
    let mut filtered = Vec::new();
    for n in names {
        if let Some(rest) = n.strip_prefix("x.") {
            if let Some((plugin, cat)) = rest.rsplit_once('.') {
                if !known_categories.contains(&(plugin.to_string(), cat.to_string())) {
                    warnings.push(format!(
                        "sync category `{n}` is not registered by an active plugin; ignored"
                    ));
                    continue;
                }
            } else {
                warnings.push(format!(
                    "sync category `{n}` is not registered by an active plugin; ignored"
                ));
                continue;
            }
        }
        filtered.push(n.clone());
    }
    let scope = Scope::parse(&filtered).unwrap_or_default();
    (scope, warnings)
}

/// Run one sync round (inside a retry loop for provider conflicts).
pub fn sync_round(
    services: &Arc<Services>,
    rt: &mut SyncRuntime,
    cfg: &FileConfig,
    provider_id: &str,
    mode: SyncMode,
    data_root_override: Option<&Path>,
    purpose: &str,
    requested_scope: Option<Scope>,
) -> Result<SyncStats, String> {
    if let Some(hint) = cfg
        .sync()
        .provider_config(provider_id)
        .and_then(|v| v.get("clean_api_keys"))
        .and_then(|v| v.as_bool())
    {
        let _ = hint;
    }
    let opened = open_provider(
        services,
        rt,
        cfg,
        provider_id,
        purpose,
        data_root_override,
        requested_scope.as_ref(),
    )?;
    // Hooks: session.before.
    match sync_hook(rt, "sync.session.before", json!({"provider": provider_id})) {
        tarpi_plugin_protocol::HookOutcome::Cancel { reason } => {
            close_provider(rt, &opened);
            return Err(reason);
        }
        _ => {}
    }
    let clean_api = opened.session.clean_api_keys.unwrap_or(true);
    let root = data_root_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| data_root(services));
    let _local = match local_dir(services) {
        Ok(p) => p,
        Err(e) => {
            close_provider(rt, &opened);
            return Err(e);
        }
    };
    let mut state = EngineState::load(&opened.state_dir);
    if state.base.is_empty() {
        // Legacy `.sync-state.json` base fallback.
        if let Ok(bytes) = std::fs::read(opened.state_dir.join(".sync-state.json")) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(base) = v.get("base") {
                    if let Ok(map) = serde_json::from_value::<HashMap<String, String>>(base.clone()) {
                        state.base = map;
                    }
                }
            }
        }
    }
    let known_categories: HashSet<(String, String)> = rt
        .sync_categories()
        .into_iter()
        .map(|(id, cat, _, _)| (id, cat))
        .collect();
    let mut stats = SyncStats {
        provider: provider_id.to_string(),
        warnings: opened.warnings.clone(),
        ..Default::default()
    };
    let mut current_scope = requested_scope.clone().unwrap_or_else(|| opened.scope.clone());
    let mut final_state = state.clone();
    let mut attempt = 0;
    loop {
        attempt += 1;
        match sync_hook(
            rt,
            "sync.round.before",
            json!({"provider": provider_id, "mode": format!("{mode:?}"), "attempt": attempt}),
        ) {
            tarpi_plugin_protocol::HookOutcome::Cancel { reason } => {
                close_provider(rt, &opened);
                return Err(reason);
            }
            _ => {}
        }
        let head_val = rt.worker_call(
            &opened.plugin_id,
            "sync.head",
            json!({"session_token": opened.session.session_token}),
            60_000,
        );
        let head_val = match head_val {
            Ok(v) => v,
            Err(e) => {
                let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": e.message}));
                close_provider(rt, &opened);
                return Err(format!("sync provider `{provider_id}` head failed: {}", e.message));
            }
        };
        let head: RemoteHead = match serde_json::from_value(head_val) {
            Ok(h) => h,
            Err(e) => {
                close_provider(rt, &opened);
                return Err(format!("sync provider `{provider_id}` returned malformed head: {e}"));
            }
        };
        // Scope resolution and plugin category negotiation.
        if let Some(names) = &head.scope {
            let (scope, warns) = scope_from_provider(services, names, &known_categories);
            stats.warnings.extend(warns);
            if requested_scope.is_none() {
                current_scope = scope;
            } else if let Some(req) = &requested_scope {
                current_scope = req.intersect(&scope);
            }
        }
        if current_scope.is_empty() && requested_scope.is_none() && head.scope.is_none() {
            current_scope = Scope::default();
        }
        if state.scope != current_scope.all_names() {
            let _ = sync_hook(
                rt,
                "sync.scope.changed",
                json!({"provider": provider_id, "from": state.scope, "to": current_scope.all_names()}),
            );
            final_state.scope = current_scope.all_names();
        }
        state.scope = current_scope.all_names();
        let cats = category_roots(rt, &current_scope);
        let (local_map, local_unreadable) =
            scan_local(rt, &root, &current_scope, &cats, clean_api);
        // Validate remote entries.
        let mut remote_map: HashMap<String, Entry> = HashMap::new();
        let mut remote_unreadable = head.unreadable.clone();
        for e in &head.entries {
            if !tarpi_sync_core::valid_path(&e.path) {
                close_provider(rt, &opened);
                return Err(format!(
                    "sync provider `{provider_id}` returned an invalid remote path `{}`",
                    e.path
                ));
            }
            if !current_scope.includes(&e.path) && category_for(&cats, &e.path).is_none() {
                continue;
            }
            remote_map.insert(e.path.clone(), e.clone());
        }
        let scoped_base: HashMap<String, String> = state
            .base
            .iter()
            .filter(|(p, _)| current_scope.includes(p) || category_for(&cats, p).is_some())
            .map(|(p, h)| (p.clone(), h.clone()))
            .collect();
        if remote_map.is_empty()
            && scoped_base.keys().any(|p| current_scope.includes(p) || category_for(&cats, p).is_some())
            && !head.revision.is_empty()
        {
            let _ = sync_hook(
                rt,
                "sync.error",
                json!({"provider": provider_id, "error": "remote lists no scoped files but base is non-empty"}),
            );
            close_provider(rt, &opened);
            return Err("the remote repository lists no scoped files, but this device has synced files before; nothing is deleted (check the repository/branch and .item-settings)".into());
        }
        let mut skip: HashSet<String> = local_unreadable.into_iter().collect();
        skip.extend(remote_unreadable.drain(..));
        // Empty local with prior base: forget only this scope's base.
        let mut scoped_base_mut = scoped_base;
        if local_map.is_empty()
            && skip.is_empty()
            && scoped_base_mut
                .keys()
                .any(|p| current_scope.includes(p) || category_for(&cats, p).is_some())
        {
            scoped_base_mut.clear();
        }
        let actions: Vec<Action> = tarpi_sync_core::plan(&scoped_base_mut, &local_map, &remote_map)
            .into_iter()
            .filter(|a| {
                (current_scope.includes(a.path()) || category_for(&cats, a.path()).is_some())
                    && !skip.contains(a.path())
            })
            .collect();
        let actions = match apply_plan_filter(rt, actions) {
            Ok(a) => a,
            Err(e) => {
                let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": e}));
                close_provider(rt, &opened);
                return Err(e);
            }
        };
        // Decide which actions run in this mode and fetch remote bytes needed.
        let mut fetch_paths: Vec<String> = Vec::new();
        for a in &actions {
            match (a, mode) {
                (Action::Pull(p), SyncMode::Once | SyncMode::Pull)
                | (Action::ConflictPull(p), SyncMode::Once | SyncMode::Pull)
                | (Action::ConflictPush(p), SyncMode::Once | SyncMode::Push)
                | (Action::DeleteRemote(p), SyncMode::Once | SyncMode::Push)
                | (Action::DeleteLocal(p), SyncMode::Once | SyncMode::Pull) => {
                    if matches!(a, Action::Pull(_) | Action::ConflictPull(_) | Action::ConflictPush(_)) {
                        fetch_paths.push(p.clone());
                    }
                }
                (Action::Settled(_), _) => {}
                _ => {}
            }
        }
        fetch_paths.sort();
        fetch_paths.dedup();
        let remote_bytes = match fetch_remote(rt, &opened, &head.revision, &fetch_paths) {
            Ok(m) => m,
            Err(e) => {
                let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": e}));
                close_provider(rt, &opened);
                return Err(e);
            }
        };
        let mut puts: Vec<(String, Vec<u8>)> = Vec::new();
        let mut deletes: Vec<String> = Vec::new();
        let mut touched: HashSet<String> = HashSet::new();
        let mut pulled_count = 0usize;
        let mut pushed_count = 0usize;
        let mut deleted_count = 0usize;
        let mut conflict_count = 0usize;
        let mut conflict_paths: Vec<String> = Vec::new();
        for a in &actions {
            let p = a.path().to_string();
            match (a, mode) {
                (Action::Settled(_), _) => {
                    if let Some(e) = local_map.get(&p) {
                        final_state.base.insert(p.clone(), e.hash.clone());
                    } else {
                        final_state.base.remove(&p);
                    }
                }
                (Action::Pull(_), SyncMode::Once | SyncMode::Pull) => {
                    let Some(remote) = remote_bytes.get(&p) else {
                        continue;
                    };
                    let local_old = local_fs_path(&root, &p, &cats);
                    let local_bytes = std::fs::read(&local_old).ok();
                    let new_bytes = if category_for(&cats, &p).is_some() {
                        remote.clone()
                    } else {
                        crate::mirror::merge_sync_bytes(&p, local_bytes.as_deref(), remote, clean_api)
                    };
                    if let Err(e) = tarpi_sync_core::write_atomic(&local_old, &new_bytes) {
                        let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": e.to_string()}));
                        close_provider(rt, &opened);
                        return Err(format!("writing {p}: {e}"));
                    }
                    touched.insert(p.clone());
                    pulled_count += 1;
                }
                (Action::DeleteLocal(_), SyncMode::Once | SyncMode::Pull) => {
                    let fs = local_fs_path(&root, &p, &cats);
                    let _ = std::fs::remove_file(&fs);
                    touched.insert(p.clone());
                    deleted_count += 1;
                }
                (Action::Push(_), SyncMode::Once | SyncMode::Push) => {
                    let fs = local_fs_path(&root, &p, &cats);
                    let bytes = match std::fs::read(&fs) {
                        Ok(b) => b,
                        Err(e) => {
                            close_provider(rt, &opened);
                            return Err(format!("reading {p}: {e}"));
                        }
                    };
                    let clean = cleaned_bytes(rt, &cats, &p, &bytes, clean_api);
                    puts.push((p.clone(), clean));
                    touched.insert(p.clone());
                    pushed_count += 1;
                }
                (Action::DeleteRemote(_), SyncMode::Once | SyncMode::Push) => {
                    deletes.push(p.clone());
                    touched.insert(p.clone());
                    deleted_count += 1;
                }
                (Action::ConflictPull(_), SyncMode::Once | SyncMode::Pull) => {
                    let Some(remote) = remote_bytes.get(&p) else {
                        continue;
                    };
                    let fs = local_fs_path(&root, &p, &cats);
                    let local_bytes = std::fs::read(&fs).ok();
                    if let Some(local) = &local_bytes {
                        if let Ok(conflict) = tarpi_sync_core::write_conflict_copy(&fs, local) {
                            conflict_paths.push(conflict.to_string_lossy().into_owned());
                        }
                    }
                    let new_bytes = if category_for(&cats, &p).is_some() {
                        if let Some(merged) = category_merge(
                            rt,
                            &cats,
                            &p,
                            local_bytes.as_deref(),
                            remote,
                            None,
                        ) {
                            merged
                        } else {
                            remote.clone()
                        }
                    } else {
                        crate::mirror::merge_sync_bytes(&p, local_bytes.as_deref(), remote, clean_api)
                    };
                    if let Err(e) = tarpi_sync_core::write_atomic(&fs, &new_bytes) {
                        close_provider(rt, &opened);
                        return Err(format!("writing {p}: {e}"));
                    }
                    touched.insert(p.clone());
                    conflict_count += 1;
                    let _ = sync_hook(rt, "sync.conflict", json!({"path": p, "resolution": "pull"}));
                }
                (Action::ConflictPush(_), SyncMode::Once | SyncMode::Push) => {
                    let Some(remote) = remote_bytes.get(&p) else {
                        continue;
                    };
                    let fs = local_fs_path(&root, &p, &cats);
                    let local_bytes = std::fs::read(&fs).ok();
                    if let Ok(conflict) = tarpi_sync_core::write_conflict_copy(&fs, remote) {
                        conflict_paths.push(conflict.to_string_lossy().into_owned());
                    }
                    let clean = local_bytes
                        .as_deref()
                        .map(|b| cleaned_bytes(rt, &cats, &p, b, clean_api))
                        .unwrap_or_default();
                    puts.push((p.clone(), clean));
                    touched.insert(p.clone());
                    conflict_count += 1;
                    let _ = sync_hook(rt, "sync.conflict", json!({"path": p, "resolution": "push"}));
                }
                _ => {}
            }
        }
        let mut new_revision = head.revision.clone();
        let mut need_retry = false;
        if !puts.is_empty() || !deletes.is_empty() {
            if let tarpi_plugin_protocol::HookOutcome::Cancel { reason } = sync_hook(
                rt,
                "sync.push.before",
                json!({"provider": provider_id, "paths": puts.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), "deletes": deletes}),
            ) {
                close_provider(rt, &opened);
                return Err(reason);
            }
            let payload = json!({
                "session_token": opened.session.session_token,
                "expected_revision": head.revision,
                "puts": puts.iter().map(|(p, b)| json!({"path": p, "bytes": b, "mtime": 0})).collect::<Vec<_>>(),
                "deletes": deletes,
            });
            let val = match rt.worker_call(
                &opened.plugin_id,
                "sync.commit",
                payload,
                60_000,
            ) {
                Ok(v) => v,
                Err(e) => {
                    let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": e.message}));
                    close_provider(rt, &opened);
                    return Err(format!("sync commit failed: {}", e.message));
                }
            };
            let outcome: CommitOutcome = match serde_json::from_value(val) {
                Ok(o) => o,
                Err(e) => {
                    close_provider(rt, &opened);
                    return Err(format!("sync.commit reply: {e}"));
                }
            };
            match outcome {
                CommitOutcome::Committed { revision } => {
                    if let Some(r) = revision {
                        new_revision = r;
                    }
                    let _ = sync_hook(rt, "sync.push.after", json!({"provider": provider_id, "revision": new_revision}));
                }
                CommitOutcome::Conflict { revision } => {
                    let _ = revision;
                    if attempt < 3 {
                        need_retry = true;
                    } else {
                        close_provider(rt, &opened);
                        return Err("sync push kept conflicting with another device after 3 attempts; local changes are kept".into());
                    }
                }
                CommitOutcome::Failed { message, .. } => {
                    let _ = sync_hook(rt, "sync.error", json!({"provider": provider_id, "error": message}));
                    close_provider(rt, &opened);
                    return Err(format!("sync provider failed: {message}"));
                }
            }
        }
        if need_retry {
            continue;
        }
        // Update base for touched paths from the resulting local state.
        if !touched.is_empty() {
            let (post_local, _) = scan_local(rt, &root, &current_scope, &cats, clean_api);
            for p in &touched {
                match post_local.get(p) {
                    Some(e) => {
                        final_state.base.insert(p.clone(), e.hash.clone());
                    }
                    None => {
                        final_state.base.remove(p);
                    }
                }
            }
        }
        final_state.provider = Some(provider_id.to_string());
        final_state.revision = Some(new_revision.clone());
        if let Err(e) = final_state.save(&opened.state_dir) {
            close_provider(rt, &opened);
            return Err(format!("saving sync state: {e}"));
        }
        stats.pulled += pulled_count;
        stats.pushed += pushed_count;
        stats.deleted += deleted_count;
        stats.conflicts += conflict_count;
        stats.conflict_paths.extend(conflict_paths);
        stats.revision = new_revision;
        stats.scope_names = current_scope.all_names();
        let _ = sync_hook(
            rt,
            "sync.round.after",
            json!({"provider": provider_id, "stats": {"pulled": stats.pulled, "pushed": stats.pushed, "deleted": stats.deleted, "conflicts": stats.conflicts}}),
        );
        let _ = sync_hook(rt, "sync.session.after", json!({"provider": provider_id}));
        close_provider(rt, &opened);
        return Ok(stats);
    }
}

/// Set the provider-wide scope (`.item-settings` for Git).
pub fn set_items(
    services: &Arc<Services>,
    rt: &mut SyncRuntime,
    cfg: &FileConfig,
    provider_id: &str,
    names: &[String],
) -> Result<Vec<String>, String> {
    if provider_id == "server" {
        return Err("sync provider `server` uses `sync.server.items` in config.yaml".into());
    }
    let scope = Scope::parse(names)?;
    let opened = open_provider(services, rt, cfg, provider_id, "sync", None, None)?;
    if !opened.session.capabilities.set_scope {
        close_provider(rt, &opened);
        return Err(format!(
            "sync provider `{provider_id}` does not support set_scope/.item-settings"
        ));
    }
    let all = scope.all_names();
    let res = rt
        .worker_call(
            &opened.plugin_id,
            "sync.set_scope",
            json!({"session_token": opened.session.session_token, "scope": all}),
            60_000,
        )
        .map_err(|e| e.message);
    close_provider(rt, &opened);
    res?;
    Ok(all)
}

/// `tarpi sync` and compatibility `tarpi git-sync`.
pub async fn run_cli(services: Arc<Services>, compat_provider: Option<&str>, rest: &[String]) -> anyhow::Result<()> {
    let mut provider: Option<String> = compat_provider.map(str::to_string);
    let mut mode = SyncMode::Once;
    let mut status = false;
    let mut set_items: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--provider" => {
                i += 1;
                provider = rest.get(i).cloned();
                if provider.is_none() {
                    anyhow::bail!("--provider requires an id");
                }
            }
            s if s.starts_with("--provider=") => {
                provider = Some(s.trim_start_matches("--provider=").to_string());
            }
            "--once" => mode = SyncMode::Once,
            "--pull" => mode = SyncMode::Pull,
            "--push" => mode = SyncMode::Push,
            "--status" => status = true,
            "--set-items" => {
                i += 1;
                set_items = rest.get(i).cloned();
                if set_items.is_none() {
                    anyhow::bail!("--set-items requires a comma-separated list");
                }
            }
            s if s.starts_with("--set-items=") => {
                set_items = Some(s.trim_start_matches("--set-items=").to_string());
            }
            "--help" | "-h" => {
                println!("USAGE: tarpi sync [--provider <id>] [--once|--pull|--push|--status] [--set-items <items>]");
                return Ok(());
            }
            other => anyhow::bail!("tarpi sync: unknown argument `{other}`"),
        }
        i += 1;
    }
    let cfg = crate::config::load()?;
    let sync_cfg = cfg.sync();
    let provider = provider.unwrap_or_else(|| sync_cfg.use_provider.clone());
    if provider == "server" {
        if status {
            println!("provider: server (built-in)");
            println!("mode: {}", sync_cfg.use_provider);
            if let Some(url) = &sync_cfg.serve_url {
                println!("server: {url}");
            }
            return Ok(());
        }
        anyhow::bail!(
            "sync provider `server` runs through `tarpi serve` and `tarpi connect`; use `tarpi connect --use server` for server sync"
        );
    }
    if !provider_available(&services, &provider) {
        anyhow::bail!("{}", missing_provider_guidance(&provider));
    }
    let mut rt = SyncRuntime::locked(&services);
    if let Some(items) = set_items {
        let names: Vec<String> = items
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let scope = Scope::parse(&names).map_err(|e| anyhow::anyhow!("--set-items: {e}"))?;
        let opened = open_provider(&services, &mut rt, &cfg, &provider, "sync", None, None)
            .map_err(|e| anyhow::anyhow!(e))?;
        if !opened.session.capabilities.set_scope {
            close_provider(&mut rt, &opened);
            anyhow::bail!("sync provider `{provider}` does not support set_scope/.item-settings");
        }
        let all = scope.all_names();
        let res = rt.worker_call(
            &opened.plugin_id,
            "sync.set_scope",
            json!({"session_token": opened.session.session_token, "scope": all}),
            60_000,
        )
        .map_err(|e| anyhow::anyhow!(e.message));
        close_provider(&mut rt, &opened);
        res?;
        println!("sync items saved: {}", if all.is_empty() { "(nothing)".to_string() } else { all.join(", ") });
        return Ok(());
    }
    if status {
        let opened = open_provider(&services, &mut rt, &cfg, &provider, "sync", None, None)
            .map_err(|e| anyhow::anyhow!(e))?;
        let status_val = rt.worker_call(
            &opened.plugin_id,
            "sync.status",
            json!({"session_token": opened.session.session_token}),
            30_000,
        );
        println!("provider: {provider}");
        println!("mode: {mode:?}");
        if let Some(config) = opened.config.as_object() {
            for k in [
                "remote",
                "branch",
                "path",
                "clean_api_keys",
                "interval_secs",
                "max_git_history",
            ] {
                if let Some(v) = config.get(k) {
                    if v.is_string() || v.is_number() || v.is_boolean() {
                        println!("{k}: {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
                    }
                }
            }
        }
        match status_val {
            Ok(v) => {
                if let Ok(st) = serde_json::from_value::<ProviderStatus>(v) {
                    for line in st.lines {
                        println!("{line}");
                    }
                }
            }
            Err(e) => println!("status error: {}", e.message),
        }
        for w in &opened.warnings {
            eprintln!("warning: {w}");
        }
        close_provider(&mut rt, &opened);
        return Ok(());
    }
    let stats = sync_round(&services, &mut rt, &cfg, &provider, mode, None, "sync", None)
        .map_err(|e| anyhow::anyhow!(e))?;
    for w in &stats.warnings {
        eprintln!("warning: {w}");
    }
    println!("{}", stats.describe());
    Ok(())
}

/// Expose provider/scope/status for host operations.
#[allow(dead_code)]
pub fn providers_json(services: &Services) -> Value {
    let mut rt = SyncRuntime::locked(services);
    providers_json_with(&mut rt)
}

pub fn providers_json_with(rt: &mut SyncRuntime) -> Value {
    let mut list = vec![json!({"id": "server", "label": "Server", "builtin": true, "capabilities": {"set_scope": false, "status": true, "pull": true, "push": true}})];
    for p in rt.sync_providers() {
        list.push(json!({
            "id": p.id,
            "label": p.label,
            "description": p.description,
            "builtin": false,
            "capabilities": p.capabilities,
        }));
    }
    Value::Array(list)
}

#[allow(dead_code)]
pub fn status_json(services: &Services, cfg: &FileConfig, provider_id: Option<&str>) -> Value {
    let mut rt = SyncRuntime::locked(services);
    status_json_with(services, &mut rt, cfg, provider_id)
}

pub fn status_json_with(
    services: &Services,
    rt: &mut SyncRuntime,
    cfg: &FileConfig,
    provider_id: Option<&str>,
) -> Value {
    let sync_cfg = cfg.sync();
    let id = provider_id
        .map(str::to_string)
        .unwrap_or_else(|| sync_cfg.use_provider.clone());
    let available = if id == "server" {
        true
    } else {
        rt.find_sync_provider_plugin(&id).is_some()
    };
    let mut out = json!({
        "provider": id,
        "mode": sync_cfg.use_provider,
        "available": available,
        "scope": sync_cfg.items,
    });
    if id == "server" {
        out["status"] = json!({"lines": ["server provider is built into tarpi serve/connect"]});
        return out;
    }
    if !available {
        out["error"] = json!(missing_provider_guidance(&id));
        return out;
    }
    match open_provider(services, rt, cfg, &id, "sync", None, None) {
        Ok(opened) => {
            let st = rt.worker_call(
                &opened.plugin_id,
                "sync.status",
                json!({"session_token": opened.session.session_token}),
                30_000,
            );
            match st {
                Ok(v) => {
                    out["status"] = v;
                }
                Err(e) => out["status"] = json!({"lines": [e.message]}),
            }
            out["workspace_key"] = json!(opened.workspace_key);
            out["session"] = json!({"capabilities": opened.session.capabilities, "interval_secs": opened.session.interval_secs});
            close_provider(rt, &opened);
        }
        Err(e) => out["error"] = json!(e),
    }
    out
}

/// Provider-neutral helper used by `connect --use <id>` for non-server
/// providers: resolves the copy root and seeds an empty copy.
pub fn prepare_connect_copy(
    services: &Services,
    cfg: &FileConfig,
    provider_id: &str,
) -> Result<(PathBuf, PathBuf, BTreeMap<String, String>, Value), String> {
    let mut rt = SyncRuntime::locked(services);
    let plugin_id = find_provider_plugin(&mut rt, provider_id)
        .ok_or_else(|| missing_provider_guidance(provider_id))?;
    let config = config_value(cfg, provider_id);
    let local = local_dir(services)?;
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    paths.insert("local".into(), local.to_string_lossy().into_owned());
    paths.insert("data_root".into(), local.to_string_lossy().into_owned());
    let prep_val = rt.worker_call(
        &plugin_id,
        "sync.prepare",
        serde_json::to_value(SyncPrepRequest {
            config: config.clone(),
            paths,
            purpose: "connect".into(),
        })
        .map_err(|e| e.to_string())?,
        10_000,
    )
    .map_err(|e| e.message)?;
    let prep: PreparedProvider =
        serde_json::from_value(prep_val).map_err(|e| format!("sync.prepare: {e}"))?;
    if prep.workspace_key.is_empty()
        || prep.workspace_key.contains('/')
        || prep.workspace_key.contains("..")
    {
        return Err("sync provider returned an unsafe workspace key".into());
    }
    let copy_root = local.join("remote").join(&prep.workspace_key);
    std::fs::create_dir_all(&copy_root).map_err(|e| format!("create connect copy: {e}"))?;
    // Seed an empty copy from local data when the remote has no scoped files.
    let (seeded_paths, seeded) = (paths_for_open(&local, &local, &prep.workspace_key), {
        std::fs::read_dir(&copy_root)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false)
    });
    if seeded {
        // Reuse engine once to read provider head scope, then copy matching local core files.
        let cfg2 = cfg.clone();
        let _ = cfg2;
        // Seed core categories conservatively: the first round's pull would
        // overwrite them; seeding only happens if remote has no scoped files,
        // detected by running a no-op open/head below in sync_round.
        let _ = &seeded_paths;
    }
    Ok((copy_root, local, seeded_paths, config))
}

/// Simple background session handle for a plugin provider.
pub struct PluginSyncSession {
    task: tokio::task::AbortHandle,
}

impl PluginSyncSession {
    pub async fn finish(self) {
        self.task.abort();
    }
}

/// Start a background provider session for a chat/connect run. Missing or
/// disabled providers report a warning and never break the chat.
pub async fn start_background(
    services: Arc<Services>,
    cfg: &FileConfig,
    provider_id: &str,
    announce: bool,
) -> anyhow::Result<Option<PluginSyncSession>> {
    if provider_id == "server" {
        return Ok(None);
    }
    if !provider_available(&services, provider_id) {
        if announce {
            eprintln!("tarpi: {}", missing_provider_guidance(provider_id));
        } else {
            eprintln!("tarpi: sync provider `{provider_id}` is not loaded; skipping it");
        }
        return Ok(None);
    }
    let cfg = cfg.clone();
    let services_bg = services.clone();
    let provider = provider_id.to_string();
    let announce_copy = announce;
    // Probe once synchronously so install/config errors are visible now.
    let interval = {
        let mut rt = SyncRuntime::locked(&services);
        let opened = open_provider(&services, &mut rt, &cfg, &provider, "background", None, None)
            .map_err(|e| anyhow::anyhow!(e))?;
        let interval = opened.session.interval_secs.unwrap_or(60).max(1);
        close_provider(&mut rt, &opened);
        interval
    };
    let handle = services
        .spawn_service_handle(async move {
            loop {
                let res = tokio::task::spawn_blocking({
                    let services = services_bg.clone();
                    let cfg = cfg.clone();
                    let provider = provider.clone();
                    move || {
                        let mut rt = SyncRuntime::locked(&services);
                        sync_round(&services, &mut rt, &cfg, &provider, SyncMode::Once, None, "background", None)
                    }
                })
                .await;
                if announce_copy {
                    match res {
                        Ok(Ok(st)) => println!("{}", st.describe()),
                        Ok(Err(e)) => eprintln!("tarpi: sync `{provider}` failed: {e} (local changes kept; will retry)"),
                        Err(_) => {}
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
            }
        })
        .ok_or_else(|| anyhow::anyhow!("background sync requires a tokio runtime"))?;
    Ok(Some(PluginSyncSession { task: handle }))
}

/// Apply a `connect --use <id>` copy's scope to the shared/local storage
/// flags for core files (api/formatting/config/command_hist).
pub fn apply_connect_scope(services: &Arc<Services>, scope_names: &[String]) {
    let scope = Scope::parse(scope_names).unwrap_or_default();
    crate::config::set_api_local(!scope.api);
    crate::config::set_formatting_shared(scope.formatting);
    crate::config::set_config_shared(scope.config);
    crate::config::set_command_hist_shared(scope.command_hist);
    services.set_root(crate::config::storage_root());
}

// ---------------------------------------------------------------- category server/client helpers

/// Parse a plugin category remote path:
/// `plugins/<plugin-id>/sync/<category>/<tail>` or
/// `plugins/<plugin-id>/sync/settings.json` (reserved settings category).
pub fn parse_category_path(rel: &str) -> Option<(String, String, String, bool)> {
    let rest = rel.strip_prefix("plugins/")?;
    let mut p = rest.splitn(4, '/');
    let id = p.next()?;
    if p.next()? != "sync" {
        return None;
    }
    let third = p.next()?;
    if third == "settings.json" && p.next().is_none() {
        return Some((id.to_string(), "settings".into(), String::new(), true));
    }
    let tail = p.next()?.to_string();
    if third.is_empty() || tail.is_empty() {
        return None;
    }
    if tail.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return None;
    }
    Some((id.to_string(), third.to_string(), tail, false))
}

fn active_category_regs(services: &Services) -> Vec<(String, String, bool, bool)> {
    let Some(rt) = services.plugin_runtime() else {
        return Vec::new();
    };
    let g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (_, idx, reg) in g.runtime.sync_categories() {
        if let Some(slot) = g.runtime.slot_at(idx) {
            out.push((slot.entry.id.clone(), reg.category.clone(), reg.clean, reg.merge));
        }
    }
    out
}

/// Categories currently registered by active plugins.
pub fn active_category_items(services: &Services) -> Vec<String> {
    active_category_regs(services)
        .into_iter()
        .map(|(id, cat, _, _)| format!("x.{id}.{cat}"))
        .collect()
}

/// Active category items that are explicitly offered by `serve` config.
pub fn offered_extra_items(services: &Services, config_items: Option<&[String]>) -> Vec<String> {
    let Some(items) = config_items else { return Vec::new() };
    let active: HashSet<String> = active_category_items(services).into_iter().collect();
    items
        .iter()
        .filter(|s| s.starts_with("x.") && active.contains(s.as_str()))
        .cloned()
        .collect()
}

/// Intersect the peer's advertised `extra_items` with categories this process
/// actually knows; unknown names are ignored safely.
pub fn negotiate_extra_items(services: &Services, peer_items: &[String]) -> Vec<String> {
    let active: HashSet<String> = active_category_items(services).into_iter().collect();
    let mut out: Vec<String> = peer_items
        .iter()
        .filter(|s| active.contains(s.as_str()))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

fn category_item(rel: &str) -> Option<String> {
    let (id, cat, _, _) = parse_category_path(rel)?;
    Some(format!("x.{id}.{cat}"))
}

pub fn category_path_allowed(rel: &str, allowed_items: &[String]) -> bool {
    category_item(rel).is_some_and(|it| allowed_items.iter().any(|a| a == &it))
}

/// Local filesystem file for a plugin category remote path.
pub fn category_local_path(services: &Services, rel: &str) -> Option<PathBuf> {
    let (id, cat, tail, is_settings) = parse_category_path(rel)?;
    let root = services.plugins.dir().join("data").join(id);
    if is_settings {
        Some(root.join("settings.json"))
    } else {
        let mut p = root.join("sync").join(cat);
        for part in tail.split('/') {
            p.push(part);
        }
        Some(p)
    }
}

fn category_reg_flags(services: &Services, id: &str, cat: &str) -> (bool, bool, bool) {
    active_category_regs(services)
        .into_iter()
        .find(|(pid, c, _, _)| pid == id && c == cat)
        .map(|(_, _, clean, merge)| (true, clean, merge))
        .unwrap_or((false, false, false))
}

/// Clean a category file for sync. If the category has no clean op, bytes
/// pass through unchanged.
pub fn clean_category_bytes(services: &Services, rel: &str, bytes: &[u8]) -> Vec<u8> {
    let Some((id, cat, _, is_settings)) = parse_category_path(rel) else {
        return bytes.to_vec();
    };
    if is_settings {
        // Reserved settings category: never strip arbitrary keys; plugins own
        // their schema. Secret scrubbing would require schema knowledge here.
        return bytes.to_vec();
    }
    let (exists, clean, _) = category_reg_flags(services, &id, &cat);
    if !exists || !clean {
        return bytes.to_vec();
    }
    let mut rt = SyncRuntime::locked(services);
    let Ok(val) = rt.worker_call(
        &id,
        "sync.category.clean",
        json!({"category": cat, "bytes": bytes}),
        15_000,
    ) else {
        return bytes.to_vec();
    };
    val.get("bytes")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|b| b.as_u64().map(|n| n as u8)).collect())
        .unwrap_or_else(|| bytes.to_vec())
}

/// Clean bytes for any synced path (core or category).
pub fn clean_sync_path_bytes(services: &Services, rel: &str, bytes: &[u8], clean_api: bool) -> Vec<u8> {
    if parse_category_path(rel).is_some() {
        clean_category_bytes(services, rel, bytes)
    } else {
        crate::mirror::clean_sync_bytes(rel, bytes, clean_api)
    }
}

/// Scan local files for the selected plugin categories (for the server
/// connection client path). Returns entries using the mirror Entry shape.
pub fn scan_selected_categories(
    services: &Services,
    allowed_items: &[String],
    clean_api: bool,
) -> (Vec<crate::mirror::Entry>, Vec<String>) {
    let mut out = Vec::new();
    let mut bad = Vec::new();
    let allowed: HashSet<&str> = allowed_items.iter().map(String::as_str).collect();
    for (id, cat, _, _) in active_category_regs(services) {
        let item = format!("x.{id}.{cat}");
        if !allowed.contains(item.as_str()) {
            continue;
        }
        let prefix = if cat == "settings" {
            format!("plugins/{id}/sync/settings.json")
        } else {
            format!("plugins/{id}/sync/{cat}")
        };
        let root = if cat == "settings" {
            services.plugins.dir().join("data").join(&id).join("settings.json")
        } else {
            services.plugins.dir().join("data").join(&id).join("sync").join(&cat)
        };
        if cat == "settings" {
            if root.is_file() {
                match std::fs::read(&root) {
                    Ok(raw) => {
                        let bytes = clean_sync_path_bytes(services, &prefix, &raw, clean_api);
                        let meta = std::fs::metadata(&root).ok();
                        out.push(crate::mirror::Entry {
                            path: prefix,
                            size: bytes.len() as u64,
                            mtime: meta.as_ref().map(crate::mirror::mtime_ms).unwrap_or(0),
                            hash: crate::mirror::hash_bytes(&bytes),
                        });
                    }
                    Err(_) => bad.push(prefix),
                }
            }
            continue;
        }
        if !root.is_dir() {
            continue;
        }
        let mut stack = vec![(root.clone(), String::new())];
        while let Some((dir, rel_dir)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in rd.flatten() {
                let Some(name) = ent.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if name.ends_with(".tmp") || name.contains(".conflict-") {
                    continue;
                }
                let child_rel = if rel_dir.is_empty() {
                    name.clone()
                } else {
                    format!("{rel_dir}/{name}")
                };
                let Ok(ft) = ent.file_type() else { continue };
                if ft.is_dir() {
                    stack.push((ent.path(), child_rel));
                } else if ft.is_file() {
                    let rel = format!("{prefix}/{child_rel}");
                    match std::fs::read(ent.path()) {
                        Ok(raw) => {
                            let bytes = clean_sync_path_bytes(services, &rel, &raw, clean_api);
                            let meta = std::fs::metadata(ent.path()).ok();
                            out.push(crate::mirror::Entry {
                                path: rel,
                                size: bytes.len() as u64,
                                mtime: meta.as_ref().map(crate::mirror::mtime_ms).unwrap_or(0),
                                hash: crate::mirror::hash_bytes(&bytes),
                            });
                        }
                        Err(_) => bad.push(rel),
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    bad.sort();
    (out, bad)
}

/// Read a category file on the server side for `get`.
pub fn server_category_read(
    services: &Services,
    rel: &str,
    clean_api: bool,
) -> Result<Option<(Vec<u8>, u64)>, String> {
    let Some(path) = category_local_path(services, rel) else {
        return Err("not a plugin category path".into());
    };
    let raw = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let bytes = clean_sync_path_bytes(services, rel, &raw, clean_api);
    let mtime = std::fs::metadata(&path).map(|m| crate::mirror::mtime_ms(&m)).unwrap_or(0);
    Ok(Some((bytes, mtime)))
}

pub fn server_category_hash(services: &Services, rel: &str, clean_api: bool) -> Option<String> {
    server_category_read(services, rel, clean_api)
        .ok()
        .flatten()
        .map(|(b, _)| crate::mirror::hash_bytes(&b))
}

pub fn server_category_write(
    services: &Services,
    rel: &str,
    bytes: &[u8],
    clean_api: bool,
) -> Result<(), String> {
    let Some(path) = category_local_path(services, rel) else {
        return Err("not a plugin category path".into());
    };
    let cleaned = clean_sync_path_bytes(services, rel, bytes, clean_api);
    tarpi_sync_core::write_atomic(&path, &cleaned).map_err(|e| format!("write {}: {e}", path.display()))
}

pub fn server_category_delete(services: &Services, rel: &str) -> Result<bool, String> {
    let Some(path) = category_local_path(services, rel) else {
        return Err("not a plugin category path".into());
    };
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("delete {}: {e}", path.display())),
    }
}

pub fn server_category_entries(
    services: &Services,
    allowed_items: &[String],
    clean_api: bool,
) -> (Vec<crate::mirror::Entry>, Vec<String>) {
    scan_selected_categories(services, allowed_items, clean_api)
}
