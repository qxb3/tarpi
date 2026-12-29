//! Lorebooks (World Info): keyword/semantic entries added to the prompt.
//!
//! An entry is some text added when a key appears in the latest messages (or
//! always, when `constant`). It supports SillyTavern's regex keys, secondary
//! keys, whole-word matching, per-entry scan depth, probability, sticky /
//! cooldown / delay timing, inclusion groups, recursive scanning, generation
//! triggers and character filters. Where it goes is `Place`; `textgen` places
//! the activated entries.

use crate::embeddings::{content_key, SemanticLore};
use crate::jv::*;
use crate::prompt::est_tokens;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

/// How many of the latest messages are searched for keys when the book does
/// not say (`scan_depth`).
const DEFAULT_SCAN_DEPTH: usize = 4;

/// Maximum recursive scanning passes, so a cyclic pair of entries cannot
/// loop forever.
const MAX_RECURSION_STEPS: usize = 12;

/// Timers for an entry that carries sticky / cooldown timing, stored in the
/// chat metadata as absolute chat-message counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryTiming {
    #[serde(default)]
    pub sticky_until: i64,
    #[serde(default)]
    pub cooldown_until: i64,
}

/// Per-chat World Info timed-effect state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoreState {
    #[serde(default)]
    pub entries: BTreeMap<String, EntryTiming>,
}

impl LoreState {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// What the activation pass should know about the current request.
#[derive(Clone, Debug)]
pub struct LoreQuery<'a> {
    /// `normal`, `continue`, `impersonate` (or `swipe` / `regenerate` / `quiet`).
    pub gen_type: &'a str,
    pub character_name: &'a str,
    pub character_tags: &'a [String],
    pub persona_name: &'a str,
    /// Chat message count at evaluation time (timers use message counts).
    pub turn: i64,
}

impl<'a> LoreQuery<'a> {
    #[cfg(test)]
    pub fn normal(character_name: &'a str, character_tags: &'a [String]) -> LoreQuery<'a> {
        LoreQuery {
            gen_type: "normal",
            character_name,
            character_tags,
            persona_name: "",
            turn: 0,
        }
    }
}

/// One item of a character filter and its SillyTavern mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterMode {
    OneOf,
    Required,
    Excluded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterItem {
    pub value: String,
    pub mode: FilterMode,
}

/// SillyTavern `characterFilter`, including both the legacy `isExclude`
/// shape and the newer three-state names/tags/personas entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharacterFilter {
    pub names: Vec<FilterItem>,
    pub tags: Vec<FilterItem>,
    pub personas: Vec<FilterItem>,
}

impl CharacterFilter {
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.tags.is_empty() && self.personas.is_empty()
    }

    pub fn from_value(v: Option<&Value>) -> CharacterFilter {
        let Some(v) = v.filter(|v| v.is_object()) else {
            return CharacterFilter::default();
        };
        let legacy_exclude = jbool(v, "isExclude", false) || jbool(v, "exclude", false);
        let parse = |key: &str| -> Vec<FilterItem> {
            let mut out = Vec::new();
            if let Some(list) = v.get(key).and_then(Value::as_array) {
                for item in list {
                    match item {
                        Value::String(s) => {
                            let s = s.trim();
                            if !s.is_empty() {
                                out.push(FilterItem {
                                    value: s.to_string(),
                                    mode: if legacy_exclude {
                                        FilterMode::Excluded
                                    } else {
                                        FilterMode::OneOf
                                    },
                                });
                            }
                        }
                        Value::Object(o) => {
                            let obj_str = |key: &str| {
                                o.get(key).and_then(Value::as_str).unwrap_or("").to_string()
                            };
                            let obj_bool =
                                |key: &str| o.get(key).and_then(Value::as_bool).unwrap_or(false);
                            let value = obj_str("name");
                            let value = if value.trim().is_empty() {
                                obj_str("tag")
                            } else {
                                value
                            };
                            let value = if value.trim().is_empty() {
                                obj_str("value")
                            } else {
                                value
                            };
                            let value = value.trim();
                            if value.is_empty() {
                                continue;
                            }
                            let mode_raw = obj_str("mode").to_lowercase();
                            let mode = match mode_raw.as_str() {
                                "required" | "require" | "must" | "and" => FilterMode::Required,
                                "excluded" | "exclude" | "not" | "none" => FilterMode::Excluded,
                                "one_of" | "one-of" | "oneof" | "any" | "or" => FilterMode::OneOf,
                                _ => {
                                    if obj_bool("excluded") || obj_bool("exclude") {
                                        FilterMode::Excluded
                                    } else if obj_bool("required") {
                                        FilterMode::Required
                                    } else if legacy_exclude {
                                        FilterMode::Excluded
                                    } else {
                                        FilterMode::OneOf
                                    }
                                }
                            };
                            out.push(FilterItem {
                                value: value.to_string(),
                                mode,
                            });
                        }
                        _ => {}
                    }
                }
            }
            out
        };
        CharacterFilter {
            names: parse("names"),
            tags: parse("tags"),
            personas: parse("personas"),
        }
    }

    fn matches(&self, query: &LoreQuery<'_>) -> bool {
        if self.is_empty() {
            return true;
        }
        let char_name = query.character_name.trim().to_lowercase();
        let persona = query.persona_name.trim().to_lowercase();
        let tags: Vec<String> = query
            .character_tags
            .iter()
            .map(|t| t.trim().to_lowercase())
            .collect();
        let check = |rules: &[FilterItem], match_value: &dyn Fn(&str) -> bool| -> bool {
            if rules.is_empty() {
                return true;
            }
            let mut any = false;
            let mut one_of_matched = false;
            let mut has_one_of = false;
            for r in rules {
                let hit = match_value(r.value.trim().to_lowercase().as_str());
                match r.mode {
                    FilterMode::Excluded => {
                        if hit {
                            return false;
                        }
                    }
                    FilterMode::Required => {
                        if !hit {
                            return false;
                        }
                    }
                    FilterMode::OneOf => {
                        has_one_of = true;
                        if hit {
                            one_of_matched = true;
                        }
                    }
                }
                any |= hit;
            }
            (!has_one_of || one_of_matched) || !any && !has_one_of
        };
        check(&self.names, &|v| v == char_name)
            && check(&self.tags, &|v| tags.iter().any(|t| t == v))
            && check(&self.personas, &|v| !persona.is_empty() && v == persona)
    }
}

/// Where an activated entry's text goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// `{{wiBefore}}`: ahead of the character's description.
    Before,
    /// `{{wiAfter}}`: after the character's description and scenario.
    After,
    /// Into the chat, `depth` messages from the end (0 = after the last one).
    /// `role`: 0 system, 1 user, 2 assistant.
    Depth { depth: usize, role: u8 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Display title (`comment`/`name` in the book file); used to enrich
    /// semantic embedding text and the `/embedding` calibration list.
    pub title: String,
    pub keys: Vec<String>,
    /// Used only when `selective`, as `logic` says.
    pub secondary: Vec<String>,
    /// `keys`/`secondary` folded once at load (see `fold`): matching
    /// re-folded every key on every check before.
    pub(crate) folded_keys: Vec<String>,
    pub(crate) folded_secondary: Vec<String>,
    pub selective: bool,
    /// How the secondary keys count (SillyTavern's `selectiveLogic`):
    /// 0 any one of them must appear, 3 every one must, 2 none may appear,
    /// 1 they must not all appear.
    pub logic: u8,
    /// On whatever the messages say.
    pub constant: bool,
    pub case_sensitive: bool,
    /// Only match a key as a whole word (not inside a longer word).
    pub whole_words: bool,
    /// Lower comes first in the prompt; higher wins when the budget is short.
    pub order: i64,
    pub place: Place,
    pub content: String,
    /// Stable state key for timed effects (uid/id else content hash).
    pub uid: String,
    /// Per-entry scan depth; `None` uses the book's.
    pub scan_depth: Option<usize>,
    /// Probability percentage (0-100) applied when `use_probability`.
    pub probability: u8,
    pub use_probability: bool,
    /// Timed effects, in messages.
    pub sticky: usize,
    pub cooldown: usize,
    pub delay: usize,
    /// Inclusion group names (comma-separated in the file).
    pub groups: Vec<String>,
    pub group_override: bool,
    pub group_weight: u32,
    pub use_group_scoring: bool,
    /// Recursion flags.
    pub exclude_recursion: bool,
    pub prevent_recursion: bool,
    pub delay_until_recursion: bool,
    /// Generation types this entry is limited to (empty = all).
    pub triggers: Vec<String>,
    /// Character/tag/persona filter.
    pub filter: CharacterFilter,
    /// Ignore the token budget (SillyTavern `ignoreBudget`).
    pub ignore_budget: bool,
    /// Eligible for embedding matching (SillyTavern `vectorized`; absent
    /// means yes, so tarpi's own embeddings cover ordinary entries).
    pub vectorized: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lorebook {
    pub entries: Vec<Entry>,
    /// How many of the latest messages are searched.
    pub scan_depth: usize,
    /// Most tokens the entries may add together; 0 for the default share (see `activate_within`).
    pub token_budget: usize,
}

/// `["a", "b"]`, or `"a, b"`, as a list of trimmed, non-empty strings.
pub(crate) fn strings(v: Option<&Value>) -> Vec<String> {
    let clean = |s: &str| s.trim().to_string();
    let list: Vec<String> = match v {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).map(clean).collect(),
        Some(Value::String(s)) => s.split(',').map(clean).collect(),
        _ => Vec::new(),
    };
    list.into_iter().filter(|s| !s.is_empty()).collect()
}

/// Text as keys are compared: curly quotes become straight ones and every run
/// of white space (new lines, tabs, no-break spaces) becomes one space. Models
/// and phones write `Jack\u{2019}s` and `Silver\nTower`, cards write
/// `Jack's` and `Silver Tower`.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{201B}' | '\u{2032}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' => '"',
            c => c,
        };
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

/// The search needles for `keys`: folded, and lowercased unless the
/// entry is case-sensitive (the haystack side folds the same way).
pub(crate) fn needles(keys: &[String], case_sensitive: bool) -> Vec<String> {
    keys.iter()
        .map(|k| {
            let f = fold(k);
            if case_sensitive {
                f
            } else {
                f.to_lowercase()
            }
        })
        .collect()
}

impl Entry {
    /// One entry of `character_book.entries`; `None` for one that is switched
    /// off or has no text, since it can never do anything.
    fn from_value(e: &Value) -> Option<Entry> {
        if !jbool(e, "enabled", true) {
            return None;
        }
        let content = jstr(e, "content");
        if content.trim().is_empty() {
            return None;
        }
        let null = Value::Null;
        let ext = e.get("extensions").unwrap_or(&null);
        // `extensions.position` is a number (SillyTavern's), the entry's own
        // `position` the V2 words. Of the numbers: 0 before, 1 after, 4 at a
        // depth; the Author's Note and example-message slots (2, 3, 5, 6) have
        // no counterpart here and fall to the nearest of before / after.
        let place = match ji64(ext, "position", -1) {
            4 => Place::Depth {
                depth: ji64(ext, "depth", 4).max(0) as usize,
                role: ji64(ext, "role", 0).clamp(0, 2) as u8,
            },
            1 | 3 | 6 => Place::After,
            0 | 2 | 5 => Place::Before,
            _ => {
                if jstr(e, "position") == "after_char" {
                    Place::After
                } else {
                    Place::Before
                }
            }
        };
        let mut title = jstr(e, "comment");
        if title.trim().is_empty() {
            title = jstr(e, "name");
        }
        let keys = strings(e.get("keys"));
        let secondary = strings(e.get("secondary_keys"));
        let case_sensitive = jbool(e, "case_sensitive", false);
        let folded_keys = needles(&keys, case_sensitive);
        let folded_secondary = needles(&secondary, case_sensitive);
        let num = |key: &str, default: i64| -> i64 {
            e.get(key)
                .and_then(Value::as_i64)
                .or_else(|| ext.get(key).and_then(Value::as_i64))
                .unwrap_or(default)
        };
        let flag = |key: &str, default: bool| -> bool {
            e.get(key)
                .and_then(Value::as_bool)
                .or_else(|| ext.get(key).and_then(Value::as_bool))
                .unwrap_or(default)
        };
        let str_list = |key: &str| -> Vec<String> { strings(e.get(key).or_else(|| ext.get(key))) };
        let groups: Vec<String> = {
            let raw = e
                .get("group")
                .or_else(|| ext.get("group"))
                .and_then(Value::as_str)
                .unwrap_or("");
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let triggers = str_list("triggers");
        let filter_raw = e
            .get("characterFilter")
            .or_else(|| ext.get("characterFilter"));
        let scan_depth = e
            .get("scanDepth")
            .or_else(|| ext.get("scanDepth"))
            .and_then(Value::as_i64)
            .filter(|n| *n >= 0)
            .map(|n| n as usize);
        let uid = {
            let raw_uid = {
                let u = jstr(e, "uid");
                if !u.trim().is_empty() {
                    u
                } else {
                    jstr(e, "id")
                }
            };
            let hash = format!("{:016x}", content_key(&content));
            if raw_uid.trim().is_empty() {
                hash
            } else {
                // Entries in different books often share uid 0, so the
                // content hash keeps their timed state apart.
                format!("{}:{}", raw_uid.trim(), hash)
            }
        };
        let probability = num("probability", 100).clamp(0, 100) as u8;
        let use_probability = flag("useProbability", false);
        let sticky = num("sticky", 0).max(0) as usize;
        let cooldown = num("cooldown", 0).max(0) as usize;
        let delay = num("delay", 0).max(0) as usize;
        let group_weight = num("groupWeight", 100).clamp(1, 1_000_000) as u32;
        Some(Entry {
            title,
            keys,
            secondary,
            folded_keys,
            folded_secondary,
            selective: jbool(e, "selective", false),
            logic: ji64(ext, "selectiveLogic", 0).clamp(0, 3) as u8,
            constant: jbool(e, "constant", false),
            case_sensitive,
            whole_words: jbool(ext, "matchWholeWords", false),
            order: ji64(e, "insertion_order", 100),
            place,
            content: content.clone(),
            uid,
            scan_depth,
            probability,
            use_probability,
            sticky,
            cooldown,
            delay,
            groups,
            group_override: flag("groupOverride", false),
            group_weight,
            use_group_scoring: flag("useGroupScoring", false),
            exclude_recursion: flag("excludeRecursion", false),
            prevent_recursion: flag("preventRecursion", false),
            delay_until_recursion: flag("delayUntilRecursion", false),
            triggers,
            filter: CharacterFilter::from_value(filter_raw),
            ignore_budget: flag("ignoreBudget", false),
            vectorized: flag("vectorized", true),
        })
    }

    /// Does this one (already folded) key appear in the text? Both sides
    /// are folded the same way (see `fold`), so a key typed with a
    /// straight apostrophe matches the curly one a model writes.
    /// (`lower` is `text` lowercased.)
    fn key_in(&self, needle: &str, text: &str, lower: &str) -> bool {
        let hay = if self.case_sensitive { text } else { lower };
        // SillyTavern: a multi-word key only has to appear; the word boundaries
        // are checked for a single word.
        if !self.whole_words || needle.split_whitespace().count() > 1 {
            return hay.contains(needle);
        }
        hay.match_indices(needle).any(|(i, _)| {
            let before = hay[..i].chars().next_back();
            let after = hay[i + needle.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric())
                && !after.is_some_and(|c| c.is_alphanumeric())
        })
    }

    fn key_matches(&self, idx: usize, text: &str, lower: &str) -> bool {
        let raw = self.keys.get(idx).map(String::as_str).unwrap_or("");
        if is_regex_key(raw) {
            if let Some(re) = regex_key(raw) {
                return re.is_match(text);
            }
        }
        let needle = self.folded_keys.get(idx).map(String::as_str).unwrap_or("");
        self.key_in(needle, text, lower)
    }

    /// Does any of the (folded) `keys` appear in the text? Returns the
    /// number of primary keys matched (used by inclusion-group scoring).
    fn match_score(&self, text: &str, lower: &str) -> Option<usize> {
        if self.constant {
            return Some(0);
        }
        let mut primary = 0usize;
        for i in 0..self.keys.len() {
            if self.key_matches(i, text, lower) {
                primary += 1;
            }
        }
        if primary == 0 {
            return None;
        }
        if !self.selective || self.secondary.is_empty() {
            return Some(primary);
        }
        let mut sec = 0usize;
        for i in 0..self.secondary.len() {
            let raw = self.secondary.get(i).map(String::as_str).unwrap_or("");
            let hit = if is_regex_key(raw) {
                regex_key(raw).is_some_and(|re| re.is_match(text))
            } else {
                self.folded_secondary
                    .get(i)
                    .is_some_and(|k| self.key_in(k, text, lower))
            };
            if hit {
                sec += 1;
            }
        }
        let ok = match self.logic {
            1 => sec < self.secondary.len(),
            2 => sec == 0,
            3 => sec == self.secondary.len(),
            _ => sec > 0,
        };
        if ok {
            Some(match self.logic {
                0 | 3 => primary + sec,
                _ => primary,
            })
        } else {
            None
        }
    }

    fn trigger_ok(&self, gen_type: &str) -> bool {
        crate::preset::trigger_matches(&self.triggers, gen_type)
    }

    fn filter_ok(&self, query: &LoreQuery<'_>) -> bool {
        self.filter.matches(query)
    }
}

/// A SillyTavern regex key: `/pattern/flags` (valid flags are i, m, s;
/// g/u/y are accepted and ignored). Invalid regexes fall back to plain text.
pub(crate) fn is_regex_key(k: &str) -> bool {
    if !k.starts_with('/') || k.len() < 3 {
        return false;
    }
    let body = &k[1..];
    body.rfind('/')
        .is_some_and(|i| i > 0 && body[i + 1..].chars().all(|c| c.is_ascii_alphabetic()))
}

fn regex_key(k: &str) -> Option<regex::Regex> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<regex::Regex>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(hit) = map.get(k) {
            return hit.clone();
        }
    }
    let compiled = (|| -> Option<regex::Regex> {
        if !k.starts_with('/') {
            return None;
        }
        let body = &k[1..];
        let close = body.rfind('/')?;
        if close == 0 {
            return None;
        }
        let pattern = &body[..close];
        let flags = &body[close + 1..];
        if !flags.chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        let mut b = RegexBuilder::new(pattern);
        for f in flags.chars() {
            match f {
                'i' => {
                    b.case_insensitive(true);
                }
                'm' => {
                    b.multi_line(true);
                }
                's' => {
                    b.dot_matches_new_line(true);
                }
                'g' | 'u' | 'y' | 'd' | 'v' => {}
                _ => return None,
            }
        }
        b.build().ok()
    })();
    if let Ok(mut map) = cache.lock() {
        if map.len() < 4096 {
            map.insert(k.to_string(), compiled.clone());
        }
    }
    compiled
}

impl Lorebook {
    /// The `character_book` of a card's `data` block, if it has entries that
    /// can ever be used.
    pub fn from_card_data(data: &Value) -> Option<Lorebook> {
        let book = data.get("character_book")?;
        let list = book.get("entries")?.as_array()?;
        let entries: Vec<Entry> = list.iter().filter_map(Entry::from_value).collect();
        if entries.is_empty() {
            return None;
        }
        Some(Lorebook {
            entries,
            scan_depth: ji64(book, "scan_depth", DEFAULT_SCAN_DEPTH as i64).max(0) as usize,
            token_budget: ji64(book, "token_budget", 0).max(0) as usize,
        })
    }

    /// The entries that are on for these messages (oldest first), in the order
    /// they go into the prompt: lowest `order` first. When there is a token
    /// budget the entries with the highest `order` are tried first; one that
    /// no longer fits is skipped, and smaller ones after it still get their
    /// turn. (An entry bigger than the whole budget is never used.)
    #[cfg(test)]
    pub fn activate(&self, messages: &[String], chars_per_token: f32) -> Vec<&Entry> {
        self.activate_within(messages, chars_per_token, 0)
    }

    /// Like `activate`, with `room` tokens as the budget of a book that sets
    /// none of its own (`token_budget` 0), so that a big book cannot crowd the
    /// chat out of the prompt. `room` 0 means no limit.
    #[cfg(test)]
    pub fn activate_within(
        &self,
        messages: &[String],
        chars_per_token: f32,
        room: usize,
    ) -> Vec<&Entry> {
        self.activate_within_semantic(messages, chars_per_token, room, None)
    }

    /// Like [`Self::activate_within`], plus optional semantic matches from
    /// Embeddings: keyword/constant entries always fire as before, and a
    /// book may add up to `semantic.max_results` entries whose content vector
    /// is close enough to the query. The token budget and insertion order are
    /// still applied to the combined set.
    #[cfg(test)]
    pub fn activate_within_semantic(
        &self,
        messages: &[String],
        chars_per_token: f32,
        room: usize,
        semantic: Option<&SemanticLore>,
    ) -> Vec<&Entry> {
        let query = LoreQuery {
            gen_type: "normal",
            character_name: "",
            character_tags: &[],
            persona_name: "",
            turn: messages.len() as i64,
        };
        let mut state = LoreState::default();
        self.activate_with_context(
            messages,
            chars_per_token,
            room,
            semantic,
            &query,
            &mut state,
        )
    }

    /// Full World Info activation: per-entry scan depth, regex keys,
    /// triggers/character filters, timed effects, inclusion groups,
    /// probability and recursive scanning.
    pub fn activate_with_context(
        &self,
        messages: &[String],
        chars_per_token: f32,
        room: usize,
        semantic: Option<&SemanticLore>,
        query: &LoreQuery<'_>,
        state: &mut LoreState,
    ) -> Vec<&Entry> {
        let n = self.entries.len();
        let turn = query.turn;
        let mut activated = vec![false; n];
        let mut settled = vec![false; n];
        let mut selected = Vec::new();
        let mut base_cache: HashMap<usize, (String, String)> = HashMap::new();

        // Validate a candidate's static gates (generation trigger, character
        // filter, delay) before looking at keys or timers.
        let base_ok = |e: &Entry| -> bool {
            e.trigger_ok(query.gen_type)
                && e.filter_ok(query)
                && (e.delay == 0 || messages.len() >= e.delay)
        };
        let sticky_active = |e: &Entry, state: &LoreState| -> bool {
            state
                .entries
                .get(&e.uid)
                .is_some_and(|t| t.sticky_until > 0 && t.sticky_until >= turn)
        };
        let cooldown_active = |e: &Entry, state: &LoreState| -> bool {
            state
                .entries
                .get(&e.uid)
                .is_some_and(|t| t.cooldown_until > 0 && t.cooldown_until >= turn)
        };

        // Semantic candidates are computed once, only among entries that can
        // actually activate by meaning: entries gated off by trigger, filter,
        // delay, timers or an existing sticky/keyword activation must not use
        // up `max_results` or anchor the relative margin.
        let mut semantic_on = vec![false; n];
        if let Some(sem) = semantic {
            if sem.max_results > 0 && !sem.scores.is_empty() {
                let mut scored: Vec<(usize, f32)> = Vec::new();
                for (i, e) in self.entries.iter().enumerate() {
                    if e.constant
                        || !e.vectorized
                        || !base_ok(e)
                        || sticky_active(e, state)
                        || cooldown_active(e, state)
                    {
                        continue;
                    }
                    let Some(score) = sem.scores.get(&content_key(&e.content)).copied() else {
                        continue;
                    };
                    if !score.is_finite() {
                        continue;
                    }
                    // A keyword match already activates this entry at step 0;
                    // it is not one of the semantic-only extra entries.
                    let depth = e.scan_depth.unwrap_or(self.scan_depth);
                    let (text, lower) = scanned_text(messages, depth, "", &mut base_cache);
                    if e.match_score(&text, &lower).is_some() {
                        continue;
                    }
                    scored.push((i, score));
                }
                scored.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.0.cmp(&b.0))
                });
                let top = scored.first().map(|(_, s)| *s).unwrap_or(0.0);
                if let Some(cutoff) =
                    crate::embeddings::threshold_cutoff(top, sem.min_score, sem.margin)
                {
                    for (i, _) in scored
                        .into_iter()
                        .filter(|(_, score)| *score >= cutoff && *score > 0.0)
                        .take(sem.max_results)
                    {
                        semantic_on[i] = true;
                    }
                }
            }
        }

        // Sticky entries stay active regardless of keys/probability.
        let mut extra = String::new();
        for (i, e) in self.entries.iter().enumerate() {
            if base_ok(e) && sticky_active(e, state) {
                activated[i] = true;
                selected.push(i);
                if !e.prevent_recursion && !e.content.trim().is_empty() {
                    if !extra.is_empty() {
                        extra.push('\n');
                    }
                    extra.push_str(&fold(&e.content));
                }
            }
        }

        let mut step = 0usize;
        while step < MAX_RECURSION_STEPS {
            let depth_cache = &mut base_cache;
            let mut candidates: Vec<(usize, usize)> = Vec::new();
            for (i, e) in self.entries.iter().enumerate() {
                if activated[i] || settled[i] || !base_ok(e) {
                    continue;
                }
                if step == 0 && e.delay_until_recursion {
                    continue;
                }
                if step > 0 && e.exclude_recursion {
                    continue;
                }
                if cooldown_active(e, state) {
                    continue;
                }
                let depth = e.scan_depth.unwrap_or(self.scan_depth);
                let (text, lower) = scanned_text(messages, depth, &extra, depth_cache);
                let hit = e.match_score(&text, &lower);
                let sem = semantic_on[i] && hit.is_none();
                if let Some(score) = hit {
                    candidates.push((i, score));
                } else if sem {
                    candidates.push((i, 1));
                }
            }
            if candidates.is_empty() {
                if step == 0 && !extra.is_empty() {
                    step = 1;
                    continue;
                }
                break;
            }
            // Probability is rolled before inclusion-group resolution. A
            // failed roll does not settle the entry, so a later recursive
            // pass can roll it again after new text arrives.
            let candidate_order: Vec<usize> = candidates.iter().map(|(i, _)| *i).collect();
            let mut alive: Vec<usize> = Vec::new();
            for &i in &candidate_order {
                let e = &self.entries[i];
                if e.use_probability
                    && e.probability < 100
                    && (e.probability == 0
                        || crate::prompt::rand_below(100) >= e.probability as usize)
                {
                    continue;
                }
                alive.push(i);
            }
            if alive.is_empty() {
                if step == 0 && !extra.is_empty() {
                    step = 1;
                    continue;
                }
                break;
            }
            let score_of = |i: usize| -> usize {
                candidates
                    .iter()
                    .find(|(c, _)| *c == i)
                    .map(|(_, s)| *s)
                    .unwrap_or(0)
            };
            let mut groups: Vec<String> = Vec::new();
            for &i in &alive {
                for g in &self.entries[i].groups {
                    if !groups.contains(g) {
                        groups.push(g.clone());
                    }
                }
            }
            groups.sort();
            for g in groups {
                let members: Vec<usize> = alive
                    .iter()
                    .copied()
                    .filter(|&i| self.entries[i].groups.iter().any(|x| x == &g))
                    .collect();
                if members.len() < 2 {
                    continue;
                }
                let winners: Vec<usize> =
                    if members.iter().any(|&i| self.entries[i].use_group_scoring) {
                        let best = members.iter().map(|&i| score_of(i)).max().unwrap_or(0);
                        members
                            .iter()
                            .copied()
                            .filter(|&i| score_of(i) == best)
                            .collect()
                    } else {
                        members.clone()
                    };
                let winner = if winners.iter().any(|&i| self.entries[i].group_override) {
                    *winners
                        .iter()
                        .filter(|&&i| self.entries[i].group_override)
                        .max_by(|&&a, &&b| {
                            self.entries[a]
                                .order
                                .cmp(&self.entries[b].order)
                                .then(b.cmp(&a))
                        })
                        .unwrap()
                } else {
                    let total: u64 = winners
                        .iter()
                        .map(|&i| self.entries[i].group_weight.max(1) as u64)
                        .sum();
                    let mut pick = crate::prompt::rand_below(total.max(1) as usize) as u64;
                    let mut chosen = *winners.last().unwrap();
                    for &i in &winners {
                        let w = self.entries[i].group_weight.max(1) as u64;
                        if pick < w {
                            chosen = i;
                            break;
                        }
                        pick -= w;
                    }
                    chosen
                };
                let winner_groups: HashSet<&str> = self.entries[winner]
                    .groups
                    .iter()
                    .map(String::as_str)
                    .collect();
                alive.retain(|&i| {
                    i == winner
                        || !self.entries[i]
                            .groups
                            .iter()
                            .any(|x| winner_groups.contains(x.as_str()))
                });
            }
            let mut newly = Vec::new();
            for i in candidate_order {
                if !alive.contains(&i) {
                    settled[i] = true;
                    continue;
                }
                let e = &self.entries[i];
                activated[i] = true;
                selected.push(i);
                let timing = state.entries.entry(e.uid.clone()).or_default();
                if e.sticky > 0 {
                    timing.sticky_until = turn + e.sticky as i64;
                    if e.cooldown > 0 {
                        timing.cooldown_until = timing.sticky_until + e.cooldown as i64;
                    } else {
                        timing.cooldown_until = 0;
                    }
                } else if e.cooldown > 0 {
                    timing.cooldown_until = turn + e.cooldown as i64;
                }
                if !e.prevent_recursion && !e.content.trim().is_empty() {
                    newly.push(fold(&e.content));
                }
            }
            if newly.is_empty() {
                break;
            }
            let before = extra.len();
            for text in newly {
                if !extra.is_empty() {
                    extra.push('\n');
                }
                extra.push_str(&text);
            }
            if extra.len() == before {
                break;
            }
            step += 1;
        }
        // Forget expired timers so the chat metadata stays small. A timer
        // whose deadline equals this turn is still active (and an immediate
        // rebuild at the same turn, e.g. a regenerate/swipe, must see it).
        state.entries.retain(|_, t| {
            (t.sticky_until > 0 && t.sticky_until >= turn)
                || (t.cooldown_until > 0 && t.cooldown_until >= turn)
        });

        let mut on: Vec<(usize, &Entry)> = selected
            .into_iter()
            .map(|i| (i, &self.entries[i]))
            .collect();
        let budget = if self.token_budget > 0 {
            self.token_budget
        } else {
            room
        };
        if budget > 0 {
            // Highest orders are tried first; equal orders keep file order.
            on.sort_by(|a, b| b.1.order.cmp(&a.1.order).then(a.0.cmp(&b.0)));
            let mut used = 0usize;
            let mut kept = Vec::new();
            for (i, e) in on {
                if e.ignore_budget {
                    kept.push((i, e));
                    continue;
                }
                let cost = est_tokens(&e.content, chars_per_token);
                if used + cost > budget {
                    continue;
                }
                used += cost;
                kept.push((i, e));
            }
            on = kept;
        }
        // Lowest insertion order first; equal orders stay in file order even
        // when sticky/recursive/semantic activation selected them out of order.
        on.sort_by(|a, b| a.1.order.cmp(&b.1.order).then(a.0.cmp(&b.0)));
        on.into_iter().map(|(_, e)| e).collect()
    }
}

fn scanned_text(
    messages: &[String],
    depth: usize,
    extra: &str,
    cache: &mut HashMap<usize, (String, String)>,
) -> (String, String) {
    let base = cache.entry(depth).or_insert_with(|| {
        let from = messages.len().saturating_sub(depth);
        let text = fold(&messages[from..].join("\n"));
        let lower = text.to_lowercase();
        (text, lower)
    });
    if extra.is_empty() {
        (base.0.clone(), base.1.clone())
    } else {
        let text = if base.0.is_empty() {
            extra.to_string()
        } else {
            format!("{}\n{}", base.0, extra)
        };
        let lower = text.to_lowercase();
        (text, lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn book(entries: Value) -> Lorebook {
        Lorebook::from_card_data(&json!({ "character_book": { "entries": entries } })).unwrap()
    }

    fn msgs(m: &[&str]) -> Vec<String> {
        m.iter().map(|s| s.to_string()).collect()
    }

    fn q<'a>(gen_type: &'a str, name: &'a str, tags: &'a [String]) -> LoreQuery<'a> {
        LoreQuery {
            gen_type,
            character_name: name,
            character_tags: tags,
            persona_name: "",
            turn: 1,
        }
    }

    fn texts(b: &Lorebook, m: &[&str]) -> Vec<String> {
        b.activate(&msgs(m), 3.2)
            .iter()
            .map(|e| e.content.clone())
            .collect()
    }

    #[test]
    fn a_card_without_a_book_has_none() {
        assert!(Lorebook::from_card_data(&json!({})).is_none());
        assert!(
            Lorebook::from_card_data(&json!({ "character_book": { "entries": [] } })).is_none()
        );
        // Only entries that are off or empty: nothing to keep.
        let off = json!([{ "keys": ["a"], "content": "x", "enabled": false },
                         { "keys": ["a"], "content": "  " }]);
        assert!(
            Lorebook::from_card_data(&json!({ "character_book": { "entries": off } })).is_none()
        );
    }

    #[test]
    fn a_key_in_the_messages_turns_an_entry_on() {
        let b = book(json!([{ "keys": ["dragon"], "content": "Dragons hoard." }]));
        assert_eq!(
            texts(&b, &["We saw a Dragon today"]),
            vec!["Dragons hoard."]
        );
        assert!(texts(&b, &["Nothing here"]).is_empty());
    }

    #[test]
    fn case_matters_only_when_asked() {
        let b = book(json!([{ "keys": ["Rome"], "content": "r", "case_sensitive": true }]));
        assert!(texts(&b, &["rome"]).is_empty());
        assert_eq!(texts(&b, &["Rome"]).len(), 1);
    }

    #[test]
    fn constant_entries_are_always_on() {
        let b = book(json!([{ "keys": [], "content": "Always.", "constant": true }]));
        assert_eq!(texts(&b, &["hi"]), vec!["Always."]);
        assert_eq!(texts(&b, &[]), vec!["Always."]);
    }

    #[test]
    fn a_selective_entry_needs_a_secondary_key_too() {
        let b = book(json!([{ "keys": ["king"], "secondary_keys": ["crown"],
                               "selective": true, "content": "c" }]));
        assert!(texts(&b, &["the king"]).is_empty());
        assert_eq!(texts(&b, &["the king lost his crown"]).len(), 1);
        // Not selective: the secondary keys are not looked at.
        let b = book(json!([{ "keys": ["king"], "secondary_keys": ["crown"], "content": "c" }]));
        assert_eq!(texts(&b, &["the king"]).len(), 1);
    }

    #[test]
    fn secondary_logic_decides_how_the_secondary_keys_count() {
        let with = |logic: i64| {
            book(
                json!([{ "keys": ["king"], "secondary_keys": ["crown", "throne"],
                          "selective": true, "content": "c",
                          "extensions": { "selectiveLogic": logic } }]),
            )
        };
        let both = ["the king: crown and throne"];
        let one = ["the king: crown"];
        let none = ["the king"];
        // 0: any one of them
        assert_eq!(
            (
                texts(&with(0), &both).len(),
                texts(&with(0), &one).len(),
                texts(&with(0), &none).len()
            ),
            (1, 1, 0)
        );
        // 3: every one of them
        assert_eq!(
            (
                texts(&with(3), &both).len(),
                texts(&with(3), &one).len(),
                texts(&with(3), &none).len()
            ),
            (1, 0, 0)
        );
        // 2: none of them may appear
        assert_eq!(
            (
                texts(&with(2), &both).len(),
                texts(&with(2), &one).len(),
                texts(&with(2), &none).len()
            ),
            (0, 0, 1)
        );
        // 1: blocked only when all of them appear
        assert_eq!(
            (
                texts(&with(1), &both).len(),
                texts(&with(1), &one).len(),
                texts(&with(1), &none).len()
            ),
            (0, 1, 1)
        );
    }

    #[test]
    fn only_the_latest_messages_are_searched() {
        let b = book(json!([{ "keys": ["old"], "content": "o" }]));
        let m = ["old news", "a", "b", "c", "d"];
        assert!(texts(&b, &m).is_empty()); // default depth 4
        assert_eq!(texts(&b, &m[..4]).len(), 1);
        let b = Lorebook::from_card_data(&json!({ "character_book": { "scan_depth": 1,
            "entries": [{ "keys": ["x"], "content": "c" }] } }))
        .unwrap();
        assert!(texts(&b, &["x", "y"]).is_empty());
        assert_eq!(texts(&b, &["y", "x"]).len(), 1);
    }

    #[test]
    fn entries_come_out_by_insertion_order() {
        let b = book(json!([
            { "keys": ["a"], "content": "second", "insertion_order": 20 },
            { "keys": ["a"], "content": "first", "insertion_order": 10 },
            { "keys": ["a"], "content": "third", "insertion_order": 20 },
        ]));
        assert_eq!(texts(&b, &["a"]), vec!["first", "second", "third"]);
    }

    #[test]
    fn positions_follow_the_card() {
        let b = book(json!([
            { "keys": ["a"], "content": "v2 after", "position": "after_char" },
            { "keys": ["a"], "content": "v2 before", "position": "before_char" },
            { "keys": ["a"], "content": "st depth", "position": "before_char",
              "extensions": { "position": 4, "depth": 2, "role": 1 } },
            { "keys": ["a"], "content": "st after", "extensions": { "position": 1 } },
        ]));
        let on = b.activate(&msgs(&["a"]), 3.2);
        let place = |c: &str| on.iter().find(|e| e.content == c).unwrap().place;
        assert_eq!(place("v2 after"), Place::After);
        assert_eq!(place("v2 before"), Place::Before);
        assert_eq!(place("st depth"), Place::Depth { depth: 2, role: 1 });
        assert_eq!(place("st after"), Place::After);
    }

    #[test]
    fn the_budget_keeps_the_highest_orders() {
        // 32 chars at 3.2 chars/token = about 10 tokens each; room for two.
        let text = "x".repeat(32);
        let b = Lorebook::from_card_data(&json!({ "character_book": { "token_budget": 25,
            "entries": [
                { "keys": ["a"], "content": text, "insertion_order": 1 },
                { "keys": ["a"], "content": text, "insertion_order": 3 },
                { "keys": ["a"], "content": text, "insertion_order": 2 },
            ] } }))
        .unwrap();
        let on = b.activate(&msgs(&["a"]), 3.2);
        let orders: Vec<i64> = on.iter().map(|e| e.order).collect();
        assert_eq!(orders, vec![2, 3]);
    }

    #[test]
    fn an_entry_that_does_not_fit_does_not_stop_the_smaller_ones() {
        // ~10 tokens for 32 chars, ~3 for 8 chars; budget 16.
        let big = "x".repeat(32);
        let small = "y".repeat(8);
        let b = Lorebook::from_card_data(&json!({ "character_book": { "token_budget": 16,
            "entries": [
                { "keys": ["a"], "content": small, "insertion_order": 1 },
                { "keys": ["a"], "content": big, "insertion_order": 9 },
                { "keys": ["a"], "content": big, "insertion_order": 8 },
                { "keys": ["a"], "content": small, "insertion_order": 2 },
            ] } }))
        .unwrap();
        let on = b.activate(&msgs(&["a"]), 3.2);
        // The first big one (order 9) takes ~10, the second big one no longer
        // fits and is skipped, both small ones (~3 each) still do: 10+3+3.
        let orders: Vec<i64> = on.iter().map(|e| e.order).collect();
        assert_eq!(orders, vec![1, 2, 9]);
    }

    #[test]
    fn an_entry_bigger_than_the_whole_budget_is_skipped_not_fatal() {
        let big = "x".repeat(64); // ~20 tokens
        let small = "y".repeat(8); // ~3 tokens
        let b = Lorebook::from_card_data(&json!({ "character_book": { "token_budget": 10,
            "entries": [
                { "keys": ["a"], "content": big, "insertion_order": 50 },
                { "keys": ["a"], "content": small, "insertion_order": 1 },
            ] } }))
        .unwrap();
        let on = b.activate(&msgs(&["a"]), 3.2);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].order, 1);
    }

    #[test]
    fn whole_words_only_when_asked() {
        let b = book(
            json!([{ "keys": ["elf"], "content": "e", "extensions": { "matchWholeWords": true } }]),
        );
        assert!(texts(&b, &["itself"]).is_empty());
        assert!(texts(&b, &["category"]).is_empty());
        assert_eq!(texts(&b, &["the elf king"]).len(), 1);
        assert_eq!(texts(&b, &["elf"]).len(), 1);
        // Case does not matter unless asked: "ELF" is the key.
        assert_eq!(texts(&b, &["an ELF,"]).len(), 1);
        // Off by default: the key matches inside a longer word, as SillyTavern does.
        let b = book(json!([{ "keys": ["elf"], "content": "e" }]));
        assert_eq!(texts(&b, &["itself"]).len(), 1);
    }

    #[test]
    fn a_phrase_key_only_needs_to_appear_with_whole_words() {
        let b = book(
            json!([{ "keys": ["silver tower"], "content": "s", "extensions": { "matchWholeWords": true } }]),
        );
        assert_eq!(texts(&b, &["the silver tower gate"]).len(), 1);
        // As in SillyTavern, a phrase is matched by plain inclusion.
        assert_eq!(texts(&b, &["the silver towers"]).len(), 1);
        assert!(texts(&b, &["the silver"]).is_empty());
    }

    #[test]
    fn keys_may_be_a_comma_list() {
        let b = book(json!([{ "keys": "elf, dwarf", "content": "c" }]));
        assert_eq!(texts(&b, &["a dwarf"]).len(), 1);
    }

    #[test]
    fn curly_quotes_and_line_breaks_do_not_hide_a_key() {
        let b = book(json!([
            { "keys": ["Jack's"], "content": "j" },
            { "keys": ["Silver Tower"], "content": "s" },
        ]));
        assert_eq!(texts(&b, &["Jack\u{2019}s boat"]), vec!["j"]);
        assert_eq!(texts(&b, &["the silver\n  tower"]), vec!["s"]);
    }

    #[test]
    fn a_book_without_a_budget_gets_the_room_it_is_given() {
        let text = "x".repeat(32); // ~10 tokens
        let b = book(json!([
            { "keys": ["a"], "content": text, "insertion_order": 1 },
            { "keys": ["a"], "content": text, "insertion_order": 2 },
            { "keys": ["a"], "content": text, "insertion_order": 3 },
        ]));
        let m = msgs(&["a"]);
        assert_eq!(b.activate(&m, 3.2).len(), 3);
        let on = b.activate_within(&m, 3.2, 25);
        assert_eq!(on.iter().map(|e| e.order).collect::<Vec<_>>(), vec![2, 3]);
        // A budget of its own wins over the room.
        let b = Lorebook::from_card_data(&json!({ "character_book": { "token_budget": 100,
            "entries": [{ "keys": ["a"], "content": text }] } }))
        .unwrap();
        assert_eq!(b.activate_within(&m, 3.2, 5).len(), 1);
    }

    fn semantic_book(entries: Value) -> Lorebook {
        book(entries)
    }

    fn semantic(entries: &[(&str, f32)], min_score: f32, max: usize) -> SemanticLore {
        let mut scores = std::collections::HashMap::new();
        for (content, score) in entries {
            scores.insert(content_key(content), *score);
        }
        SemanticLore {
            scores,
            min_score,
            margin: 0.0,
            max_results: max,
        }
    }

    #[test]
    fn semantic_matching_adds_entries_without_keywords() {
        let content = "The captain is secretly the queen's brother.";
        let b = semantic_book(json!([
            { "keys": ["captain"], "content": content },
            { "keys": ["dragon"], "content": "Unrelated dragon lore." }
        ]));
        let sem = semantic(&[(content, 0.9)], 0.5, 3);
        let on = b.activate_within_semantic(&msgs(&["the officer bowed"]), 3.2, 0, Some(&sem));
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].content, content);
    }

    #[test]
    fn keyword_matching_still_works_with_semantic_enabled() {
        let content = "The captain is secretly the queen's brother.";
        let b = semantic_book(json!([{ "keys": ["captain"], "content": content }]));
        // Semantic score is unrelated, but the key still activates the entry.
        let sem = semantic(&[(content, 0.0)], 0.5, 3);
        let on = b.activate_within_semantic(&msgs(&["the captain waved"]), 3.2, 0, Some(&sem));
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].content, content);
    }

    #[test]
    fn semantic_matching_respects_threshold_and_max_results() {
        let a = "Plain prose about a king.";
        let btext = "Plain prose about a queen.";
        let c = "Plain prose about a castle.";
        let book = semantic_book(json!([
            { "keys": ["never"], "content": a },
            { "keys": ["never"], "content": btext },
            { "keys": ["never"], "content": c }
        ]));
        let sem = semantic(&[(a, 0.9), (btext, 0.8), (c, 0.1)], 0.5, 1);
        let on = book.activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&sem));
        assert_eq!(on.len(), 1, "only the best semantic match when max is 1");
        assert_eq!(on[0].content, a);
        // Below threshold and missing entries are ignored.
        let low = semantic(&[(a, 0.2)], 0.5, 3);
        assert!(book
            .activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&low))
            .is_empty());
        let missing = semantic(&[], 0.5, 3);
        assert!(book
            .activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&missing))
            .is_empty());
        let nonfinite = semantic(&[(a, f32::NAN)], 0.5, 3);
        assert!(book
            .activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&nonfinite))
            .is_empty());
    }

    #[test]
    fn semantic_matching_still_works_when_keyword_scan_depth_is_zero() {
        let content = "The captain is secretly the queen's brother.";
        let book = Lorebook::from_card_data(&json!({
            "character_book": {
                "scan_depth": 0,
                "entries": [{ "keys": ["captain"], "content": content }]
            }
        }))
        .unwrap();
        let sem = semantic(&[(content, 0.9)], 0.5, 1);
        let on = book.activate_within_semantic(&msgs(&["anything"]), 3.2, 0, Some(&sem));
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].content, content);
    }

    #[test]
    fn semantic_relative_margin_anchors_on_the_best_score() {
        let a = "Plain prose about a king.";
        let btext = "Plain prose about a queen.";
        let c = "Plain prose about a castle.";
        let book = semantic_book(json!([
            { "keys": ["never"], "content": a },
            { "keys": ["never"], "content": btext },
            { "keys": ["never"], "content": c }
        ]));
        let mut relative = semantic(&[(a, 0.30), (btext, 0.26), (c, 0.10)], 0.9, 2);
        relative.margin = 0.05;
        let on = book.activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&relative));
        assert_eq!(on.len(), 2, "within 5 points of the 30% best");
        assert_eq!(on[0].content, a);
        assert_eq!(on[1].content, btext);
        // Absolute threshold is ignored when a relative margin is set, but a
        // non-positive top score still matches nothing.
        let none = semantic(&[(a, 0.0), (btext, 0.0)], 0.9, 2);
        let mut none = none;
        none.margin = 0.05;
        assert!(book
            .activate_within_semantic(&msgs(&["something"]), 3.2, 0, Some(&none))
            .is_empty());
    }

    #[test]
    fn regex_keys_match_and_invalid_regex_falls_back_to_plain_text() {
        let b = book(json!([
            { "keys": ["/dr[ae]gon/i"], "content": "regex" },
            { "keys": ["/[/"], "content": "broken" }
        ]));
        assert_eq!(texts(&b, &["a Dragon appears"]), vec!["regex"]);
        assert_eq!(texts(&b, &["snake"]), Vec::<String>::new());
        assert!(texts(&b, &["broken"]).is_empty());
    }

    #[test]
    fn per_entry_scan_depth_overrides_the_book() {
        let b = Lorebook::from_card_data(&json!({
            "character_book": {
                "scan_depth": 1,
                "entries": [
                    { "keys": ["old"], "content": "deep", "scanDepth": 2 },
                    { "keys": ["old"], "content": "book" }
                ]
            }
        }))
        .unwrap();
        assert_eq!(texts(&b, &["old news", "latest"]), vec!["deep"]);
    }

    #[test]
    fn probability_zero_blocks_and_hundred_always_allows() {
        let zero = book(json!([{ "keys": ["x"], "content": "zero",
            "useProbability": true, "probability": 0 }]));
        assert!(texts(&zero, &["x"]).is_empty());
        let full = book(json!([{ "keys": ["x"], "content": "full",
            "useProbability": true, "probability": 100 }]));
        assert_eq!(texts(&full, &["x"]), vec!["full"]);
        // useProbability off ignores the number.
        let off = book(json!([{ "keys": ["x"], "content": "off", "probability": 0 }]));
        assert_eq!(texts(&off, &["x"]), vec!["off"]);
    }

    #[test]
    fn timed_sticky_cooldown_and_delay_follow_message_counts() {
        let b = book(json!([{
            "keys": ["x"], "content": "timed",
            "sticky": 2, "cooldown": 1, "delay": 2
        }]));
        let query = LoreQuery::normal("Anna", &[]);
        let mut state = LoreState::default();
        let run = |items: &[&str], state: &mut LoreState| -> Vec<String> {
            let ms = msgs(items);
            let mut q = query.clone();
            q.turn = ms.len() as i64;
            b.activate_with_context(&ms, 3.2, 0, None, &q, state)
                .iter()
                .map(|e| e.content.clone())
                .collect()
        };
        // Delay 2: one message is too early, two messages can trigger.
        assert!(run(&["x"], &mut state).is_empty());
        assert_eq!(run(&["x", "y"], &mut state), vec!["timed"]);
        // Sticky 2 keeps it active for turns 3 and 4 even without the key.
        assert_eq!(run(&["a", "b", "c"], &mut state), vec!["timed"]);
        assert_eq!(run(&["a", "b", "c", "d"], &mut state), vec!["timed"]);
        // Cooldown 1 blocks the next message (turn 5) even though x matches.
        assert!(run(&["y", "z", "w", "v", "x"], &mut state).is_empty());
        // Expired: turn 6 can activate again.
        assert_eq!(
            run(&["y", "z", "w", "v", "u", "x"], &mut state),
            vec!["timed"]
        );
    }

    #[test]
    fn inclusion_groups_pick_one_winner() {
        let b = book(json!([
            { "keys": ["a"], "content": "one", "group": "g", "groupOverride": true, "insertion_order": 1 },
            { "keys": ["a"], "content": "two", "group": "g", "insertion_order": 9 },
            { "keys": ["a"], "content": "three", "group": "other", "insertion_order": 5 }
        ]));
        assert_eq!(texts(&b, &["a"]), vec!["one", "three"]);
        // A single entry in a group is unaffected.
        let single = book(json!([{ "keys": ["a"], "content": "only", "group": "g" }]));
        assert_eq!(texts(&single, &["a"]), vec!["only"]);
    }

    #[test]
    fn recursive_scanning_activates_chained_and_delayed_entries() {
        let json = json!([
            { "keys": ["bessie"], "content": "Bessie knows rufus." },
            { "keys": ["rufus"], "content": "Rufus is a dog." }
        ]);
        let b = book(json.clone());
        assert_eq!(
            texts(&b, &["Bessie mooed"]),
            vec!["Bessie knows rufus.", "Rufus is a dog."]
        );
        // excludeRecursion: not activated by another entry's text.
        let mut v = json.clone();
        v[1]["excludeRecursion"] = json!(true);
        let b = book(v);
        assert_eq!(texts(&b, &["Bessie mooed"]), vec!["Bessie knows rufus."]);
        // preventRecursion: its content does not trigger other entries.
        let mut v = json.clone();
        v[0]["preventRecursion"] = json!(true);
        let b = book(v);
        assert_eq!(texts(&b, &["Bessie mooed"]), vec!["Bessie knows rufus."]);
        // delayUntilRecursion: skipped on the direct pass, fires on recursion.
        let mut v = json.clone();
        v[1]["delayUntilRecursion"] = json!(true);
        let b = book(v);
        assert!(texts(&b, &["rufus"]).is_empty());
        assert_eq!(
            texts(&b, &["Bessie mooed"]),
            vec!["Bessie knows rufus.", "Rufus is a dog."]
        );
    }

    #[test]
    fn triggers_and_character_filters_gate_entries() {
        let b = book(json!([
            { "keys": ["x"], "content": "continue only",
              "triggers": ["continue"] },
            { "keys": ["y"], "content": "filtered",
              "characterFilter": { "names": ["Anna"], "tags": ["fantasy"] } }
        ]));
        let tags = vec!["Fantasy".to_string()];
        let mut state = LoreState::default();
        let run = |q: &LoreQuery<'_>, state: &mut LoreState| -> Vec<String> {
            b.activate_with_context(&msgs(&["x", "y"]), 3.2, 0, None, q, state)
                .iter()
                .map(|e| e.content.clone())
                .collect()
        };
        assert_eq!(
            run(&q("normal", "Anna", &tags), &mut state),
            vec!["filtered"]
        );
        assert_eq!(
            run(&q("continue", "Anna", &tags), &mut state),
            vec!["continue only", "filtered"]
        );
        assert_eq!(
            run(&q("continue", "Ben", &tags), &mut state),
            vec!["continue only"]
        );
        let no_tags: Vec<String> = Vec::new();
        assert_eq!(
            run(&q("continue", "Anna", &no_tags), &mut state),
            vec!["continue only"]
        );
    }

    #[test]
    fn timed_state_round_trips_in_json() {
        let mut state = LoreState::default();
        state.entries.insert(
            "abc".into(),
            crate::lorebook::EntryTiming {
                sticky_until: 4,
                cooldown_until: 6,
            },
        );
        let v = serde_json::to_value(&state).unwrap();
        let back: LoreState = serde_json::from_value(v).unwrap();
        assert_eq!(back, state);
    }

    #[test]
    fn regex_keys_with_commas_and_secondary_regex_keys_work() {
        let b = book(json!([{
            "keys": ["/Smith, John/i"],
            "secondary_keys": ["/m[u]st/"],
            "selective": true,
            "content": "comma"
        }]));
        assert_eq!(texts(&b, &["smith, john must come"]), vec!["comma"]);
        assert!(texts(&b, &["smith, john"]).is_empty());
        let split = strings(Some(&json!(["/a,b/i", "c"])));
        assert_eq!(split, vec!["/a,b/i", "c"]);
    }

    #[test]
    fn only_limited_triggers_fire_for_matching_generation_types() {
        let b = book(json!([
            { "keys": ["x"], "content": "swipe only", "triggers": ["swipe"] },
            { "keys": ["x"], "content": "regen only", "triggers": ["regenerate"] },
            { "keys": ["x"], "content": "imp only", "triggers": ["impersonate"] },
            { "keys": ["x"], "content": "normal only", "triggers": ["normal"] }
        ]));
        let tags: Vec<String> = Vec::new();
        let run = |gen_type: &str| -> Vec<String> {
            let mut state = LoreState::default();
            let mut q = q(gen_type, "Anna", &tags);
            q.turn = 1;
            b.activate_with_context(&msgs(&["x"]), 3.2, 0, None, &q, &mut state)
                .iter()
                .map(|e| e.content.clone())
                .collect()
        };
        assert_eq!(run("normal"), vec!["normal only"]);
        assert_eq!(run("continue"), Vec::<String>::new());
        assert_eq!(run("regenerate"), vec!["regen only"]);
        assert_eq!(run("swipe"), vec!["swipe only"]);
        assert_eq!(run("impersonate"), vec!["imp only"]);
    }

    #[test]
    fn character_filter_modes_cover_required_excluded_and_persona() {
        let b = book(json!([
            { "keys": ["x"], "content": "tag req",
              "characterFilter": { "tags": [{ "name": "fantasy", "mode": "required" }] } },
            { "keys": ["x"], "content": "not excluded",
              "characterFilter": { "names": [{ "name": "Ben", "mode": "excluded" }] } },
            { "keys": ["x"], "content": "persona match",
              "characterFilter": { "personas": [{ "name": "Robin", "mode": "one_of" }] } }
        ]));
        let tags = vec!["Fantasy".to_string()];
        let mut query = q("normal", "Anna", &tags);
        query.persona_name = "robin";
        query.turn = 1;
        let mut state = LoreState::default();
        let names: Vec<String> = b
            .activate_with_context(&msgs(&["x"]), 3.2, 0, None, &query, &mut state)
            .iter()
            .map(|e| e.content.clone())
            .collect();
        assert_eq!(names, vec!["tag req", "not excluded", "persona match"]);
        let mut query = q("normal", "Ben", &tags);
        query.persona_name = "other";
        query.turn = 1;
        let mut state = LoreState::default();
        let names: Vec<String> = b
            .activate_with_context(&msgs(&["x"]), 3.2, 0, None, &query, &mut state)
            .iter()
            .map(|e| e.content.clone())
            .collect();
        assert_eq!(names, vec!["tag req"]);
    }

    #[test]
    fn ignore_budget_keeps_an_entry_and_vectorized_gates_semantics() {
        let b = book(json!([
            { "keys": ["x"], "content": "BIG".repeat(200), "ignoreBudget": true, "insertion_order": 1 },
            { "keys": ["x"], "content": "small", "insertion_order": 2 }
        ]));
        let mut state = LoreState::default();
        let query = q("normal", "Anna", &[]);
        let ms = vec!["x".to_string()];
        let on = b.activate_with_context(&ms, 3.2, 1, None, &query, &mut state);
        // The normal entry is dropped by the 1-token budget; ignoreBudget survives.
        assert_eq!(on.len(), 1);
        assert!(on[0].content.starts_with("BIG"));

        let b = book(json!([
            { "keys": ["never"], "content": "vec true", "vectorized": true },
            { "keys": ["never"], "content": "vec false", "vectorized": false }
        ]));
        let mut sem = semantic(&[("vec true", 1.0), ("vec false", 1.0)], 0.5, 5);
        let on = b.activate_with_context(
            &msgs(&["something"]),
            3.2,
            0,
            Some(&mut sem),
            &query,
            &mut state,
        );
        let texts: Vec<&str> = on.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(texts, vec!["vec true"]);
    }

    #[test]
    fn probability_is_rolled_before_group_resolution() {
        let b = book(json!([
            { "keys": ["x"], "content": "blocked", "group": "g", "groupOverride": true,
              "insertion_order": 20, "useProbability": true, "probability": 0 },
            { "keys": ["x"], "content": "survivor", "group": "g", "groupOverride": true,
              "insertion_order": 10, "useProbability": true, "probability": 100 }
        ]));
        // The probability-0 groupOverride winner is removed before grouping,
        // so the 100% group member wins instead of the whole group yielding nothing.
        assert_eq!(texts(&b, &["x"]), vec!["survivor"]);
    }

    #[test]
    fn active_timers_survive_a_rebuild_at_their_last_turn() {
        let b = book(json!([{
            "keys": ["x"], "content": "sticky", "sticky": 1
        }]));
        let mut q = LoreQuery::normal("Anna", &[]);
        let mut state = LoreState::default();
        // Turn 1 triggers the entry: sticky_until = 2.
        q.turn = 1;
        assert_eq!(
            b.activate_with_context(&msgs(&["x"]), 3.2, 0, None, &q, &mut state)
                .len(),
            1
        );
        // Turn 2 is the last sticky turn; still active without the key.
        q.turn = 2;
        assert_eq!(
            b.activate_with_context(&msgs(&["unrelated"]), 3.2, 0, None, &q, &mut state)
                .len(),
            1
        );
        // A second build at the same turn (regenerate) still sees it.
        assert_eq!(
            b.activate_with_context(&msgs(&["unrelated"]), 3.2, 0, None, &q, &mut state)
                .len(),
            1
        );

        let b = book(json!([{
            "keys": ["y"], "content": "cooled", "cooldown": 1
        }]));
        let mut state = LoreState::default();
        q.turn = 1;
        assert_eq!(
            b.activate_with_context(&msgs(&["y"]), 3.2, 0, None, &q, &mut state)
                .len(),
            1
        );
        // Turn 2 is still in cooldown, including a rebuild at that turn.
        q.turn = 2;
        for _ in 0..2 {
            assert!(b
                .activate_with_context(&msgs(&["y"]), 3.2, 0, None, &q, &mut state)
                .is_empty());
        }
    }

    #[test]
    fn sticky_and_cooldown_survive_turn_zero() {
        let b = book(json!([{
            "keys": [], "constant": true, "content": "sticky zero", "sticky": 2, "cooldown": 1
        }]));
        let query = LoreQuery::normal("Anna", &[]);
        let mut state = LoreState::default();
        // Constant entry triggers on an empty chat (turn 0); its sticky state must persist.
        let on = b.activate_with_context(&[], 3.2, 0, None, &query, &mut state);
        assert_eq!(on.len(), 1, "empty-chat constant fires");
        assert!(!state.is_empty(), "turn-0 timers are kept");
        let ms = vec!["unrelated".to_string()];
        let mut q = query.clone();
        q.turn = 1;
        let on = b.activate_with_context(&ms, 3.2, 0, None, &q, &mut state);
        assert_eq!(on.len(), 1, "sticky entry stays active at turn 1");
    }

    #[test]
    fn semantic_candidates_can_activate_in_a_recursive_pass() {
        let b = book(json!([
            { "keys": ["bessie"], "content": "Bessie knows rufus." },
            { "keys": ["never"], "content": "semantic delayed", "delayUntilRecursion": true }
        ]));
        let sem = semantic(
            &[("Bessie knows rufus.", 0.1), ("semantic delayed", 1.0)],
            0.5,
            5,
        );
        let mut state = LoreState::default();
        let query = q("normal", "Anna", &[]);
        let on = b.activate_with_context(
            &msgs(&["Bessie mooed"]),
            3.2,
            0,
            Some(&sem),
            &query,
            &mut state,
        );
        let texts: Vec<&str> = on.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(texts, vec!["Bessie knows rufus.", "semantic delayed"]);
    }

    #[test]
    fn semantic_entries_still_respect_the_budget() {
        let content = "A long lore entry about the hidden kingdom.";
        let b = semantic_book(json!([
            { "keys": ["never"], "content": content },
            { "keys": ["never"], "content": "Another entry that is big enough to exceed the budget.", "insertion_order": 50 }
        ]));
        let sem = semantic(
            &[
                (content, 1.1),
                (
                    "Another entry that is big enough to exceed the budget.",
                    1.0,
                ),
            ],
            0.5,
            2,
        );
        let on = b.activate_within_semantic(&msgs(&["x"]), 3.2, 5, Some(&sem));
        assert!(
            on.len() <= 1,
            "small room keeps only one entry: {:?}",
            on.len()
        );
    }

    #[test]
    fn semantic_candidates_skip_entries_gated_off_by_triggers_filters_and_delay() {
        let good = "Eligible semantic entry.";
        let filtered = "Filtered semantic entry.";
        let triggered = "Continue-only semantic entry.";
        let delayed = "Delayed semantic entry.";
        let b = semantic_book(json!([
            { "keys": ["never"], "content": filtered,
              "characterFilter": { "names": ["Other"] } },
            { "keys": ["never"], "content": triggered, "triggers": ["continue"] },
            { "keys": ["never"], "content": delayed, "delay": 99 },
            { "keys": ["never"], "content": good }
        ]));
        let sem = semantic(
            &[
                (filtered, 1.0),
                (triggered, 0.95),
                (delayed, 0.9),
                (good, 0.8),
            ],
            0.5,
            1,
        );
        let query = q("normal", "Anna", &[]);
        let mut state = LoreState::default();
        let on = b.activate_with_context(
            &msgs(&["something"]),
            3.2,
            0,
            Some(&sem),
            &query,
            &mut state,
        );
        let texts: Vec<&str> = on.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(texts, vec![good]);

        // A relative margin anchors on the best eligible entry, not on an
        // ineligible high scorer that could never be added.
        let mut relative = semantic(&[(filtered, 1.0), (good, 0.8)], 0.9, 1);
        relative.margin = 0.1;
        let b = semantic_book(json!([
            { "keys": ["never"], "content": filtered,
              "characterFilter": { "names": ["Other"] } },
            { "keys": ["never"], "content": good }
        ]));
        let mut state = LoreState::default();
        let on = b.activate_with_context(
            &msgs(&["something"]),
            3.2,
            0,
            Some(&relative),
            &query,
            &mut state,
        );
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].content, good);
    }

    #[test]
    fn keyword_matched_entries_do_not_consume_semantic_slots() {
        let keyed = "KEYED-ACTIVATES-BY-KEY";
        let semantic_only = "SEMANTIC-ONLY-EXTRA";
        // The keyword entry comes first in the file and also has a perfect
        // semantic score; it must still leave the single semantic slot to the
        // entry that can only activate by meaning.
        let b = semantic_book(json!([
            { "keys": ["noodle"], "content": keyed, "insertion_order": 20 },
            { "keys": ["never"], "content": semantic_only, "insertion_order": 10 }
        ]));
        let sem = semantic(&[(keyed, 1.0), (semantic_only, 1.0)], 0.5, 1);
        let on = b.activate_within_semantic(&msgs(&["noodle"]), 3.2, 0, Some(&sem));
        let texts: Vec<&str> = on.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(texts, vec![semantic_only, keyed]);
    }

    #[test]
    fn equal_insertion_orders_keep_file_order_after_recursion_and_sticky() {
        // Recursive pass activates the later file entry first, but equal
        // insertion orders must still come out in file order.
        let b = book(json!([
            { "keys": ["later"], "content": "FILE-FIRST", "insertion_order": 10 },
            { "keys": ["start"], "content": "mentions later", "insertion_order": 10 }
        ]));
        assert_eq!(texts(&b, &["start"]), vec!["FILE-FIRST", "mentions later"]);

        // A sticky entry selected before a keyed entry must not jump ahead of
        // an earlier file entry with the same insertion order.
        let b = book(json!([
            { "keys": ["x"], "content": "NORMAL-FIRST", "insertion_order": 10 },
            { "keys": ["y"], "content": "STICKY-SECOND", "sticky": 2, "insertion_order": 10 }
        ]));
        let mut q = LoreQuery::normal("Anna", &[]);
        q.turn = 1;
        let mut state = LoreState::default();
        let first = b.activate_with_context(&msgs(&["y"]), 3.2, 0, None, &q, &mut state);
        assert_eq!(
            first.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
            vec!["STICKY-SECOND"]
        );
        q.turn = 2;
        let second = b.activate_with_context(&msgs(&["x"]), 3.2, 0, None, &q, &mut state);
        assert_eq!(
            second
                .iter()
                .map(|e| e.content.as_str())
                .collect::<Vec<_>>(),
            vec!["NORMAL-FIRST", "STICKY-SECOND"]
        );
    }
}
