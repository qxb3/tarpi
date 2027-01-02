//! Provider-neutral sync primitives shared by the host engine, the built-in
//! server adapter, and the sync plugin provider contract.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub use tarpi_plugin_protocol::Entry;

pub const CORE_ITEMS: &[&str] = &[
    "chat",
    "api",
    "formatting",
    "system",
    "config",
    "preset",
    "command_hist",
];

pub const ITEM_SETTINGS_FILE: &str = ".item-settings";

/// FNV-1a over bytes, 16 hex digits (the content hash used for local/remote
/// comparison and cache keys).
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Selected sync categories. Core names are fixed; plugin categories are
/// namespaced `x.<plugin-id>.<category>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub chat: bool,
    pub api: bool,
    pub formatting: bool,
    pub system: bool,
    pub config: bool,
    pub preset: bool,
    pub command_hist: bool,
    pub x: BTreeMap<String, BTreeMap<String, bool>>,
}

impl Scope {
    pub fn parse(items: &[String]) -> Result<Scope, String> {
        let mut s = Scope::default();
        for raw in items {
            let item = raw.trim();
            if item.is_empty() {
                continue;
            }
            match item {
                "chat" => s.chat = true,
                "api" => s.api = true,
                "formatting" => s.formatting = true,
                "system" => s.system = true,
                "config" => s.config = true,
                "preset" => s.preset = true,
                "command_hist" => s.command_hist = true,
                other => {
                    let Some(rest) = other.strip_prefix("x.") else {
                        return Err(format!(
                            "unknown sync item `{other}` (known: {}, or x.<plugin-id>.<category>)",
                            CORE_ITEMS.join(", ")
                        ));
                    };
                    // Plugin ids contain dots, so the category is the final
                    // dot-separated segment.
                    let Some((plugin, cat)) = rest.rsplit_once('.') else {
                        return Err(format!(
                            "unknown sync item `{other}` (known: {}, or x.<plugin-id>.<category>)",
                            CORE_ITEMS.join(", ")
                        ));
                    };
                    if plugin.is_empty()
                        || cat.is_empty()
                        || !plugin
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
                        || !cat
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                    {
                        return Err(format!("invalid plugin sync item `{other}`"));
                    }
                    s.x.entry(plugin.to_string())
                        .or_default()
                        .insert(cat.to_string(), true);
                }
            }
        }
        Ok(s)
    }

    pub fn names(&self) -> Vec<&'static str> {
        // Kept for compatibility with callers that only need core names;
        // use `all_names` for the full list.
        let mut out = Vec::new();
        if self.chat {
            out.push("chat");
        }
        if self.api {
            out.push("api");
        }
        if self.formatting {
            out.push("formatting");
        }
        if self.system {
            out.push("system");
        }
        if self.config {
            out.push("config");
        }
        if self.preset {
            out.push("preset");
        }
        if self.command_hist {
            out.push("command_hist");
        }
        out
    }

    pub fn all_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.names().into_iter().map(str::to_string).collect();
        for (plugin, cats) in &self.x {
            for (cat, on) in cats {
                if *on {
                    out.push(format!("x.{plugin}.{cat}"));
                }
            }
        }
        out
    }

    pub fn plugin_categories(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (plugin, cats) in &self.x {
            for (cat, on) in cats {
                if *on {
                    out.push((plugin.clone(), cat.clone()));
                }
            }
        }
        out
    }

    pub fn includes(&self, path: &str) -> bool {
        if let Some(rest) = path.strip_prefix("plugins/") {
            // Plugin category paths: plugins/<plugin-id>/sync/<category>/...
            let mut parts = rest.splitn(4, '/');
            let plugin = parts.next().unwrap_or("");
            let sync = parts.next().unwrap_or("");
            let cat = parts.next().unwrap_or("");
            let rel = parts.next().unwrap_or("");
            return sync == "sync"
                && !rel.is_empty()
                && self
                    .x
                    .get(plugin)
                    .and_then(|c| c.get(cat))
                    .copied()
                    .unwrap_or(false);
        }
        match path {
            "api.yaml" => self.api,
            "formatting.yaml" => self.formatting,
            "system-prompt.jsonl"
            | "vector-memory.yaml"
            | "embeddings.yaml"
            | "summarize-prompt.yaml" => self.system,
            "config.yaml" => self.config,
            "command_history" => self.command_hist,
            p if p.starts_with("presets/") => self.preset,
            p if p.starts_with("chats/")
                || p.starts_with("characters/")
                || p.starts_with("lorebooks/")
                || p.starts_with("persona/")
                || p.starts_with("global-variables.json") =>
            {
                self.chat
            }
            _ => false,
        }
    }

    /// Intersect with a scope offered by the other side (server/category
    /// negotiation).
    pub fn intersect(&self, other: &Scope) -> Scope {
        let mut out = Scope {
            chat: self.chat && other.chat,
            api: self.api && other.api,
            formatting: self.formatting && other.formatting,
            system: self.system && other.system,
            config: self.config && other.config,
            preset: self.preset && other.preset,
            command_hist: self.command_hist && other.command_hist,
            x: BTreeMap::new(),
        };
        for (plugin, cats) in &self.x {
            if let Some(oc) = other.x.get(plugin) {
                for (cat, on) in cats {
                    if *on && oc.get(cat).copied().unwrap_or(false) {
                        out.x.entry(plugin.clone()).or_default().insert(cat.clone(), true);
                    }
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.names().is_empty() && self.x.values().all(|m| m.values().all(|v| !v))
    }
}

pub fn item_settings_bytes(scope: &Scope) -> Vec<u8> {
    let names = scope.all_names();
    if names.is_empty() {
        Vec::new()
    } else {
        format!("{}\n", names.join("\n")).into_bytes()
    }
}

pub fn parse_item_settings_bytes(bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| ".item-settings is not UTF-8".to_string())?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<String> = trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    // Validate core and namespaced items; unknown x.* names are preserved.
    Scope::parse(&raw).map_err(|e| format!(".item-settings: {e}"))?;
    Ok(raw)
}

/// Mirrors the old sync path rules (plus plugin category prefixes).
pub fn valid_path(p: &str) -> bool {
    if p.is_empty() || p.len() > 400 || p.contains(['\\', '\0']) {
        return false;
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 8 {
        return false;
    }
    if parts
        .iter()
        .any(|c| c.is_empty() || *c == "." || *c == ".." || c.chars().any(char::is_control))
    {
        return false;
    }
    if parts[0] == "plugins" {
        return parts.len() >= 5
            && parts[2] == "sync"
            && parts[1].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    }
    let last = parts.last().copied().unwrap_or("");
    if last.ends_with(".tmp")
        || last.ends_with(".tmp-sync")
        || last.contains(".conflict-")
    {
        return false;
    }
    matches!(
        parts[0],
        "chats"
            | "characters"
            | "lorebooks"
            | "persona"
            | "presets"
            | "api.yaml"
            | "formatting.yaml"
            | "system-prompt.jsonl"
            | "vector-memory.yaml"
            | "embeddings.yaml"
            | "summarize-prompt.yaml"
            | "config.yaml"
            | "command_history"
            | "global-variables.json"
            | "settings.json"
    )
}

pub fn to_fs(root: &Path, rel: &str) -> PathBuf {
    root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

pub fn is_api_key_file(rel: &str) -> bool {
    rel == "api.yaml" || rel == "config.yaml"
}

/// Remove `api_key` fields from api.yaml / config-like YAML files.
pub fn clean_sync_bytes(rel: &str, bytes: &[u8], clean_api_keys: bool) -> Vec<u8> {
    if !clean_api_keys {
        return bytes.to_vec();
    }
    if rel == "embeddings.yaml" {
        return clean_embeddings_bytes(bytes, true);
    }
    if !is_api_key_file(rel) {
        return bytes.to_vec();
    }
    let Ok(mut value) = serde_yaml::from_slice::<serde_yaml::Value>(bytes) else {
        return bytes.to_vec();
    };
    strip_api_keys_yaml(&mut value);
    serde_yaml::to_string(&value).unwrap_or_else(|_| String::new()).into_bytes()
}

fn strip_api_keys_yaml(v: &mut serde_yaml::Value) {
    match v {
        serde_yaml::Value::Mapping(m) => {
            m.remove(serde_yaml::Value::String("api_key".into()));
            for (_, val) in m.iter_mut() {
                strip_api_keys_yaml(val);
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            for v in seq {
                strip_api_keys_yaml(v);
            }
        }
        _ => {}
    }
}

pub fn clean_embeddings_bytes(bytes: &[u8], clean_api_keys: bool) -> Vec<u8> {
    if !clean_api_keys {
        return bytes.to_vec();
    }
    let Ok(mut value) = serde_yaml::from_slice::<serde_yaml::Value>(bytes) else {
        return bytes.to_vec();
    };
    strip_api_keys_yaml(&mut value);
    serde_yaml::to_string(&value).unwrap_or_default().into_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Settled(String),
    Pull(String),
    Push(String),
    DeleteLocal(String),
    DeleteRemote(String),
    ConflictPull(String),
    ConflictPush(String),
}

impl Action {
    pub fn path(&self) -> &str {
        match self {
            Action::Settled(p)
            | Action::Pull(p)
            | Action::Push(p)
            | Action::DeleteLocal(p)
            | Action::DeleteRemote(p)
            | Action::ConflictPull(p)
            | Action::ConflictPush(p) => p,
        }
    }
}

pub fn plan(
    base: &HashMap<String, String>,
    local: &HashMap<String, Entry>,
    remote: &HashMap<String, Entry>,
) -> Vec<Action> {
    let mut paths: Vec<&String> = local.keys().chain(remote.keys()).chain(base.keys()).collect();
    paths.sort();
    paths.dedup();
    let mut out = Vec::new();
    for p in paths {
        let l = local.get(p).map(|e| e.hash.as_str());
        let r = remote.get(p).map(|e| e.hash.as_str());
        let b = base.get(p).map(String::as_str);
        if l == r {
            out.push(Action::Settled(p.clone()));
            continue;
        }
        let lc = l != b;
        let rc = r != b;
        let action = match (lc, rc) {
            (false, _) => {
                if r.is_some() {
                    Action::Pull(p.clone())
                } else {
                    Action::DeleteLocal(p.clone())
                }
            }
            (true, false) => {
                if l.is_some() {
                    Action::Push(p.clone())
                } else {
                    Action::DeleteRemote(p.clone())
                }
            }
            (true, true) => match (l, r) {
                (None, Some(_)) => Action::Pull(p.clone()),
                (Some(_), None) => Action::Push(p.clone()),
                (Some(_), Some(_)) => {
                    let lm = local.get(p).map(|e| e.mtime).unwrap_or(0);
                    let rm = remote.get(p).map(|e| e.mtime).unwrap_or(0);
                    if lm > rm {
                        Action::ConflictPush(p.clone())
                    } else {
                        Action::ConflictPull(p.clone())
                    }
                }
                (None, None) => Action::Settled(p.clone()),
            },
        };
        out.push(action);
    }
    out
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(
        ".{}.tmp-sync-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, bytes)
    })
}

pub fn conflict_copy_path(path: &Path, now: u64) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    path.with_file_name(format!("{name}.conflict-{now}"))
}

pub fn write_conflict_copy(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut at = conflict_copy_path(path, now_ms());
    let mut n = 1u32;
    while at.exists() {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        at = path.with_file_name(format!("{name}.conflict-{}-{n}", now_ms()));
        n += 1;
    }
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&at, bytes)?;
    Ok(at)
}

/// Provider-neutral base state persisted by the engine (and compatible with
/// the legacy `.sync-state.json` base map).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct EngineState {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub base: HashMap<String, String>,
    #[serde(default)]
    pub scope: Vec<String>,
    #[serde(default)]
    pub workspace_key: Option<String>,
    /// Provider-defined repository identity (for Git: remote/branch/path).
    /// When it changes, the persisted base belongs to a different remote and
    /// must not be applied to the new one.
    #[serde(default)]
    pub identity: Option<String>,
}

impl EngineState {
    pub fn load(workspace: &Path) -> EngineState {
        for name in [".sync-engine-state.json", ".sync-state.json"] {
            if let Ok(bytes) = std::fs::read(workspace.join(name)) {
                if let Ok(st) = serde_json::from_slice::<EngineState>(&bytes) {
                    return st;
                }
                // Legacy gitsync state: share the base map.
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(obj) = v.as_object() {
                        let base = obj
                            .get("base")
                            .and_then(|b| serde_json::from_value(b.clone()).ok())
                            .unwrap_or_default();
                        let revision = obj
                            .get("remote_commit")
                            .and_then(|r| r.as_str())
                            .map(str::to_string);
                        return EngineState {
                            provider: Some("git".into()),
                            revision,
                            base,
                            scope: Vec::new(),
                            workspace_key: None,
                            identity: None,
                        };
                    }
                }
            }
        }
        EngineState::default()
    }

    pub fn save(&self, workspace: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        write_atomic(&workspace.join(".sync-engine-state.json"), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, hash: &str, mtime: i64) -> Entry {
        Entry {
            path: path.into(),
            size: 1,
            mtime,
            hash: hash.into(),
        }
    }

    #[test]
    fn scope_parsing_core_and_plugin_categories() {
        let s = Scope::parse(&[
            "chat".into(),
            "api".into(),
            "x.org.example.fixture.data".into(),
        ])
        .unwrap();
        assert!(s.chat && s.api && !s.config);
        assert!(s.includes("chats/A.jsonl"));
        assert!(s.includes("api.yaml"));
        assert!(!s.includes("summarize-prompt.yaml"));
        assert!(Scope::parse(&["system".into()])
            .unwrap()
            .includes("summarize-prompt.yaml"));
        assert!(!s.includes("config.yaml"));
        assert!(s.includes("plugins/org.example.fixture/sync/data/a.json"));
        assert!(s.plugin_categories().contains(&("org.example.fixture".into(), "data".into())));
        assert!(Scope::parse(&["bogus".into()]).is_err());
        assert!(Scope::parse(&["x.a".into()]).is_err());
    }

    #[test]
    fn plan_handles_settled_pull_push_deletes_and_conflicts() {
        let base: HashMap<String, String> = [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]
            .into_iter()
            .map(|(p, h)| (p.into(), h.into()))
            .collect();
        let local: HashMap<String, Entry> = [
            entry("a", "1", 1),
            entry("b", "2", 2),
            entry("c", "3", 3),
            entry("d", "10", 10),
            entry("e", "5", 1),
        ]
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
        let remote: HashMap<String, Entry> = [
            entry("a", "1", 1),
            entry("b", "9", 20),
            entry("c", "3", 3),
            entry("d", "40", 20),
            entry("f", "6", 1),
        ]
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
        let acts = plan(&base, &local, &remote);
        let get = |p: &str| acts.iter().find(|a| a.path() == p).unwrap().clone();
        assert_eq!(get("a"), Action::Settled("a".into()));
        assert_eq!(get("b"), Action::Pull("b".into()));
        assert_eq!(get("d"), Action::ConflictPull("d".into()));
        assert_eq!(get("e"), Action::Push("e".into()));
        assert_eq!(get("f"), Action::Pull("f".into()));
    }

    #[test]
    fn cleaning_and_atomic_and_item_settings() {
        let api = b"active: x\nconnections:\n  - name: a\n    api_key: secret\n    url: u\n";
        let cleaned = clean_sync_bytes("api.yaml", api, true);
        let s = String::from_utf8(cleaned).unwrap();
        assert!(!s.contains("secret"), "{s}");
        assert!(s.contains("name: a"));
        let clean = clean_sync_bytes("api.yaml", api, false);
        assert_eq!(clean, api);
        assert!(!valid_path("../x"));
        assert!(valid_path("chats/A/A01.jsonl"));
        assert!(valid_path("summarize-prompt.yaml"));
        let scope = Scope::parse(&["chat".into(), "x.a.data".into()]).unwrap();
        let bytes = item_settings_bytes(&scope);
        let names = parse_item_settings_bytes(&bytes).unwrap();
        assert!(names.contains(&"chat".into()));
        assert!(names.contains(&"x.a.data".into()));
        // Unknown plugin category names are syntactically valid and preserved.
        let unknown = b"chat\nx.other.plugin.custom\n";
        assert!(parse_item_settings_bytes(unknown)
            .unwrap()
            .contains(&"x.other.plugin.custom".to_string()));
        let dir = std::env::temp_dir().join(format!("tarpi-sync-core-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_atomic(&dir.join("x"), b"hello").unwrap();
        assert_eq!(std::fs::read(dir.join("x")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
