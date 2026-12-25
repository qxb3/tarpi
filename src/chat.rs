//! Chat file model. Messages are kept as raw JSON so fields we don't know
//! about (written by the web UI or extensions) survive a load/save round trip.

use crate::jv::*;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// One message of a chat: the JSON object the web UI stores, with a type
/// around it so [`ChatState`] says what it holds.
///
/// The value inside is still raw JSON on purpose: fields tarpi does not know
/// (written by the web UI or extensions) have to survive a load / save round
/// trip untouched. What changes is that the key names live in one place — the
/// accessors below — instead of in every module that touches a chat, and a
/// `Vec<Message>` cannot be filled with headers, greetings or other JSON by
/// accident. `Message` derefs to `Value`, so the accessors that still take a
/// `&Value` work unchanged.
#[derive(Debug, Clone)]
pub struct Message {
    value: Value,
    /// Last compact on-disk form built from this message's content, shared
    /// across saves until the value is mutated. Cleared on every mutable
    /// access, so it never serves a stale serialization. Arc/Mutex keep
    /// `Message` Send so prompt building can move chats to blocking tasks.
    compact: Arc<Mutex<Option<Arc<Value>>>>,
}

impl Message {
    /// Wrap a message value read from a chat file.
    pub fn from_value(v: Value) -> Message {
        Message {
            value: v,
            compact: Arc::new(Mutex::new(None)),
        }
    }

    /// The message as the JSON object it is stored as.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// The message as the JSON object it is stored as, mutably.
    pub fn value_mut(&mut self) -> &mut Value {
        self.clear_compact();
        &mut self.value
    }

    /// Unwrap for storage (a chat file line).
    pub fn into_value(self) -> Value {
        self.value
    }

    fn clear_compact(&self) {
        *self.compact.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The compact on-disk form of this message (diffs instead of full
    /// swipe copies), computed once per content revision.
    fn compact_value(&self) -> Arc<Value> {
        if let Some(hit) = self
            .compact
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return hit;
        }
        let built = Arc::new(compact_message_value(&self.value));
        *self.compact.lock().unwrap_or_else(|e| e.into_inner()) = Some(built.clone());
        built
    }
}

impl PartialEq for Message {
    fn eq(&self, other: &Message) -> bool {
        self.value == other.value
    }
}

impl Serialize for Message {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.value.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Value::deserialize(deserializer).map(Message::from_value)
    }
}

impl From<Value> for Message {
    fn from(v: Value) -> Message {
        Message::from_value(v)
    }
}

impl From<Message> for Value {
    fn from(m: Message) -> Value {
        m.value
    }
}

impl Deref for Message {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.value
    }
}

impl DerefMut for Message {
    fn deref_mut(&mut self) -> &mut Value {
        self.value_mut()
    }
}

/// A message compares equal to the JSON it is stored as, so tests and
/// round-trip checks can compare against `json!({...})` directly.
impl PartialEq<Value> for Message {
    fn eq(&self, other: &Value) -> bool {
        &self.value == other
    }
}

impl PartialEq<Message> for Value {
    fn eq(&self, other: &Message) -> bool {
        self == &other.value
    }
}

/// `message["key"]`, as on the value it wraps.
impl std::ops::Index<&str> for Message {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        &self.value[key]
    }
}

impl std::ops::IndexMut<&str> for Message {
    fn index_mut(&mut self, key: &str) -> &mut Value {
        self.clear_compact();
        &mut self.value[key]
    }
}

/// Typed metadata of a chat header (`chat_metadata` inside the first line).
///
/// Unknown fields stay inside the private wrapped value so a round trip keeps
/// what the web UI or extensions wrote; known fields go through typed methods.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMetadata {
    inner: Value,
}

impl Default for ChatMetadata {
    fn default() -> ChatMetadata {
        ChatMetadata::new()
    }
}

impl From<Value> for ChatMetadata {
    fn from(v: Value) -> ChatMetadata {
        ChatMetadata::from_value(v)
    }
}

impl ChatMetadata {
    pub fn new() -> ChatMetadata {
        ChatMetadata {
            inner: json!({
                "chat_metadata": { "integrity": Uuid::new_v4().to_string() },
                "user_name": "unused",
                "character_name": "unused",
            }),
        }
    }

    pub fn from_value(v: Value) -> ChatMetadata {
        let inner = if v.is_object() { v } else { json!({}) };
        ChatMetadata { inner }
    }

    pub fn to_value(&self) -> Value {
        self.inner.clone()
    }

    fn meta(&self) -> Option<&Map<String, Value>> {
        self.inner.get("chat_metadata").and_then(|m| m.as_object())
    }

    pub fn ensure_metadata(&mut self) -> &mut Map<String, Value> {
        if !self.inner.is_object() {
            self.inner = json!({});
        }
        if !self
            .inner
            .get("chat_metadata")
            .map(|m| m.is_object())
            .unwrap_or(false)
        {
            self.inner["chat_metadata"] = json!({});
        }
        self.inner
            .get_mut("chat_metadata")
            .and_then(|m| m.as_object_mut())
            .expect("just ensured")
    }

    pub fn get_str(&self, key: &str) -> String {
        self.meta()
            .map(|m| jstr(&Value::Object(m.clone()), key))
            .unwrap_or_default()
    }

    pub fn get_i64(&self, key: &str, default: i64) -> i64 {
        self.meta()
            .map(|m| ji64(&Value::Object(m.clone()), key, default))
            .unwrap_or(default)
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.meta()
            .map(|m| jbool(&Value::Object(m.clone()), key, default))
            .unwrap_or(default)
    }

    pub fn set_str(&mut self, key: &str, value: &str) {
        self.ensure_metadata().insert(key.to_string(), json!(value));
    }

    pub fn set_i64(&mut self, key: &str, value: i64) {
        self.ensure_metadata().insert(key.to_string(), json!(value));
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.ensure_metadata().insert(key.to_string(), json!(value));
    }

    /// Per-chat tool override (`/tools on|off`), if one is stored.
    pub fn tools_override(&self) -> Option<bool> {
        self.meta()
            .and_then(|m| m.get("tarpi_tools"))
            .and_then(Value::as_bool)
    }

    /// Set (`Some`) or clear (`None`) this chat's tool override.
    pub fn set_tools_override(&mut self, value: Option<bool>) {
        match value {
            Some(v) => {
                self.ensure_metadata()
                    .insert("tarpi_tools".to_string(), json!(v));
            }
            None => {
                if let Some(m) = self
                    .inner
                    .get_mut("chat_metadata")
                    .and_then(Value::as_object_mut)
                {
                    m.remove("tarpi_tools");
                }
            }
        }
    }

    /// ST-style local variables (`chat_metadata.variables`), ordered by key.
    pub fn variables(&self) -> Vec<(String, String)> {
        let Some(vars) = self
            .meta()
            .and_then(|m| m.get("variables"))
            .and_then(|v| v.as_object())
        else {
            return Vec::new();
        };
        let mut out: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| {
                let s = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), s)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Replace `chat_metadata.variables` (empty removes the field). Existing
    /// non-string JSON values whose string form is unchanged are preserved
    /// (imported chats may carry numbers/arrays/objects).
    pub fn set_variables(&mut self, vars: &[(String, String)]) {
        if vars.is_empty() {
            self.ensure_metadata().remove("variables");
            return;
        }
        let existing = self
            .meta()
            .and_then(|m| m.get("variables"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let mut map = Map::new();
        for (k, v) in vars {
            if let Some(old) = existing.get(k) {
                let old_str = match old {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if old_str == *v {
                    map.insert(k.clone(), old.clone());
                    continue;
                }
            }
            map.insert(k.clone(), json!(v));
        }
        self.ensure_metadata()
            .insert("variables".to_string(), Value::Object(map));
    }

    /// Per-chat World Info timed-effect state (`sticky`/`cooldown`).
    pub fn lore_state(&self) -> crate::lorebook::LoreState {
        self.meta()
            .and_then(|m| m.get("tarpi_lore_state"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    pub fn set_lore_state(&mut self, state: &crate::lorebook::LoreState) {
        if state.is_empty() {
            if let Some(m) = self
                .inner
                .get_mut("chat_metadata")
                .and_then(Value::as_object_mut)
            {
                m.remove("tarpi_lore_state");
            }
            return;
        }
        if let Ok(v) = serde_json::to_value(state) {
            self.ensure_metadata()
                .insert("tarpi_lore_state".to_string(), v);
        }
    }

    pub fn is_one_shot(&self) -> bool {
        self.get_bool("tarpi_one_shot", false)
    }

    pub fn set_one_shot(&mut self) {
        self.set_bool("tarpi_one_shot", true);
    }

    #[cfg(test)]
    pub fn integrity(&self) -> Option<String> {
        let v = self.get_str("integrity");
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    }

    pub fn refresh_integrity(&mut self) {
        self.set_str("integrity", &Uuid::new_v4().to_string());
    }
}

pub struct ChatState {
    avatar: String,
    char_name: String,
    /// File name without the `.jsonl` extension.
    file: String,
    header: ChatMetadata,
    messages: Vec<Message>,
    /// Bumped by every mutating accessor: the render cache and the
    /// prompt fingerprint key on it instead of re-hashing every
    /// message's text on every frame/tick.
    rev: u64,
    /// Identity of this loaded chat instance (never reused): two loads
    /// of the same file differ here even at the same revision.
    instance: u64,
}

static NEXT_INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_instance() -> u64 {
    NEXT_INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A chat file name that is safe on every filesystem.
pub fn safe_name(char_name: &str) -> String {
    let safe: String = char_name
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    safe.trim().to_string()
}

/// Next free incremental chat name: `Tarpi01`, `Tarpi02`, ...
pub fn next_chat_name(char_name: &str, existing: &[String]) -> String {
    let safe = safe_name(char_name);
    let lower = safe.to_lowercase();
    let max = existing
        .iter()
        .filter_map(|id| {
            let l = id.to_lowercase();
            let rest = l.strip_prefix(lower.as_str())?;
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                rest.parse::<u64>().ok()
            } else {
                None
            }
        })
        .max()
        .unwrap_or(0);
    format!("{}{:02}", safe, max + 1)
}

/// File name (without `.jsonl`) of a chat entry: its `file_id`, or else its
/// `file_name` (the shape SillyTavern uses when listing chats).
pub fn file_id(c: &Value) -> String {
    let id = jstr(c, "file_id");
    if !id.is_empty() {
        return id;
    }
    jstr(c, "file_name").trim_end_matches(".jsonl").to_string()
}

const BACKUP_TAG: &str = "_before-summary";

/// On-disk key for the compact swipe list. The visible text stays in `mes`
/// (like SillyTavern's current swipe); alternatives are stored as line/byte
/// diffs against it instead of full copies, together with a hash of that base
/// text so a hand-edited `mes` is refused instead of reconstructing garbage.
/// Standard `swipes` arrays are still accepted on load (and win when both are
/// present), and are reconstructed into `swipes` in memory.
const DISK_SWIPES_KEY: &str = "tarpi_swipes";
const DISK_SWIPES_VERSION: u64 = 1;

fn split_lines_keep_newlines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

fn line_offsets(lines: &[&str]) -> Vec<usize> {
    let mut off = Vec::with_capacity(lines.len() + 1);
    let mut pos = 0usize;
    off.push(0);
    for l in lines {
        pos += l.len();
        off.push(pos);
    }
    off
}

/// Line pairs `(i, j)` of a longest common subsequence. Capped: a very large
/// changed block falls back to one replacement instead of a huge table.
const DIFF_CELL_LIMIT: usize = 500_000;

fn lcs_pairs(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let rows = a.len() + 1;
    let cols = b.len() + 1;
    if rows.saturating_mul(cols) > DIFF_CELL_LIMIT {
        return Vec::new();
    }
    let mut table = vec![0u32; rows * cols];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i * cols + j] = if a[i] == b[j] {
                table[(i + 1) * cols + j + 1] + 1
            } else {
                table[(i + 1) * cols + j].max(table[i * cols + j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * cols + j] >= table[i * cols + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn push_edit(edits: &mut Vec<Value>, base: &str, start: usize, end: usize, rep: &str) {
    // Trim the unchanged bytes inside a replaced span (e.g. one word changed
    // in a long paragraph that is a single line).
    let base_seg = &base[start..end];
    let mut pre = 0usize;
    for (x, y) in base_seg.chars().zip(rep.chars()) {
        if x != y {
            break;
        }
        pre += x.len_utf8();
    }
    let rest_base = &base_seg[pre..];
    let rest_rep = &rep[pre..];
    let mut suf = 0usize;
    let mut b_rev = rest_base.chars().rev();
    let mut r_rev = rest_rep.chars().rev();
    loop {
        match (b_rev.next(), r_rev.next()) {
            (Some(x), Some(y)) if x == y => suf += x.len_utf8(),
            _ => break,
        }
    }
    let new_start = start + pre;
    let new_end = end - suf;
    let new_rep = &rep[pre..rep.len() - suf];
    if new_start == new_end && new_rep.is_empty() {
        return;
    }
    edits.push(json!([new_start, new_end, new_rep]));
}

/// An alternative as edits `[start_byte, end_byte, replacement]` against the
/// current `mes`; `null` means identical to it.
fn diff_swipe(base: &str, alt: &str) -> Value {
    if base == alt {
        return Value::Null;
    }
    let a = split_lines_keep_newlines(base);
    let b = split_lines_keep_newlines(alt);
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let max_post = a.len().saturating_sub(pre).min(b.len().saturating_sub(pre));
    let mut post = 0usize;
    while post < max_post && a[a.len() - 1 - post] == b[b.len() - 1 - post] {
        post += 1;
    }
    let a_mid = &a[pre..a.len() - post];
    let b_mid = &b[pre..b.len() - post];
    let off = line_offsets(&a);
    let pairs = lcs_pairs(a_mid, b_mid);
    let mut edits: Vec<Value> = Vec::new();
    if pairs.is_empty() {
        let rep: String = b_mid.concat();
        push_edit(&mut edits, base, off[pre], off[a.len() - post], &rep);
    } else {
        let (mut pi, mut pj) = (0usize, 0usize);
        for (mi, mj) in pairs {
            if mi > pi || mj > pj {
                let rep: String = b_mid[pj..mj].concat();
                push_edit(&mut edits, base, off[pre + pi], off[pre + mi], &rep);
            }
            pi = mi + 1;
            pj = mj + 1;
        }
        if pi < a_mid.len() || pj < b_mid.len() {
            let rep: String = b_mid[pj..].concat();
            push_edit(
                &mut edits,
                base,
                off[pre + pi],
                off[pre + a_mid.len()],
                &rep,
            );
        }
    }
    Value::Array(edits)
}

fn compact_swipes(base: &str, swipes: &[Value]) -> Option<Value> {
    let mut alts = Vec::with_capacity(swipes.len());
    for s in swipes {
        let alt = s.as_str()?;
        alts.push(diff_swipe(base, alt));
    }
    Some(json!({
        "v": DISK_SWIPES_VERSION,
        "base": crate::mirror::hash_bytes(base.as_bytes()),
        "alts": alts,
    }))
}

fn expand_swipes(base: &str, compact: &Value) -> Option<Value> {
    let obj = compact.as_object()?;
    if obj.get("v")?.as_u64()? != DISK_SWIPES_VERSION {
        return None;
    }
    if obj.get("base")?.as_str()? != crate::mirror::hash_bytes(base.as_bytes()) {
        return None;
    }
    let entries = obj.get("alts")?.as_array()?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.is_null() {
            out.push(Value::String(base.to_string()));
            continue;
        }
        let edits = entry.as_array()?;
        let mut text = String::new();
        let mut pos = 0usize;
        for edit in edits {
            let parts = edit.as_array()?;
            if parts.len() != 3 {
                return None;
            }
            let start = usize::try_from(parts[0].as_u64()?).ok()?;
            let end = usize::try_from(parts[1].as_u64()?).ok()?;
            let rep = parts[2].as_str()?;
            if start < pos
                || end < start
                || end > base.len()
                || !base.is_char_boundary(start)
                || !base.is_char_boundary(end)
            {
                return None;
            }
            text.push_str(&base[pos..start]);
            text.push_str(rep);
            pos = end;
        }
        text.push_str(&base[pos..]);
        out.push(Value::String(text));
    }
    Some(Value::Array(out))
}

fn compact_branch_slot(slot: &Value) -> Value {
    let Value::Object(map) = slot else {
        return slot.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if k == "first" {
            out.insert(k.clone(), compact_message_value(v));
        } else if k == "tail" {
            if let Some(arr) = v.as_array() {
                out.insert(
                    k.clone(),
                    Value::Array(arr.iter().map(compact_message_value).collect()),
                );
            } else {
                out.insert(k.clone(), v.clone());
            }
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn compact_branch_value(branch: &Value) -> Value {
    let Value::Object(map) = branch else {
        return branch.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if k == "branches" {
            if let Some(arr) = v.as_array() {
                out.insert(
                    k.clone(),
                    Value::Array(arr.iter().map(compact_branch_slot).collect()),
                );
                continue;
            }
        } else if k == "other" {
            out.insert(k.clone(), compact_branch_slot(v));
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

/// One message as written to the chat file: full `swipes` are replaced by
/// diffs against `mes`, including inside stored summary-branch messages.
fn compact_message_value(v: &Value) -> Value {
    let Value::Object(map) = v else {
        return v.clone();
    };
    let mut out = Map::new();
    for (k, val) in map {
        match k.as_str() {
            DISK_SWIPES_KEY | "swipes" => {}
            BRANCH_KEY => {
                out.insert(k.clone(), compact_branch_value(val));
            }
            _ => {
                out.insert(k.clone(), val.clone());
            }
        }
    }
    if let Some(swipes) = map.get("swipes") {
        let compact = swipes
            .as_array()
            .and_then(|a| compact_swipes(map.get("mes").and_then(Value::as_str).unwrap_or(""), a));
        match compact {
            Some(c) => {
                out.insert(DISK_SWIPES_KEY.to_string(), c);
            }
            None => {
                out.insert("swipes".to_string(), swipes.clone());
            }
        }
    } else if let Some(existing) = map.get(DISK_SWIPES_KEY) {
        out.insert(DISK_SWIPES_KEY.to_string(), existing.clone());
    }
    Value::Object(out)
}

fn expand_branch_slot(slot: &Value) -> Value {
    let Value::Object(map) = slot else {
        return slot.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if k == "first" {
            out.insert(k.clone(), expand_message_value(v.clone()));
        } else if k == "tail" {
            if let Some(arr) = v.as_array() {
                out.insert(
                    k.clone(),
                    Value::Array(
                        arr.iter()
                            .map(|m| expand_message_value(m.clone()))
                            .collect(),
                    ),
                );
            } else {
                out.insert(k.clone(), v.clone());
            }
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn expand_branch_value(branch: &Value) -> Value {
    let Value::Object(map) = branch else {
        return branch.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if k == "branches" {
            if let Some(arr) = v.as_array() {
                out.insert(
                    k.clone(),
                    Value::Array(arr.iter().map(expand_branch_slot).collect()),
                );
                continue;
            }
        } else if k == "other" {
            out.insert(k.clone(), expand_branch_slot(v));
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

/// Expand compact swipe diffs back into the in-memory standard `swipes`
/// array, and the same for any messages stored in summary-branch slots.
/// A full standard `swipes` array wins over `tarpi_swipes` (an older build
/// may have written fresh swipes beside the stale compact copy). A compact
/// block whose base hash does not match `mes` (hand-edited text) is treated
/// as unreadable and dropped rather than reconstructing wrong alternatives.
fn expand_message_value(v: Value) -> Value {
    let Value::Object(mut map) = v else {
        return v;
    };
    let has_standard_swipes = map.get("swipes").is_some_and(Value::is_array);
    let compact = map.remove(DISK_SWIPES_KEY);
    if !has_standard_swipes {
        if let Some(compact) = compact {
            let base = map
                .get("mes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(swipes) = expand_swipes(&base, &compact) {
                map.insert("swipes".to_string(), swipes);
            }
        }
    }
    if let Some(branch) = map.remove(BRANCH_KEY) {
        map.insert(BRANCH_KEY.to_string(), expand_branch_value(&branch));
    }
    Value::Object(map)
}

/// Is this chat file one of the full-chat copies `/summarize` keeps
/// (`<chat>_before-summary`, `...2`, `...3`)? Those are not shown in `/chats`.
pub fn is_summary_backup(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    match l.rfind(BACKUP_TAG) {
        Some(i) => l[i + BACKUP_TAG.len()..]
            .chars()
            .all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// The backup copies of chat `file` among the chat file names `ids`, oldest
/// first (`<file>_before-summary`, then `...2`, `...3`).
pub fn backups_of(file: &str, ids: &[String]) -> Vec<String> {
    let base = format!("{}{}", file.to_ascii_lowercase(), BACKUP_TAG);
    let mut found: Vec<(u64, String)> = ids
        .iter()
        .filter_map(|id| {
            let l = id.to_ascii_lowercase();
            let rest = l.strip_prefix(&base)?;
            if rest.is_empty() {
                Some((1, id.clone()))
            } else if rest.chars().all(|c| c.is_ascii_digit()) {
                rest.parse::<u64>().ok().map(|n| (n, id.clone()))
            } else {
                None
            }
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, id)| id).collect()
}

impl ChatState {
    /// Build a chat from its parts (tests and imports at the boundary).
    #[cfg(test)]
    pub fn from_parts(
        avatar: &str,
        char_name: &str,
        file: &str,
        header: ChatMetadata,
        messages: Vec<Message>,
    ) -> ChatState {
        ChatState {
            avatar: avatar.to_string(),
            char_name: char_name.to_string(),
            file: file.to_string(),
            header,
            messages,
            rev: 0,
            instance: next_instance(),
        }
    }

    /// Monotonic revision of this chat's contents: changes whenever a
    /// mutating accessor was used. Keying caches/fingerprints on it
    /// avoids hashing every message's text per frame/tick.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// This loaded instance's unique id (see the `instance` field).
    pub fn instance(&self) -> u64 {
        self.instance
    }

    fn bump(&mut self) {
        self.rev += 1;
    }

    pub fn avatar(&self) -> &str {
        &self.avatar
    }

    pub fn char_name(&self) -> &str {
        &self.char_name
    }

    pub fn file(&self) -> &str {
        &self.file
    }

    pub fn header(&self) -> &ChatMetadata {
        &self.header
    }

    pub fn header_mut(&mut self) -> &mut ChatMetadata {
        self.bump();
        &mut self.header
    }

    /// The messages, read-only: mutating operations go through the methods
    /// below so header/message invariants stay inside this type.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    #[cfg(test)]
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    // The `*_mut` accessors bump the revision up front: callers mutate
    // through the returned reference, so this is the one place every
    // message edit (direct indexing, swipe helpers, ...) passes through.
    pub fn message_mut(&mut self, idx: usize) -> Option<&mut Message> {
        if idx < self.messages.len() {
            self.bump();
        }
        self.messages.get_mut(idx)
    }

    pub fn first_message_mut(&mut self) -> Option<&mut Message> {
        if !self.messages.is_empty() {
            self.bump();
        }
        self.messages.first_mut()
    }

    #[cfg(test)]
    pub fn last_message(&self) -> Option<&Message> {
        self.messages.last()
    }

    pub fn last_message_mut(&mut self) -> Option<&mut Message> {
        if !self.messages.is_empty() {
            self.bump();
        }
        self.messages.last_mut()
    }

    pub fn push_message(&mut self, message: impl Into<Message>) {
        self.bump();
        self.messages.push(message.into());
    }

    pub fn truncate_messages(&mut self, len: usize) {
        self.bump();
        self.messages.truncate(len);
    }

    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.bump();
        self.messages = messages;
    }

    /// Switch the summary branch held in the first message (`/branch`).
    pub fn switch_branch(&mut self, dir: i32) -> bool {
        let changed = switch_branch(&mut self.messages, dir);
        if changed {
            self.bump();
        }
        changed
    }

    /// Delete the active summary branch; returns `(was, left)`.
    pub fn delete_branch(&mut self) -> Option<(usize, usize)> {
        let out = delete_branch(&mut self.messages);
        if out.is_some() {
            self.bump();
        }
        out
    }

    pub fn new_empty(avatar: &str, char_name: &str, file: &str) -> ChatState {
        ChatState {
            avatar: avatar.to_string(),
            char_name: char_name.to_string(),
            file: file.to_string(),
            header: ChatMetadata::new(),
            messages: Vec::new(),
            rev: 0,
            instance: next_instance(),
        }
    }

    pub fn from_lines(avatar: &str, char_name: &str, file: &str, lines: Vec<Value>) -> ChatState {
        let mut header: Option<ChatMetadata> = None;
        let mut messages: Vec<Message> = Vec::new();
        for (idx, v) in lines.into_iter().enumerate() {
            if v.get("mes").is_some() {
                let msg = Message::from_value(expand_message_value(v));
                // Tool exchanges are turn-local and never replayed from a
                // saved chat; older files that stored them are cleaned on load.
                if !is_tool_trace(&msg) {
                    messages.push(msg);
                }
            } else if idx == 0 {
                header = Some(ChatMetadata::from_value(v));
            }
        }
        let mut header = header.unwrap_or_default();
        header.ensure_metadata();
        ChatState {
            avatar: avatar.to_string(),
            char_name: char_name.to_string(),
            file: file.to_string(),
            header,
            messages,
            rev: 0,
            instance: next_instance(),
        }
    }

    /// Is this chat marked `/one-shot`? (Kept in the chat file's metadata.)
    pub fn is_one_shot(&self) -> bool {
        self.header.is_one_shot()
    }

    pub fn set_one_shot(&mut self) {
        self.bump();
        self.header.set_one_shot();
    }

    /// The chat file's text (header + messages, one JSON value per line),
    /// serialized in place: no deep clone of every message's JSON just
    /// to hand the writer a snapshot (see `mark_dirty`).
    pub fn lines_text(&self) -> String {
        let mut out = serde_json::to_string(&self.header.inner).unwrap_or_default();
        for m in self.messages.iter().filter(|m| !is_tool_trace(m)) {
            out.push('\n');
            out.push_str(&serde_json::to_string(&*m.compact_value()).unwrap_or_default());
        }
        out
    }

    /// The header followed by every message: one JSON value per line of the
    /// `.jsonl` chat file. (Production saving uses `lines_text`.)
    #[cfg(test)]
    pub fn lines(&self) -> Vec<Value> {
        let persisted: Vec<&Message> = self.messages.iter().filter(|m| !is_tool_trace(m)).collect();
        let mut out = Vec::with_capacity(persisted.len() + 1);
        out.push(self.header.to_value());
        out.extend(persisted.into_iter().map(|m| (*m.compact_value()).clone()));
        out
    }

    /// The same lines with a fresh integrity id, to save the chat as a second
    /// file (a copy must not claim to be the file it was made from).
    pub fn copy_lines(&self) -> Vec<Value> {
        let mut header = self.header.clone();
        header.refresh_integrity();
        let persisted: Vec<&Message> = self.messages.iter().filter(|m| !is_tool_trace(m)).collect();
        let mut out = Vec::with_capacity(persisted.len() + 1);
        out.push(header.to_value());
        out.extend(persisted.into_iter().map(|m| (*m.compact_value()).clone()));
        out
    }

    /// Start index of the contiguous trailing tool-call/result rows, if any.
    pub fn trailing_tool_trace_start(&self) -> Option<usize> {
        let mut start = self.messages.len();
        while start > 0 && is_tool_trace(&self.messages[start - 1]) {
            start -= 1;
        }
        (start < self.messages.len()).then_some(start)
    }

    /// Remove every transient tool-call/result row from the in-memory chat
    /// (they are never saved; this clears a finished turn before the next).
    pub fn remove_tool_traces(&mut self) -> usize {
        let before = self.messages.len();
        self.messages.retain(|m| !is_tool_trace(m));
        let removed = before - self.messages.len();
        if removed > 0 {
            self.bump();
        }
        removed
    }

    /// Detach the trailing tool-call/result rows from the chat, keeping them
    /// for optional display after the final prose is committed.
    pub fn take_trailing_tool_traces(&mut self) -> Vec<Message> {
        let Some(start) = self.trailing_tool_trace_start() else {
            return Vec::new();
        };
        let taken = self.messages.split_off(start);
        self.bump();
        taken
    }

    /// Insert previously detached tool rows at `at` (for session display).
    pub fn insert_messages_at(&mut self, at: usize, msgs: Vec<Message>) {
        if msgs.is_empty() {
            return;
        }
        let at = at.min(self.messages.len());
        self.messages.splice(at..at, msgs);
        self.bump();
    }
}

// ---------------------------------------------------------------- accessors

pub fn mes(m: &Message) -> &str {
    m.get("mes").and_then(|x| x.as_str()).unwrap_or("")
}

pub fn is_user(m: &Message) -> bool {
    jbool(m, "is_user", false)
}

pub fn is_system(m: &Message) -> bool {
    jbool(m, "is_system", false)
}

/// Was this message written by the model (as opposed to a card greeting)?
/// Only a generated reply has `extra.api`; a greeting's `extra` is empty.
pub fn is_generated(m: &Message) -> bool {
    m.get("extra").and_then(|e| e.get("api")).is_some()
}

/// Tool calls attached to an assistant message (standard OpenAI `tool_calls`
/// array, also the on-disk shape).
pub fn has_tool_calls(m: &Message) -> bool {
    m.get("tool_calls")
        .and_then(|t| t.as_array())
        .is_some_and(|a| !a.is_empty())
}

pub fn tool_calls(m: &Message) -> Vec<crate::tools::ToolCall> {
    m.get("tool_calls")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<crate::tools::ToolCall>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// A message holding the result of one tool call (role `tool`).
pub fn is_tool_result(m: &Message) -> bool {
    m.get("role").and_then(|r| r.as_str()) == Some("tool")
        || m.get("tool_call_id")
            .and_then(|id| id.as_str())
            .is_some_and(|id| !id.is_empty())
}

pub fn tool_call_id(m: &Message) -> Option<&str> {
    m.get("tool_call_id").and_then(|v| v.as_str())
}

pub fn tool_name(m: &Message) -> &str {
    m.get("tool_name")
        .or_else(|| m.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

pub fn tool_error(m: &Message) -> bool {
    jbool(m, "tool_error", false)
}

/// A turn-local tool-call or tool-result row: never persisted to the chat
/// file and never replayed on a later user turn.
pub fn is_tool_trace(m: &Message) -> bool {
    is_tool_result(m) || has_tool_calls(m)
}
/// The nearest index at or before `keep` where truncating leaves no
/// assistant tool call without its complete set of tool results. Tool
/// results are only valid as a block right after the calls that asked for
/// them, so cutting inside such a block backs up past the whole call turn.
pub fn tool_safe_keep(messages: &[Message], keep: usize) -> usize {
    let mut keep = keep.min(messages.len());
    loop {
        if keep == 0 {
            return 0;
        }
        let last = &messages[keep - 1];
        if has_tool_calls(last) {
            keep -= 1;
            continue;
        }
        if is_tool_result(last) {
            let mut start = keep;
            while start > 0 && is_tool_result(&messages[start - 1]) {
                start -= 1;
            }
            let expected = if start > 0 && has_tool_calls(&messages[start - 1]) {
                Some(tool_calls(&messages[start - 1]).len())
            } else {
                None
            };
            if expected == Some(keep - start) {
                return keep;
            }
            keep = start;
            if keep > 0 && has_tool_calls(&messages[keep - 1]) {
                keep -= 1;
            }
            continue;
        }
        return keep;
    }
}

pub fn name(m: &Message) -> String {
    jstr(m, "name")
}

/// `(current, total)` swipe position, 0-based current. `None` when the
/// message has no swipes.
pub fn swipe_pos(m: &Message) -> Option<(usize, usize)> {
    let total = m.get("swipes")?.as_array()?.len();
    if total == 0 {
        return None;
    }
    let cur = ji64(m, "swipe_id", 0).max(0) as usize;
    Some((cur.min(total - 1), total))
}

// ------------------------------------------------------------- constructors

pub fn user_message(name: &str, text: &str) -> Message {
    json!({
        "name": name,
        "is_user": true,
        "is_system": false,
        "send_date": now_iso(),
        "mes": text,
        "extra": {},
    })
    .into()
}

pub fn assistant_message(
    name: &str,
    text: &str,
    model: &str,
    started: &str,
    finished: &str,
) -> Message {
    let extra = json!({ "api": "openai", "model": model });
    json!({
        "name": name,
        "is_user": false,
        "is_system": false,
        "send_date": started,
        "gen_started": started,
        "gen_finished": finished,
        "mes": text,
        "extra": extra,
        "swipe_id": 0,
        "swipes": [text],
        "swipe_info": [{
            "send_date": started,
            "gen_started": started,
            "gen_finished": finished,
            "extra": extra,
        }],
    })
    .into()
}

/// An assistant turn that requested one or more tools. `text` is any prose
/// the model wrote alongside the calls (possibly empty).
pub fn assistant_tool_call_message(
    name: &str,
    text: &str,
    calls: &[crate::tools::ToolCall],
    model: &str,
    started: &str,
    finished: &str,
) -> Message {
    let extra = json!({ "api": "openai", "model": model });
    json!({
        "role": "assistant",
        "name": name,
        "is_user": false,
        "is_system": false,
        "send_date": started,
        "gen_started": started,
        "gen_finished": finished,
        "mes": text,
        "extra": extra,
        "tool_calls": calls,
        "swipe_id": 0,
        "swipes": [text],
        "swipe_info": [{
            "send_date": started,
            "gen_started": started,
            "gen_finished": finished,
            "extra": extra,
        }],
    })
    .into()
}

/// A local tool result answering one model tool call.
pub fn tool_result_message(
    tool_call_id: &str,
    tool_name: &str,
    content: &str,
    is_error: bool,
) -> Message {
    json!({
        "role": "tool",
        "name": tool_name,
        "tool_call_id": tool_call_id,
        "tool_name": tool_name,
        "tool_error": is_error,
        "is_user": false,
        "is_system": false,
        "send_date": now_iso(),
        "mes": content,
        "extra": {},
    })
    .into()
}

/// First message of a new chat. Alternate greetings become swipes, like the web UI.
pub fn greeting_message(name: &str, greetings: &[String]) -> Message {
    let now = now_iso();
    let first = greetings.first().cloned().unwrap_or_default();
    let infos: Vec<Value> = greetings
        .iter()
        .map(|_| {
            json!({
                "send_date": now,
                "gen_started": now,
                "gen_finished": now,
                "extra": {},
            })
        })
        .collect();
    json!({
        "name": name,
        "is_user": false,
        "is_system": false,
        "send_date": now,
        "mes": first,
        "extra": {},
        "swipe_id": 0,
        "swipes": greetings,
        "swipe_info": infos,
    })
    .into()
}

// ------------------------------------------------------------------- swipes

fn ensure_swipes(m: &mut Message) {
    if m.get("swipes").and_then(|s| s.as_array()).is_none() {
        let text = mes(m).to_string();
        m["swipes"] = json!([text]);
        m["swipe_id"] = json!(0);
    }
    if m.get("swipe_info").and_then(|s| s.as_array()).is_none() {
        m["swipe_info"] = json!([]);
    }
}

/// Add greetings as extra swipes of a message without changing what it shows
/// (used to give an older chat the card's alternate greetings).
pub fn add_greeting_swipes(m: &mut Message, extra: &[String]) {
    ensure_swipes(m);
    let now = now_iso();
    let sent = m.get("send_date").cloned().unwrap_or_else(|| json!(now));
    let have = m["swipes"].as_array().map(|a| a.len()).unwrap_or(0);
    let info = |date: &Value| {
        json!({
            "send_date": date,
            "gen_started": date,
            "gen_finished": date,
            "extra": {},
        })
    };
    // Keep swipe_info lined up with swipes.
    if let Some(a) = m["swipe_info"].as_array_mut() {
        while a.len() < have {
            a.push(info(&sent));
        }
    }
    let stamp = json!(now);
    for t in extra {
        if let Some(a) = m["swipes"].as_array_mut() {
            a.push(json!(t));
        }
        if let Some(a) = m["swipe_info"].as_array_mut() {
            a.push(info(&stamp));
        }
    }
}

/// Make swipe `idx` the visible one (copies its text and metadata into the message).
pub fn set_swipe(m: &mut Message, idx: usize) {
    let text = m
        .get("swipes")
        .and_then(|s| s.as_array())
        .and_then(|a| a.get(idx))
        .and_then(|t| t.as_str())
        .map(|t| t.to_string());
    let Some(text) = text else { return };
    m["mes"] = json!(text);
    m["swipe_id"] = json!(idx);
    let info = m
        .get("swipe_info")
        .and_then(|a| a.as_array())
        .and_then(|a| a.get(idx))
        .cloned();
    if let Some(info) = info {
        for key in ["send_date", "gen_started", "gen_finished", "extra"] {
            if let Some(v) = info.get(key) {
                m[key] = v.clone();
            }
        }
    }
}

/// Append a freshly generated swipe and show it.
pub fn add_swipe(m: &mut Message, text: &str, model: &str, started: &str, finished: &str) {
    ensure_swipes(m);
    if let Some(a) = m["swipes"].as_array_mut() {
        a.push(json!(text));
    }
    let n = m["swipes"].as_array().map(|a| a.len()).unwrap_or(1);
    let filler = json!({
        "send_date": started,
        "gen_started": started,
        "gen_finished": started,
        "extra": {},
    });
    let info = json!({
        "send_date": started,
        "gen_started": started,
        "gen_finished": finished,
        "extra": { "api": "openai", "model": model },
    });
    if let Some(a) = m["swipe_info"].as_array_mut() {
        while a.len() + 1 < n {
            a.push(filler.clone());
        }
        a.push(info);
    }
    set_swipe(m, n - 1);
}

/// The reasoning stored on a message (its current swipe's `extra`), shown
/// dimmed above the reply and never sent back as part of the text.
pub fn reasoning_of(m: &Message) -> Option<&str> {
    m.get("extra")
        .and_then(|e| e.get("reasoning"))
        .and_then(|r| r.as_str())
        .filter(|r| !r.trim().is_empty())
}

/// Set (or, with `None`/blank, clear) a reply's reasoning on the message
/// and on its current swipe's info, so flipping swipes keeps each reply's
/// own thoughts with it and a regenerated reply never inherits stale ones.
pub fn set_reasoning(m: &mut Message, reasoning: Option<&str>) {
    fn apply(extra: &mut Value, reasoning: Option<&str>) {
        match reasoning.filter(|r| !r.trim().is_empty()) {
            Some(r) => extra["reasoning"] = json!(r),
            None => {
                if let Some(obj) = extra.as_object_mut() {
                    obj.remove("reasoning");
                }
            }
        }
    }
    if m.get("extra").is_none() {
        m["extra"] = json!({});
    }
    if let Some(extra) = m.get_mut("extra") {
        apply(extra, reasoning);
    }
    let idx = crate::jv::ji64(m, "swipe_id", 0).max(0) as usize;
    if let Some(info) = m
        .get_mut("swipe_info")
        .and_then(|s| s.as_array_mut())
        .and_then(|a| a.get_mut(idx))
    {
        if info.get("extra").is_none() {
            info["extra"] = json!({});
        }
        if let Some(extra) = info.get_mut("extra") {
            apply(extra, reasoning);
        }
    }
}

/// Replace a message with a freshly generated reply and drop every swipe it
/// had: afterwards it has exactly one swipe (what /regen and Ctrl+R do).
pub fn reset_swipes(m: &mut Message, text: &str, model: &str, started: &str, finished: &str) {
    let extra = json!({ "api": "openai", "model": model });
    m["mes"] = json!(text);
    m["send_date"] = json!(started);
    m["gen_started"] = json!(started);
    m["gen_finished"] = json!(finished);
    m["extra"] = extra.clone();
    m["swipe_id"] = json!(0);
    m["swipes"] = json!([text]);
    m["swipe_info"] = json!([{
        "send_date": started,
        "gen_started": started,
        "gen_finished": finished,
        "extra": extra,
    }]);
}

// ----------------------------------------------------------------- branches

/// Field on a chat's first message that makes the chat branched (see
/// `with_summary_branch`). Unknown fields survive a save / load round trip, so
/// the web UI simply ignores it. Shape: `{ "active": n, "branches": [slot, ..] }`
/// where a slot is `{ "first": message, "tail": [messages] }` and the slot of
/// the active branch is `null` (its messages are the visible ones).
pub const BRANCH_KEY: &str = "tarpi_branch";

/// `(active, total)` branch position, 0-based active, `None` when the chat
/// has no branches. Branch 0 is the actual conversation, every other branch a
/// `/summarize` summary, oldest first.
pub fn branch_pos(first: &Message) -> Option<(usize, usize)> {
    let b = first.get(BRANCH_KEY)?;
    if let Some(arr) = b.get("branches").and_then(|x| x.as_array()) {
        if arr.len() < 2 {
            return None;
        }
        let active = (ji64(b, "active", 0).max(0) as usize).min(arr.len() - 1);
        let ok = arr
            .iter()
            .enumerate()
            .all(|(i, s)| i == active || s.get("first").is_some_and(|f| f.is_object()));
        return if ok { Some((active, arr.len())) } else { None };
    }
    // Older format: just two branches, `{ "active": n, "other": slot }`.
    b.get("other")?.get("first")?.as_object()?;
    Some((if ji64(b, "active", 0) == 1 { 1 } else { 0 }, 2))
}

/// A summary branch is showing (not the actual conversation).
pub fn is_summary_branch(first: &Message) -> bool {
    matches!(branch_pos(first), Some((a, _)) if a >= 1)
}

/// The active branch and the slots of all branches (the active one is `null`).
fn take_slots(first: &Message) -> Option<(usize, Vec<Value>)> {
    let (active, _) = branch_pos(first)?;
    let b = first.get(BRANCH_KEY)?;
    if let Some(arr) = b.get("branches").and_then(|x| x.as_array()) {
        return Some((active, arr.clone()));
    }
    let mut slots = vec![Value::Null, Value::Null];
    slots[1 - active] = b.get("other")?.clone();
    Some((active, slots))
}

/// Remove the branch field from a first message.
fn strip_branch(m: &mut Message) {
    if let Some(o) = m.as_object_mut() {
        o.remove(BRANCH_KEY);
    }
}

/// Show the next (`dir` > 0) or previous branch, wrapping around: the visible
/// messages are stored in the branch they belong to and the other branch's
/// messages are shown. Returns false (and changes nothing) for a chat without
/// branches.
pub fn switch_branch(messages: &mut Vec<Message>, dir: i32) -> bool {
    let Some(first) = messages.first() else {
        return false;
    };
    let Some((active, mut slots)) = take_slots(first) else {
        return false;
    };
    let total = slots.len();
    let target = if dir < 0 {
        (active + total - 1) % total
    } else {
        (active + 1) % total
    };
    if target == active {
        return false;
    }
    let mut cur_first = messages[0].clone();
    strip_branch(&mut cur_first);
    let cur_tail: Vec<Message> = messages.drain(1..).collect();
    slots[active] = json!({ "first": cur_first, "tail": cur_tail });
    let slot = std::mem::replace(&mut slots[target], Value::Null);
    let mut next_first = Message::from_value(slot.get("first").cloned().unwrap_or(Value::Null));
    let next_tail: Vec<Message> = slot
        .get("tail")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(Message::from_value)
        .collect();
    strip_branch(&mut next_first);
    next_first[BRANCH_KEY] = json!({ "active": target, "branches": slots });
    let mut out = vec![next_first];
    out.extend(next_tail);
    *messages = out;
    true
}

/// Delete the branch that is showing and show the one before it (or, for the
/// first, the one after it). Returns the branch now showing and how many
/// branches are left as `(active, total)`; with one left the chat is no
/// longer branched. `None` (nothing changed) for a chat without branches.
pub fn delete_branch(messages: &mut Vec<Message>) -> Option<(usize, usize)> {
    let (active, mut slots) = take_slots(messages.first()?)?;
    slots.remove(active);
    let target = active.saturating_sub(1).min(slots.len() - 1);
    let slot = std::mem::replace(&mut slots[target], Value::Null);
    let mut next_first = Message::from_value(slot.get("first").cloned().unwrap_or(Value::Null));
    let next_tail: Vec<Message> = slot
        .get("tail")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(Message::from_value)
        .collect();
    strip_branch(&mut next_first);
    let total = slots.len();
    if total >= 2 {
        next_first[BRANCH_KEY] = json!({ "active": target, "branches": slots });
    }
    let mut out = vec![next_first];
    out.extend(next_tail);
    *messages = out;
    Some((target, total))
}

/// The messages of a chat after `/summarize`: a new branch is added after
/// the existing ones and shown, holding just one message, the summary. Every
/// branch that was there (the conversation, earlier summaries, and what was
/// said after them) stays whole. The summary is of the branch that was
/// showing.
pub fn with_summary_branch(
    messages: &[Message],
    name: &str,
    summary: &str,
    model: &str,
    started: &str,
    finished: &str,
) -> Vec<Message> {
    let Some(first) = messages.first() else {
        return Vec::new();
    };
    let (active, mut slots) = take_slots(first).unwrap_or((0, vec![Value::Null]));
    let mut cur_first = first.clone();
    strip_branch(&mut cur_first);
    slots[active] = json!({ "first": cur_first, "tail": messages[1..].to_vec() });
    slots.push(Value::Null);
    let new_active = slots.len() - 1;

    // Name, avatar and the like come from the conversation's first message.
    let template = slots[0]
        .get("first")
        .filter(|m| {
            let m = Message::from_value((*m).clone());
            !is_user(&m) && !is_system(&m)
        })
        .cloned();
    let info = json!({
        "send_date": started,
        "gen_started": started,
        "gen_finished": finished,
        "extra": { "api": "openai", "model": model },
    });
    let mut m = template.unwrap_or_else(|| {
        json!({
            "name": name,
            "is_user": false,
            "is_system": false,
        })
    });
    m["send_date"] = json!(started);
    m["gen_started"] = json!(started);
    m["gen_finished"] = json!(finished);
    m["extra"] = info["extra"].clone();
    m["mes"] = json!(summary);
    m["swipe_id"] = json!(0);
    m["swipes"] = json!([summary]);
    m["swipe_info"] = json!([info]);
    m[BRANCH_KEY] = json!({ "active": new_active, "branches": slots });
    vec![Message::from_value(m)]
}

// ------------------------------------------------------------------ editing

/// Tidy text before it is stored: no `\r`, no trailing spaces on any line, and
/// no blank space or empty lines at the start or end.
pub fn tidy(text: &str) -> String {
    let s = text.replace('\r', "");
    let lines: Vec<&str> = s.split('\n').map(|l| l.trim_end()).collect();
    lines.join("\n").trim().to_string()
}

/// Replace the text of a message (and of the swipe it is showing).
pub fn set_text(m: &mut Message, text: &str) {
    let id = ji64(m, "swipe_id", 0).max(0) as usize;
    m["mes"] = json!(text);
    if let Some(slot) = m
        .get_mut("swipes")
        .and_then(|s| s.as_array_mut())
        .and_then(|a| a.get_mut(id))
    {
        *slot = json!(text);
    }
}

/// Record when a message (and its current swipe) was last generated into.
pub fn touch_finished(m: &mut Message, finished: &str) {
    let id = ji64(m, "swipe_id", 0).max(0) as usize;
    m["gen_finished"] = json!(finished);
    if let Some(info) = m
        .get_mut("swipe_info")
        .and_then(|s| s.as_array_mut())
        .and_then(|a| a.get_mut(id))
    {
        info["gen_finished"] = json!(finished);
    }
}

/// Glue a continuation onto the text it continues. A space is added when
/// the old text ended a sentence/quote/emphasis and the new text starts
/// right against it, or when the cut fell at a word boundary — both sides
/// complete dictionary words (`…soft my` + `Her forehead…` joins with a
/// space, not `myHer`). A reply cut off mid-word (`…letter insi` + `de`)
/// is joined as is.
/// Drop a repeated-overlap prefix from a continuation chunk: when the
/// model restarts from somewhere inside the original instead of carrying
/// on after it, the chunk begins with a suffix of `orig` (`…slide from
/// his` + `*Her hands slide from his shoulders…` — even with the opener
/// restated). The longest such overlap at a word boundary, at least two
/// words of it, is stripped; a single repeated word is left alone.
pub fn strip_overlap<'a>(orig: &str, chunk: &'a str) -> &'a str {
    const MIN_OVERLAP: usize = 8;
    // Only the tail of a long original can plausibly be echoed back.
    let tail_start = {
        let mut i = orig.len().saturating_sub(2000);
        while i < orig.len() && !orig.is_char_boundary(i) {
            i += 1;
        }
        i
    };
    // Word-start positions in the tail, earliest (longest overlap) first.
    let starts: Vec<usize> = orig[tail_start..]
        .char_indices()
        .filter(|&(off, c)| {
            let pos = tail_start + off;
            c.is_alphabetic()
                && (pos == 0
                    || orig[..pos].chars().next_back().is_some_and(|p| {
                        p.is_whitespace() || matches!(p, '"' | '*' | '\u{201c}' | '(')
                    }))
        })
        .map(|(off, _)| tail_start + off)
        .collect();
    // Try the chunk as-is, then with a restated opener (`*`/`"`) skipped.
    let mut effs: Vec<&str> = vec![chunk];
    if let Some(rest) = chunk.strip_prefix(['*', '"', '\u{201c}']) {
        effs.push(rest);
    }
    for eff in effs {
        for &pos in &starts {
            let cand = &orig[pos..];
            if cand.len() < MIN_OVERLAP || !cand.contains(' ') {
                continue;
            }
            if let Some(rest) = eff.strip_prefix(cand) {
                return rest;
            }
        }
    }
    chunk
}

pub fn join_continuation(orig: &str, chunk: &str) -> String {
    let chunk = strip_overlap(orig, chunk.trim_end());
    let punct_space = match (orig.chars().last(), chunk.chars().next()) {
        (Some(a), Some(b)) => {
            matches!(
                a,
                '.' | '!' | '?' | '"' | '\u{201D}' | '*' | ')' | '\u{2026}' | '~'
            ) && !b.is_whitespace()
                && !matches!(
                    b,
                    '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '\u{2026}'
                )
        }
        _ => false,
    };
    if punct_space || word_boundary(orig, chunk) {
        format!("{} {}", orig, chunk)
    } else {
        format!("{}{}", orig, chunk)
    }
}

/// Did the cut between `orig` and `chunk` fall at a word boundary? The
/// trailing word of the old text is a complete dictionary word, and the
/// new text starts a fresh word, a number, or an opening quote/emphasis
/// mark (`…shifts` + `"-I'll…` needs its space; `…cat` + `s are…` must
/// not get one). A mid-word cut fails the first check (the fragment is
/// not a word), a cut after a whole word whose continuation is a suffix
/// fails the second (`cat` + `s`, where `s` is no word).
fn word_boundary(orig: &str, chunk: &str) -> bool {
    let (Some(last), Some(first)) = (orig.chars().last(), chunk.chars().next()) else {
        return false;
    };
    if !last.is_alphabetic() {
        return false;
    }
    let last_word: String = orig
        .chars()
        .rev()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>()
        .to_lowercase();
    if !crate::spell::is_dictionary_word(&last_word) {
        return false;
    }
    if first.is_ascii_digit() || matches!(first, '"' | '\u{201c}' | '*' | '\u{2018}') {
        // A number, or an opener (quote/emphasis) starting fresh speech
        // or narration right after a complete word: space before it.
        return true;
    }
    if !first.is_alphabetic() {
        return false;
    }
    let first_word: String = chunk
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .to_lowercase();
    crate::spell::is_dictionary_word(&first_word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convo() -> Vec<Message> {
        vec![
            greeting_message("Tarpi", &["Hello".to_string(), "Hi there".to_string()]),
            user_message("Me", "one"),
            assistant_message("Tarpi", "two", "m", "t0", "t1"),
            user_message("Me", "three"),
        ]
    }

    #[test]
    fn join_continuation_strips_a_repeated_overlap() {
        // The model restarts from the original (opener restated or not)
        // instead of carrying on: the echo is dropped, on the display
        // path and at finish alike (both go through here).
        assert_eq!(
            join_continuation(
                "*Her hands slide from his",
                "*Her hands slide from his shoulders down his arms,"
            ),
            "*Her hands slide from his shoulders down his arms,"
        );
        assert_eq!(
            join_continuation(
                "Her hands slide from his",
                "*Her hands slide from his shoulders down his arms,"
            ),
            "Her hands slide from his shoulders down his arms,"
        );
        // A repeated last sentence, not the whole original.
        assert_eq!(
            join_continuation(
                "She pauses. Her hands slide from his",
                "Her hands slide from his shoulders down his arms,"
            ),
            "She pauses. Her hands slide from his shoulders down his arms,"
        );
        // No echo: joined as before.
        assert_eq!(
            join_continuation("the letter insi", "de was dated"),
            "the letter inside was dated"
        );
    }

    #[test]
    fn only_a_model_reply_counts_as_generated() {
        assert!(!is_generated(&greeting_message(
            "Tarpi",
            &["Hello".to_string()]
        )));
        assert!(!is_generated(&user_message("Me", "one")));
        assert!(is_generated(&assistant_message(
            "Tarpi", "two", "m", "t0", "t1"
        )));
    }

    #[test]
    fn summary_branch_keeps_the_whole_conversation() {
        let mut v = with_summary_branch(&convo(), "Tarpi", "THE SUMMARY", "m", "t0", "t1");
        assert_eq!(v.len(), 1);
        assert_eq!(mes(&v[0]), "THE SUMMARY");
        assert_eq!(branch_pos(&v[0]), Some((1, 2)));
        assert!(is_summary_branch(&v[0]));
        assert_eq!(swipe_pos(&v[0]), Some((0, 1)));

        // Branch 0 is the conversation as it was, greeting swipes included.
        assert!(switch_branch(&mut v, -1));
        assert_eq!(v.len(), 4);
        assert_eq!(branch_pos(&v[0]), Some((0, 2)));
        assert!(!is_summary_branch(&v[0]));
        assert_eq!(mes(&v[0]), "Hello");
        assert_eq!(swipe_pos(&v[0]), Some((0, 2)));
        assert_eq!(mes(&v[3]), "three");

        // And on to the summary again (wraps around).
        assert!(switch_branch(&mut v, 1));
        assert_eq!(v.len(), 1);
        assert_eq!(mes(&v[0]), "THE SUMMARY");
    }

    #[test]
    fn each_branch_keeps_its_own_messages() {
        let mut v = with_summary_branch(&convo(), "Tarpi", "S", "m", "t0", "t1");
        v.push(user_message("Me", "after the summary"));
        assert!(switch_branch(&mut v, 1));
        assert_eq!(v.len(), 4);
        assert!(switch_branch(&mut v, 1));
        assert_eq!(v.len(), 2);
        assert_eq!(mes(&v[1]), "after the summary");
    }

    #[test]
    fn every_summarize_adds_a_branch() {
        // From the conversation, then from the first summary, then from the conversation again.
        let v1 = with_summary_branch(&convo(), "Tarpi", "FIRST", "m", "t0", "t1");
        assert_eq!(branch_pos(&v1[0]), Some((1, 2)));
        let mut v2 = v1.clone();
        v2.push(user_message("Me", "more"));
        let v2 = with_summary_branch(&v2, "Tarpi", "SECOND", "m", "t2", "t3");
        assert_eq!(v2.len(), 1);
        assert_eq!(mes(&v2[0]), "SECOND");
        assert_eq!(branch_pos(&v2[0]), Some((2, 3)));

        let mut v = v2;
        assert!(switch_branch(&mut v, -1));
        assert_eq!((mes(&v[0]), v.len()), ("FIRST", 2));
        assert_eq!(branch_pos(&v[0]), Some((1, 3)));
        assert!(switch_branch(&mut v, -1));
        assert_eq!((mes(&v[0]), v.len()), ("Hello", 4));

        // Summarizing the conversation again adds a fourth branch; nothing is lost.
        let mut v = with_summary_branch(&v, "Tarpi", "THIRD", "m", "t4", "t5");
        assert_eq!(branch_pos(&v[0]), Some((3, 4)));
        assert!(switch_branch(&mut v, 1)); // wraps to the conversation
        assert_eq!(v.len(), 4);
        assert!(switch_branch(&mut v, 1)); // first summary
        assert_eq!((mes(&v[0]), v.len()), ("FIRST", 2));
        assert_eq!(mes(&v[1]), "more");
        assert!(switch_branch(&mut v, 1)); // second summary
        assert_eq!(mes(&v[0]), "SECOND");
    }

    #[test]
    fn the_older_two_branch_format_still_loads() {
        let full = convo();
        let mut old = with_summary_branch(&full, "Tarpi", "S", "m", "t0", "t1");
        let other = {
            let b = &old[0][BRANCH_KEY]["branches"][0];
            b.clone()
        };
        old[0][BRANCH_KEY] = json!({ "active": 1, "other": other });
        assert_eq!(branch_pos(&old[0]), Some((1, 2)));
        assert!(switch_branch(&mut old, 1));
        assert_eq!(old.len(), 4);
        assert_eq!(branch_pos(&old[0]), Some((0, 2)));
    }

    #[test]
    fn deleting_a_branch_shows_the_previous_one() {
        let v1 = with_summary_branch(&convo(), "Tarpi", "FIRST", "m", "t0", "t1");
        let mut v = with_summary_branch(&v1, "Tarpi", "SECOND", "m", "t2", "t3");
        assert_eq!(branch_pos(&v[0]), Some((2, 3)));
        assert_eq!(delete_branch(&mut v), Some((1, 2)));
        assert_eq!(mes(&v[0]), "FIRST");
        assert_eq!(branch_pos(&v[0]), Some((1, 2)));
        // One branch left: the chat is a plain chat again.
        assert_eq!(delete_branch(&mut v), Some((0, 1)));
        assert_eq!(v.len(), 4);
        assert_eq!(branch_pos(&v[0]), None);
        assert!(v[0].get(BRANCH_KEY).is_none());
        assert_eq!(delete_branch(&mut v), None);
        assert_eq!(v.len(), 4);
    }

    #[test]
    fn no_branches_no_switch() {
        let mut v = convo();
        assert!(!switch_branch(&mut v, 1));
        assert_eq!(v.len(), 4);
        assert_eq!(branch_pos(&v[0]), None);
    }

    #[test]
    fn chat_metadata_round_trips_unknown_fields() {
        let mut m = ChatMetadata::from_value(json!({
            "chat_metadata": {
                "integrity": "abc",
                "note_prompt": "keep it slow",
                "custom_extension": {"x": 1}
            },
            "user_name": "Me",
            "unknown_header": [1, 2]
        }));
        assert_eq!(m.integrity().as_deref(), Some("abc"));
        assert_eq!(m.get_str("note_prompt"), "keep it slow");
        m.set_i64("note_depth", 3);
        m.set_one_shot();
        assert!(m.is_one_shot());
        let v = m.to_value();
        assert_eq!(v["chat_metadata"]["custom_extension"]["x"], json!(1));
        assert_eq!(v["unknown_header"], json!([1, 2]));
        assert_eq!(v["user_name"], json!("Me"));
        assert_eq!(v["chat_metadata"]["note_depth"], json!(3));
        m.refresh_integrity();
        assert_ne!(m.integrity().as_deref(), Some("abc"));
    }

    #[test]
    fn revision_bumps_on_every_mutation_and_instances_differ() {
        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        let r0 = c.revision();
        c.push_message(user_message("U", "hi"));
        assert!(c.revision() > r0);
        let r1 = c.revision();
        c.message_mut(0).unwrap()["mes"] = json!("edited");
        assert!(c.revision() > r1, "mutating through message_mut bumps");
        let r2 = c.revision();
        c.header_mut().set_str("note_prompt", "slow");
        assert!(c.revision() > r2, "header_mut bumps");
        // A fresh load of the same file is a different instance, and
        // lines_text matches the lines() serialization.
        let other = ChatState::from_lines("A.png", "Al", "A01", c.lines());
        assert_ne!(other.instance(), c.instance());
        assert_eq!(other.lines_text(), c.lines_text());
        let joined = other
            .lines()
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(other.lines_text(), joined);

        // merged: chat_state_methods_keep_header_and_messages_together

        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        c.push_message(user_message("U", "hi"));
        c.push_message(assistant_message("Al", "hello", "m", "t", "t"));
        assert_eq!(c.message_count(), 2);
        assert_eq!(mes(c.last_message().unwrap()), "hello");
        c.header_mut().set_str("note_prompt", "slow");
        assert_eq!(c.header().get_str("note_prompt"), "slow");
        c.truncate_messages(1);
        assert_eq!(c.message_count(), 1);
        c.set_messages(Vec::new());
        assert!(c.messages().is_empty());
    }

    #[test]
    fn chat_metadata_variables_round_trip() {
        let mut m = ChatMetadata::new();
        m.set_variables(&[("b".into(), "2".into()), ("a".into(), "1".into())]);
        assert_eq!(
            m.variables(),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string())
            ]
        );
        let v = m.to_value();
        assert_eq!(v["chat_metadata"]["variables"]["a"], json!("1"));
        m.set_variables(&[]);
        assert!(m.variables().is_empty());
        assert!(m.to_value()["chat_metadata"].get("variables").is_none());
    }

    #[test]
    fn swipe_diffs_reconstruct_text_including_unicode_and_empty_values() {
        let bases = [
            "",
            "a",
            "a\nb\nc",
            "héllo 世界\nsecond line\n",
            "same\nsame\nsame",
        ];
        let alts = [
            "",
            "a",
            "b",
            "a\nx\nc",
            "a\nb\nc\nd",
            "héllo!\n世界\n",
            "世界\n",
            "same\n",
            "new\nsame\nsame",
            "same\nsame\nsame",
        ];
        for base in bases {
            for alt in alts {
                let diff = diff_swipe(base, alt);
                let compact = json!({
                    "v": DISK_SWIPES_VERSION,
                    "base": crate::mirror::hash_bytes(base.as_bytes()),
                    "alts": [diff],
                });
                let v = expand_swipes(base, &compact).unwrap();
                let expanded = v[0].as_str().unwrap().to_string();
                assert_eq!(expanded, alt, "base={base:?} alt={alt:?}");
                // A different visible text invalidates the block.
                if base != alt {
                    let edited = format!("{base}!edited");
                    assert!(expand_swipes(&edited, &compact).is_none());
                }
            }
        }
    }

    #[test]
    fn saved_chats_store_swipe_diffs_and_load_full_swipes_again() {
        let shared_tail = "This is the shared ending of the response.\nAnother long shared line.\n";
        let base = format!("Opening line.\nThe middle sentence.\n{shared_tail}");
        let alt1 = format!("Opening line.\nA changed middle sentence.\n{shared_tail}");
        let alt2 = "A completely different reply.\nWith a second line.\n".to_string();
        let alt3 = format!("{base}An extra paragraph at the end.\n");
        let mut m = assistant_message("Al", &base, "m", "t0", "t1");
        add_swipe(&mut m, &alt1, "m", "t2", "t3");
        add_swipe(&mut m, &alt2, "m", "t4", "t5");
        add_swipe(&mut m, &alt3, "m", "t6", "t7");
        set_swipe(&mut m, 1);
        m["custom_field"] = json!({"kept": true});

        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        c.push_message(m.clone());
        let text = c.lines_text();
        let saved: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let saved_msg = &saved[1];
        assert!(saved_msg.get("swipes").is_none(), "full swipes not written");
        let compact_obj = saved_msg["tarpi_swipes"].as_object().unwrap();
        assert_eq!(compact_obj["v"], json!(DISK_SWIPES_VERSION));
        assert_eq!(
            compact_obj["base"].as_str().unwrap(),
            crate::mirror::hash_bytes(alt1.as_bytes())
        );
        let compact = compact_obj["alts"].as_array().unwrap();
        assert_eq!(compact.len(), 4);
        assert!(compact[1].is_null(), "the visible swipe equals mes");
        // The near-identical swipe stores only its small middle difference.
        let edits = compact[0].as_array().unwrap();
        assert_eq!(edits.len(), 1);
        let replacement = edits[0][2].as_str().unwrap();
        assert!(replacement.len() < alt1.len() / 3, "{replacement:?}");
        assert!(
            serde_json::to_string(saved_msg).unwrap().len()
                < serde_json::to_string(m.value()).unwrap().len(),
            "saved message is smaller than the full swipe copies"
        );
        assert_eq!(saved_msg["custom_field"], json!({"kept": true}));

        let reloaded = ChatState::from_lines("A.png", "Al", "A01", saved);
        let got = reloaded.messages().first().unwrap();
        assert_eq!(
            got.get("swipes").and_then(|v| v.as_array()).unwrap().len(),
            4
        );
        assert_eq!(
            got["swipes"], m["swipes"],
            "swipe texts round-trip in order"
        );
        assert_eq!(got["swipe_id"], json!(1));
        assert_eq!(got["swipe_info"], m["swipe_info"]);
        assert_eq!(got["custom_field"], m["custom_field"]);
        assert_eq!(reloaded.lines_text(), c.lines_text());
    }

    #[test]
    fn standard_sillytavern_swipes_still_load() {
        let lines = vec![
            json!({"chat_metadata": {"integrity": "abc"}}),
            json!({
                "name": "Al",
                "is_user": false,
                "mes": "Second take.",
                "swipe_id": 1,
                "swipes": ["First take.", "Second take."],
                "swipe_info": [
                    {"send_date": "t0", "extra": {}},
                    {"send_date": "t1", "extra": {"api": "openai", "model": "m"}}
                ],
                "extra": {}
            }),
        ];
        let loaded = ChatState::from_lines("A.png", "Al", "A01", lines);
        let m = loaded.messages().first().unwrap();
        assert_eq!(m["swipes"], json!(["First take.", "Second take."]));
        assert_eq!(m["swipe_id"], json!(1));
        assert_eq!(mes(m), "Second take.");
    }

    #[test]
    fn hand_editing_mes_invalidates_compact_swipes() {
        let mut m = assistant_message("Al", "First take.", "m", "t0", "t1");
        add_swipe(&mut m, "Second take.", "m", "t2", "t3");
        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        c.push_message(m);
        let mut saved: Vec<Value> = c
            .lines_text()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        saved[1]["mes"] = json!("Hand-edited visible text.");
        let loaded = ChatState::from_lines("A.png", "Al", "A01", saved);
        let got = loaded.messages().first().unwrap();
        assert_eq!(mes(got), "Hand-edited visible text.");
        assert!(got.get("swipes").is_none(), "bad diffs are not guessed");
        assert!(got.get("tarpi_swipes").is_none());
    }

    #[test]
    fn full_swipes_win_over_stale_compact_diffs() {
        let lines = vec![
            json!({"chat_metadata": {"integrity": "abc"}}),
            json!({
                "name": "Al",
                "is_user": false,
                "mes": "Second take.",
                "swipe_id": 1,
                "swipes": ["First take.", "Second take."],
                "swipe_info": [],
                "extra": {},
                "tarpi_swipes": {
                    "v": DISK_SWIPES_VERSION,
                    "base": crate::mirror::hash_bytes(b"old base"),
                    "alts": [null, null]
                }
            }),
        ];
        let loaded = ChatState::from_lines("A.png", "Al", "A01", lines);
        let got = loaded.messages().first().unwrap();
        assert_eq!(got["swipes"], json!(["First take.", "Second take."]));
        assert!(got.get("tarpi_swipes").is_none());
        // The next save rebuilds diffs from the full swipes, not the stale copy.
        let saved: Vec<Value> = loaded
            .lines_text()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(saved[1].get("swipes").is_none());
        let reloaded = ChatState::from_lines("A.png", "Al", "A01", saved);
        assert_eq!(
            reloaded.messages()[0]["swipes"],
            json!(["First take.", "Second take."])
        );
    }

    #[test]
    fn compact_form_is_cached_until_the_message_mutates() {
        let mut m = assistant_message("Al", "Same line.\nSecond line.", "m", "t0", "t1");
        add_swipe(&mut m, "Same line.\nChanged second line.", "m", "t2", "t3");
        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        c.push_message(m);
        let before = c.lines_text();
        let a = c.messages()[0].compact_value();
        let b = c.messages()[0].compact_value();
        assert!(std::sync::Arc::ptr_eq(&a, &b), "cached until mutated");
        assert_eq!(c.lines_text(), before);

        let msg = c.message_mut(0).unwrap();
        set_text(msg, "completely rewritten visible text");
        assert!(
            msg.compact.lock().unwrap().is_none(),
            "mutation clears the cache"
        );
        let after = c.lines_text();
        assert_ne!(after, before);
        let saved: Vec<Value> = after
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let loaded = ChatState::from_lines("A.png", "Al", "A01", saved);
        let got = &loaded.messages()[0];
        assert_eq!(mes(got), "completely rewritten visible text");
        assert_eq!(got["swipe_id"], json!(1));
        assert_eq!(got["swipes"][0], json!("Same line.\nSecond line."));
        assert_eq!(got["swipes"][1], json!("completely rewritten visible text"));
    }

    #[test]
    fn summary_branch_slots_round_trip_compact_swipes() {
        let mut greets = vec!["First greeting paragraph.".to_string()];
        greets.push("First greeting paragraph. With an alternate ending.".to_string());
        let convo = vec![
            greeting_message("Al", &greets),
            user_message("Me", "hello"),
            assistant_message("Al", "reply", "m", "t", "t"),
        ];
        let branched = with_summary_branch(&convo, "Al", "SUMMARY", "m", "t0", "t1");
        let mut lines = vec![json!({"chat_metadata": {"integrity": "abc"}})];
        lines.extend(branched.iter().map(|m| m.value().clone()));
        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        // Build via the real loader so both sides start from the same shape.
        let c0 = ChatState::from_lines("A.png", "Al", "A01", lines);
        c.set_messages(c0.messages().to_vec());
        let text = c.lines_text();
        let saved: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let slot = &saved[1]["tarpi_branch"]["branches"][0];
        assert!(slot["first"].get("swipes").is_none());
        assert!(slot["first"]["tarpi_swipes"].is_object());
        let reloaded = ChatState::from_lines("A.png", "Al", "A01", saved);
        let first = &reloaded.messages()[0];
        let original_first = &branched[0];
        assert_eq!(
            original_first[BRANCH_KEY]["branches"][0]["first"]["swipes"],
            first[BRANCH_KEY]["branches"][0]["first"]["swipes"]
        );
        assert_eq!(
            original_first[BRANCH_KEY]["branches"][0]["first"]["swipe_id"],
            first[BRANCH_KEY]["branches"][0]["first"]["swipe_id"]
        );
        assert_eq!(reloaded.lines_text(), text);
    }

    #[test]
    fn set_variables_preserves_imported_non_string_values() {
        let mut m = ChatMetadata::new();
        m.ensure_metadata().insert(
            "variables".into(),
            json!({"arr": [1, 2], "num": 5, "txt": "old"}),
        );
        let vars = m.variables();
        assert_eq!(
            vars,
            vec![
                ("arr".to_string(), "[1,2]".to_string()),
                ("num".to_string(), "5".to_string()),
                ("txt".to_string(), "old".to_string()),
            ]
        );
        m.set_variables(&vars);
        let v = m.to_value();
        assert_eq!(v["chat_metadata"]["variables"]["arr"], json!([1, 2]));
        assert_eq!(v["chat_metadata"]["variables"]["num"], json!(5));
        // Changed values become strings again.
        let changed = vec![("num".to_string(), "6".to_string())];
        m.set_variables(&changed);
        assert_eq!(
            m.to_value()["chat_metadata"]["variables"]["num"],
            json!("6")
        );
        assert!(m.to_value()["chat_metadata"]["variables"]
            .get("arr")
            .is_none());
    }

    #[test]
    fn tool_call_and_result_messages_are_turn_local_not_persisted() {
        let calls = vec![crate::tools::ToolCall::new(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1"}"#,
        )];
        let mut chat = ChatState::new_empty("A.png", "Al", "A01");
        chat.push_message(user_message("Me", "Roll for me"));
        chat.push_message(assistant_tool_call_message(
            "Al", "", &calls, "m", "t0", "t1",
        ));
        chat.push_message(tool_result_message(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1","rolls":[2,5],"total":8}"#,
            false,
        ));
        // In memory they render, but saving writes only the real messages.
        assert_eq!(chat.messages().len(), 3);
        let text = chat.lines_text();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "header + user message only");
        let loaded = ChatState::from_lines("A.png", "Al", "A01", lines);
        let msgs = loaded.messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(mes(&msgs[0]), "Roll for me");

        // A legacy file that still contains tool rows is cleaned on load.
        let legacy = vec![
            json!({"chat_metadata": {}}),
            serde_json::to_value(user_message("Me", "Roll for me")).unwrap(),
            serde_json::to_value(assistant_tool_call_message(
                "Al", "", &calls, "m", "t0", "t1",
            ))
            .unwrap(),
            serde_json::to_value(tool_result_message(
                "call_1",
                crate::tools::ROLL_DICE,
                r#"{"total":8}"#,
                false,
            ))
            .unwrap(),
        ];
        let cleaned = ChatState::from_lines("A.png", "Al", "A01", legacy);
        assert_eq!(cleaned.messages().len(), 1);
        assert!(!cleaned.messages().iter().any(is_tool_trace));
    }

    #[test]
    fn tool_safe_keep_never_orphans_calls_or_results() {
        let calls = vec![
            crate::tools::ToolCall::new("c1", "roll_dice", "{}"),
            crate::tools::ToolCall::new("c2", "get_time", "{}"),
        ];
        let mut c = ChatState::new_empty("A.png", "Al", "A01");
        c.push_message(user_message("Me", "hi"));
        c.push_message(assistant_tool_call_message(
            "Al", "", &calls, "m", "t0", "t1",
        ));
        c.push_message(tool_result_message("c1", "roll_dice", "{}", false));
        c.push_message(tool_result_message("c2", "get_time", "{}", false));
        let msgs = c.messages();
        assert_eq!(tool_safe_keep(msgs, 4), 4, "complete call+results kept");
        assert_eq!(
            tool_safe_keep(msgs, 3),
            1,
            "partial results drop the call turn"
        );
        assert_eq!(
            tool_safe_keep(msgs, 2),
            1,
            "a call without results is dropped"
        );
        assert_eq!(tool_safe_keep(msgs, 1), 1, "plain user message is safe");
    }
}
