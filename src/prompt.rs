//! Card macros and placeholders, plus a legacy chat-completion prompt builder.
//!
//! The prompt that is actually sent to the backend is built in `textgen`
//! (context and instruct templates, persona, system prompt, example dialogue,
//! Author's Note, lorebooks, vector memory, history trimming). This file keeps
//! what that builder and the rest of the app share:
//!
//! - `{{macro}}` substitution (`subst`, `subst_card`, `subst_display`), including
//!   the old `<USER>` / `<BOT>` placeholders that many cards still use;
//! - cutting `//` and `/* */` card notes out of what the model sees
//!   (`strip_comments`, `strip_card_comments`);
//! - `est_tokens`, the characters-per-token estimate.
//!
//! `build_chat_completion` is an older chat-style builder modelled on
//! SillyTavern's prompt manager. Only a branch of `app::status` that the
//! current settings never select still calls it.
//!
//! Not supported: group chats. (Summaries are separate chat branches, see
//! `summary`; vector memory is in `memory`.)

use crate::cardedit::comment_ranges;
use crate::character::Character;
use crate::chat;
use crate::jv::*;
use crate::textgen::replace_ci;
use chrono::Local;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
pub struct ChatMsg {
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMsg {
    fn new(role: &str, content: String) -> ChatMsg {
        ChatMsg {
            role: role.to_string(),
            content,
            name: None,
        }
    }

    fn named(role: &str, content: String, name: &str) -> ChatMsg {
        ChatMsg {
            role: role.to_string(),
            content,
            name: Some(name.to_string()),
        }
    }
}

// ------------------------------------------------------------------ macros

#[derive(Default)]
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

fn rand_below(n: usize) -> usize {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    if n == 0 {
        return 0;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    // xorshift mixed with the clock, so several rolls in one message differ.
    let mut x = STATE.load(Ordering::Relaxed) ^ nanos ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    (x % n as u64) as usize
}

/// `{{roll:1d6}}`, `{{roll:d20}}`, `{{roll:20}}`, with an optional `+N` / `-N`.
fn roll_dice(formula: &str) -> Option<String> {
    let f: String = formula.chars().filter(|c| !c.is_whitespace()).collect();
    let f = f.to_lowercase();
    let (body, modifier) = match f.find(|c| c == '+' || c == '-') {
        Some(i) if i > 0 => (&f[..i], f[i..].parse::<i64>().ok()?),
        _ => (f.as_str(), 0),
    };
    let (count, sides) = match body.split_once('d') {
        Some((c, s)) => (
            if c.is_empty() { 1 } else { c.parse::<usize>().ok()? },
            s.parse::<usize>().ok()?,
        ),
        None => (1, body.parse::<usize>().ok()?),
    };
    if count == 0 || count > 100 || sides == 0 {
        return None;
    }
    let mut total = modifier;
    for _ in 0..count {
        total += rand_below(sides) as i64 + 1;
    }
    Some(total.to_string())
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
    let t = inner.trim();
    if t.starts_with("//") {
        return Some(String::new());
    }
    if let Some(rest) = strip_prefix_ci(t, "random:") {
        let items: Vec<&str> = if let Some(r) = rest.strip_prefix(':') {
            r.split("::").collect()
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
    if let Some(rest) = strip_prefix_ci(t, "roll:") {
        return roll_dice(rest);
    }
    if let Some(rest) = strip_prefix_ci(t, "reverse:") {
        return Some(rest.chars().rev().collect());
    }
    if let Some(rest) = strip_prefix_ci(t, "time_utc") {
        return utc_time(rest);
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
        "description" => c.description.clone(),
        "personality" => c.personality.clone(),
        "scenario" => c.scenario.clone(),
        "persona" => c.persona.clone(),
        "mesexamples" | "mesexamplesraw" => c.mes_examples.clone(),
        "original" => c.original.clone(),
        "lastmessage" => c.last_message.clone(),
        "lastusermessage" => c.last_user_message.clone(),
        "lastcharmessage" => c.last_char_message.clone(),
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

/// Replace `{{macro}}` placeholders. Unknown macros are left untouched.
pub fn subst(text: &str, c: &Ctx) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let inner = &after[..end];
                match expand_macro(inner, c) {
                    Some(rep) => out.push_str(&rep),
                    None => {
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
    apply_trim(legacy_tags(out, &c.user, &c.char_name))
}

/// Is a preset variable's value "on" for `{{if .name}}`? Undefined, empty,
/// `0` and `false` are off; anything else is on.
pub fn truthy_value(v: &str) -> bool {
    let t = v.trim();
    !(t.is_empty() || t == "0" || t.eq_ignore_ascii_case("false"))
}

/// Variables a preset sets and tests (`{{ .setting_x = 1 }}`,
/// `{{if .setting_x}}`, …), carried across the blocks of one prompt build
/// in order. [`subst`] does not use this; [`subst_s`] does, which is how the
/// preset builder (and only it) evaluates those macros, so every existing
/// caller keeps today's behaviour byte for byte.
#[derive(Debug, Clone, Default)]
pub struct MacroState {
    vars: HashMap<String, String>,
    /// Variable names in first-assignment order.
    order: Vec<String>,
    /// Problems worth showing (unclosed `{{if}}`, depth caps), deduped.
    pub warnings: Vec<String>,
    /// Variables read before anything assigned them (lint material).
    pub unassigned_reads: Vec<String>,
}

impl MacroState {
    pub fn new() -> MacroState {
        MacroState::default()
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

    pub fn truthy(&mut self, name: &str) -> bool {
        let v = self.read(name);
        truthy_value(&v)
    }

    /// `(name, value)` pairs in first-assignment order.
    pub fn values(&self) -> Vec<(String, String)> {
        self.order
            .iter()
            .filter_map(|n| self.vars.get(n).map(|v| (n.clone(), v.clone())))
            .collect()
    }

    /// A copy for evaluating history/examples: they may read the variables
    /// the instructions set, but assignments inside them are discarded.
    pub fn snapshot(&self) -> MacroState {
        MacroState {
            vars: self.vars.clone(),
            order: self.order.clone(),
            warnings: Vec::new(),
            unassigned_reads: Vec::new(),
        }
    }
}

fn var_name_chars(s: &str) -> usize {
    s.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
        .map(|c| c.len_utf8())
        .sum()
}

/// `{{ .name = value }}` (and the value-less read `{{ .name }}`): the part
/// after the dot. `None` when `inner` is not of that shape.
fn parse_dot_macro(inner: &str) -> Option<(String, Option<String>)> {
    let t = inner.trim();
    let rest = t.strip_prefix('.')?;
    let n = var_name_chars(rest);
    if n == 0 {
        return None;
    }
    let name = rest[..n].trim_end_matches('.');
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

/// The `{{…}}` conditional a tag is, if any: `if .name`, `if !.name`,
/// `else`, `/if` (ST spellings, case-insensitive keyword).
enum Cond {
    If { name: String, negate: bool },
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
    for kw in ["if ", "if\t"] {
        if lower.starts_with(kw) {
            let mut rest = t[kw.len()..].trim();
            let negate = rest.starts_with('!');
            if negate {
                rest = rest[1..].trim();
            }
            let rest = rest.strip_prefix('.').unwrap_or(rest);
            let n = var_name_chars(rest);
            if n == 0 {
                return None;
            }
            return Some(Cond::If {
                name: rest[..n].trim_end_matches('.').to_string(),
                negate,
            });
        }
    }
    None
}

/// Expand one macro with variable support (assignments mutate `state`).
fn expand_macro_s(inner: &str, c: &Ctx, state: &mut MacroState) -> Option<String> {
    let t = inner.trim();
    // `{{ .name = value }}` / `{{ .name }}`
    if t.starts_with('.') {
        if let Some((name, value)) = parse_dot_macro(t) {
            return Some(match value {
                Some(v) => {
                    state.set(&name, &v);
                    String::new()
                }
                None => state.read(&name),
            });
        }
    }
    // `{{setvar::name::value}}`, `{{getvar::name}}`, `{{incvar::name}}`, …
    for (kw, kind) in [
        ("setvar::", 0),
        ("getvar::", 1),
        ("incvar::", 2),
        ("decvar::", 3),
    ] {
        if let Some(rest) = strip_prefix_ci(t, kw) {
            return Some(match kind {
                0 => {
                    match rest.splitn(2, "::").collect::<Vec<_>>().as_slice() {
                        [name, value] => {
                            state.set(name.trim(), value);
                            String::new()
                        }
                        _ => String::new(),
                    }
                }
                1 => state.read(rest.trim()),
                2 | 3 => {
                    let name = rest.trim();
                    let cur: i64 = state.read(name).trim().parse().unwrap_or(0);
                    let next = if kind == 2 { cur + 1 } else { cur - 1 };
                    state.set(name, &next.to_string());
                    String::new()
                }
                _ => unreachable!(),
            });
        }
    }
    expand_macro(inner, c)
}

/// [`subst`] with a [`MacroState`]: `{{if .name}}…{{else}}…{{/if}}` branches
/// are filtered structurally first (so assignments in a dropped branch
/// never run), then every remaining macro is expanded in order, with
/// assignments updating `state` for the blocks that follow.
pub fn subst_s(text: &str, c: &Ctx, state: &mut MacroState) -> String {
    // ---- structural pass: keep only the text of taken branches.
    struct Frame {
        parent_on: bool,
        cond: bool,
        in_else: bool,
    }
    let mut kept: Vec<(bool, String)> = Vec::new(); // (is_tag, payload)
    let mut stack: Vec<Frame> = Vec::new();
    let is_on = |stack: &[Frame]| {
        stack
            .iter()
            .all(|f| f.parent_on && (if f.in_else { !f.cond } else { f.cond }))
    };
    let mut rest = text;
    let mut warned_depth = false;
    while let Some(start) = rest.find("{{") {
        if start > 0 && is_on(&stack) {
            kept.push((false, rest[..start].to_string()));
        }
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let inner = after[..end].to_string();
                match parse_cond(&inner) {
                    Some(Cond::If { name, negate }) => {
                        let parent_on = is_on(&stack);
                        let cond = if parent_on {
                            state.truthy(&name) != negate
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
                            kept.push((true, inner));
                        }
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                if is_on(&stack) {
                    kept.push((false, rest[start..].to_string()));
                }
                rest = "";
                break;
            }
        }
    }
    if !rest.is_empty() && is_on(&stack) {
        kept.push((false, rest.to_string()));
    }
    if !stack.is_empty() {
        state.warn("unclosed {{if}} (runs to the end of the block)");
    }

    // ---- expansion pass over the kept stream, in order.
    let mut out = String::new();
    for (is_tag, payload) in kept {
        if is_tag {
            match expand_macro_s(&payload, c, state) {
                Some(rep) => out.push_str(&rep),
                None => {
                    out.push_str("{{");
                    out.push_str(&payload);
                    out.push_str("}}");
                }
            }
        } else {
            out.push_str(&payload);
        }
    }
    apply_trim(legacy_tags(out, &c.user, &c.char_name))
}

/// Where an assignment to `var` sits in `content`: byte range of the whole
/// `{{…}}` token and its current value. Used by the preset variables panel
/// to flip a toggle by rewriting the token. The *last* such token wins
/// (that is the value a dry run ends with).
pub fn find_assignment(content: &str, var: &str) -> Option<(usize, usize, String)> {
    let mut found = None;
    let mut rest = content;
    let mut base = 0usize;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match after.find("}}") {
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
        let Some(end) = t[2..].find("}}") else {
            return false;
        };
        let inner = &t[2..2 + end];
        let it = inner.trim();
        if it.starts_with("//") {
            saw = true;
        } else if matches!(parse_dot_macro(it), Some((_, Some(_)))) {
            saw = true;
        } else if it.eq_ignore_ascii_case("trim") || it.eq_ignore_ascii_case("noop") {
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

/// A copy of the card with comments cut from every text field that reaches
/// the prompt. The name is left alone: it is not prompt text (it names the
/// card file and the chat folder).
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

// ---------------------------------------------------------------- examples

fn parse_examples(raw: &str, user: &str, char_name: &str) -> Vec<Vec<ChatMsg>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let text = if trimmed.to_ascii_uppercase().starts_with("<START>") {
        trimmed.to_string()
    } else {
        format!("<START>\n{}", trimmed)
    };
    // ASCII lowercase keeps byte offsets identical to `text`.
    let lower = text.to_ascii_lowercase();
    let mut blocks: Vec<&str> = Vec::new();
    let mut starts: Vec<usize> = lower.match_indices("<start>").map(|(i, _)| i).collect();
    starts.push(text.len());
    for w in starts.windows(2) {
        blocks.push(&text[w[0] + "<start>".len()..w[1]]);
    }

    let user_prefix = format!("{}:", user);
    let char_prefix = format!("{}:", char_name);
    let mut result: Vec<Vec<ChatMsg>> = Vec::new();
    for block in blocks {
        let mut msgs: Vec<ChatMsg> = Vec::new();
        for line in block.lines() {
            let l = line.trim_start();
            if let Some(rest) = l.strip_prefix(user_prefix.as_str()) {
                msgs.push(ChatMsg::named(
                    "system",
                    rest.trim().to_string(),
                    "example_user",
                ));
            } else if let Some(rest) = l.strip_prefix(char_prefix.as_str()) {
                msgs.push(ChatMsg::named(
                    "system",
                    rest.trim().to_string(),
                    "example_assistant",
                ));
            } else if let Some(last) = msgs.last_mut() {
                last.content.push('\n');
                last.content.push_str(line.trim_end());
            }
        }
        for m in msgs.iter_mut() {
            m.content = m.content.trim().to_string();
        }
        msgs.retain(|m| !m.content.is_empty());
        if !msgs.is_empty() {
            result.push(msgs);
        }
    }
    result
}

// ----------------------------------------------------------------- builder

pub struct BuildArgs<'a> {
    /// `oai_settings` from the user's settings.json.
    pub oai: &'a Value,
    /// `power_user` from the user's settings.json.
    pub power_user: &'a Value,
    pub ch: &'a Character,
    pub user_name: &'a str,
    pub persona: &'a str,
    pub persona_position: i64,
    /// Chat messages to include (already excluding anything being regenerated).
    pub history: &'a [Value],
    /// Characters per token used for the rough budget estimate.
    pub chars_per_token: f32,
    /// Continue the last (assistant) message instead of starting a new reply.
    pub continue_last: bool,
}

enum Slot {
    Msg(ChatMsg),
    History,
    Examples,
}

fn norm_role(r: &str) -> &'static str {
    match r {
        "user" => "user",
        "assistant" => "assistant",
        _ => "system",
    }
}

pub fn est_tokens(text: &str, cpt: f32) -> usize {
    let cpt = if cpt < 1.0 { 3.2 } else { cpt };
    ((text.chars().count() as f32) / cpt).ceil() as usize
}

fn est_msg(m: &ChatMsg, cpt: f32) -> usize {
    est_tokens(&m.content, cpt) + 4
}

fn sanitize_name(name: &str) -> Option<String> {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn default_prompts() -> Vec<Value> {
    vec![serde_json::json!({
        "identifier": "main",
        "role": "system",
        "content": "Write {{char}}'s next reply in a fictional chat between {{char}} and {{user}}.",
    })]
}

fn default_order() -> Vec<(String, bool)> {
    [
        "main",
        "worldInfoBefore",
        "personaDescription",
        "charDescription",
        "charPersonality",
        "scenario",
        "nsfw",
        "worldInfoAfter",
        "dialogueExamples",
        "chatHistory",
        "jailbreak",
    ]
    .iter()
    .map(|s| (s.to_string(), true))
    .collect()
}

/// Prompt order: the global entry (character_id 100001) like the web UI uses
/// when no per-character override exists.
fn pick_order(o: &Value) -> Vec<(String, bool)> {
    let arr: Vec<Value> = o
        .get("prompt_order")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let chosen = arr
        .iter()
        .find(|e| ji64(e, "character_id", 0) == 100001)
        .or_else(|| arr.iter().find(|e| ji64(e, "character_id", 0) == 100000))
        .or_else(|| arr.first());
    match chosen {
        Some(e) => {
            let list: Vec<(String, bool)> = e
                .get("order")
                .and_then(|x| x.as_array())
                .map(|list| {
                    list.iter()
                        .map(|it| (jstr(it, "identifier"), jbool(it, "enabled", true)))
                        .collect()
                })
                .unwrap_or_default();
            if list.is_empty() {
                default_order()
            } else {
                list
            }
        }
        None => default_order(),
    }
}

/// Legacy chat-style prompt (system / user / assistant messages) in the order
/// of SillyTavern's prompt manager. Not used for normal replies, see the
/// module header.
pub fn build_chat_completion(a: &BuildArgs) -> Vec<ChatMsg> {
    let o = a.oai;
    let cpt = a.chars_per_token;
    // Card notes (`//`, `/* */`) stay in `/char`; the model never sees them.
    let ch = strip_card_comments(a.ch);

    // ---- macro context (card fields are substituted once, up front)
    let mut ctx = Ctx {
        user: a.user_name.to_string(),
        char_name: a.ch.name.clone(),
        ..Ctx::default()
    };
    ctx.description = subst(&ch.description, &ctx).trim().to_string();
    ctx.personality = subst(&ch.personality, &ctx).trim().to_string();
    ctx.scenario = subst(&ch.scenario, &ctx).trim().to_string();
    ctx.persona = subst(a.persona, &ctx).trim().to_string();
    ctx.mes_examples = subst(&ch.mes_example, &ctx);
    for m in a.history.iter().rev() {
        if chat::is_system(m) {
            continue;
        }
        let text = chat::mes(m).to_string();
        if ctx.last_message.is_empty() {
            ctx.last_message = text.clone();
        }
        if chat::is_user(m) {
            if ctx.last_user_message.is_empty() {
                ctx.last_user_message = text;
            }
        } else if ctx.last_char_message.is_empty() {
            ctx.last_char_message = text;
        }
    }

    // ---- prompt definitions + order
    let prompts: Vec<Value> = match o.get("prompts").and_then(|p| p.as_array()) {
        Some(p) if !p.is_empty() => p.clone(),
        _ => default_prompts(),
    };
    let order = pick_order(o);
    let prefer_char_prompt = jbool(a.power_user, "prefer_character_prompt", true);
    let prefer_char_jb = jbool(a.power_user, "prefer_character_jailbreak", true);

    let personality_format = {
        let f = jstr(o, "personality_format");
        if f.is_empty() {
            "{{personality}}".to_string()
        } else {
            f
        }
    };
    let scenario_format = {
        let f = jstr(o, "scenario_format");
        if f.is_empty() {
            "{{scenario}}".to_string()
        } else {
            f
        }
    };

    let mut slots: Vec<Slot> = Vec::new();
    // (depth, sequence, message) — inserted into the chat history later.
    let mut injections: Vec<(usize, usize, ChatMsg)> = Vec::new();
    let mut seq = 0usize;

    for (id, enabled) in order.iter() {
        if !*enabled {
            continue;
        }
        match id.as_str() {
            "chatHistory" => slots.push(Slot::History),
            "dialogueExamples" => slots.push(Slot::Examples),
            "charDescription" => {
                if !ctx.description.is_empty() {
                    slots.push(Slot::Msg(ChatMsg::new("system", ctx.description.clone())));
                }
            }
            "charPersonality" => {
                if !ctx.personality.is_empty() {
                    let text = subst(&personality_format, &ctx);
                    if !text.trim().is_empty() {
                        slots.push(Slot::Msg(ChatMsg::new("system", text)));
                    }
                }
            }
            "scenario" => {
                if !ctx.scenario.is_empty() {
                    let text = subst(&scenario_format, &ctx);
                    if !text.trim().is_empty() {
                        slots.push(Slot::Msg(ChatMsg::new("system", text)));
                    }
                }
            }
            "personaDescription" => {
                if (a.persona_position == 0 || a.persona_position == 1) && !ctx.persona.is_empty() {
                    slots.push(Slot::Msg(ChatMsg::new("system", ctx.persona.clone())));
                }
            }
            other => {
                let Some(p) = prompts.iter().find(|p| jstr(p, "identifier") == other) else {
                    continue;
                };
                if jbool(p, "marker", false) {
                    // World info, author's note, summaries, ... (not supported).
                    continue;
                }
                let mut content = jstr(p, "content");
                let forbid = jbool(p, "forbid_overrides", false);
                if other == "main"
                    && prefer_char_prompt
                    && !forbid
                    && !ch.system_prompt.trim().is_empty()
                {
                    ctx.original = content.clone();
                    content = ch.system_prompt.clone();
                }
                if other == "jailbreak"
                    && prefer_char_jb
                    && !forbid
                    && !ch.post_history_instructions.trim().is_empty()
                {
                    ctx.original = content.clone();
                    content = ch.post_history_instructions.clone();
                }
                let text = subst(&content, &ctx);
                ctx.original.clear();
                if text.trim().is_empty() {
                    continue;
                }
                let role = norm_role(&jstr(p, "role"));
                if ji64(p, "injection_position", 0) == 1 {
                    let depth = ji64(p, "injection_depth", 4).max(0) as usize;
                    injections.push((depth, seq, ChatMsg::new(role, text)));
                    seq += 1;
                } else {
                    slots.push(Slot::Msg(ChatMsg::new(role, text)));
                }
            }
        }
    }

    // Character "depth prompt" (Character's Note) and persona-at-depth.
    if let Some(dp) = &ch.depth_prompt {
        let text = subst(&dp.prompt, &ctx);
        if !text.trim().is_empty() {
            injections.push((dp.depth, seq, ChatMsg::new(&dp.role, text)));
            seq += 1;
        }
    }
    if a.persona_position == 4 && !ctx.persona.is_empty() {
        let depth = ji64(a.power_user, "persona_description_depth", 2).max(0) as usize;
        let role = match ji64(a.power_user, "persona_description_role", 0) {
            1 => "user",
            2 => "assistant",
            _ => "system",
        };
        injections.push((depth, seq, ChatMsg::new(role, ctx.persona.clone())));
    }

    // ---- chat history -> messages
    let names_behavior = ji64(o, "names_behavior", 0);
    let mut hist: Vec<ChatMsg> = Vec::new();
    for m in a.history.iter() {
        let narrator = m
            .get("extra")
            .map(|e| jstr(e, "type") == "narrator")
            .unwrap_or(false);
        if chat::is_system(m) && !narrator {
            continue;
        }
        let text = subst(&chat::mes(m).replace('\r', ""), &ctx);
        if text.trim().is_empty() {
            continue;
        }
        let who = chat::name(m);
        let role = if narrator {
            "system"
        } else if chat::is_user(m) {
            "user"
        } else {
            "assistant"
        };
        let mut msg = ChatMsg::new(role, text);
        match names_behavior {
            2 => {
                if !narrator {
                    msg.content = format!("{}: {}", who, msg.content);
                }
            }
            1 => {
                msg.name = sanitize_name(&who);
            }
            _ => {}
        }
        hist.push(msg);
    }

    // Insert depth injections (depth 0 = after the last message).
    injections.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.cmp(&x.1)));
    let base_len = hist.len();
    for (depth, _, msg) in injections.into_iter() {
        let idx = base_len.saturating_sub(depth).min(hist.len());
        hist.insert(idx, msg);
    }

    // ---- budget
    let max_ctx = ji64(o, "openai_max_context", 8192).max(512) as usize;
    let max_resp = ji64(o, "openai_max_tokens", 300).max(0) as usize;
    let avail = max_ctx.saturating_sub(max_resp);

    let new_chat_text = {
        let t = jstr(o, "new_chat_prompt");
        let t = if t.is_empty() {
            "[Start a new Chat]".to_string()
        } else {
            t
        };
        subst(&t, &ctx)
    };
    let new_chat_msg = if new_chat_text.trim().is_empty() {
        None
    } else {
        Some(ChatMsg::new("system", new_chat_text))
    };

    let mut static_tokens = 0usize;
    for s in slots.iter() {
        if let Slot::Msg(m) = s {
            static_tokens += est_msg(m, cpt);
        }
    }
    if let Some(m) = &new_chat_msg {
        static_tokens += est_msg(m, cpt);
    }
    let hist_budget = avail.saturating_sub(static_tokens);

    // Newest messages first; always keep at least the newest one.
    let mut kept: Vec<ChatMsg> = Vec::new();
    let mut used = 0usize;
    for m in hist.into_iter().rev() {
        let t = est_msg(&m, cpt);
        if !kept.is_empty() && used + t > hist_budget {
            break;
        }
        used += t;
        kept.push(m);
    }
    kept.reverse();

    let send_if_empty = jstr(o, "send_if_empty");
    if a.continue_last {
        // Like the web UI: unless "continue prefill" is on, ask the model to carry on.
        if !jbool(o, "continue_prefill", false) {
            let nudge = {
                let t = jstr(o, "continue_nudge_prompt");
                if t.trim().is_empty() {
                    "[Continue your last message without repeating its original content.]"
                        .to_string()
                } else {
                    t
                }
            };
            let nudge = nudge.replace("{{lastChatMessage}}", &ctx.last_message);
            kept.push(ChatMsg::new("system", subst(&nudge, &ctx)));
        }
    } else if !send_if_empty.trim().is_empty()
        && kept.last().map(|m| m.role == "assistant").unwrap_or(false)
    {
        // Same as the web UI's empty-message replacement: only added when the
        // history ends with a reply (nothing was typed) and it fits the budget.
        let m = ChatMsg::new("user", subst(&send_if_empty, &ctx));
        if used + est_msg(&m, cpt) <= hist_budget {
            kept.push(m);
        }
    }

    // Example dialogue only gets what is left over after the history.
    let mut example_msgs: Vec<ChatMsg> = Vec::new();
    let has_examples_slot = slots.iter().any(|s| matches!(s, Slot::Examples));
    if has_examples_slot {
        let marker_text = {
            let t = jstr(o, "new_example_chat_prompt");
            let t = if t.is_empty() {
                "[Example Chat]".to_string()
            } else {
                t
            };
            subst(&t, &ctx)
        };
        let mut left = hist_budget.saturating_sub(used);
        for block in parse_examples(&ctx.mes_examples, a.user_name, &a.ch.name) {
            let mut cost: usize = block.iter().map(|m| est_msg(m, cpt)).sum();
            if !marker_text.trim().is_empty() {
                cost += est_tokens(&marker_text, cpt) + 4;
            }
            if cost > left {
                break;
            }
            left -= cost;
            if !marker_text.trim().is_empty() {
                example_msgs.push(ChatMsg::new("system", marker_text.clone()));
            }
            example_msgs.extend(block);
        }
    }

    // ---- assemble
    let mut out: Vec<ChatMsg> = Vec::new();
    let mut history_placed = false;
    for slot in slots.into_iter() {
        match slot {
            Slot::Msg(m) => out.push(m),
            Slot::History => {
                if let Some(m) = &new_chat_msg {
                    out.push(m.clone());
                }
                out.append(&mut kept);
                history_placed = true;
            }
            Slot::Examples => out.append(&mut example_msgs),
        }
    }
    if !history_placed {
        out.append(&mut kept);
    }

    if jbool(o, "squash_system_messages", false) {
        let mut squashed: Vec<ChatMsg> = Vec::new();
        for m in out.into_iter() {
            if let Some(last) = squashed.last_mut() {
                if last.role == "system"
                    && m.role == "system"
                    && last.name.is_none()
                    && m.name.is_none()
                {
                    last.content.push('\n');
                    last.content.push_str(&m.content);
                    continue;
                }
            }
            squashed.push(m);
        }
        out = squashed;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_comments_never_reach_the_chat_completion_prompt() {
        let ch = Character {
            name: "Al".into(),
            description: "A quiet knight. // an author's note".into(),
            personality: "Calm /* except in battle */".into(),
            scenario: "A castle".into(),
            system_prompt: "Stay in character. /* always */".into(),
            mes_example: "<START>\n{{user}}: hi\n{{char}}: Hello. // cut".into(),
            ..Character::default()
        };
        let null = Value::Null;
        let args = BuildArgs {
            oai: &null,
            power_user: &null,
            ch: &ch,
            user_name: "U",
            persona: "",
            persona_position: 0,
            history: &[],
            chars_per_token: 3.2,
            continue_last: false,
        };
        let text: String = build_chat_completion(&args)
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("A quiet knight."));
        assert!(text.contains("Calm"));
        assert!(!text.contains("author's note"));
        assert!(!text.contains("except in battle"));
        assert!(!text.contains("// cut"));
    }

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
    }

    #[test]
    fn block_comments_are_cut_and_count_as_space() {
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
            subst_s("{{ .setting_tracker_scene = 0 }}\n{{ .setting_feature_adult = 0 }}{{trim}}", &c, &mut s),
            ""
        );
        assert_eq!(subst_s("{{ .setting_tracker_scene = 1 }}", &c, &mut s), "");
        assert_eq!(
            subst_s("{{ trim }}{{ if .setting_tracker_scene }}{{ trim }}\nSCENE RULE\n{{ /if }}", &c, &mut s),
            "SCENE RULE\n"
        );
        assert_eq!(
            subst_s("{{ if .setting_feature_adult }}ADULT{{ else }}CLEAN{{ /if }}", &c, &mut s),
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
        assert_eq!(subst_s("[{{if .missing}}X{{else}}Y{{/if}}]", &c, &mut s), "[Y]");
        assert_eq!(s.unassigned_reads, vec!["missing".to_string()]);
        assert_eq!(subst_s("{{getvar::missing}}!", &c, &mut s), "!");
    }

    #[test]
    fn setvar_getvar_incvar_decvar() {
        let mut s = MacroState::new();
        let c = ctx();
        assert_eq!(subst_s("{{setvar::n::41}}", &c, &mut s), "");
        assert_eq!(subst_s("{{incvar::n}}", &c, &mut s), "");
        assert_eq!(subst_s("{{getvar::n}}", &c, &mut s), "42");
        assert_eq!(subst_s("{{decvar::n}}{{decvar::n}}{{getvar::n}}", &c, &mut s), "40");
        // A fresh incvar starts at 1; a dot-read returns the value.
        assert_eq!(subst_s("{{incvar::fresh}}{{ .fresh }}", &c, &mut s), "1");
    }

    #[test]
    fn unclosed_and_stray_conditionals_warn_not_panic() {
        let mut s = MacroState::new();
        let c = ctx();
        subst_s("{{ .on = 1 }}", &c, &mut s);
        assert_eq!(subst_s("{{if .on}}KEPT", &c, &mut s), "KEPT");
        assert!(s.warnings.iter().any(|w| w.contains("unclosed")), "{:?}", s.warnings);
        assert_eq!(subst_s("A{{/if}}B{{else}}C", &c, &mut s), "ABC");
        assert!(s.warnings.iter().any(|w| w.contains("stray")), "{:?}", s.warnings);
    }

    #[test]
    fn snapshot_lets_history_read_but_not_assign() {
        let mut s = MacroState::new();
        let c = ctx();
        subst_s("{{ .setting_x = 1 }}", &c, &mut s);
        let mut snap = s.snapshot();
        assert_eq!(subst_s("{{if .setting_x}}seen{{/if}}", &c, &mut snap), "seen");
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
        subst_s("{{ .setting_tracker_scene = 1 }}{{ .setting_tracker_npc = 0 }}", &c, &mut s);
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
}
