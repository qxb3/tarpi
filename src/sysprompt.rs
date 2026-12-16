//! System prompts: the instructions that open every prompt.
//!
//! System prompts belong to tarpi, not to SillyTavern. They are kept in one
//! file, `~/.config/tarpi/system-prompt.jsonl`, one JSON object per line:
//! `id`, `name`, `content` (the system prompt), `post_history` (the
//! post-history instructions) and, on the one line in use, `"active": true`
//! (hand edits are fine). `/system` in a chat edits that file;
//! `tarpi import-st` copies the system prompts out of a SillyTavern server
//! into it. Nothing here talks to the server while chatting: runtime prompts
//! read the active [`SysPrompt`] directly through `PromptConfig::from_domain`.
//!
//! With no system prompt saved (or none chosen) the system prompt is empty.

use crate::config;
use crate::jv::*;
use crate::persona::Imported;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use crate::store::{LineItem, LineStore};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SysPrompt {
    /// Short file-name-like id, stored in the file.
    pub id: String,
    pub name: String,
    /// The system prompt itself.
    pub content: String,
    /// Post-history instructions (sent after the chat history).
    pub post_history: String,
    /// The prompt in use (at most one line of the file has it).
    #[serde(skip_serializing_if = "is_false")]
    pub active: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

// ---- the file ----------------------------------------------------------------

fn path() -> Result<PathBuf> {
    config::sysprompt_path().ok_or_else(|| anyhow!("no config directory on this system"))
}

fn sysprompt_store() -> Result<LineStore<SysPrompt>> {
    Ok(LineStore::new(path()?))
}

impl LineItem for SysPrompt {
    fn decode_line(line: &str) -> Option<SysPrompt> {
        serde_json::from_str::<SysPrompt>(line).ok()
    }

    fn encode_line(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| anyhow!("writing the system prompt: {e}"))
    }

    fn normalize(out: &mut Vec<SysPrompt>) {
        for i in 0..out.len() {
            let taken: Vec<String> = out[..i].iter().map(|o| o.id.clone()).collect();
            let p = &mut out[i];
            if !crate::store::valid_id_strict(&p.id) || taken.contains(&p.id) {
                let base = crate::store::slug(&p.name, "system-prompt", 40);
                p.id = crate::store::unique_seq(&base, &[], |id| taken.iter().any(|t| t == id));
            }
            if p.name.trim().is_empty() {
                p.name = p.id.clone();
            }
        }
        // Only one prompt is in use.
        let mut seen = false;
        for p in out.iter_mut() {
            if p.active {
                if seen {
                    p.active = false;
                }
                seen = true;
            }
        }
    }
}

/// Every prompt of the file, in file order. A missing or unreadable file, and
/// lines that are not a JSON object, give nothing.
/// Cache for [`load_all`], keyed by the file's (size, mtime): settings
/// refreshes call `current`/`normalize` repeatedly and must not
/// re-read the whole file each time.
static LOAD_CACHE: std::sync::OnceLock<
    std::sync::Mutex<
        Option<(
            std::path::PathBuf,
            u64,
            u128,
            Vec<SysPrompt>,
            Vec<String>,
        )>,
    >,
> = std::sync::OnceLock::new();

fn load_all_reporting() -> (Vec<SysPrompt>, Vec<String>) {
    let Ok(path) = path() else {
        return (Vec::new(), Vec::new());
    };
    let fp = std::fs::metadata(&path).ok().map(|md| {
        (
            md.len(),
            md.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        )
    });
    if let Some((len, mtime)) = fp {
        let cache = LOAD_CACHE.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(guard) = cache.lock() {
            if let Some((p, l, m, out, errors)) = guard.as_ref() {
                if *p == path && *l == len && *m == mtime {
                    return (out.clone(), errors.clone());
                }
            }
        }
        let (loaded, errors) = LineStore::new(&path).load_all_reporting();
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((path, len, mtime, loaded.clone(), errors.clone()));
        }
        return (loaded, errors);
    }
    LineStore::new(&path).load_all_reporting()
}

fn load_all() -> Vec<SysPrompt> {
    load_all_reporting().0
}

/// Every system prompt sorted by name, plus any skipped line/read error.
#[allow(dead_code)]
pub fn list_reporting() -> (Vec<SysPrompt>, Vec<String>) {
    let (mut out, errors) = load_all_reporting();
    out.sort_by_key(|p| p.name.to_lowercase());
    (out, errors)
}

/// Every system prompt, sorted by name.
#[allow(dead_code)]
pub fn list() -> Vec<SysPrompt> {
    list_reporting().0
}

/// Write the whole file (the folder is made when needed).
fn write_all(list: &[SysPrompt]) -> Result<()> {
    sysprompt_store()?.write_all(list)
}

/// The system prompt in use, if one was chosen.
pub fn current() -> Option<SysPrompt> {
    load_all().into_iter().find(|p| p.active)
}

fn activate_in(store: &LineStore<SysPrompt>, id: &str, all: &mut Vec<SysPrompt>) -> Result<SysPrompt> {
    if !all.iter().any(|p| p.id == id) {
        bail!("no system prompt '{}'", id);
    }
    for p in all.iter_mut() {
        p.active = p.id == id;
    }
    store.write_all(all)?;
    all.iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| anyhow!("no system prompt '{}'", id))
}

/// Make `id` the system prompt in use.
pub fn activate(id: &str) -> Result<SysPrompt> {
    let store = sysprompt_store()?;
    let mut all = load_all();
    activate_in(&store, id, &mut all)
}

/// Make `id` the one in use unless a system prompt is in use already.
pub fn activate_if_unset(id: &str) -> Result<bool> {
    if current().is_some() {
        return Ok(false);
    }
    activate(id)?;
    Ok(true)
}

fn put_in(
    store: &LineStore<SysPrompt>,
    all: &mut Vec<SysPrompt>,
    id: Option<&str>,
    name: &str,
    content: &str,
    post_history: &str,
) -> Result<SysPrompt> {
    let saved = match id {
        Some(id) => {
            let p = all
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| anyhow!("no system prompt '{}'", id))?;
            p.name = name.to_string();
            p.content = content.to_string();
            p.post_history = post_history.to_string();
            p.clone()
        }
        None => {
            let base = crate::store::slug(name, "system-prompt", 40);
            let p = SysPrompt {
                id: crate::store::unique_seq(&base, &[], |id| all.iter().any(|p| p.id == id)),
                name: name.to_string(),
                content: content.to_string(),
                post_history: post_history.to_string(),
                active: false,
            };
            all.push(p.clone());
            p
        }
    };
    store.write_all(all)?;
    Ok(saved)
}

/// Async facades: serialized on the sysprompt store worker through the
/// generic [`LineStore`] facade, off the UI task.
pub async fn list_async(services: &crate::services::Services) -> Vec<SysPrompt> {
    let Ok(store) = sysprompt_store() else {
        return Vec::new();
    };
    let mut out = store
        .load_all_async(&services.store_worker("sysprompt"))
        .await;
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

pub async fn put_async(
    services: &crate::services::Services,
    id: Option<&str>,
    name: &str,
    content: &str,
    post_history: &str,
) -> Result<SysPrompt> {
    let store = sysprompt_store()?;
    let id = id.map(str::to_string);
    let name = name.to_string();
    let content = content.to_string();
    let post_history = post_history.to_string();
    store
        .mutate_async(&services.store_worker("sysprompt"), move |store| {
            let mut all = store.load_all();
            put_in(
                store,
                &mut all,
                id.as_deref(),
                &name,
                &content,
                &post_history,
            )
        })
        .await
}

pub async fn activate_async(services: &crate::services::Services, id: &str) -> Result<SysPrompt> {
    let store = sysprompt_store()?;
    let id = id.to_string();
    store
        .mutate_async(&services.store_worker("sysprompt"), move |store| {
            let mut all = store.load_all();
            activate_in(store, &id, &mut all)
        })
        .await
}

fn remove_in(store: &LineStore<SysPrompt>, id: &str, all: &mut Vec<SysPrompt>) -> Result<()> {
    let before = all.len();
    all.retain(|p| p.id != id);
    if all.len() != before {
        store.write_all(all)?;
    }
    Ok(())
}

pub async fn remove_async(services: &crate::services::Services, id: &str) -> Result<()> {
    let store = sysprompt_store()?;
    let id = id.to_string();
    store
        .mutate_async(&services.store_worker("sysprompt"), move |store| {
            let mut all = store.load_all();
            remove_in(store, &id, &mut all)
        })
        .await
}


fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Same name and same prompt text (what `import-st` goes by).
pub fn same_prompt(a: &SysPrompt, b: &SysPrompt) -> bool {
    same_text(&a.name, &b.name) && a.content.trim() == b.content.trim()
}

/// Add a system prompt made elsewhere. One that is the same in name, prompt
/// and post-history instructions as a saved one is skipped, so running an
/// import twice makes no copies. With `overwrite`, a saved prompt with the
/// same name is replaced instead of getting a second one (`name-2`, ...).
pub fn import(mut p: SysPrompt, overwrite: bool) -> Result<Imported> {
    let mut all = load_all();
    let same = all.iter().position(|o| {
        same_text(&o.name, &p.name)
            && o.content.trim() == p.content.trim()
            && o.post_history.trim() == p.post_history.trim()
    });
    if let Some(i) = same {
        return Ok(Imported::Skipped(all[i].id.clone()));
    }
    if overwrite {
        if let Some(i) = all.iter().position(|o| same_text(&o.name, &p.name)) {
            all[i].name = p.name.clone();
            all[i].content = p.content.clone();
            all[i].post_history = p.post_history.clone();
            let id = all[i].id.clone();
            write_all(&all)?;
            return Ok(Imported::Updated(id));
        }
    }
    p.id = crate::store::unique_seq(&crate::store::slug(&p.name, "system-prompt", 40), &[], |id| all.iter().any(|p| p.id == id));
    p.active = false;
    let id = p.id.clone();
    all.push(p);
    write_all(&all)?;
    Ok(Imported::Added(id))
}

// ---- reading SillyTavern (for `import-st`) -------------------------------------

/// A SillyTavern system prompt preset (`name`, `content`, `post_history`).
fn from_st(v: &Value) -> Option<SysPrompt> {
    let name = jstr(v, "name");
    let content = jstr(v, "content");
    if name.trim().is_empty() && content.trim().is_empty() {
        return None;
    }
    let name = if name.trim().is_empty() {
        "SillyTavern".to_string()
    } else {
        name
    };
    Some(SysPrompt {
        id: String::new(),
        name,
        content,
        post_history: jstr(v, "post_history"),
        active: false,
    })
}

/// The system prompt SillyTavern has switched on (`power_user.sysprompt`),
/// when it is enabled and has a text.
pub fn st_active(settings: &Value) -> Option<SysPrompt> {
    let sp = settings.get("power_user")?.get("sysprompt")?;
    if !jbool(sp, "enabled", false) {
        return None;
    }
    from_st(sp).filter(|p| !p.content.trim().is_empty())
}

/// Every system prompt of a SillyTavern server: its presets, plus the one it
/// has switched on when that is not one of them (it may carry edits that were
/// never saved as a preset). Sorted by name.
pub fn st_list(presets: &[Value], settings: &Value) -> Vec<SysPrompt> {
    let mut out: Vec<SysPrompt> = presets.iter().filter_map(from_st).collect();
    if let Some(a) = st_active(settings) {
        if !out.iter().any(|p| same_prompt(p, &a)) {
            out.push(a);
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

// ---- feeding the prompt builders -------------------------------------------------

/// Write the snapshot's system prompt into `power_user.sysprompt`
/// (the in-memory path `apply_settings` uses; `normalize` above is
/// the startup/path-of-least-resistance variant that reads the file).
#[cfg(test)]
pub fn write_fields(settings: &mut Value, snapshot: &Option<SysPrompt>) {
    let (name, content, post_history) = match snapshot {
        Some(p) => (p.name.clone(), p.content.clone(), p.post_history.clone()),
        None => (String::new(), String::new(), String::new()),
    };
    if !settings
        .get("power_user")
        .map(|v| v.is_object())
        .unwrap_or(false)
    {
        settings["power_user"] = json!({});
    }
    settings["power_user"]["sysprompt"] = json!({
        "enabled": true,
        "name": name,
        "content": content,
        "post_history": post_history,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, content: &str) -> SysPrompt {
        SysPrompt {
            name: name.to_string(),
            content: content.to_string(),
            ..SysPrompt::default()
        }
    }

    #[test]
    fn ids_are_plain() {
        assert_eq!(crate::store::slug("Roleplay - Simple", "system-prompt", 40), "roleplay-simple");
        assert_eq!(crate::store::slug("  !! ", "system-prompt", 40), "system-prompt");
        assert!(crate::store::valid_id_strict("roleplay-simple"));
        assert!(!crate::store::valid_id_strict("a/b"));
        assert!(!crate::store::valid_id_strict(""));
    }

    #[test]
    fn taken_ids_get_a_number() {
        let mut a = p("A", "x");
        a.id = "a".to_string();
        let mut a2 = p("A", "y");
        a2.id = "a-2".to_string();
        let list = vec![a, a2];
        let uniq = |base: &str| {
            crate::store::unique_seq(base, &[], |id| list.iter().any(|p| p.id == id))
        };
        assert_eq!(uniq("b"), "b");
        assert_eq!(uniq("a"), "a-3");
    }

    #[test]
    fn the_active_flag_is_only_written_when_set() {
        let mut a = p("A", "x");
        a.id = "a".to_string();
        assert!(!serde_json::to_string(&a).unwrap().contains("active"));
        a.active = true;
        assert!(serde_json::to_string(&a).unwrap().contains("\"active\":true"));
    }

    #[test]
    fn lines_without_all_fields_still_load() {
        let a: SysPrompt = serde_json::from_str(r#"{"name":"N","content":"C"}"#).unwrap();
        assert_eq!(a.name, "N");
        assert_eq!(a.content, "C");
        assert!(a.post_history.is_empty());
        assert!(!a.active);
    }

    #[test]
    fn the_enabled_server_prompt_is_added_once() {
        let presets = vec![
            json!({"name": "B", "content": "two", "post_history": ""}),
            json!({"name": "A", "content": "one", "post_history": "after"}),
        ];
        // Switched on and the same as a preset: not listed twice.
        let same = json!({"power_user": {"sysprompt": {"enabled": true, "name": "A", "content": "one"}}});
        let l = st_list(&presets, &same);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].name, "A");
        assert_eq!(l[0].post_history, "after");
        // Switched on with edits that are not a preset: listed as well.
        let edited = json!({"power_user": {"sysprompt": {"enabled": true, "name": "A", "content": "one!"}}});
        assert_eq!(st_list(&presets, &edited).len(), 3);
        // Switched off: only the presets.
        let off = json!({"power_user": {"sysprompt": {"enabled": false, "name": "Z", "content": "z"}}});
        assert_eq!(st_list(&presets, &off).len(), 2);
        assert!(st_active(&off).is_none());
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn sysprompt_line_store_meets_the_contract() {
        let dir = std::env::temp_dir().join(format!("tarpi-contract-sysprompt-{}", uuid::Uuid::new_v4()));
        let path = dir.join("system-prompt.jsonl");
        let sample = SysPrompt {
            id: "contract".into(),
            name: "Contract".into(),
            content: "be nice".into(),
            post_history: "stay".into(),
            active: false,
        };
        crate::store::contract::line_store_contract(&path, sample);
    }
}
