//! Personas: who "you" are in the chat.
//!
//! Personas belong to tarpi, not to SillyTavern. Each one is a small YAML file
//! in `~/.config/tarpi/persona/` (`<id>.yaml`: name, title, description,
//! position, depth, role, lorebook), and the file `persona/active` holds the id
//! of the one in use. `/persona` in a chat edits that folder; `tarpi import-st`
//! copies the personas out of a SillyTavern server into it. Nothing here talks
//! to the server. SillyTavern's `settings.json` is only read at the
//! import/export boundary (`from_settings`); runtime prompts read [`Persona`]
//! directly through `PromptConfig::from_domain`.

use crate::cache::{dir_fingerprint, CacheSlot};
use crate::config::{self, StorageRoot};
use crate::jv::*;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Persona {
    /// File name without `.yaml`, the persona's id. Not stored in the file.
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub position: i64,
    pub depth: i64,
    pub role: i64,
    pub lorebook: String,
}

impl Default for Persona {
    fn default() -> Self {
        Persona {
            id: String::new(),
            name: String::new(),
            title: String::new(),
            description: String::new(),
            position: 0,
            depth: 2,
            role: 0,
            lorebook: String::new(),
        }
    }
}

impl Persona {
    /// `Name (Title)`, or just `Name` when there is no title.
    pub fn label(&self) -> String {
        if self.title.trim().is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.title.trim())
        }
    }
}

// ---- the persona folder ----------------------------------------------------

/// The persona folder as a generic [`crate::store::Store`]: one `<id>.yaml`
/// per persona, strict file-name ids.
fn store_in(dir: PathBuf) -> crate::store::Store<Persona> {
    crate::store::Store::<Persona>::new(dir, "yaml", crate::store::IdRule::Strict)
}

fn persona_store_in(root: &StorageRoot) -> Result<crate::store::Store<Persona>> {
    Ok(store_in(dir_in(root)?))
}

fn persona_store() -> Result<crate::store::Store<Persona>> {
    persona_store_in(&config::storage_root())
}

impl crate::store::Stored for Persona {
    fn decode(id: &str, bytes: &[u8]) -> Result<Persona> {
        let mut p: Persona = serde_yaml::from_slice(bytes).context("parsing persona")?;
        p.id = id.to_string();
        if p.name.trim().is_empty() {
            p.name = p.id.clone();
        }
        Ok(p)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        Ok(serde_yaml::to_string(self)
            .context("writing persona")?
            .into_bytes())
    }

    fn id(&self) -> &str {
        &self.id
    }
}

/// What a fresh install starts with: [`current`]'s fallback when no persona
/// file exists. Building a screen without a config directory uses this too
/// (see `app::seed`), so it behaves like an install that has never been
/// edited.
#[cfg(test)]
pub fn initial() -> Persona {
    fallback()
}

/// What you are before any persona has been saved: shown in the list so it is
/// never empty, written to disk only when it is edited.
fn fallback() -> Persona {
    Persona {
        id: "user".to_string(),
        name: "User".to_string(),
        ..Persona::default()
    }
}

/// Every persona file, unsorted. Files that cannot be read are skipped.
/// Cache for [`load_all`]: keyed by the persona folder's file
/// metadata (name/size/mtime), so the repeated `current` calls on
/// every settings refresh stat the folder instead of re-reading and
/// re-parsing every persona file. A changed file misses and reloads.
static LOAD_CACHE: CacheSlot<String, (Vec<Persona>, Vec<String>)> = CacheSlot::new();

/// Bumped whenever a persona is saved or removed through this module:
/// per-frame callers (spellcheck's name list) key their cache on it
/// instead of re-stat-ing the persona directory every frame.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many persona writes this process has made (see `GENERATION`).
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn bump_generation() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn dir_in(root: &StorageRoot) -> Result<PathBuf> {
    root.persona_dir()
        .ok_or_else(|| anyhow!("no config directory on this system"))
}

fn dir() -> Result<PathBuf> {
    dir_in(&config::storage_root())
}

fn load_all_reporting_in(root: &StorageRoot) -> (Vec<Persona>, Vec<String>) {
    let Ok(dir) = dir_in(root) else {
        return (Vec::new(), Vec::new());
    };
    let fp = dir_fingerprint(&dir, "yaml").unwrap_or_default();
    let key = format!("{}|{:?}", root.key("persona"), fp);
    if let Some(hit) = LOAD_CACHE.get(&key) {
        return hit;
    }
    let (items, errors) = store_in(dir).load_all_reporting();
    let loaded: Vec<Persona> = items.into_iter().map(|(_, p)| p).collect();
    LOAD_CACHE.set(key, (loaded.clone(), errors.clone()));
    (loaded, errors)
}

/// All personas for an explicit storage root, sorted by name, plus file
/// diagnostics. Never empty.
pub fn list_reporting_in(root: &StorageRoot) -> (Vec<Persona>, Vec<String>) {
    let (mut out, errors) = load_all_reporting_in(root);
    out.sort_by_key(|p| p.name.to_lowercase());
    if out.is_empty() {
        out.push(fallback());
    }
    (out, errors)
}

/// All personas for an explicit storage root, sorted by name.
pub fn list_in(root: &StorageRoot) -> Vec<Persona> {
    list_reporting_in(root).0
}

/// All personas, sorted by name, plus any file that failed to load. Never
/// empty: with none saved yet, a plain `User` is returned alone.
pub fn list_reporting() -> (Vec<Persona>, Vec<String>) {
    list_reporting_in(&config::storage_root())
}

/// All personas, sorted by name. Never empty: with none saved yet, a plain
/// `User` is returned alone.
pub fn list() -> Vec<Persona> {
    list_reporting().0
}

/// Id of the persona in use, from `persona/active` (None when never chosen).
pub fn active_id() -> Option<String> {
    let ptr = crate::store::ActivePointer::new(dir().ok()?.join("active"));
    ptr.read()
        .ok()
        .flatten()
        .filter(|id| crate::store::valid_id_strict(id))
}

/// The persona that is active right now: the chosen one, else the first one.
pub fn current_in(root: &StorageRoot) -> Persona {
    let all = list_in(root);
    let id =
        crate::store::ActivePointer::new(root.persona_dir().unwrap_or_default().join("active"))
            .read()
            .ok()
            .flatten()
            .filter(|id| crate::store::valid_id_strict(id));
    all.iter()
        .find(|p| Some(&p.id) == id.as_ref())
        .or_else(|| all.first())
        .cloned()
        .unwrap_or_else(fallback)
}

#[allow(dead_code)] // compatibility wrapper; app paths resolve via an explicit root
pub fn current() -> Persona {
    current_in(&config::storage_root())
}

/// Write one persona file (the folder is made when needed).
fn save(p: &Persona) -> Result<()> {
    if !crate::store::valid_id_strict(&p.id) {
        bail!("bad persona id '{}'", p.id);
    }
    persona_store()?.save(p)?;
    bump_generation();
    Ok(())
}

/// Make `id` the active persona.
pub fn activate(id: &str) -> Result<Persona> {
    let p = list()
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| anyhow!("no persona '{}'", id))?;
    set_active(&p.id)?;
    Ok(p)
}

fn set_active(id: &str) -> Result<()> {
    crate::store::ActivePointer::new(dir()?.join("active")).write(id)
}

fn put_with(
    store: &crate::store::Store<Persona>,
    all: &[Persona],
    id: Option<&str>,
    name: &str,
    title: &str,
    description: &str,
) -> Result<Persona> {
    let mut p = match id {
        Some(id) => all
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no persona '{}'", id))?,
        None => Persona {
            id: store.unique_seq(&crate::store::slug(name, "persona", 40), &[]),
            ..Persona::default()
        },
    };
    p.name = name.to_string();
    p.title = title.to_string();
    p.description = description.to_string();
    store.save(&p)?;
    bump_generation();
    Ok(p)
}

/// Change where a persona's description goes into the prompt, keeping every
/// other field. `position` 0 puts it into the story string, 1 immediately
/// after the character description, 4 into the chat `depth` messages from
/// the end (as `role` 0 system / 1 user / 2 assistant), 2 / 3 add it above /
/// below the text of the chat's Author's Note (see `note`), 9 leaves it out.
pub fn set_injection(id: &str, position: i64, depth: i64, role: i64) -> Result<Persona> {
    let mut p = list()
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| anyhow!("no persona '{}'", id))?;
    p.position = position;
    p.depth = depth.clamp(0, 999);
    p.role = role.clamp(0, 2);
    save(&p)?;
    Ok(p)
}

/// Async facades: serialized on the persona store worker through the
/// generic [`Store`] facade.
pub async fn list_async(services: &crate::services::Services) -> Result<Vec<Persona>> {
    let store = persona_store_in(&services.root())?;
    let items = store
        .load_all_async(&services.store_worker("persona"))
        .await
        .map_err(anyhow::Error::from)?;
    let mut out: Vec<Persona> = items.into_iter().map(|(_, p)| p).collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    if out.is_empty() {
        out.push(fallback());
    }
    Ok(out)
}

pub async fn put_async(
    services: &crate::services::Services,
    id: Option<&str>,
    name: &str,
    title: &str,
    description: &str,
) -> Result<Persona> {
    let store = persona_store_in(&services.root())?;
    let id = id.map(str::to_string);
    let name = name.to_string();
    let title = title.to_string();
    let description = description.to_string();
    store
        .mutate_async(&services.store_worker("persona"), move |store| {
            let all: Vec<Persona> = store.load_all().into_iter().map(|(_, p)| p).collect();
            put_with(store, &all, id.as_deref(), &name, &title, &description)
        })
        .await
}

pub async fn remove_async(services: &crate::services::Services, id: &str) -> Result<()> {
    if !crate::store::valid_id_strict(id) {
        bail!("bad persona id '{}'", id);
    }
    persona_store_in(&services.root())?
        .delete_async(&services.store_worker("persona"), id)
        .await?;
    bump_generation();
    Ok(())
}

/// What [`import`] did with one persona.
#[derive(Debug)]
pub enum Imported {
    Added(String),
    Updated(String),
    /// An identical persona is already here.
    Skipped(String),
}

impl Imported {
    pub fn id(&self) -> &str {
        match self {
            Imported::Added(id) | Imported::Updated(id) | Imported::Skipped(id) => id,
        }
    }
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Add a persona made elsewhere. Several personas may share a name (each gets
/// its own file, `alex.yaml`, `alex-2.yaml`, ...). A persona that is the same
/// in name, title and description as a saved one is skipped, so running an
/// import twice makes no copies. With `overwrite`, a saved persona with the
/// same name and title is replaced instead of getting a second one.
pub fn import(mut p: Persona, overwrite: bool) -> Result<Imported> {
    let all = list();
    if let Some(old) = all.iter().find(|o| {
        same_text(&o.name, &p.name)
            && same_text(&o.title, &p.title)
            && o.description.trim() == p.description.trim()
    }) {
        return Ok(Imported::Skipped(old.id.clone()));
    }
    if overwrite {
        if let Some(old) = all
            .iter()
            .find(|o| same_text(&o.name, &p.name) && same_text(&o.title, &p.title))
        {
            p.id = old.id.clone();
            save(&p)?;
            return Ok(Imported::Updated(p.id));
        }
    }
    p.id = persona_store()?.unique_seq(&crate::store::slug(&p.name, "persona", 40), &[]);
    save(&p)?;
    Ok(Imported::Added(p.id))
}

/// Make `id` active unless a persona was chosen before.
pub fn activate_if_unset(id: &str) -> Result<bool> {
    if active_id().is_some() {
        return Ok(false);
    }
    set_active(id)?;
    Ok(true)
}

// ---- reading SillyTavern's settings (for `import-st`) -----------------------

fn from_descriptor(avatar: &str, name: &str, d: &Value) -> Persona {
    Persona {
        id: avatar.to_string(),
        name: name.to_string(),
        title: jstr(d, "title"),
        description: jstr(d, "description"),
        position: ji64(d, "position", 0),
        depth: ji64(d, "depth", 2),
        role: ji64(d, "role", 0),
        lorebook: jstr(d, "lorebook"),
    }
}

/// The persona SillyTavern has active (its `user_avatar`).
fn st_current(settings: &Value) -> Persona {
    let null = Value::Null;
    let pu = settings.get("power_user").unwrap_or(&null);
    let avatar = jstr(settings, "user_avatar");
    let mapped = pu
        .get("personas")
        .map(|p| jstr(p, &avatar))
        .unwrap_or_default();
    let name = [mapped, jstr(settings, "username")]
        .into_iter()
        .find(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "User".to_string());
    match pu.get("persona_descriptions").and_then(|d| d.get(&avatar)) {
        Some(d) => from_descriptor(&avatar, &name, d),
        // Older settings: only the single active description exists.
        None => Persona {
            id: avatar,
            name,
            title: String::new(),
            description: jstr(pu, "persona_description"),
            position: ji64(pu, "persona_description_position", 0),
            depth: ji64(pu, "persona_description_depth", 2),
            role: ji64(pu, "persona_description_role", 0),
            lorebook: jstr(pu, "persona_description_lorebook"),
        },
    }
}

/// Every persona SillyTavern has (`power_user.personas`), with the avatar file
/// as the id, sorted by name. Empty when it has none, except that an old
/// single-persona settings.json with a description yields that one.
pub fn st_list(settings: &Value) -> Vec<Persona> {
    let null = Value::Null;
    let pu = settings.get("power_user").unwrap_or(&null);
    let descs = pu.get("persona_descriptions").unwrap_or(&null);
    let mut out: Vec<Persona> = pu
        .get("personas")
        .and_then(|p| p.as_object())
        .map(|m| {
            m.iter()
                .map(|(avatar, name)| {
                    let name = name.as_str().unwrap_or("").to_string();
                    let d = descs.get(avatar).unwrap_or(&null);
                    from_descriptor(avatar, &name, d)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|p| p.name.to_lowercase());
    if out.is_empty() {
        let p = st_current(settings);
        if !p.description.trim().is_empty() {
            out.push(p);
        }
    }
    out
}

/// The avatar id of the persona SillyTavern has active.
pub fn st_active_id(settings: &Value) -> String {
    st_current(settings).id
}

/// Write a persona's fields into `power_user` (what the prompt builders read).
#[cfg(test)]
pub(crate) fn write_fields(settings: &mut Value, p: &Persona) {
    settings["username"] = json!(p.name);
    crate::settings::PersonaInjection {
        description: p.description.clone(),
        position: p.position,
        depth: p.depth,
        role: p.role,
        lorebook: p.lorebook.clone(),
    }
    .write_into(settings);
}

/// One-line, shortened view of a persona's description.
pub fn brief(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max).collect();
        format!("{}\u{2026}", cut.trim_end())
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn persona_store_meets_the_store_contract() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-contract-persona-{}", uuid::Uuid::new_v4()));
        let p = Persona {
            id: "contract".into(),
            name: "Contract".into(),
            ..Default::default()
        };
        crate::store::contract::store_contract(&dir, "yaml", crate::store::IdRule::Strict, p);
    }
}
