//! Card macros and placeholders.
//!
//! The prompt that is actually sent to the backend is built in `textgen`
//! (context and instruct templates, persona, system prompt, example dialogue,
//! Author's Note, lorebooks, vector memory, history trimming — and, when an
//! RP preset is active, its ordered prompt blocks). This file keeps what
//! that builder and the rest of the app share:
//!
//! - `{{macro}}` substitution (`subst`, `subst_card`, `subst_display`),
//!   including the old `<USER>` / `<BOT>` placeholders many cards still use;
//! - the stateful variant (`subst_s` with a `MacroState`) that evaluates
//!   SillyTavern preset variables (`{{ .setting_x = 1 }}`, `{{if .x}}…`)
//!   for the preset builder only — plain `subst` is unchanged;
//! - cutting `//` and `/* */` card notes out of what the model sees
//!   (`strip_comments`, `strip_card_comments`);
//! - `est_tokens`, the characters-per-token estimate.
//!
//! Not supported: group chats. (Summaries are separate chat branches, see
//! `summary`; vector memory is in `memory`.)

use crate::cardedit::comment_ranges;
use crate::character::Character;
use crate::textgen::replace_ci;
use chrono::Local;
use serde::ser::{Serialize, Serializer};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct ChatMsg {
    pub role: String,
    pub content: String,
    pub name: Option<String>,
    /// OpenAI-style function tool calls attached to an assistant turn.
    pub tool_calls: Vec<crate::tools::ToolCall>,
    /// Set on a `tool` role message: the call it answers.
    pub tool_call_id: Option<String>,
    /// Internal tool name for providers that need it (Gemini functionResponse).
    pub tool_name: Option<String>,
    /// True when the tool result is an error (Anthropic `is_error`).
    pub tool_error: bool,
    /// Model-readable image attachments inlined into this message.
    pub attachments: Vec<crate::media::MediaAttachment>,
    /// True only for a real user chat-history turn: local image paths from
    /// card/lorebook/preset or assistant text are never read from disk.
    pub local_media_trusted: bool,
}

impl Serialize for ChatMsg {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let len = 2
            + usize::from(self.name.is_some())
            + usize::from(!self.tool_calls.is_empty())
            + usize::from(self.tool_call_id.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry("role", &self.role)?;
        // OpenAI expects null content on an assistant tool-call turn with no
        // prose; ordinary messages keep their string content. With inlined
        // media the content is an array of text + image_url parts.
        if !self.attachments.is_empty() {
            let mut parts: Vec<serde_json::Value> = Vec::new();
            if !self.content.is_empty() {
                parts.push(serde_json::json!({"type": "text", "text": self.content}));
            }
            for a in &self.attachments {
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": {"url": a.data_uri()},
                }));
            }
            map.serialize_entry("content", &parts)?;
        } else if self.content.is_empty() && !self.tool_calls.is_empty() {
            map.serialize_entry("content", &serde_json::Value::Null)?;
        } else {
            map.serialize_entry("content", &self.content)?;
        }
        if let Some(name) = &self.name {
            map.serialize_entry("name", name)?;
        }
        if !self.tool_calls.is_empty() {
            let wire: Vec<serde_json::Value> =
                self.tool_calls.iter().map(|c| c.to_wire_value()).collect();
            map.serialize_entry("tool_calls", &wire)?;
        }
        if let Some(id) = &self.tool_call_id {
            map.serialize_entry("tool_call_id", id)?;
        }
        map.end()
    }
}

// ------------------------------------------------------------------ macros

#[derive(Default, Clone)]
pub struct Ctx {
    pub user: String,
    pub char_name: String,
    pub description: String,
    pub personality: String,
    pub scenario: String,
    pub persona: String,
    pub mes_examples: String,
    pub last_message: String,
    pub last_user_message: String,
    pub last_char_message: String,
    pub original: String,
    /// Character card fields exposed as ST macro names.
    pub char_prompt: String,
    pub char_instruction: String,
    pub char_depth_prompt: String,
    pub creator_notes: String,
    pub char_version: String,
    pub first_message: String,
    pub alternate_greetings: Vec<String>,
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// `{{name::arg}}`, `{{name:arg}}` or `{{name arg}}`: returns `arg`.
fn macro_arg<'a>(t: &'a str, name: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(t, name)?;
    if let Some(r) = rest.strip_prefix("::") {
        Some(r)
    } else if let Some(r) = rest.strip_prefix(':') {
        Some(r)
    } else if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

pub(crate) fn rand_below(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    // Unbiased draw from the OS CSPRNG (ring), with a clock-seeded fallback
    // only if the system random source is unavailable.
    let modulus = n as u64;
    let limit = u64::MAX - (u64::MAX % modulus);
    let rng = ring::rand::SystemRandom::new();
    let mut bytes = [0u8; 8];
    for _ in 0..8 {
        if ring::rand::SecureRandom::fill(&rng, &mut bytes).is_ok() {
            let v = u64::from_le_bytes(bytes);
            if v < limit {
                return (v % modulus) as usize;
            }
        } else {
            break;
        }
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    let mut x = STATE.load(Ordering::Relaxed) ^ nanos ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    (x % modulus) as usize
}

/// Upper bounds for dice formulas: a roll must stay small enough for
/// `rand_below`/`i64` arithmetic to be exact and must never wrap.
pub(crate) const MAX_DICE_COUNT: usize = 100;
pub(crate) const MAX_DICE_SIDES: usize = 1_000_000;

/// `{{roll:1d6}}`, `{{roll:d20}}`, `{{roll:20}}`, with an optional `+N` / `-N`.
fn roll_dice(formula: &str) -> Option<String> {
    roll_dice_detail(formula).map(|(_, total)| total.to_string())
}

/// The individual dice and total of a dice formula (shared with the tool).
/// Invalid/capped formulas and values that would overflow return `None`
/// instead of panicking or wrapping.
pub(crate) fn roll_dice_detail(formula: &str) -> Option<(Vec<i64>, i64)> {
    let f: String = formula.chars().filter(|c| !c.is_whitespace()).collect();
    let f = f.to_lowercase();
    let (body, modifier) = match f.find(['+', '-']) {
        Some(i) if i > 0 => (&f[..i], f[i..].parse::<i64>().ok()?),
        _ => (f.as_str(), 0),
    };
    let (count, sides) = match body.split_once('d') {
        Some((c, s)) => (
            if c.is_empty() {
                1
            } else {
                c.parse::<usize>().ok()?
            },
            s.parse::<usize>().ok()?,
        ),
        None => (1, body.parse::<usize>().ok()?),
    };
    if count == 0 || count > MAX_DICE_COUNT || sides == 0 || sides > MAX_DICE_SIDES {
        return None;
    }
    let mut rolls = Vec::with_capacity(count);
    let mut total = modifier;
    for _ in 0..count {
        let roll = rand_below(sides) as i64 + 1;
        rolls.push(roll);
        total = total.checked_add(roll)?;
    }
    Some((rolls, total))
}

/// `{{time_UTC+2}}`: the current time at a UTC offset.
fn utc_time(offset: &str) -> Option<String> {
    let hours: i64 = if offset.trim().is_empty() {
        0
    } else {
        offset.trim().parse().ok()?
    };
    if hours.abs() > 14 {
        return None;
    }
    let t = chrono::Utc::now() + chrono::Duration::hours(hours);
    Some(t.format("%-I:%M %p").to_string())
}

const TRIM_MARK: &str = "\u{1}TRIM\u{1}";

fn expand_macro(inner: &str, c: &Ctx) -> Option<String> {
    expand_macro_depth(inner, c, 0)
}

fn expand_macro_depth(inner: &str, c: &Ctx, depth: usize) -> Option<String> {
    if depth >= 32 {
        return None;
    }
    let expanded_owned;
    let t = if inner.contains("{{") {
        expanded_owned = subst_depth(inner, c, &|s| s.to_string(), depth + 1);
        expanded_owned.trim()
    } else {
        inner.trim()
    };
    if t.starts_with("//") {
        return Some(String::new());
    }
    if let Some(rest) = macro_arg(t, "random") {
        let rest = rest.trim_start_matches(':');
        let items: Vec<&str> = if rest.contains("::") {
            rest.split("::").collect()
        } else {
            rest.split(',').collect()
        };
        let items: Vec<&str> = items
            .into_iter()
            .map(|x| x.trim())
            .filter(|x| !x.is_empty())
            .collect();
        if items.is_empty() {
            return Some(String::new());
        }
        return Some(items[rand_below(items.len())].to_string());
    }
    if let Some(rest) = macro_arg(t, "roll") {
        return roll_dice(rest.trim_start_matches(':'));
    }
    if let Some(rest) = macro_arg(t, "reverse") {
        return Some(rest.trim().chars().rev().collect());
    }
    if let Some(rest) = strip_prefix_ci(t, "time_utc") {
        return utc_time(rest);
    }
    if let Some(rest) = macro_arg(t, "space") {
        let n = rest.trim().parse::<usize>().unwrap_or(1).min(1000);
        return Some(" ".repeat(n));
    }
    if let Some(rest) = macro_arg(t, "newline") {
        let n = rest.trim().parse::<usize>().unwrap_or(1).min(1000);
        return Some("\n".repeat(n));
    }
    if let Some(rest) =
        strip_prefix_ci(t, "greeting").or_else(|| strip_prefix_ci(t, "charfirstmessage"))
    {
        let idx = rest
            .trim_start_matches(':')
            .trim()
            .parse::<usize>()
            .unwrap_or(0);
        return Some(if idx == 0 {
            c.first_message.clone()
        } else {
            c.alternate_greetings
                .get(idx - 1)
                .cloned()
                .unwrap_or_default()
        });
    }
    if strip_prefix_ci(t, "banned ").is_some() {
        return Some(String::new());
    }
    let lower = t.to_lowercase();
    let now = Local::now();
    let out = match lower.as_str() {
        "noop" => String::new(),
        "user" => c.user.clone(),
        "char" | "bot" | "group" | "charifnotgroup" => c.char_name.clone(),
        "description" | "chardescription" => c.description.clone(),
        "personality" | "charpersonality" => c.personality.clone(),
        "scenario" | "charscenario" => c.scenario.clone(),
        "persona" => c.persona.clone(),
        "mesexamples" | "mesexamplesraw" => c.mes_examples.clone(),
        "original" => c.original.clone(),
        "lastmessage" => c.last_message.clone(),
        "lastusermessage" => c.last_user_message.clone(),
        "lastcharmessage" => c.last_char_message.clone(),
        "charprompt" | "systemprompt" => c.char_prompt.clone(),
        "charinstruction" | "charjailbreak" => c.char_instruction.clone(),
        "chardepthprompt" => c.char_depth_prompt.clone(),
        "charcreatornotes" | "creatornotes" => c.creator_notes.clone(),
        "charversion" | "version" => c.char_version.clone(),
        "firstmessage" => c.first_message.clone(),
        "input" => String::new(),
        "newline" => "\n".to_string(),
        "trim" => TRIM_MARK.to_string(),
        "time" => now.format("%-I:%M %p").to_string(),
        "date" => now.format("%B %-d, %Y").to_string(),
        "weekday" => now.format("%A").to_string(),
        "isotime" => now.format("%H:%M").to_string(),
        "isodate" => now.format("%Y-%m-%d").to_string(),
        _ => return None,
    };
    Some(out)
}

fn apply_trim(s: String) -> String {
    if !s.contains(TRIM_MARK) {
        return s;
    }
    let parts: Vec<&str> = s.split(TRIM_MARK).collect();
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        let mut seg: &str = part;
        if i > 0 {
            seg = seg.trim_start_matches('\n');
        }
        if i + 1 < parts.len() {
            seg = seg.trim_end_matches('\n');
        }
        out.push_str(seg);
    }
    out
}

/// Find the closing `}}` of a macro whose opening `{{` was just consumed,
/// skipping nested `{{...}}` pairs (arguments and conditions can contain
/// macros).
/// If `bytes[i]` starts a quoted segment with a matching closing quote,
/// returns the index just after that quote. Escaped quotes are skipped.
/// Whether the quote byte at `i` opens a quoted segment (an apostrophe
/// inside a word like `don't` is literal text, not a quote).
fn quote_open(bytes: &[u8], i: usize) -> bool {
    match bytes.get(i) {
        Some(b'"') => true,
        Some(b'\'') => i == 0 || !bytes[i - 1].is_ascii_alphanumeric(),
        _ => false,
    }
}

fn skip_quoted(bytes: &[u8], i: usize) -> Option<usize> {
    let q = *bytes.get(i)?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    let mut j = i + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == q {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

pub(crate) fn find_macro_end(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if quote_open(bytes, i) {
            if let Some(next) = skip_quoted(bytes, i) {
                i = next;
                continue;
            }
        }
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'}' && bytes[i + 1] == b'}' {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Split `text` on the first top-level `::` (not inside `{{...}}`).
fn split_top_double_colon(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if quote_open(bytes, i) {
            if let Some(next) = skip_quoted(bytes, i) {
                i = next;
                continue;
            }
        }
        if i + 1 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'}' && bytes[i + 1] == b'}' {
            depth = depth.saturating_sub(1);
            i += 2;
            continue;
        }
        if depth == 0 && i + 1 < bytes.len() && bytes[i] == b':' && bytes[i + 1] == b':' {
            return Some((&text[..i], &text[i + 2..]));
        }
        i += 1;
    }
    None
}

/// Replace `{{macro}}` placeholders. Unknown macros are left untouched.
pub fn subst(text: &str, c: &Ctx) -> String {
    subst_with_post(text, c, &|s| s.to_string())
}

/// [`subst`] with a post-processor applied to every substituted macro value
/// (ST's `substituteParams(..., postProcessFn)`; used by regex scripts for
/// the ESCAPED `substituteRegex` mode).
pub fn subst_with_post(text: &str, c: &Ctx, post: &dyn Fn(&str) -> String) -> String {
    subst_depth(text, c, post, 0)
}

fn subst_depth(text: &str, c: &Ctx, post: &dyn Fn(&str) -> String, depth: usize) -> String {
    if depth >= 32 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let escaped = start > 0 && rest.as_bytes()[start - 1] == b'\\';
        let prefix_end = if escaped { start - 1 } else { start };
        out.push_str(&rest[..prefix_end]);
        let after = &rest[start + 2..];
        match find_macro_end(after) {
            Some(end) => {
                let inner = &after[..end];
                if escaped {
                    out.push_str("{{");
                    out.push_str(inner);
                    out.push_str("}}");
                } else {
                    match expand_macro_depth(inner, c, depth) {
                        Some(rep) => out.push_str(&post(&rep)),
                        None => {
                            out.push_str("{{");
                            out.push_str(inner);
                            out.push_str("}}");
                        }
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                if escaped {
                    out.push_str(&rest[start - 1..]);
                } else {
                    out.push_str(&rest[start..]);
                }
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    apply_trim(legacy_tags(out, &c.user, &c.char_name))
}

/// Is a preset variable's value "on" for `{{if .name}}`? Undefined, empty,
/// `0` and `false` are off; anything else is on.
pub fn truthy_value(v: &str) -> bool {
    let t = v.trim();
    !(t.is_empty() || t == "0" || t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("off"))
}

/// Variables a preset sets and tests (`{{ .setting_x = 1 }}`,
/// `{{if .setting_x}}`, …), carried across the blocks of one prompt build
/// in order. [`subst`] does not use this; [`subst_s`] does, which is how the
/// preset builder (and only it) evaluates those macros, so every existing
/// caller keeps today's behaviour byte for byte.
#[derive(Debug, Clone, Default)]
pub struct MacroState {
    /// Local (chat-scoped) variables.
    vars: HashMap<String, String>,
    /// Variable names in first-assignment order.
    order: Vec<String>,
    /// Global variables (persisted across chats).
    globals: HashMap<String, String>,
    global_order: Vec<String>,
    /// Problems worth showing (unclosed `{{if}}`, depth caps), deduped.
    pub warnings: Vec<String>,
    /// Variables read before anything assigned them (lint material).
    pub unassigned_reads: Vec<String>,
    /// Active recursive macro expansion depth (guards nested conditionals).
    depth: usize,
}

impl MacroState {
    pub fn new() -> MacroState {
        MacroState::default()
    }

    /// Seed a state from persisted local/global variables. Entries keep
    /// their order; duplicate names resolve to the last value.
    pub fn from_lists(local: &[(String, String)], global: &[(String, String)]) -> MacroState {
        let mut s = MacroState::new();
        for (k, v) in local {
            s.set(k, v);
        }
        for (k, v) in global {
            s.set_global(k, v);
        }
        s
    }

    fn warn(&mut self, msg: &str) {
        if !self.warnings.iter().any(|w| w == msg) {
            self.warnings.push(msg.to_string());
        }
    }

    pub fn set(&mut self, name: &str, value: &str) {
        if !self.vars.contains_key(name) {
            self.order.push(name.to_string());
        }
        self.vars.insert(name.to_string(), value.to_string());
    }

    pub fn set_global(&mut self, name: &str, value: &str) {
        if !self.globals.contains_key(name) {
            self.global_order.push(name.to_string());
        }
        self.globals.insert(name.to_string(), value.to_string());
    }

    #[cfg(test)]
    fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(|s| s.as_str())
    }

    fn read(&mut self, name: &str) -> String {
        match self.vars.get(name) {
            Some(v) => v.clone(),
            None => {
                if !self.unassigned_reads.iter().any(|n| n == name) {
                    self.unassigned_reads.push(name.to_string());
                }
                String::new()
            }
        }
    }

    fn read_global(&mut self, name: &str) -> String {
        match self.globals.get(name) {
            Some(v) => v.clone(),
            None => {
                let key = format!("${name}");
                if !self.unassigned_reads.iter().any(|n| n == &key) {
                    self.unassigned_reads.push(key);
                }
                String::new()
            }
        }
    }

    fn peek(&self, name: &str, global: bool) -> Option<&str> {
        if global {
            self.globals.get(name).map(|s| s.as_str())
        } else {
            self.vars.get(name).map(|s| s.as_str())
        }
    }

    fn has(&self, name: &str, global: bool) -> bool {
        self.peek(name, global).is_some()
    }

    fn delete(&mut self, name: &str, global: bool) {
        if global {
            self.globals.remove(name);
            self.global_order.retain(|n| n != name);
        } else {
            self.vars.remove(name);
            self.order.retain(|n| n != name);
        }
    }

    /// `(name, value)` local pairs in first-assignment order.
    pub fn values(&self) -> Vec<(String, String)> {
        self.order
            .iter()
            .filter_map(|n| self.vars.get(n).map(|v| (n.clone(), v.clone())))
            .collect()
    }

    /// `(name, value)` global pairs in first-assignment order.
    pub fn global_values(&self) -> Vec<(String, String)> {
        self.global_order
            .iter()
            .filter_map(|n| self.globals.get(n).map(|v| (n.clone(), v.clone())))
            .collect()
    }

    /// A copy for evaluating history/examples: they may read the variables
    /// the instructions set, but assignments inside them are discarded.
    pub fn snapshot(&self) -> MacroState {
        MacroState {
            vars: self.vars.clone(),
            order: self.order.clone(),
            globals: self.globals.clone(),
            global_order: self.global_order.clone(),
            warnings: Vec::new(),
            unassigned_reads: Vec::new(),
            depth: 0,
        }
    }

    /// Replace local/global maps with `other` (including deletions) while
    /// keeping/absorbing warnings and unassigned-read diagnostics.
    pub fn replace_maps_with(&mut self, other: &MacroState) {
        self.vars = other.vars.clone();
        self.order = other.order.clone();
        self.globals = other.globals.clone();
        self.global_order = other.global_order.clone();
        for w in &other.warnings {
            if !self.warnings.contains(w) {
                self.warnings.push(w.clone());
            }
        }
        for r in &other.unassigned_reads {
            if !self.unassigned_reads.contains(r) {
                self.unassigned_reads.push(r.clone());
            }
        }
    }
}

fn var_name_chars(s: &str) -> usize {
    // ST's MACRO_VARIABLE_SHORTHAND_PATTERN: /[a-zA-Z](?:[\w\-_]*[\w])?/
    let mut it = s.char_indices();
    let Some((_, first)) = it.next() else {
        return 0;
    };
    if !first.is_ascii_alphabetic() {
        return 0;
    }
    let mut last_valid = first.len_utf8();
    for (i, c) in it {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            if c != '-' {
                last_valid = i + c.len_utf8();
            }
        } else {
            break;
        }
    }
    last_valid
}

/// `{{ .name = value }}` (and the value-less read `{{ .name }}`): the part
/// after the dot. `None` when `inner` is not of that shape. Kept for the
/// preset variables panel's toggle rewrite helper.
fn parse_dot_macro(inner: &str) -> Option<(String, Option<String>)> {
    let t = inner.trim();
    let rest = t.strip_prefix('.')?;
    let n = var_name_chars(rest);
    if n == 0 {
        return None;
    }
    let name = rest[..n].trim_end_matches(['.', '-']);
    if name.is_empty() {
        return None;
    }
    let after = rest[n..].trim();
    if after.is_empty() {
        return Some((name.to_string(), None));
    }
    let value = after.strip_prefix('=')?.trim();
    Some((name.to_string(), Some(value.to_string())))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarOp {
    Get,
    Set,
    Add,
    Sub,
    Inc,
    Dec,
    LogicalOr,
    Nullish,
    LogicalOrAssign,
    NullishAssign,
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// Parse a variable shorthand expression: `{{.var}}`, `{{.var = x}}`,
/// `{{$var += 1}}`, `{{.var == 2}}`, …
fn parse_var_expr(inner: &str) -> Option<(bool, String, VarOp, Option<String>)> {
    let t = inner.trim();
    let (global, rest) = if let Some(r) = t.strip_prefix('$') {
        (true, r)
    } else {
        (false, t.strip_prefix('.')?)
    };
    let n = var_name_chars(rest);
    if n == 0 {
        return None;
    }
    let name = rest[..n].to_string();
    if name.is_empty() {
        return None;
    }
    let after = rest[n..].trim_start();
    if after.is_empty() {
        return Some((global, name, VarOp::Get, None));
    }
    let ops: &[(&str, VarOp, bool)] = &[
        ("??=", VarOp::NullishAssign, true),
        ("||=", VarOp::LogicalOrAssign, true),
        ("+=", VarOp::Add, true),
        ("-=", VarOp::Sub, true),
        ("==", VarOp::Eq, true),
        ("!=", VarOp::Neq, true),
        (">=", VarOp::Gte, true),
        ("<=", VarOp::Lte, true),
        ("??", VarOp::Nullish, true),
        ("||", VarOp::LogicalOr, true),
        ("++", VarOp::Inc, false),
        ("--", VarOp::Dec, false),
        ("=", VarOp::Set, true),
        (">", VarOp::Gt, true),
        ("<", VarOp::Lt, true),
    ];
    for (sym, op, takes_value) in ops {
        if let Some(rest_val) = after.strip_prefix(sym) {
            if *takes_value {
                return Some((global, name, *op, Some(rest_val.trim().to_string())));
            }
            if !rest_val.trim().is_empty() {
                return None;
            }
            return Some((global, name, *op, None));
        }
    }
    None
}

fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    t.parse::<f64>().ok()
}

fn fmt_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn add_values(current: Option<&str>, value: &str) -> String {
    let cur_raw = current.unwrap_or("");
    // ST addLocalVariable pushes onto a JSON array value.
    if let Ok(serde_json::Value::Array(mut arr)) =
        serde_json::from_str::<serde_json::Value>(cur_raw.trim())
    {
        arr.push(serde_json::Value::String(value.to_string()));
        return serde_json::Value::Array(arr).to_string();
    }
    let cur_trim = cur_raw.trim();
    let cur_num = parse_number(cur_raw);
    let cur_is_numeric = cur_trim.is_empty() || cur_num.is_some();
    let cur_val = cur_num.unwrap_or(0.0);
    let cur_falsy = cur_trim.is_empty() || (cur_num.is_some() && cur_val == 0.0);
    let inc_num = value.trim().parse::<f64>().ok();
    match (cur_is_numeric, inc_num) {
        (true, Some(inc)) if cur_num.is_some() || cur_trim.is_empty() => fmt_number(cur_val + inc),
        (true, Some(inc)) => fmt_number(cur_val + inc),
        (true, None) => {
            // JS `String(currentValue || '') + value`: numeric zero is falsy.
            let left = if cur_falsy || cur_num.is_some() && cur_val == 0.0 {
                if cur_num.is_some() {
                    ""
                } else {
                    cur_raw
                }
            } else {
                cur_raw
            };
            format!("{left}{value}")
        }
        (false, _) => {
            // Non-numeric current value is string-concatenated.
            let left = if cur_raw.is_empty() { "" } else { cur_raw };
            format!("{left}{value}")
        }
    }
}

fn truthy_operand(s: &str) -> bool {
    truthy_value(s)
}

/// Evaluate a comparison / boolean condition string (already macro-resolved).
fn eval_condition_resolved(raw: &str, c: &Ctx, state: &mut MacroState) -> bool {
    let s = raw.trim();
    if let Some((a, b)) = split_bool_op(s, "||") {
        return eval_condition_resolved(a, c, state) || eval_condition_resolved(b, c, state);
    }
    if let Some((a, b)) = split_bool_op(s, "&&") {
        return eval_condition_resolved(a, c, state) && eval_condition_resolved(b, c, state);
    }
    let mut s = s;
    let mut negate = false;
    while let Some(rest) = s.strip_prefix('!') {
        negate = !negate;
        s = rest.trim_start();
    }
    let result = eval_term(s, c, state);
    if negate {
        !result
    } else {
        result
    }
}

fn split_bool_op<'a>(s: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    // Find the operator outside quotes and nested braces.
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if quote_open(bytes, i) {
            quote = Some(b);
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && b == b'{' && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && b == b'}' && bytes[i + 1] == b'}' {
            depth = depth.saturating_sub(1);
            i += 2;
            continue;
        }
        if depth == 0 && bytes[i..].starts_with(op.as_bytes()) {
            // Require not part of a longer operator (e.g. `||` inside `||=`).
            let before = i.checked_sub(1).and_then(|j| bytes.get(j)).copied();
            if before != Some(b'|') {
                return Some((&s[..i], &s[i + op.len()..]));
            }
        }
        i += 1;
    }
    None
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn find_comparison(s: &str) -> Option<(usize, &'static str)> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if quote_open(bytes, i) {
            if let Some(next) = skip_quoted(bytes, i) {
                i = next;
                continue;
            }
        }
        let pair = match (bytes.get(i), bytes.get(i + 1)) {
            (Some(b'='), Some(b'=')) => Some("=="),
            (Some(b'!'), Some(b'=')) => Some("!="),
            (Some(b'>'), Some(b'=')) => Some(">="),
            (Some(b'<'), Some(b'=')) => Some("<="),
            (Some(b'>'), _) => Some(">"),
            (Some(b'<'), _) => Some("<"),
            _ => None,
        };
        if let Some(op) = pair {
            return Some((i, op));
        }
        i += 1;
    }
    None
}

fn eval_operand(s: &str, c: &Ctx, state: &mut MacroState) -> String {
    let raw = s.trim();
    let quoted = raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')));
    let t = unquote(raw);
    // A quoted operand is a literal, not a variable shorthand or macro name.
    // Macros inside quotes were already expanded by `subst_s` before the
    // condition was parsed.
    if quoted {
        return t.to_string();
    }
    if let Some(rest) = t.strip_prefix('.') {
        return state.read(rest.trim());
    }
    if let Some(rest) = t.strip_prefix('$') {
        return state.read_global(rest.trim());
    }
    // Resolve a macro name (char, user, ...) if it is one.
    if let Some(v) = expand_macro(t, c) {
        return v;
    }
    t.to_string()
}

fn eval_term(s: &str, c: &Ctx, state: &mut MacroState) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if let Some((pos, op)) = find_comparison(t) {
        let lhs = &t[..pos];
        let rhs = &t[pos + op.len()..];
        // A comparison with a leading variable shorthand on the LHS.
        let lhs_val = if let Some(rest) = lhs.trim().strip_prefix('.') {
            state.read(rest.trim())
        } else if let Some(rest) = lhs.trim().strip_prefix('$') {
            state.read_global(rest.trim())
        } else {
            eval_operand(lhs, c, state)
        };
        let rhs_val = eval_operand(rhs, c, state);
        return match op {
            "==" => lhs_val == rhs_val,
            "!=" => lhs_val != rhs_val,
            ">" => lhs_val
                .trim()
                .parse::<f64>()
                .ok()
                .zip(rhs_val.trim().parse::<f64>().ok())
                .map(|(a, b)| a > b)
                .unwrap_or(false),
            ">=" => lhs_val
                .trim()
                .parse::<f64>()
                .ok()
                .zip(rhs_val.trim().parse::<f64>().ok())
                .map(|(a, b)| a >= b)
                .unwrap_or(false),
            "<" => lhs_val
                .trim()
                .parse::<f64>()
                .ok()
                .zip(rhs_val.trim().parse::<f64>().ok())
                .map(|(a, b)| a < b)
                .unwrap_or(false),
            "<=" => lhs_val
                .trim()
                .parse::<f64>()
                .ok()
                .zip(rhs_val.trim().parse::<f64>().ok())
                .map(|(a, b)| a <= b)
                .unwrap_or(false),
            _ => false,
        };
    }
    let val = eval_operand(t, c, state);
    truthy_operand(&val)
}

/// Evaluate a condition, resolving nested macros first.
fn eval_condition(raw: &str, c: &Ctx, state: &mut MacroState) -> bool {
    let resolved = subst_s(raw, c, state);
    eval_condition_resolved(&resolved, c, state)
}

/// The `{{…}}` conditional a tag is, if any: `if .name`, `if !.name`,
/// `if condition`, inline forms (`if::cond::then` / `if cond::then`) are not
/// scoped tags and return `None`. `else`, `/if` (ST spellings).
enum Cond {
    If { condition: String },
    Else,
    EndIf,
}

fn parse_cond(inner: &str) -> Option<Cond> {
    let t = inner.trim();
    let lower = t.to_lowercase();
    if lower == "else" {
        return Some(Cond::Else);
    }
    if lower == "/if" {
        return Some(Cond::EndIf);
    }
    if let Some(rest) = strip_prefix_ci(t, "if::") {
        // `{{if::cond::content}}` is an inline macro (two args); `{{if::cond}}`
        // or `{{if::}}` followed by `{{/if}}` is a scoped conditional.
        if split_top_double_colon(rest).is_some() {
            return None;
        }
        return Some(Cond::If {
            condition: rest.trim_end_matches(':').trim().to_string(),
        });
    }
    for kw in ["if ", "if\t"] {
        if lower.starts_with(kw) {
            let rest = t[kw.len()..].trim();
            if split_top_double_colon(rest).is_some() {
                return None; // inline `{{if cond::content}}`
            }
            return Some(Cond::If {
                condition: rest.to_string(),
            });
        }
    }
    None
}

fn split_arg2(rest: &str) -> (&str, &str) {
    match split_top_double_colon(rest) {
        Some((a, b)) => (a.trim(), b),
        None => (rest.trim(), ""),
    }
}

/// Expand one macro with variable support (assignments mutate `state`).
fn expand_macro_s(inner: &str, c: &Ctx, state: &mut MacroState) -> Option<String> {
    let t = inner.trim();
    // `{{.name}}` / `{{.name = value}}` / `{{$global}}` variable shorthand.
    if t.starts_with('.') || t.starts_with('$') {
        if let Some((global, name, op, value)) = parse_var_expr(t) {
            let current = || state.peek(&name, global).unwrap_or("").to_string();
            let eval_value = |state: &mut MacroState| -> String {
                value
                    .as_deref()
                    .map(|v| subst_s(v, c, state).trim().to_string())
                    .unwrap_or_default()
            };
            let out = match op {
                VarOp::Get => {
                    if global {
                        state.read_global(&name)
                    } else {
                        state.read(&name)
                    }
                }
                VarOp::Set => {
                    let v = eval_value(state);
                    if global {
                        state.set_global(&name, &v);
                    } else {
                        state.set(&name, &v);
                    }
                    String::new()
                }
                VarOp::Add => {
                    let v = eval_value(state);
                    let cur = state.peek(&name, global).map(str::to_string);
                    let next = add_values(cur.as_deref(), &v);
                    if global {
                        state.set_global(&name, &next);
                    } else {
                        state.set(&name, &next);
                    }
                    String::new()
                }
                VarOp::Sub => {
                    let v = eval_value(state);
                    if let Ok(n) = v.parse::<f64>() {
                        let cur = state.peek(&name, global).map(str::to_string);
                        let next = add_values(cur.as_deref(), &fmt_number(-n));
                        if global {
                            state.set_global(&name, &next);
                        } else {
                            state.set(&name, &next);
                        }
                    }
                    String::new()
                }
                VarOp::Inc | VarOp::Dec => {
                    let cur = state
                        .peek(&name, global)
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .unwrap_or(0.0);
                    let next = if op == VarOp::Inc {
                        cur + 1.0
                    } else {
                        cur - 1.0
                    };
                    let out = fmt_number(next);
                    if global {
                        state.set_global(&name, &out);
                    } else {
                        state.set(&name, &out);
                    }
                    out
                }
                VarOp::LogicalOr => {
                    let cur = current();
                    if truthy_value(&cur) {
                        cur
                    } else {
                        eval_value(state)
                    }
                }
                VarOp::Nullish => {
                    if state.has(&name, global) {
                        current()
                    } else {
                        eval_value(state)
                    }
                }
                VarOp::LogicalOrAssign => {
                    let cur = current();
                    if truthy_value(&cur) {
                        cur
                    } else {
                        let v = eval_value(state);
                        if global {
                            state.set_global(&name, &v);
                        } else {
                            state.set(&name, &v);
                        }
                        v
                    }
                }
                VarOp::NullishAssign => {
                    if state.has(&name, global) {
                        current()
                    } else {
                        let v = eval_value(state);
                        if global {
                            state.set_global(&name, &v);
                        } else {
                            state.set(&name, &v);
                        }
                        v
                    }
                }
                VarOp::Eq | VarOp::Neq | VarOp::Gt | VarOp::Gte | VarOp::Lt | VarOp::Lte => {
                    let lhs = if global {
                        state.read_global(&name)
                    } else {
                        state.read(&name)
                    };
                    let rhs = eval_value(state);
                    let out = match op {
                        VarOp::Eq => lhs == rhs,
                        VarOp::Neq => lhs != rhs,
                        _ => match (lhs.trim().parse::<f64>(), rhs.trim().parse::<f64>()) {
                            (Ok(a), Ok(b)) => match op {
                                VarOp::Gt => a > b,
                                VarOp::Gte => a >= b,
                                VarOp::Lt => a < b,
                                VarOp::Lte => a <= b,
                                _ => false,
                            },
                            _ => false,
                        },
                    };
                    if out {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                }
            };
            return Some(out);
        }
    }
    // Inline conditional: `{{if::condition::then}}` or `{{if condition::then}}`.
    if let Some(rest) = strip_prefix_ci(t, "if::") {
        let (cond, content) = split_arg2(rest);
        if eval_condition(cond, c, state) {
            return Some(subst_s(content, c, state));
        }
        return Some(String::new());
    }
    if strip_prefix_ci(t, "if ").is_some() {
        if let Some(rest) = t.get(3..).map(str::trim) {
            if let Some((cond, content)) = split_top_double_colon(rest) {
                if eval_condition(cond, c, state) {
                    return Some(subst_s(content, c, state));
                }
                return Some(String::new());
            }
        }
    }
    // Flush macros clear every variable; with or without a stored name.
    for (kw, global) in [("flushvar", false), ("flushglobalvar", true)] {
        if t.eq_ignore_ascii_case(kw) || macro_arg(t, kw).is_some() {
            if global {
                state.globals.clear();
                state.global_order.clear();
            } else {
                state.vars.clear();
                state.order.clear();
            }
            return Some(String::new());
        }
    }
    // `{{setvar::name::value}}`, `{{addvar::name::value}}`, `{{incvar::name}}`,
    // `{{decvar::name}}`, ... and their global counterparts.
    let var_macros: &[(&str, u8)] = &[
        ("setglobalvar", 7),
        ("getglobalvar", 8),
        ("incglobalvar", 9),
        ("decglobalvar", 10),
        ("addglobalvar", 11),
        ("hasglobalvar", 12),
        ("deleteglobalvar", 13),
        ("globalvarexists", 12),
        ("flushglobalvar", 13),
        ("setvar", 0),
        ("getvar", 1),
        ("incvar", 2),
        ("decvar", 3),
        ("addvar", 4),
        ("hasvar", 5),
        ("deletevar", 6),
        ("varexists", 5),
        ("flushvar", 6),
    ];
    for (kw, kind) in var_macros {
        if let Some(rest) = macro_arg(t, kw) {
            let global = *kind >= 7;
            let k = if global { kind - 7 } else { *kind };
            let split_name_val = |r: &str| -> (String, String) {
                if let Some((n, v)) = split_top_double_colon(r) {
                    (n.trim().to_string(), v.to_string())
                } else if let Some((n, v)) = r.split_once(':') {
                    (n.trim().to_string(), v.to_string())
                } else {
                    let t = r.trim();
                    match t.split_once(char::is_whitespace) {
                        Some((n, v)) => (n.trim().to_string(), v.trim_start().to_string()),
                        None => (t.to_string(), String::new()),
                    }
                }
            };
            let read = |state: &mut MacroState, n: &str| {
                if global {
                    state.read_global(n)
                } else {
                    state.read(n)
                }
            };
            let write = |state: &mut MacroState, n: &str, v: &str| {
                if global {
                    state.set_global(n, v);
                } else {
                    state.set(n, v);
                }
            };
            return Some(match k {
                0 | 7 => {
                    let (n, v) = split_name_val(rest);
                    let v = subst_s(&v, c, state);
                    write(state, n.trim(), &v);
                    String::new()
                }
                1 | 8 => {
                    let n = split_name_val(rest).0;
                    read(state, &n)
                }
                2 | 9 | 3 | 10 => {
                    let n = split_name_val(rest).0;
                    let cur = read(state, &n).trim().parse::<f64>().unwrap_or(0.0);
                    let next = if k == 2 || k == 9 {
                        cur + 1.0
                    } else {
                        cur - 1.0
                    };
                    let s = fmt_number(next);
                    write(state, &n, &s);
                    s
                }
                4 | 11 => {
                    let (n, v) = split_name_val(rest);
                    let v = subst_s(&v, c, state);
                    let cur = state.peek(n.trim(), global).map(str::to_string);
                    let next = add_values(cur.as_deref(), &v);
                    write(state, n.trim(), &next);
                    String::new()
                }
                5 | 12 => {
                    let n = split_name_val(rest).0;
                    if state.has(&n, global) {
                        "true"
                    } else {
                        "false"
                    }
                    .to_string()
                }
                6 | 13 => {
                    let n = split_name_val(rest).0;
                    state.delete(&n, global);
                    String::new()
                }
                _ => unreachable!(),
            });
        }
    }
    // Resolve nested macros inside generic arguments before dispatch (ST
    // expands arguments inside-out). Unknown macros keep their braces but
    // receive the resolved nested content.
    let expanded = subst_s(inner, c, state);
    if expanded != inner {
        if let Some(rep) = expand_macro(&expanded, c) {
            return Some(rep);
        }
        return Some(format!("{{{{{expanded}}}}}"));
    }
    expand_macro(inner, c)
}

/// [`subst`] with a [`MacroState`]: `{{if .name}}…{{else}}…{{/if}}` branches
/// are filtered structurally first (so assignments in a dropped branch
/// never run), then every remaining macro is expanded in order, with
/// assignments updating `state` for the blocks that follow.
pub fn subst_s(text: &str, c: &Ctx, state: &mut MacroState) -> String {
    subst_s_apply(text, c, state, None)
}

/// [`subst_s`] with a post-processor applied to every expanded macro value
/// (ST's `substituteParams(..., postProcessFn)`, used for ESCAPED regex
/// `substituteRegex` find patterns).
pub fn subst_s_with_post(
    text: &str,
    c: &Ctx,
    state: &mut MacroState,
    post: &dyn Fn(&str) -> String,
) -> String {
    subst_s_apply(text, c, state, Some(post))
}

fn subst_s_apply(
    text: &str,
    c: &Ctx,
    state: &mut MacroState,
    post: Option<&dyn Fn(&str) -> String>,
) -> String {
    if state.depth >= 32 {
        state.warn("macro expansion nesting over 32 deep");
        return text.to_string();
    }
    state.depth += 1;
    // Single sequential pass: assignments before a conditional must already
    // have run before that condition is tested, while assignments in a
    // dropped branch must never run.
    struct Frame {
        parent_on: bool,
        cond: bool,
        in_else: bool,
    }
    let mut stack: Vec<Frame> = Vec::new();
    let is_on = |stack: &[Frame]| {
        stack
            .iter()
            .all(|f| f.parent_on && (if f.in_else { !f.cond } else { f.cond }))
    };
    let mut out = String::new();
    let mut rest = text;
    let mut warned_depth = false;
    while let Some(start) = rest.find("{{") {
        if start > 0 && is_on(&stack) {
            out.push_str(&rest[..start]);
        }
        let after = &rest[start + 2..];
        let escaped = start > 0 && rest.as_bytes()[start - 1] == b'\\';
        match find_macro_end(after) {
            Some(end) => {
                let inner = after[..end].to_string();
                if escaped {
                    // Keep `\{{...}}` literal here; callers that strip
                    // unknown macros unescape it to `{{...}}`.
                    if is_on(&stack) {
                        out.push_str("{{");
                        out.push_str(&inner);
                        out.push_str("}}");
                    }
                } else {
                    match parse_cond(&inner) {
                        Some(Cond::If { condition }) => {
                            let parent_on = is_on(&stack);
                            let cond = if parent_on {
                                eval_condition(&condition, c, state)
                            } else {
                                false
                            };
                            if stack.len() >= 32 && !warned_depth {
                                state.warn("{{if}} nesting over 32 deep");
                                warned_depth = true;
                            }
                            stack.push(Frame {
                                parent_on,
                                cond,
                                in_else: false,
                            });
                        }
                        Some(Cond::Else) => match stack.last_mut() {
                            Some(f) => {
                                if f.in_else {
                                    state.warn("second {{else}} in one {{if}}");
                                }
                                f.in_else = true;
                            }
                            None => state.warn("stray {{else}}"),
                        },
                        Some(Cond::EndIf) => {
                            if stack.pop().is_none() {
                                state.warn("stray {{/if}}");
                            }
                        }
                        None => {
                            if is_on(&stack) {
                                match expand_macro_s(&inner, c, state) {
                                    Some(rep) => {
                                        if let Some(post) = post {
                                            out.push_str(&post(&rep));
                                        } else {
                                            out.push_str(&rep);
                                        }
                                    }
                                    None => {
                                        out.push_str("{{");
                                        out.push_str(&inner);
                                        out.push_str("}}");
                                    }
                                }
                            }
                        }
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                if is_on(&stack) {
                    out.push_str(&rest[start..]);
                }
                rest = "";
                break;
            }
        }
    }
    if !rest.is_empty() && is_on(&stack) {
        out.push_str(rest);
    }
    if !stack.is_empty() {
        state.warn("unclosed {{if}} (runs to the end of the block)");
    }
    state.depth -= 1;
    apply_trim(legacy_tags(out, &c.user, &c.char_name))
}

/// Where an assignment to `var` sits in `content`: byte range of the whole
/// `{{…}}` token and its current value. Used by the preset variables panel
/// to flip a toggle by rewriting the token. The *last* such token wins
/// (that is the value a dry run ends with).
#[allow(dead_code)] // kept for the public helper contract and tests
pub fn find_assignment(content: &str, var: &str) -> Option<(usize, usize, String)> {
    let mut found = None;
    let mut rest = content;
    let mut base = 0usize;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match find_macro_end(after) {
            Some(end) => {
                let inner = &after[..end];
                if let Some((name, Some(value))) = parse_dot_macro(inner) {
                    if name == var {
                        found = Some((base + start, base + start + 2 + end + 2, value));
                    }
                }
                base += start + 2 + end + 2;
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    found
}

/// Byte ranges of every local-variable assignment to `var` in `content`,
/// including compound updates (`+=`, `-=`, `++`, `--`, `||=`, `??=`), in
/// textual order. Comparisons and reads are not assignments.
pub(crate) fn assignment_sites(content: &str, var: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut rest = content;
    let mut base = 0usize;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match find_macro_end(after) {
            Some(end) => {
                let inner = &after[..end];
                if let Some((global, name, op, _)) = parse_var_expr(inner) {
                    let is_assignment = matches!(
                        op,
                        VarOp::Set
                            | VarOp::Add
                            | VarOp::Sub
                            | VarOp::Inc
                            | VarOp::Dec
                            | VarOp::LogicalOrAssign
                            | VarOp::NullishAssign
                    );
                    if !global && name == var && is_assignment {
                        out.push((base + start, base + start + 2 + end + 2));
                    }
                }
                base += start + 2 + end + 2;
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    out
}

/// Does `content` consist only of variable assignments, comments and
/// whitespace (Voyage's `⛔️ Variables` block)? Such a block is where a new
/// assignment goes when a variable has no assignment site yet.
pub fn only_assignments(content: &str) -> bool {
    let mut rest = content;
    let mut saw = false;
    loop {
        let t = rest.trim_start();
        if t.is_empty() {
            return saw;
        }
        let Some(inner_start) = t.find("{{") else {
            return false;
        };
        if inner_start > 0 {
            return false;
        }
        let Some(end) = find_macro_end(&t[2..]) else {
            return false;
        };
        let inner = &t[2..2 + end];
        let it = inner.trim();
        if it.starts_with("//")
            || matches!(parse_dot_macro(it), Some((_, Some(_))))
            || it.eq_ignore_ascii_case("trim")
            || it.eq_ignore_ascii_case("noop")
        {
            // `{{trim}}` and friends: harmless filler.
            saw = true;
        } else {
            return false;
        }
        rest = &t[2 + end + 2..];
    }
}

/// The old `<USER>`, `<BOT>`, `<CHAR>` and `<GROUP>` placeholders that many
/// cards still use. They are replaced like `{{user}}` / `{{char}}`, which is
/// how other card front-ends treat them.
fn legacy_tags(text: String, user: &str, char_name: &str) -> String {
    if !text.contains('<') {
        return text;
    }
    let mut out = text;
    if !user.is_empty() {
        out = replace_ci(&out, "<user>", user);
    }
    if !char_name.is_empty() {
        for tag in ["<bot>", "<char>", "<group>"] {
            out = replace_ci(&out, tag, char_name);
        }
    }
    out
}

/// Remove any leftover `{{...}}` macro syntax (used by the RP preset builder
/// on live prompt text after macro expansion, so an unknown macro never
/// reaches the model literally).
pub fn strip_unknown_macros(text: &str) -> String {
    if !text.contains("{{") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let escaped = start > 0 && rest.as_bytes()[start - 1] == b'\\';
        if escaped {
            out.push_str(&rest[..start - 1]);
        } else {
            out.push_str(&rest[..start]);
        }
        let after = &rest[start + 2..];
        match find_macro_end(after) {
            Some(end) => {
                if escaped {
                    // `\{{...}}` is a literal escaped macro (ST unescapes
                    // braces); keep it in the prompt text.
                    out.push_str("{{");
                    out.push_str(&after[..end]);
                    out.push_str("}}");
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Replace only the name placeholders (`{{user}}`, `{{char}}`, `<USER>`, ...).
/// Unlike `subst` it is deterministic (no dice, no clock), so it is safe to
/// run on every redraw of the chat.
pub fn subst_display(text: &str, user: &str, char_name: &str) -> String {
    if !text.contains("{{") && !text.contains('<') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let inner = &after[..end];
                match inner.trim().to_lowercase().as_str() {
                    "user" => out.push_str(user),
                    "char" | "bot" | "group" | "charifnotgroup" => out.push_str(char_name),
                    _ => {
                        out.push_str("{{");
                        out.push_str(inner);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    legacy_tags(out, user, char_name)
}

/// Full macro substitution for text typed by the user or taken from the card
/// (greetings): the card's own fields and the persona are available too, the
/// same way other card front-ends do it.
pub fn subst_card(text: &str, user: &str, persona: &str, ch: &Character) -> String {
    // Card notes (`//`, `/* */`) are not part of what a greeting says.
    let ch = strip_card_comments(ch);
    let text = strip_comments(text);
    let mut c = Ctx {
        user: user.to_string(),
        char_name: ch.name.clone(),
        ..Ctx::default()
    };
    c.description = subst(&ch.description, &c).trim().to_string();
    c.personality = subst(&ch.personality, &c).trim().to_string();
    c.scenario = subst(&ch.scenario, &c).trim().to_string();
    c.persona = subst(persona, &c).trim().to_string();
    c.mes_examples = subst(&ch.mes_example, &c);
    subst(&text, &c)
}

/// `text` with every card comment (`//` and `/* */`, see
/// `cardedit::comment_ranges`) cut out. A comment that fits on one line
/// becomes a single space (so `foo/*x*/bar` does not turn into one word); one
/// that spans lines keeps its line breaks, so the rest of the field stays
/// where it was. Block marks that were not part of a complete comment (an
/// unclosed `/*`, a stray `*/`) are cut too: no `/* */` syntax ever reaches
/// the prompt.
pub fn strip_comments(text: &str) -> String {
    let found = comment_ranges(text);
    if found.is_empty() {
        return if text.contains("/*") || text.contains("*/") {
            text.replace("/*", " ").replace("*/", " ")
        } else {
            text.to_string()
        };
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    for (start, end) in found {
        out.extend(&chars[i..start]);
        let newlines = chars[start..end].iter().filter(|&&c| c == '\n').count();
        if newlines > 0 {
            for _ in 0..newlines {
                out.push('\n');
            }
        } else if end < chars.len() && chars[end] != '\n' {
            out.push(' ');
        }
        i = end;
    }
    out.extend(&chars[i..]);
    if out.contains("/*") || out.contains("*/") {
        out = out.replace("/*", " ").replace("*/", " ");
    }
    out
}

// ------------------------------------------------------ persistent variables

/// A copy of the card with comments cut from every text field that reaches
/// the prompt. The name is left alone: it is not prompt text (it names the
/// card file and the chat folder).
/// Rough token estimate: `text`'s characters at `chars_per_token` each.
pub fn est_tokens(text: &str, cpt: f32) -> usize {
    let cpt = if cpt < 1.0 { 3.2 } else { cpt };
    ((text.chars().count() as f32) / cpt).ceil() as usize
}

pub fn strip_card_comments(ch: &Character) -> Character {
    let mut c = ch.clone();
    c.description = strip_comments(&c.description);
    c.personality = strip_comments(&c.personality);
    c.scenario = strip_comments(&c.scenario);
    c.first_mes = strip_comments(&c.first_mes);
    c.mes_example = strip_comments(&c.mes_example);
    c.system_prompt = strip_comments(&c.system_prompt);
    c.post_history_instructions = strip_comments(&c.post_history_instructions);
    c.alternate_greetings = c
        .alternate_greetings
        .iter()
        .map(|g| strip_comments(g))
        .collect();
    if let Some(dp) = c.depth_prompt.as_mut() {
        dp.prompt = strip_comments(&dp.prompt);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_comments_are_cut_to_the_end_of_the_line() {
        assert_eq!(strip_comments("Alice // note\nBob"), "Alice \nBob");
        assert_eq!(strip_comments("// only a note\nBob"), "\nBob");
        assert_eq!(strip_comments("Alice // note"), "Alice ");
        // A URL is not a comment.
        assert_eq!(
            strip_comments("see https://example.com/x"),
            "see https://example.com/x"
        );

        // merged: block_comments_are_cut_and_count_as_space

        assert_eq!(strip_comments("Alice /* note */ waves"), "Alice   waves");
        assert_eq!(strip_comments("foo/*x*/bar"), "foo bar");
        assert_eq!(strip_comments("/* all of it */"), "");
        // A block may span lines.
        assert_eq!(strip_comments("A\n/* one\ntwo */\nB"), "A\n\n\nB");
        // An unclosed `/*` is no comment: only its mark is cut, so the text
        // after it still reaches the prompt.
        assert_eq!(
            strip_comments("A /* never closed\nB"),
            "A   never closed\nB"
        );
        assert_eq!(strip_comments("A /* never closed"), "A   never closed");
        // A mark left over from an odd pair is cut as well.
        assert_eq!(strip_comments("/* a /* b */ c */"), "  c  ");
        assert_eq!(strip_comments("a */ b"), "a   b");
    }

    #[test]
    fn the_card_copy_cuts_every_prompt_field() {
        let mut ch = Character {
            name: "Alice".into(),
            description: "A /* quiet */ knight".into(),
            personality: "Calm // except in battle".into(),
            scenario: "Castle".into(),
            first_mes: "Well? // greeting note".into(),
            mes_example: "{{user}}: hi // nope".into(),
            system_prompt: "Stay in character. /* always */".into(),
            post_history_instructions: "No anachronisms. // modern".into(),
            alternate_greetings: vec!["Alt /* x */ greeting".into()],
            ..Character::default()
        };
        ch.depth_prompt = Some(crate::character::DepthPrompt {
            prompt: "Tense. /* mood */".into(),
            depth: 4,
            role: "system".into(),
        });
        let c = strip_card_comments(&ch);
        assert_eq!(c.name, "Alice");
        assert_eq!(c.description, "A   knight");
        assert_eq!(c.personality, "Calm ");
        assert_eq!(c.first_mes, "Well? ");
        assert_eq!(c.mes_example, "{{user}}: hi ");
        assert_eq!(c.system_prompt, "Stay in character. ");
        assert_eq!(c.post_history_instructions, "No anachronisms. ");
        assert_eq!(c.alternate_greetings, vec!["Alt   greeting"]);
        assert_eq!(c.depth_prompt.unwrap().prompt, "Tense. ");
    }

    fn ctx() -> Ctx {
        Ctx {
            user: "Bo".into(),
            char_name: "Al".into(),
            ..Ctx::default()
        }
    }

    #[test]
    fn variables_assign_then_test_across_blocks() {
        // Voyage's shape: a Variables block sets defaults, an Option block
        // overrides, a rule block tests.
        let mut s = MacroState::new();
        let c = ctx();
        // Assignments vanish; the trailing {{trim}} eats the newline before it.
        assert_eq!(
            subst_s(
                "{{ .setting_tracker_scene = 0 }}\n{{ .setting_feature_adult = 0 }}{{trim}}",
                &c,
                &mut s
            ),
            ""
        );
        assert_eq!(subst_s("{{ .setting_tracker_scene = 1 }}", &c, &mut s), "");
        assert_eq!(
            subst_s(
                "{{ trim }}{{ if .setting_tracker_scene }}{{ trim }}\nSCENE RULE\n{{ /if }}",
                &c,
                &mut s
            ),
            "SCENE RULE\n"
        );
        assert_eq!(
            subst_s(
                "{{ if .setting_feature_adult }}ADULT{{ else }}CLEAN{{ /if }}",
                &c,
                &mut s
            ),
            "CLEAN"
        );
        assert_eq!(
            subst_s("{{ if !.setting_feature_adult }}SAFE{{ /if }}", &c, &mut s),
            "SAFE"
        );
        assert_eq!(s.get("setting_tracker_scene"), Some("1"));
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    }

    #[test]
    fn assignment_in_a_dropped_branch_never_runs() {
        let mut s = MacroState::new();
        let c = ctx();
        subst_s("{{if .never}}x{{ .setting_x = 1 }}{{ /if}}", &c, &mut s);
        assert_eq!(s.get("setting_x"), None);
        // And a nested branch inside a taken branch still evaluates.
        subst_s("{{ .a = 1 }}{{ .b = 0 }}", &c, &mut s);
        let out = subst_s(
            "{{if .a}}A{{if .b}}B{{else}}b{{/if}}{{else}}Z{{/if}}",
            &c,
            &mut s,
        );
        assert_eq!(out, "Ab");
    }

    #[test]
    fn truthiness_and_unassigned_reads() {
        assert!(!truthy_value(""));
        assert!(!truthy_value("0"));
        assert!(!truthy_value("false"));
        assert!(!truthy_value(" FALSE "));
        assert!(truthy_value("1"));
        assert!(truthy_value("yes"));
        let mut s = MacroState::new();
        let c = ctx();
        assert_eq!(
            subst_s("[{{if .missing}}X{{else}}Y{{/if}}]", &c, &mut s),
            "[Y]"
        );
        assert_eq!(s.unassigned_reads, vec!["missing".to_string()]);
        assert_eq!(subst_s("{{getvar::missing}}!", &c, &mut s), "!");
    }

    #[test]
    fn setvar_getvar_incvar_decvar() {
        let mut s = MacroState::new();
        let c = ctx();
        assert_eq!(subst_s("{{setvar::n::41}}", &c, &mut s), "");
        assert_eq!(subst_s("{{incvar::n}}", &c, &mut s), "42");
        assert_eq!(subst_s("{{getvar::n}}", &c, &mut s), "42");
        assert_eq!(
            subst_s("{{decvar::n}}{{decvar::n}}{{getvar::n}}", &c, &mut s),
            "414040"
        );
        // A fresh incvar starts at 1; a dot-read returns the value.
        assert_eq!(subst_s("{{incvar::fresh}}{{ .fresh }}", &c, &mut s), "11");
    }

    #[test]
    fn unclosed_and_stray_conditionals_warn_not_panic() {
        let mut s = MacroState::new();
        let c = ctx();
        subst_s("{{ .on = 1 }}", &c, &mut s);
        assert_eq!(subst_s("{{if .on}}KEPT", &c, &mut s), "KEPT");
        assert!(
            s.warnings.iter().any(|w| w.contains("unclosed")),
            "{:?}",
            s.warnings
        );
        assert_eq!(subst_s("A{{/if}}B{{else}}C", &c, &mut s), "ABC");
        assert!(
            s.warnings.iter().any(|w| w.contains("stray")),
            "{:?}",
            s.warnings
        );
    }

    #[test]
    fn snapshot_lets_history_read_but_not_assign() {
        let mut s = MacroState::new();
        let c = ctx();
        subst_s("{{ .setting_x = 1 }}", &c, &mut s);
        let mut snap = s.snapshot();
        assert_eq!(
            subst_s("{{if .setting_x}}seen{{/if}}", &c, &mut snap),
            "seen"
        );
        subst_s("{{ .setting_x = 0 }}{{ .other = 1 }}", &c, &mut snap);
        assert_eq!(s.get("setting_x"), Some("1"));
        assert_eq!(s.get("other"), None);
    }

    #[test]
    fn subst_without_state_is_untouched() {
        // The legacy path must not suddenly learn variables.
        let c = ctx();
        assert_eq!(
            subst("{{ .setting_x = 1 }}{{if .setting_x}}Y{{/if}}", &c),
            "{{ .setting_x = 1 }}{{if .setting_x}}Y{{/if}}"
        );
        assert_eq!(subst("{{user}} & {{char}}", &c), "Bo & Al");
    }

    #[test]
    fn find_assignment_locates_the_last_site() {
        let text = "a {{ .x = 0 }} b {{.x = 1}} c {{ .y = 1 }}";
        let (lo, hi, v) = find_assignment(text, "x").unwrap();
        assert_eq!(&text[lo..hi], "{{.x = 1}}");
        assert_eq!(v, "1");
        assert!(find_assignment(text, "zzz").is_none());
        assert!(only_assignments("{{ .a = 0 }}\n{{ .b = 1 }}{{trim}}"));
        assert!(only_assignments("{{// note}}\n{{ .a = 0 }}"));
        assert!(!only_assignments("hello {{ .a = 0 }}"));
        assert!(!only_assignments(""));
    }

    #[test]
    fn voyage_reply_structure_idiom() {
        // The exact conditional idiom of Voyage's reply-structure rule.
        let mut s = MacroState::new();
        let c = ctx();
        subst_s(
            "{{ .setting_tracker_scene = 1 }}{{ .setting_tracker_npc = 0 }}",
            &c,
            &mut s,
        );
        // Voyage's real reply-structure block (scene on, the rest off):
        // taken branches appear, dropped ones leave no macro residue.
        let block = "## Rule: reply structure\nGM replies using the following structure (in order):\n{{ if .setting_tracker_scene }}{{ trim }}\n* one scene sheet\n{{ /if }}\n{{ if .setting_tracker_location }}{{ trim }}\n* zero to one location sheet\n{{ /if }}\n{{ if .setting_tracker_npc }}{{ trim }}\n* zero to many character sheets\n{{ /if }}\n{{ if .setting_tracker_news }}{{ trim }}\n* zero to one news sheet\n{{ /if }}\n{{ if .setting_tracker_scene  }}{{ trim }}\n* <!-- tracker_end -->\n{{ /if }}\n* narration\n";
        let out = subst_s(block, &c, &mut s);
        // ({{trim}} glues the lines it sits between, as it does in ST.)
        assert!(out.starts_with("## Rule: reply structure\nGM replies using the following structure (in order):* one scene sheet"), "{out:?}");
        assert!(out.contains("* <!-- tracker_end -->"), "{out:?}");
        assert!(out.trim_end().ends_with("* narration"), "{out:?}");
        assert!(!out.contains("character sheets"), "{out:?}");
        assert!(!out.contains("location sheet"), "{out:?}");
        assert!(!out.contains("{{"), "{out:?}");
    }

    #[test]
    fn persistent_local_and_global_variables_seed_and_update() {
        let c = ctx();
        let mut s = MacroState::from_lists(
            &[("local_a".into(), "1".into())],
            &[("flag".into(), "0".into())],
        );
        assert_eq!(subst_s("{{.local_a}}", &c, &mut s), "1");
        assert_eq!(subst_s("{{$flag}}", &c, &mut s), "0");
        assert_eq!(
            subst_s(
                "{{.local_a += 2}}{{.local_a = 9}}{{$flag = 1}}{{if $flag}}on{{/if}}",
                &c,
                &mut s
            ),
            "on"
        );
        assert_eq!(s.values(), vec![("local_a".into(), "9".into())]);
        assert_eq!(s.global_values(), vec![("flag".into(), "1".into())]);
    }

    #[test]
    fn global_and_local_variable_macros_match_st() {
        let c = ctx();
        let mut s = MacroState::new();
        assert_eq!(
            subst_s("{{setvar::a::5}}{{incvar::a}}{{decvar::a}}", &c, &mut s),
            "65"
        );
        assert_eq!(subst_s("{{getvar::a}}", &c, &mut s), "5");
        assert_eq!(subst_s("{{addvar::a::3}}{{getvar::a}}", &c, &mut s), "8");
        assert_eq!(subst_s("{{addvar::b::hi}}{{getvar::b}}", &c, &mut s), "hi");
        assert_eq!(
            subst_s("{{hasvar::a}}/{{hasvar::nope}}", &c, &mut s),
            "true/false"
        );
        assert_eq!(
            subst_s("{{deletevar::a}}{{hasvar::a}}", &c, &mut s),
            "false"
        );
        assert_eq!(
            subst_s(
                "{{setglobalvar::g::10}}{{incglobalvar::g}}{{decglobalvar::g}}{{decglobalvar::g}}",
                &c,
                &mut s
            ),
            "11109"
        );
        assert_eq!(
            subst_s("{{addglobalvar::g::5}}{{getglobalvar::g}}", &c, &mut s),
            "14"
        );
        assert_eq!(
            subst_s(
                "{{hasglobalvar::g}}/{{deleteglobalvar::g}}{{hasglobalvar::g}}",
                &c,
                &mut s
            ),
            "true/false"
        );
        // Spaced legacy call forms too.
        assert_eq!(
            subst_s("{{setvar name value}}{{getvar name}}", &c, &mut s),
            "value"
        );
    }

    #[test]
    fn variable_shorthand_operators_and_conditionals() {
        let c = ctx();
        let mut s = MacroState::new();
        assert_eq!(
            subst_s("{{.x = 5}}{{.x++}}{{.x += 10}}{{.x}}", &c, &mut s),
            "616"
        );
        assert_eq!(subst_s("{{.x -= 3}}{{.x}}", &c, &mut s), "13");
        assert_eq!(subst_s("{{.y || fallback}}", &c, &mut s), "fallback");
        assert_eq!(subst_s("{{.y ?? fallback}}", &c, &mut s), "fallback");
        assert_eq!(subst_s("{{.y ||= made}}{{.y}}", &c, &mut s), "mademade");
        assert_eq!(subst_s("{{.z ??= 7}}{{.z ??= 9}}{{.z}}", &c, &mut s), "777");
        assert_eq!(
            subst_s(
                "{{.x == 13}}/{{.x != 13}}/{{.x > 10}}/{{.x <= 13}}",
                &c,
                &mut s
            ),
            "true/false/true/true"
        );
        assert_eq!(
            subst_s(
                "{{$g = 4}}{{if $g >= 4 && $g != 5}}yes{{else}}no{{/if}}",
                &c,
                &mut s
            ),
            "yes"
        );
        assert_eq!(
            subst_s(
                "{{if .x == 13}}eq{{/if}}{{if .x == 1}}bad{{else}}ok{{/if}}",
                &c,
                &mut s
            ),
            "eqok"
        );
        assert_eq!(
            subst_s("{{if {{getvar::x}} == 13}}nested{{/if}}", &c, &mut s),
            "nested"
        );
        assert_eq!(
            subst_s("{{if::.x::inline}}|{{if .x::also}}", &c, &mut s),
            "inline|also"
        );
        // Lazy value evaluation for ??.
        assert_eq!(
            subst_s(
                "{{.seen = no}}{{.x ?? {{.seen = yes}}fallback}}[{{.seen}}]",
                &c,
                &mut s
            ),
            "13[no]"
        );
    }

    #[test]
    fn character_and_context_macros_expand() {
        let mut c = ctx();
        c.description = "baker".into();
        c.char_prompt = "CAT_PROMPT".into();
        c.char_instruction = "CAT_INSTR".into();
        c.char_depth_prompt = "CAT_DEPTH".into();
        c.first_message = "HELLO".into();
        c.alternate_greetings = vec!["ALT1".into(), "ALT2".into()];
        assert_eq!(
            subst("{{charPrompt}}/{{charInstruction}}/{{charDepthPrompt}}", &c),
            "CAT_PROMPT/CAT_INSTR/CAT_DEPTH"
        );
        assert_eq!(
            subst("{{charFirstMessage}}|{{greeting::2}}|{{greeting::9}}", &c),
            "HELLO|ALT2|"
        );
        assert_eq!(
            subst("{{charDescription}}/{{description}}", &c),
            "baker/baker"
        );
        assert_eq!(subst("{{space::3}}x{{newline::2}}y", &c), "   x\n\ny");
        assert_eq!(
            subst("{{reverse::abc}} {{roll::2}}", &c)
                .split_whitespace()
                .next()
                .unwrap(),
            "cba"
        );
    }

    #[test]
    fn backslash_keeps_known_macros_literal() {
        let c = ctx();
        assert_eq!(subst("\\{{user}} and {{user}}", &c), "{{user}} and Bo");
        let mut s = MacroState::new();
        let out = subst_s("\\{{user}} {{user}} \\{{if .x}}", &c, &mut s);
        assert_eq!(out, "\\{{user}} Bo \\{{if .x}}");
        assert_eq!(
            strip_unknown_macros(&out),
            "{{user}} Bo {{if .x}}",
            "strip_unknown_macros unescapes literal macros"
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    }

    #[test]
    fn unknown_macro_stripping_keeps_known_text() {
        assert_eq!(strip_unknown_macros("a {{wat}} b {{user}}"), "a  b ");
        assert_eq!(strip_unknown_macros("{{outer {{inner}} x}}end"), "end");
        assert_eq!(
            strip_unknown_macros("plain {not a macro}"),
            "plain {not a macro}"
        );

        // merged: strip_unknown_macros_supports_escaped_literals

        assert_eq!(strip_unknown_macros("a {{bogus}} b"), "a  b");
        assert_eq!(strip_unknown_macros("a \\{{bogus}} b"), "a {{bogus}} b");
    }

    #[test]
    fn global_variable_file_round_trips() {
        let root = std::env::temp_dir().join(format!("tarpi-globals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let sr = crate::config::StorageRoot::for_root(root.clone());
        assert!(crate::config::load_global_variables_in(&sr).is_empty());
        crate::config::save_global_variables_in(
            &sr,
            &[("b".into(), "2".into()), ("a".into(), "1".into())],
        )
        .unwrap();
        assert_eq!(
            crate::config::load_global_variables_in(&sr),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string())
            ]
        );
        crate::config::save_global_variables_in(&sr, &[]).unwrap();
        assert!(crate::config::load_global_variables_in(&sr).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quote_aware_macro_scanning_and_variable_name_validation() {
        let c = ctx();
        let mut s = MacroState::new();
        subst_s("{{ .x = a::b }}", &c, &mut s);
        assert_eq!(
            subst_s("{{if .x == \"a::b\"}}yes{{else}}no{{/if}}", &c, &mut s),
            "yes"
        );
        assert_eq!(
            subst_s("{{if .x == \"}}\"}}yes{{else}}no{{/if}}", &c, &mut s),
            "no"
        );
        // A quoted operand is literal even when it looks like a variable
        // shorthand or a macro name.
        assert_eq!(subst_s("{{ .x = .png }}", &c, &mut s), "");
        assert_eq!(
            subst_s("{{if .x == \".png\"}}yes{{else}}no{{/if}}", &c, &mut s),
            "yes"
        );
        assert_eq!(subst_s("{{ .x = user }}", &c, &mut s), "");
        assert_eq!(
            subst_s("{{if .x == \"user\"}}yes{{else}}no{{/if}}", &c, &mut s),
            "yes"
        );
        assert_eq!(
            subst_s("{{if \"char\" == \"Al\"}}yes{{else}}no{{/if}}", &c, &mut s),
            "no"
        );
        // ST shorthand variable identifiers start with a letter and do not
        // allow dots/leading digits.
        assert_eq!(subst_s("{{.1 = x}}{{.1}}", &c, &mut s), "{{.1 = x}}{{.1}}");
        assert_eq!(subst_s("{{.a.b}}", &c, &mut s), "{{.a.b}}");
        assert_eq!(
            subst_s("{{.good-name = ok}}{{.good-name}}", &c, &mut s),
            "ok"
        );
    }

    #[test]
    fn nested_generic_macros_resolve_inside_out() {
        let c = ctx();
        let mut s = MacroState::new();
        assert_eq!(subst_s("{{reverse::{{user}}}}", &c, &mut s), "oB");
        subst_s("{{setvar::n::2}}", &c, &mut s);
        assert_eq!(subst_s("{{space::{{getvar::n}}}}", &c, &mut s), "  ");
        assert_eq!(subst_s("{{wat::{{user}}}}", &c, &mut s), "{{wat::Bo}}");
    }

    #[test]
    fn addvar_handles_zero_strings_and_json_arrays() {
        let c = ctx();
        let mut s = MacroState::new();
        subst_s("{{setvar::x::0}}", &c, &mut s);
        assert_eq!(
            subst_s("{{addvar::x::abc}}{{getvar::x}}", &c, &mut s),
            "abc"
        );
        subst_s("{{setvar::arr::[1,2]}}", &c, &mut s);
        subst_s("{{addvar::arr::q}}", &c, &mut s);
        assert_eq!(subst_s("{{getvar::arr}}", &c, &mut s), "[1,2,\"q\"]");
        assert_eq!(subst_s("{{.f = 1.5}}{{.f += 2}}{{.f}}", &c, &mut s), "3.5");
        assert_eq!(subst_s("{{.c = 2}}{{.c -= 0.5}}{{.c}}", &c, &mut s), "1.5");
    }

    #[test]
    fn non_ascii_conditions_do_not_panic() {
        let c = ctx();
        let mut s = MacroState::new();
        // The condition scanner works over bytes; a multi-byte character must
        // not be split when checking operators or comparisons.
        assert_eq!(
            subst_s("{{if café}}yes{{else}}no{{/if}}", &c, &mut s),
            "yes"
        );
        assert_eq!(
            subst_s("{{if .x == \"José\"}}si{{else}}no{{/if}}", &c, &mut s),
            "no"
        );
        subst_s("{{ .x = José }}", &c, &mut s);
        assert_eq!(
            subst_s("{{if .x == \"José\"}}si{{else}}no{{/if}}", &c, &mut s),
            "si"
        );
        assert_eq!(
            subst_s(
                "{{if .x == \"José\" || .x == \"x\"}}si{{else}}no{{/if}}",
                &c,
                &mut s
            ),
            "si"
        );
    }

    #[test]
    fn apostrophes_inside_macros_and_negated_boolean_terms() {
        let c = ctx();
        let mut s = MacroState::new();
        assert_eq!(subst_s("{{reverse::don't}} it's", &c, &mut s), "t'nod it's");
        subst_s("{{ .a = 0 }}{{ .b = 1 }}", &c, &mut s);
        assert_eq!(
            subst_s("{{if !.a || .b}}Y{{else}}N{{/if}}", &c, &mut s),
            "Y"
        );
        assert_eq!(subst_s("{{if !!.b}}Y{{else}}N{{/if}}", &c, &mut s), "Y");
        // Flush macros clear all variables, with or without a name.
        subst_s("{{setvar::a::1}}{{setvar::b::2}}{{flushvar}}", &c, &mut s);
        assert_eq!(subst_s("{{getvar::a}}/{{getvar::b}}", &c, &mut s), "/");
        subst_s(
            "{{setglobalvar::a::1}}{{setglobalvar::b::2}}{{flushglobalvar}}",
            &c,
            &mut s,
        );
        assert_eq!(
            subst_s("{{getglobalvar::a}}/{{getglobalvar::b}}", &c, &mut s),
            "/"
        );
    }

    #[test]
    fn deep_nested_conditions_are_bounded() {
        let c = ctx();
        let mut s = MacroState::new();
        let mut cond = "true".to_string();
        for _ in 0..80 {
            cond = format!("{{{{if {cond}}}}}yes{{{{/if}}}}");
        }
        let input = format!("{{{{if {cond}}}}}ok{{{{/if}}}}");
        let out = subst_s(&input, &c, &mut s);
        assert!(out.contains("ok") || !out.is_empty());
        assert!(
            s.warnings
                .iter()
                .any(|w| w.contains("nesting") || w.contains("deep")),
            "{:?}",
            s.warnings
        );
    }
    #[test]
    fn dice_caps_sides_and_never_overflows() {
        // Normal formulas still roll.
        let (rolls, total) = roll_dice_detail("2d6+3").unwrap();
        assert_eq!(rolls.len(), 2);
        assert!(rolls.iter().all(|r| (1..=6).contains(r)));
        assert_eq!(total, rolls.iter().sum::<i64>() + 3);
        assert!(roll_dice_detail(&format!("1d{}", MAX_DICE_SIDES)).is_some());
        // Huge sides (the review's u64::MAX case) are refused, not cast.
        assert!(roll_dice_detail(&format!("1d{}", MAX_DICE_SIDES + 1)).is_none());
        assert!(roll_dice_detail("1d18446744073709551615").is_none());
        assert!(roll_dice_detail("101d6").is_none());
        assert!(roll_dice_detail("0d6").is_none());
        // A modifier that overflows the total returns None in debug and release.
        assert!(roll_dice_detail("1d6+9223372036854775807").is_none());
    }
}
