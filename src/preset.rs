//! RP presets: SillyTavern Chat-Completion (`oai_settings`) preset files,
//! imported whole and kept as plain JSON in `~/.config/tarpi/presets/`.
//!
//! A preset is an ordered list of prompt blocks (with the stock ST markers
//! among them), format strings, sampler fields and regex scripts. tarpi
//! stores the file in ST's own shape — hand edits are fine, and fields
//! tarpi does not understand are preserved verbatim (`extra` maps) so a
//! round-trip never loses them. The active preset's id is the one line of
//! `presets/active` (the same arrangement as `persona/active`); only the
//! `.json` files are synced, never that pointer.
//!
//! Reading is generous (tarpi's house style): a missing or mistyped field
//! falls back to its default, and [`lint`] says what was noticed instead of
//! refusing the preset. Caps (file size, block count) are the only hard
//! refusals, in [`MAX_PRESET_BYTES`] / [`MAX_BLOCKS`].

use crate::config;
use crate::jv::*;
use crate::persona::Imported;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Largest preset file tarpi will read (4 MiB).
pub const MAX_PRESET_BYTES: u64 = 4 * 1024 * 1024;
/// Most prompt blocks a preset may carry.
pub const MAX_BLOCKS: usize = 512;
/// Most regex scripts a preset may carry (also the compile cap in
/// `regexscript`).
pub const MAX_SCRIPTS: usize = 64;

/// ST's own defaults for the prompt strings a preset may leave out.
pub const DEFAULT_CONTINUE_NUDGE: &str =
    "[Continue your last message without repeating its original content.]";
pub const DEFAULT_NEW_CHAT: &str = "[Start a new Chat]";
pub const DEFAULT_NEW_EXAMPLE: &str = "[Example Chat]";
/// Id of the built-in default preset: `none`, tarpi's classic prompt as a
/// preset. It is synthesized in code ([`none_preset`]), never listed as a
/// file preset and never deletable; edits to it are kept in
/// `presets/none.json` (its backing store), which the file listing skips.
pub const NONE_ID: &str = "none";

/// The built-in default preset: the classic-prompt pieces as stock marker
/// blocks (the system prompt and post-history come from `/system` and the
/// card only because the `main`/`jailbreak` blocks are empty, exactly as
/// the classic builder fills them). Switching it on stamps no samplers
/// and stores no reasoning, like the classic prompt.
fn starter_blocks() -> Vec<PromptBlock> {
    fn marker(identifier: &str, name: &str) -> PromptBlock {
        PromptBlock {
            identifier: identifier.to_string(),
            name: name.to_string(),
            role: "system".to_string(),
            marker: true,
            system_prompt: identifier == "main",
            ..Default::default()
        }
    }
    [
        ("main", "Main Prompt"),
        ("worldInfoBefore", "World Info (before)"),
        ("charDescription", "Character Description"),
        ("charPersonality", "Character Personality"),
        ("scenario", "Scenario"),
        ("worldInfoAfter", "World Info (after)"),
        ("personaDescription", "Persona Description"),
        ("dialogueExamples", "Dialogue Examples"),
        ("chatHistory", "Chat History"),
        ("jailbreak", "Post-History Instructions"),
    ]
    .iter()
    .map(|(id, name)| marker(id, name))
    .collect()
}

pub fn none_preset() -> Preset {
    let blocks = starter_blocks();
    let order = blocks
        .iter()
        .map(|b| OrderEntry { identifier: b.identifier.clone(), enabled: true })
        .collect();
    Preset {
        id: NONE_ID.to_string(),
        name: "none".to_string(),
        prompts: blocks,
        prompt_order: vec![OrderGroup { character_id: 100001, order }],
        wi_format: "{0}".to_string(),
        scenario_format: "{{scenario}}".to_string(),
        personality_format: "{{personality}}".to_string(),
        show_thoughts: false,
        apply_samplers: false,
        // The classic builder never emits a new-chat prompt.
        new_chat_prompt: String::new(),
        ..Default::default()
    }
}

impl Preset {
    /// A fresh preset seeded with the stock marker blocks (the same
    /// pieces `none` uses), so a preset created in the UI starts from
    /// the classic prompt shape instead of an empty block list — with
    /// no blocks, only the chat history would be sent and the card
    /// would silently drop out of every prompt.
    pub fn starter() -> Preset {
        let blocks = starter_blocks();
        let order = blocks
            .iter()
            .map(|b| OrderEntry { identifier: b.identifier.clone(), enabled: true })
            .collect();
        Preset {
            prompts: blocks,
            prompt_order: vec![OrderGroup { character_id: 100001, order }],
            wi_format: "{0}".to_string(),
            scenario_format: "{{scenario}}".to_string(),
            personality_format: "{{personality}}".to_string(),
            ..Default::default()
        }
    }
}

/// The `none` preset of `dir`: its saved edits when there are any, else
/// the built-in default.
pub fn none_preset_in(dir: &Path) -> Preset {
    let text = std::fs::read_to_string(file_in(dir, NONE_ID)).ok();
    match text.and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        Some(v) => {
            let mut p = Preset::from_value(&v, "");
            p.id = NONE_ID.to_string();
            p
        }
        None => none_preset(),
    }
}

/// The impersonation prompt `/impersonate` falls back to when the active
/// preset carries none (or none is active).
pub const DEFAULT_IMPERSONATION_PROMPT: &str = "[Write your next reply from the point of view of {{user}}, using the chat history so far as a guideline for the writing style of {{user}}. Write 1 reply only. Don't write as {{char}} or system. Don't describe actions of {{char}}.]";

// --------------------------------------------------------------------- types

#[derive(Debug, Clone, PartialEq)]
pub struct PromptBlock {
    pub identifier: String,
    pub name: String,
    pub role: String,
    pub content: String,
    pub marker: bool,
    /// 0 = in prompt order, 1 = injected at `injection_depth`.
    pub injection_position: i64,
    pub injection_depth: i64,
    pub injection_order: i64,
    pub injection_trigger: Vec<String>,
    pub forbid_overrides: bool,
    pub system_prompt: bool,
    /// Fields tarpi does not read (including the block's own `enabled`,
    /// which the order overrides — see `lint`).
    pub extra: Map<String, Value>,
}

/// Defaults matching the file parser (`parse_block`): a block created
/// in the UI must not differ from the same block read from a file.
impl Default for PromptBlock {
    fn default() -> Self {
        PromptBlock {
            identifier: String::new(),
            name: String::new(),
            role: "system".to_string(),
            content: String::new(),
            marker: false,
            injection_position: 0,
            injection_depth: 4,
            injection_order: 100,
            injection_trigger: Vec::new(),
            forbid_overrides: false,
            system_prompt: true,
            extra: Map::new(),
        }
    }
}

impl PromptBlock {
    pub fn is_marker_name(identifier: &str) -> bool {
        matches!(
            identifier,
            "main"
                | "jailbreak"
                | "nsfw"
                | "enhanceDefinitions"
                | "worldInfoBefore"
                | "worldInfoAfter"
                | "charDescription"
                | "charPersonality"
                | "scenario"
                | "personaDescription"
                | "dialogueExamples"
                | "chatHistory"
        )
    }

    pub fn to_value(&self) -> Value {
        let mut m = self.extra.clone();
        m.insert("identifier".into(), json!(self.identifier));
        m.insert("name".into(), json!(self.name));
        m.insert("role".into(), json!(self.role));
        m.insert("content".into(), json!(self.content));
        m.insert("marker".into(), json!(self.marker));
        m.insert("system_prompt".into(), json!(self.system_prompt));
        m.insert("forbid_overrides".into(), json!(self.forbid_overrides));
        m.insert("injection_position".into(), json!(self.injection_position));
        m.insert("injection_depth".into(), json!(self.injection_depth));
        m.insert("injection_order".into(), json!(self.injection_order));
        m.insert(
            "injection_trigger".into(),
            json!(self.injection_trigger),
        );
        Value::Object(m)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderEntry {
    pub identifier: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderGroup {
    pub character_id: i64,
    pub order: Vec<OrderEntry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegexScript {
    pub id: String,
    pub script_name: String,
    pub find_regex: String,
    pub replace_string: String,
    pub trim_strings: Vec<String>,
    /// ST placements: 1 user messages, 2 AI messages, 4 world info.
    pub placement: Vec<i64>,
    pub disabled: bool,
    pub markdown_only: bool,
    pub prompt_only: bool,
    pub min_depth: Option<i64>,
    pub max_depth: Option<i64>,
    pub extra: Map<String, Value>,
}

impl RegexScript {
    pub fn to_value(&self) -> Value {
        let mut m = self.extra.clone();
        m.insert("id".into(), json!(self.id));
        m.insert("scriptName".into(), json!(self.script_name));
        m.insert("findRegex".into(), json!(self.find_regex));
        m.insert("replaceString".into(), json!(self.replace_string));
        m.insert("trimStrings".into(), json!(self.trim_strings));
        m.insert("placement".into(), json!(self.placement));
        m.insert("disabled".into(), json!(self.disabled));
        m.insert("markdownOnly".into(), json!(self.markdown_only));
        m.insert("promptOnly".into(), json!(self.prompt_only));
        if let Some(v) = self.min_depth {
            m.insert("minDepth".into(), json!(v));
        }
        if let Some(v) = self.max_depth {
            m.insert("maxDepth".into(), json!(v));
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    /// File stem under `presets/`; set on load/save, not stored in the JSON.
    pub id: String,
    pub name: String,
    pub prompts: Vec<PromptBlock>,
    pub prompt_order: Vec<OrderGroup>,
    // ---- format strings (ST defaults when the file leaves them out)
    pub wi_format: String,
    pub scenario_format: String,
    pub personality_format: String,
    pub new_chat_prompt: String,
    pub new_example_chat_prompt: String,
    pub continue_nudge_prompt: String,
    pub continue_postfix: String,
    pub send_if_empty: String,
    pub assistant_prefill: String,
    pub impersonation_prompt: String,
    // ---- behaviour switches
    /// 0 none, 1 `name` field, 2 `Name:` prefix (chat path only).
    pub names_behavior: i64,
    pub continue_prefill: bool,
    pub squash_system_messages: bool,
    pub show_thoughts: bool,
    pub stream_openai: bool,
    /// tarpi's own switch (not an ST field): applying this preset writes its
    /// sampler fields into the active connection (see `sampler_map`).
    pub apply_samplers: bool,
    pub regex_scripts: Vec<RegexScript>,
    /// Every other top-level field verbatim: the sampler fields
    /// (`temperature`, `top_k`, …), `extensions` extras, and fields from
    /// newer ST versions tarpi has never heard of.
    pub extra: Map<String, Value>,
    /// Non-`regex_scripts` fields of the `extensions` object.
    pub extensions_extra: Map<String, Value>,
}

impl Default for Preset {
    fn default() -> Self {
        Preset {
            id: String::new(),
            name: String::new(),
            prompts: Vec::new(),
            prompt_order: Vec::new(),
            wi_format: String::new(),
            scenario_format: String::new(),
            personality_format: String::new(),
            new_chat_prompt: DEFAULT_NEW_CHAT.to_string(),
            new_example_chat_prompt: DEFAULT_NEW_EXAMPLE.to_string(),
            continue_nudge_prompt: DEFAULT_CONTINUE_NUDGE.to_string(),
            continue_postfix: String::new(),
            send_if_empty: String::new(),
            assistant_prefill: String::new(),
            impersonation_prompt: String::new(),
            names_behavior: 0,
            continue_prefill: false,
            squash_system_messages: false,
            show_thoughts: true,
            stream_openai: false,
            apply_samplers: true,
            regex_scripts: Vec::new(),
            extra: Map::new(),
            extensions_extra: Map::new(),
        }
    }
}

const KNOWN_TOP: &[&str] = &[
    "prompts",
    "prompt_order",
    "extensions",
    "wi_format",
    "scenario_format",
    "personality_format",
    "new_chat_prompt",
    "new_example_chat_prompt",
    "continue_nudge_prompt",
    "continue_postfix",
    "send_if_empty",
    "assistant_prefill",
    "impersonation_prompt",
    "names_behavior",
    "continue_prefill",
    "squash_system_messages",
    "show_thoughts",
    "stream_openai",
    "tarpi_apply_samplers",
    "name",
];

const BLOCK_KNOWN: &[&str] = &[
    "identifier",
    "name",
    "role",
    "content",
    "marker",
    "system_prompt",
    "forbid_overrides",
    "injection_position",
    "injection_depth",
    "injection_order",
    "injection_trigger",
];

const SCRIPT_KNOWN: &[&str] = &[
    "id",
    "scriptName",
    "findRegex",
    "replaceString",
    "trimStrings",
    "placement",
    "disabled",
    "markdownOnly",
    "promptOnly",
    "minDepth",
    "maxDepth",
];

fn extras_of(v: &Value, known: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj {
            if !known.contains(&k.as_str()) {
                out.insert(k.clone(), val.clone());
            }
        }
    }
    out
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                Vec::new()
            } else {
                vec![s.clone()]
            }
        }
        _ => Vec::new(),
    }
}

fn parse_block(v: &Value) -> PromptBlock {
    let role = jstr(v, "role");
    PromptBlock {
        identifier: jstr(v, "identifier"),
        name: jstr(v, "name"),
        role: if role.trim().is_empty() {
            "system".to_string()
        } else {
            role
        },
        content: jstr(v, "content"),
        marker: jbool(v, "marker", false),
        injection_position: ji64(v, "injection_position", 0),
        injection_depth: ji64(v, "injection_depth", 4),
        injection_order: ji64(v, "injection_order", 100),
        injection_trigger: str_list(v.get("injection_trigger")),
        forbid_overrides: jbool(v, "forbid_overrides", false),
        system_prompt: jbool(v, "system_prompt", true),
        extra: extras_of(v, BLOCK_KNOWN),
    }
}

fn parse_script(v: &Value) -> RegexScript {
    let depth = |k: &str| -> Option<i64> {
        match v.get(k) {
            Some(Value::Number(n)) => n.as_i64(),
            _ => None,
        }
    };
    RegexScript {
        id: jstr(v, "id"),
        script_name: jstr(v, "scriptName"),
        find_regex: jstr(v, "findRegex"),
        replace_string: jstr(v, "replaceString"),
        trim_strings: str_list(v.get("trimStrings")),
        placement: v
            .get("placement")
            .and_then(|p| p.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .unwrap_or_default(),
        disabled: jbool(v, "disabled", false),
        markdown_only: jbool(v, "markdownOnly", false),
        prompt_only: jbool(v, "promptOnly", false),
        min_depth: depth("minDepth"),
        max_depth: depth("maxDepth"),
        extra: extras_of(v, SCRIPT_KNOWN),
    }
}

impl Preset {
    /// Parse a preset JSON value, generously: wrong-typed or missing fields
    /// take their defaults. `name` is tarpi's (the file has none of its own
    /// in ST exports, unless a `name` string is present and no name given).
    pub fn from_value(v: &Value, name: &str) -> Preset {
        let given = name.trim();
        let json_name = jstr(v, "name");
        let name = if !given.is_empty() {
            given.to_string()
        } else if !json_name.trim().is_empty() {
            json_name
        } else {
            "preset".to_string()
        };
        let prompts: Vec<PromptBlock> = v
            .get("prompts")
            .and_then(|p| p.as_array())
            .map(|a| a.iter().filter(|x| x.is_object()).map(parse_block).collect())
            .unwrap_or_default();
        let prompt_order: Vec<OrderGroup> = v
            .get("prompt_order")
            .and_then(|p| p.as_array())
            .map(|groups| {
                groups
                    .iter()
                    .filter(|g| g.is_object())
                    .map(|g| OrderGroup {
                        character_id: ji64(g, "character_id", 100001),
                        order: g
                            .get("order")
                            .and_then(|o| o.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter(|x| x.is_object())
                                    .map(|x| OrderEntry {
                                        identifier: jstr(x, "identifier"),
                                        enabled: jbool(x, "enabled", true),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ext = v.get("extensions").cloned().unwrap_or(Value::Null);
        let regex_scripts: Vec<RegexScript> = ext
            .get("regex_scripts")
            .and_then(|p| p.as_array())
            .map(|a| a.iter().filter(|x| x.is_object()).map(parse_script).collect())
            .unwrap_or_default();
        let mut extensions_extra = extras_of(&ext, &["regex_scripts"]);
        // `extensions` itself stays out of the top-level extras: its known
        // content is `regex_scripts`, the rest rides along here.
        let opt_str = |k: &str, default: &str| -> String {
            match v.get(k) {
                Some(Value::String(s)) => s.clone(),
                _ => default.to_string(),
            }
        };
        let mut extra = extras_of(v, KNOWN_TOP);
        extra.remove("extensions");
        Preset {
            id: String::new(),
            name,
            prompts,
            prompt_order,
            wi_format: opt_str("wi_format", ""),
            scenario_format: opt_str("scenario_format", ""),
            personality_format: opt_str("personality_format", ""),
            new_chat_prompt: opt_str("new_chat_prompt", DEFAULT_NEW_CHAT),
            new_example_chat_prompt: opt_str("new_example_chat_prompt", DEFAULT_NEW_EXAMPLE),
            continue_nudge_prompt: opt_str(
                "continue_nudge_prompt",
                DEFAULT_CONTINUE_NUDGE,
            ),
            continue_postfix: opt_str("continue_postfix", ""),
            send_if_empty: opt_str("send_if_empty", ""),
            assistant_prefill: opt_str("assistant_prefill", ""),
            impersonation_prompt: opt_str("impersonation_prompt", ""),
            names_behavior: ji64(v, "names_behavior", 0),
            continue_prefill: jbool(v, "continue_prefill", false),
            squash_system_messages: jbool(v, "squash_system_messages", false),
            show_thoughts: jbool(v, "show_thoughts", true),
            stream_openai: jbool(v, "stream_openai", false),
            apply_samplers: jbool(v, "tarpi_apply_samplers", true),
            regex_scripts,
            extra,
            extensions_extra: std::mem::take(&mut extensions_extra),
        }
    }

    /// The preset as JSON (ST shape plus tarpi's own fields).
    pub fn to_value(&self) -> Value {
        let mut m = self.extra.clone();
        m.insert("name".into(), json!(self.name));
        m.insert(
            "prompts".into(),
            Value::Array(self.prompts.iter().map(|b| b.to_value()).collect()),
        );
        m.insert(
            "prompt_order".into(),
            Value::Array(
                self.prompt_order
                    .iter()
                    .map(|g| {
                        json!({
                            "character_id": g.character_id,
                            "order": g.order.iter().map(|e| json!({
                                "identifier": e.identifier,
                                "enabled": e.enabled,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            ),
        );
        let mut ext = self.extensions_extra.clone();
        ext.insert(
            "regex_scripts".into(),
            Value::Array(self.regex_scripts.iter().map(|s| s.to_value()).collect()),
        );
        m.insert("extensions".into(), Value::Object(ext));
        let put = |m: &mut Map<String, Value>, k: &str, v: &str| {
            m.insert(k.into(), json!(v));
        };
        put(&mut m, "wi_format", &self.wi_format);
        put(&mut m, "scenario_format", &self.scenario_format);
        put(&mut m, "personality_format", &self.personality_format);
        put(&mut m, "new_chat_prompt", &self.new_chat_prompt);
        put(&mut m, "new_example_chat_prompt", &self.new_example_chat_prompt);
        put(&mut m, "continue_nudge_prompt", &self.continue_nudge_prompt);
        put(&mut m, "continue_postfix", &self.continue_postfix);
        put(&mut m, "send_if_empty", &self.send_if_empty);
        put(&mut m, "assistant_prefill", &self.assistant_prefill);
        put(&mut m, "impersonation_prompt", &self.impersonation_prompt);
        m.insert("names_behavior".into(), json!(self.names_behavior));
        m.insert("continue_prefill".into(), json!(self.continue_prefill));
        m.insert(
            "squash_system_messages".into(),
            json!(self.squash_system_messages),
        );
        m.insert("show_thoughts".into(), json!(self.show_thoughts));
        m.insert("stream_openai".into(), json!(self.stream_openai));
        m.insert("tarpi_apply_samplers".into(), json!(self.apply_samplers));
        Value::Object(m)
    }

    /// Canonical bytes for dedup comparisons.
    pub fn canonical(&self) -> String {
        serde_json::to_string(&self.to_value()).unwrap_or_default()
    }

    /// The order the builder uses: the global group (100001), else the
    /// default group (100000), else the first group in the file.
    pub fn chosen_order(&self) -> Option<&OrderGroup> {
        self.prompt_order
            .iter()
            .find(|g| g.character_id == 100001)
            .or_else(|| self.prompt_order.iter().find(|g| g.character_id == 100000))
            .or_else(|| self.prompt_order.first())
    }

    pub fn block(&self, identifier: &str) -> Option<&PromptBlock> {
        self.prompts.iter().find(|b| b.identifier == identifier)
    }

    /// `(block, enabled)` pairs in chosen-order sequence. Order entries with
    /// no matching prompt are skipped (lint reports them); prompts not in
    /// the order are inactive and do not appear.
    pub fn ordered_blocks(&self) -> Vec<(&PromptBlock, bool)> {
        let Some(group) = self.chosen_order() else {
            return self.prompts.iter().map(|b| (b, true)).collect();
        };
        let mut out = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for e in &group.order {
            // Duplicate order entries emit the block once (first wins);
            // `lint` reports the duplication.
            if !seen.insert(e.identifier.as_str()) {
                continue;
            }
            if let Some(b) = self.block(&e.identifier) {
                out.push((b, e.enabled));
            }
        }
        out
    }

    /// A sampler field's raw value (`temperature`, `top_k`, …) from the
    /// preserved top-level fields.
    pub fn field(&self, key: &str) -> Option<&Value> {
        self.extra.get(key)
    }

    pub fn field_f64(&self, key: &str) -> Option<f64> {
        self.extra.get(key).and_then(|v| v.as_f64())
    }

    pub fn field_bool(&self, key: &str) -> Option<bool> {
        self.extra.get(key).and_then(|v| v.as_bool())
    }

    pub fn field_str(&self, key: &str) -> Option<&str> {
        self.extra.get(key).and_then(|v| v.as_str())
    }

    /// The chosen order group, created from the prompts in file order when
    /// the preset carries none.
    fn ensure_group(&mut self) -> &mut OrderGroup {
        if self.prompt_order.is_empty() {
            let order = self
                .prompts
                .iter()
                .map(|b| OrderEntry {
                    identifier: b.identifier.clone(),
                    enabled: true,
                })
                .collect();
            self.prompt_order.push(OrderGroup {
                character_id: 100001,
                order,
            });
        }
        let idx = self
            .prompt_order
            .iter()
            .position(|g| g.character_id == 100001)
            .or_else(|| self.prompt_order.iter().position(|g| g.character_id == 100000))
            .unwrap_or(0);
        &mut self.prompt_order[idx]
    }

    /// Enable or disable a block in the chosen order (inserting the entry
    /// at the end when the order lacks it). Block contents are untouched.
    pub fn set_block_enabled(&mut self, identifier: &str, enabled: bool) {
        let group = self.ensure_group();
        match group.order.iter_mut().find(|e| e.identifier == identifier) {
            Some(e) => e.enabled = enabled,
            None => group.order.push(OrderEntry {
                identifier: identifier.to_string(),
                enabled,
            }),
        }
    }

    /// Move a block one step (`-1` up, `+1` down) in the chosen order.
    pub fn move_block(&mut self, identifier: &str, delta: i64) -> bool {
        let group = self.ensure_group();
        let Some(pos) = group.order.iter().position(|e| e.identifier == identifier) else {
            return false;
        };
        let next = pos as i64 + delta;
        if next < 0 || next as usize >= group.order.len() {
            return false;
        }
        group.order.swap(pos, next as usize);
        true
    }

    /// Add a plain system block at the end of the order; returns its new
    /// identifier.
    pub fn add_block(&mut self, name: &str, content: &str, role: &str) -> String {
        let mut identifier = format!("tarpi-{}", uuid::Uuid::new_v4());
        while self.block(&identifier).is_some() {
            identifier = format!("tarpi-{}", uuid::Uuid::new_v4());
        }
        self.prompts.push(PromptBlock {
            identifier: identifier.clone(),
            name: name.to_string(),
            role: if role.trim().is_empty() {
                "system".to_string()
            } else {
                role.to_string()
            },
            content: content.to_string(),
            ..PromptBlock::default()
        });
        self.ensure_group().order.push(OrderEntry {
            identifier: identifier.clone(),
            enabled: true,
        });
        identifier
    }

    /// Delete a block and its order entry. Markers (and `main`/`jailbreak`)
    /// cannot be deleted.
    pub fn delete_block(&mut self, identifier: &str) -> bool {
        let Some(pos) = self.prompts.iter().position(|b| b.identifier == identifier) else {
            return false;
        };
        if self.prompts[pos].marker || PromptBlock::is_marker_name(identifier) {
            return false;
        }
        self.prompts.remove(pos);
        for g in &mut self.prompt_order {
            g.order.retain(|e| e.identifier != identifier);
        }
        true
    }

    /// Evaluate every enabled block in order (no card needed — variable
    /// assignments are literals) and report the final variable values, the
    /// warnings met, and variables read before assignment. This is the one
    /// dry run behind the variables panel and the lint residue checks.
    pub fn dry_run_vars(&self) -> (Vec<(String, String)>, Vec<String>, Vec<String>) {
        let mut state = crate::prompt::MacroState::new();
        let ctx = crate::prompt::Ctx::default();
        for (block, enabled) in self.ordered_blocks() {
            if !enabled || !block.injection_trigger.is_empty() {
                continue;
            }
            let _ = crate::prompt::subst_s(&block.content, &ctx, &mut state);
        }
        let warnings = state.warnings.clone();
        let unassigned = state.unassigned_reads.clone();
        (state.values(), warnings, unassigned)
    }

    /// Flip a variable by rewriting its last assignment site in block
    /// order (block contents stay the single source of truth). When no
    /// site exists, append the assignment to the first assignments-only
    /// block, creating one at the front of the order when there is none.
    pub fn toggle_variable(&mut self, var: &str) -> bool {
        let (values, _, _) = self.dry_run_vars();
        let current = values
            .iter()
            .find(|(n, _)| n == var)
            .map(|(_, v)| crate::prompt::truthy_value(v))
            .unwrap_or(false);
        let flipped = if current { "0" } else { "1" };
        let token = format!("{{{{ .{var} = {flipped} }}}}");
        // Last assignment site in chosen-order sequence.
        let order_ids: Vec<String> = match self.chosen_order() {
            Some(g) => g
                .order
                .iter()
                .filter(|e| e.enabled)
                .map(|e| e.identifier.clone())
                .collect(),
            None => self.prompts.iter().map(|b| b.identifier.clone()).collect(),
        };
        let mut site: Option<(usize, usize, usize)> = None; // (prompt idx, lo, hi)
        for id in &order_ids {
            if let Some(idx) = self.prompts.iter().position(|b| &b.identifier == id) {
                if let Some((lo, hi, _)) = crate::prompt::find_assignment(&self.prompts[idx].content, var) {
                    site = Some((idx, lo, hi));
                }
            }
        }
        if let Some((idx, lo, hi)) = site {
            let content = &mut self.prompts[idx].content;
            content.replace_range(lo..hi, &token);
            return true;
        }
        // No site: append to the first assignments-only block in order.
        for id in &order_ids {
            if let Some(idx) = self.prompts.iter().position(|b| &b.identifier == id) {
                if crate::prompt::only_assignments(&self.prompts[idx].content) {
                    let content = &mut self.prompts[idx].content;
                    if !content.is_empty() && !content.ends_with('\n') {
                        content.push('\n');
                    }
                    content.push_str(&token);
                    return true;
                }
            }
        }
        // Create a Variables block at the front of the order.
        let identifier = self.add_block("Variables", &token, "system");
        let group = self.ensure_group();
        if let Some(pos) = group.order.iter().position(|e| e.identifier == identifier) {
            let entry = group.order.remove(pos);
            group.order.insert(0, entry);
        }
        true
    }
}

// ----------------------------------------------------------------------- lint

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintLevel {
    Error,
    Warn,
    Note,
}

impl LintLevel {
    pub fn word(&self) -> &'static str {
        match self {
            LintLevel::Error => "error",
            LintLevel::Warn => "warn",
            LintLevel::Note => "note",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lint {
    pub level: LintLevel,
    pub msg: String,
}

fn mk_lint(level: LintLevel, msg: impl Into<String>) -> Lint {
    Lint {
        level,
        msg: msg.into(),
    }
}

/// What is wrong or notable about a preset, cheapest checks first. Pure and
/// deterministic: the same preset gives the same list (import, activation
/// and the `/preset` window all read it).
pub fn lint(p: &Preset) -> Vec<Lint> {
    let mut out = Vec::new();
    if p.prompts.is_empty() {
        out.push(mk_lint(
            LintLevel::Error,
            "no prompt blocks: only the chat history will be sent (the character card, persona and scenario are dropped)",
        ));
    }
    if p.prompts.len() > MAX_BLOCKS {
        out.push(mk_lint(
            LintLevel::Error,
            format!("{} prompt blocks (max {})", p.prompts.len(), MAX_BLOCKS),
        ));
    }
    if p.regex_scripts.len() > MAX_SCRIPTS {
        out.push(mk_lint(
            LintLevel::Warn,
            format!(
                "{} regex scripts (only the first {} will run)",
                p.regex_scripts.len(),
                MAX_SCRIPTS
            ),
        ));
    }
    // Duplicate identifiers make order entries ambiguous.
    let mut seen: HashSet<&str> = HashSet::new();
    let mut dupes: Vec<String> = Vec::new();
    for b in &p.prompts {
        if !b.identifier.is_empty() && !seen.insert(b.identifier.as_str()) {
            if !dupes.contains(&b.identifier) {
                dupes.push(b.identifier.clone());
            }
        }
    }
    for d in &dupes {
        out.push(mk_lint(
            LintLevel::Error,
            format!("duplicate prompt identifier '{d}' (the first one wins)"),
        ));
    }
    // Roles the builder understands.
    for b in &p.prompts {
        if !b.role.is_empty() && !matches!(b.role.as_str(), "system" | "user" | "assistant") {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("block '{}' has unknown role '{}' (expected system/user/assistant)", b.name, b.role),
            ));
        }
    }
    // Order vs prompts.
    if let Some(group) = p.chosen_order() {
        // Duplicate order entries (the builder emits the first only).
        let mut order_seen: HashSet<&str> = HashSet::new();
        let mut order_dupes: Vec<String> = Vec::new();
        for e in &group.order {
            if !order_seen.insert(e.identifier.as_str()) && !order_dupes.contains(&e.identifier) {
                order_dupes.push(e.identifier.clone());
            }
        }
        for d in &order_dupes {
            out.push(mk_lint(
                LintLevel::Error,
                format!("prompt order lists '{d}' more than once (only the first is used)"),
            ));
        }
        let known: HashSet<&str> = p.prompts.iter().map(|b| b.identifier.as_str()).collect();
        let mut missing: Vec<String> = Vec::new();
        for e in &group.order {
            if !known.contains(e.identifier.as_str()) && !missing.contains(&e.identifier) {
                missing.push(e.identifier.clone());
            }
        }
        for m in &missing {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("order entry '{m}' has no prompt block"),
            ));
        }
        let in_order: HashSet<&str> = group.order.iter().map(|e| e.identifier.as_str()).collect();
        let orphans: Vec<&str> = p
            .prompts
            .iter()
            .map(|b| b.name.as_str())
            .zip(p.prompts.iter().map(|b| b.identifier.as_str()))
            .filter(|(_, id)| !in_order.contains(id))
            .map(|(n, _)| n)
            .collect();
        if !orphans.is_empty() {
            let shown: Vec<&str> = orphans.iter().take(4).copied().collect();
            out.push(mk_lint(
                LintLevel::Note,
                format!(
                    "{} prompt block(s) are not in the order and stay inactive: {}",
                    orphans.len(),
                    shown.join(", ")
                ),
            ));
        }
        // ST treats the order as authoritative; a contradicting per-prompt
        // `enabled` (Voyage ships all its blocks `enabled: false` there) is
        // worth one note so nobody "fixes" it.
        let order_on: HashSet<&str> = group
            .order
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.identifier.as_str())
            .collect();
        let mut contradict = 0usize;
        for b in &p.prompts {
            let prompt_enabled = b
                .extra
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if prompt_enabled != order_on.contains(b.identifier.as_str())
                && in_order.contains(b.identifier.as_str())
            {
                contradict += 1;
            }
        }
        if contradict > 0 {
            out.push(mk_lint(
                LintLevel::Note,
                format!(
                    "{contradict} block(s) carry an `enabled` flag that disagrees with the order (the order wins)"
                ),
            ));
        }
    } else if !p.prompts.is_empty() {
        out.push(mk_lint(
            LintLevel::Note,
            "no prompt_order in the file: blocks run in file order",
        ));
    }
    // Markers with content are ignored by ST semantics.
    for b in &p.prompts {
        if b.marker && !b.content.trim().is_empty() {
            out.push(mk_lint(
                LintLevel::Note,
                format!("marker '{}' carries text (ignored)", b.identifier),
            ));
        }
    }
    // Deferred ST features present in the file.
    fn flag(p: &Preset, out: &mut Vec<Lint>, key: &str, what: &str) {
        if p.field_bool(key).unwrap_or(false) {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("{what} ({key}) is not supported yet and will be ignored"),
            ));
        }
    }
    flag(p, &mut out, "media_inlining", "media inlining");
    flag(p, &mut out, "function_calling", "function calling");
    flag(p, &mut out, "enable_web_search", "web search");
    flag(p, &mut out, "request_images", "image requests");
    if let Some(bias) = p.field("bias_preset_selected") {
        let named = bias.as_str().unwrap_or("").trim();
        if !named.is_empty() && named != "Default (none)" {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("logit bias preset '{named}' cannot be applied (no definitions in the file)"),
            ));
        }
    }
    if !p.field_str("new_group_chat_prompt").unwrap_or("").trim().is_empty()
        || !jstr(&Value::Object(p.extra.clone()), "group_nudge_prompt").trim().is_empty()
    {
        out.push(mk_lint(
            LintLevel::Warn,
            "group-chat prompts are present; group chats are not supported yet",
        ));
    }
    out
}

/// The full lint: [`lint`] plus what only a dry run or a specific backend
/// kind can tell (sampler fields that would clamp/drop on that kind,
/// macro warnings, blocks left with `{{…}}` residue, unread variables).
/// `provider` may be `None` (sampler notes omitted). Pure and local — no
/// tokenize requests, no network.
pub fn lint_full(p: &Preset, provider: Option<&dyn crate::conn::Provider>) -> Vec<Lint> {
    let mut out = lint(p);
    if let Some(provider) = provider {
        let m = sampler_map(p, provider);
        for c in &m.clamped {
            out.push(mk_lint(LintLevel::Warn, format!("on {}: {c}", provider.label())));
        }
        for d in &m.dropped {
            out.push(mk_lint(LintLevel::Warn, format!("on {}: {d}", provider.label())));
        }
    }
    let (_values, warnings, unassigned) = p.dry_run_vars();
    for w in &warnings {
        out.push(mk_lint(LintLevel::Warn, format!("dry run: {w}")));
    }
    if !unassigned.is_empty() {
        out.push(mk_lint(
            LintLevel::Note,
            format!(
                "variables read before assignment: {}",
                unassigned.join(", ")
            ),
        ));
    }
    // Residue: evaluate each enabled block; leftover `{{` means a macro
    // tarpi does not know would reach the model literally.
    let ctx = crate::prompt::Ctx::default();
    let mut state = crate::prompt::MacroState::new();
    let mut residue: Vec<String> = Vec::new();
    for (block, enabled) in p.ordered_blocks() {
        if !enabled {
            continue;
        }
        let text = crate::prompt::subst_s(&block.content, &ctx, &mut state);
        if text.contains("{{") && residue.len() < 5 {
            residue.push(if block.name.is_empty() {
                block.identifier.clone()
            } else {
                block.name.clone()
            });
        }
    }
    if !residue.is_empty() {
        out.push(mk_lint(
            LintLevel::Warn,
            format!(
                "blocks still contain {{{{…}}}} after evaluation (unknown macros): {}",
                residue.join(", ")
            ),
        ));
    }
    // Regex scripts that do not compile (by name, capped by the engine).
    let engine = crate::regexscript::RegexEngine::from_scripts(&p.regex_scripts);
    for e in &engine.errors {
        out.push(mk_lint(LintLevel::Warn, e.clone()));
    }
    let triggered: Vec<&str> = p
        .prompts
        .iter()
        .filter(|b| !b.injection_trigger.is_empty())
        .map(|b| b.name.as_str())
        .collect();
    if !triggered.is_empty() {
        out.push(mk_lint(
            LintLevel::Note,
            format!(
                "{} block(s) carry injection triggers (not supported yet, skipped): {}",
                triggered.len(),
                triggered.iter().take(4).copied().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    out
}

pub fn lint_errors(lints: &[Lint]) -> usize {
    lints.iter().filter(|l| l.level == LintLevel::Error).count()
}

// -------------------------------------------------------------------- storage

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(48).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "preset".to_string()
    } else {
        out
    }
}

fn file_in(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn default_dir() -> Result<PathBuf> {
    config::presets_dir().ok_or_else(|| anyhow!("no config directory on this system"))
}

/// An id no saved preset has (or `base` itself when free). The built-in
/// `none` id is reserved and never handed out to a file preset.
fn unique_id(list: &[Preset], base: &str) -> String {
    if base != NONE_ID && !list.iter().any(|p| p.id == base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !list.iter().any(|p| p.id == *id))
        .unwrap()
}

/// Every saved preset in `dir`, sorted by name. A file that cannot be read
/// or parsed is skipped (its neighbors are unaffected).
pub fn list_in(dir: &Path) -> Vec<Preset> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().map(|x| x != "json").unwrap_or(true) {
            continue;
        }
        if std::fs::metadata(&path).map(|m| m.len() > MAX_PRESET_BYTES).unwrap_or(false) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        // `none.json` is the built-in default preset's backing store,
        // not a file preset in the list.
        if stem == NONE_ID {
            continue;
        }
        let mut p = Preset::from_value(&v, "");
        p.id = stem;
        out.push(p);
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// A preset id that is safe to turn into a file name: no path
/// separators or traversal, whatever the active file (hand-edited)
/// contains.
fn valid_preset_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
}

/// Metadata fingerprint of a preset's file as it is now: `(size,
/// mtime-nanos)` from one `stat`, never a read (`None`: file gone).
/// Change detection only — callers reload on mismatch, they never
/// trust the fingerprint as content identity.
pub fn disk_fingerprint_in(dir: &Path, id: &str) -> Option<(u64, u128)> {
    if !valid_preset_id(id) {
        return None;
    }
    let md = std::fs::metadata(file_in(dir, id)).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// `disk_fingerprint_in` in the configured presets folder.
pub fn disk_fingerprint(id: &str) -> Option<(u64, u128)> {
    disk_fingerprint_in(&default_dir().ok()?, id)
}

pub fn load_in(dir: &Path, id: &str) -> Option<Preset> {
    if id == NONE_ID {
        return Some(none_preset_in(dir));
    }
    if !valid_preset_id(id) {
        return None;
    }
    let path = file_in(dir, id);
    if std::fs::metadata(&path).map(|m| m.len() > MAX_PRESET_BYTES).unwrap_or(false) {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let mut p = Preset::from_value(&v, "");
    p.id = id.to_string();
    Some(p)
}

/// Delete a preset file from `dir` (test-only helper; production
/// deletion goes through the writer actor in `remove_async`).
#[cfg(test)]
pub fn remove_in(dir: &Path, id: &str) -> Result<()> {
    if id == NONE_ID {
        bail!("the built-in none preset cannot be deleted");
    }
    let path = file_in(dir, id);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
    }
}

/// Write a preset to its file in `dir` (creating the folder if needed),
/// assigning it an id when it has none.
pub fn save_in(dir: &Path, p: &mut Preset) -> Result<()> {
    if p.id.trim().is_empty() {
        p.id = unique_id(&list_in(dir), &slug(&p.name));
    }
    let path = file_in(dir, &p.id);
    let mut text =
        serde_json::to_string_pretty(&p.to_value()).context("writing the preset")?;
    text.push('\n');
    crate::mirror::write_atomic(&path, text.as_bytes(), None)
        .with_context(|| format!("writing {}", path.display()))
}


// ---- the configured folder (`~/.config/tarpi/presets/`)

pub fn list() -> Vec<Preset> {
    match config::presets_dir() {
        Some(d) => list_in(&d),
        None => Vec::new(),
    }
}

/// Fingerprint of a presets directory: every `.json` file's name, size
/// and modification time (nanoseconds). Metadata only — checking it
/// never reads a file body.
fn dir_fingerprint(dir: &Path) -> Option<Vec<(String, u64, u128)>> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut out: Vec<(String, u64, u128)> = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().map(|x| x != "json").unwrap_or(true) {
            continue;
        }
        let Ok(md) = std::fs::metadata(&path) else {
            continue;
        };
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.push((
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            md.len(),
            mtime,
        ));
    }
    out.sort();
    Some(out)
}

static LIST_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(String, Vec<(String, u64, u128)>, std::sync::Arc<Vec<Preset>>)>>,
> = std::sync::OnceLock::new();

/// [`list`] with a cache: opening `/preset` repeatedly does not re-read
/// and re-parse every preset file (up to 4 MiB each) when nothing on
/// disk changed. The fingerprint is metadata-only; a changed, added or
/// removed file (hand edit, another terminal, a save through tarpi)
/// misses the cache and reloads. The load itself is the caller's job to
/// keep off the UI thread (the picker runs it on a blocking lane).
pub fn list_cached() -> std::sync::Arc<Vec<Preset>> {
    let Some(dir) = config::presets_dir() else {
        return std::sync::Arc::new(Vec::new());
    };
    let key = dir.display().to_string();
    let cache = LIST_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((k, fp, presets)) = guard.as_ref() {
            if *k == key && dir_fingerprint(&dir).as_ref() == Some(fp) {
                return presets.clone();
            }
        }
    }
    let before = dir_fingerprint(&dir);
    let presets = std::sync::Arc::new(list_in(&dir));
    // Only cache when the directory was stable across the load.
    if dir_fingerprint(&dir) == before {
        if let Some(fp) = before {
            if let Ok(mut guard) = cache.lock() {
                *guard = Some((key, fp, presets.clone()));
            }
        }
    }
    presets
}

pub fn load(id: &str) -> Option<Preset> {
    config::presets_dir().and_then(|d| load_in(&d, id))
}


/// Async facade over `save`, through the preset file's writer actor.
/// Byte-identical output to `save_in` (same pretty JSON + trailing newline).
pub async fn save_async(services: &crate::services::Services, p: &Preset) -> Result<()> {
    let dir = default_dir()?;
    let mut p = p.clone();
    // Id assignment scans the folder: keep that (and the serialize)
    // off the caller's task.
    let (path, text) = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || -> Result<(PathBuf, String)> {
            if p.id.trim().is_empty() {
                p.id = unique_id(&list_in(&dir), &slug(&p.name));
            }
            let path = file_in(&dir, &p.id);
            let mut text =
                serde_json::to_string_pretty(&p.to_value()).context("writing the preset")?;
            text.push('\n');
            Ok((path, text))
        })
        .await
        .map_err(|e| anyhow!(e))??
    };
    let writer = services.writer_for(&path);
    let rev = writer.publish_bytes_auto(text.into_bytes());
    crate::services::flush_outcome(
        writer.flush(rev, std::time::Duration::from_secs(2)).await,
    )
}

/// Async facade over `remove`, through the preset file's writer actor.
pub async fn remove_async(services: &crate::services::Services, id: &str) -> Result<()> {
    if id == NONE_ID {
        bail!("the built-in none preset cannot be deleted");
    }
    let path = file_in(&default_dir()?, id);
    services
        .writer_for(&path)
        .delete()
        .await
        .map_err(|e| anyhow!(e))
}




/// The id in `dir/active`, if one is chosen.
pub fn active_id_in(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("active")).ok()?;
    let id = text.trim().to_string();
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// The preset in use in `dir` (loaded fresh), if its file is still there.
pub fn current_in(dir: &Path) -> Option<Preset> {
    active_id_in(dir).and_then(|id| load_in(dir, &id))
}

pub fn set_active_in(dir: &Path, id: Option<&str>) -> Result<()> {
    let path = dir.join("active");
    match id {
        Some(id) => {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating {}", dir.display()))?;
            crate::mirror::write_atomic(&path, format!("{id}\n").as_bytes(), None)
                .with_context(|| format!("writing {}", path.display()))
        }
        None => match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
        },
    }
}

/// The id in `presets/active`, if one is chosen.
pub fn active_id() -> Option<String> {
    config::presets_dir().and_then(|d| active_id_in(&d))
}

/// The preset in use (loaded fresh), if its file is still there.
pub fn current() -> Option<Preset> {
    config::presets_dir().and_then(|d| current_in(&d))
}

pub fn activate(id: &str) -> Result<Preset> {
    let dir = default_dir()?;
    let p = load_in(&dir, id).ok_or_else(|| anyhow!("no preset '{id}'"))?;
    set_active_in(&dir, Some(id))?;
    Ok(p)
}

// --------------------------------------------------------------------- import

/// Parse preset JSON text under `name` (the id is assigned on save).
pub fn parse_text(text: &str, name: &str) -> Result<Preset> {
    let v: Value =
        serde_json::from_str(text).context("the preset file is not valid JSON")?;
    Ok(Preset::from_value(&v, name))
}

/// Add a preset made elsewhere to `dir`. An identical one (same canonical
/// content) is skipped; with `overwrite`, a saved preset of the same name
/// is replaced instead of getting a second file.
pub fn import_in(dir: &Path, mut p: Preset, overwrite: bool) -> Result<Imported> {
    if p.prompts.len() > MAX_BLOCKS {
        bail!(
            "{} prompt blocks (max {})",
            p.prompts.len(),
            MAX_BLOCKS
        );
    }
    let all = list_in(dir);
    let canonical = p.canonical();
    if let Some(same) = all.iter().find(|o| o.canonical() == canonical) {
        return Ok(Imported::Skipped(same.id.clone()));
    }
    if overwrite {
        if let Some(old) = all
            .iter()
            .find(|o| o.name.trim().eq_ignore_ascii_case(p.name.trim()))
        {
            p.id = old.id.clone();
            save_in(dir, &mut p)?;
            return Ok(Imported::Updated(p.id.clone()));
        }
    }
    p.id = unique_id(&all, &slug(&p.name));
    save_in(dir, &mut p)?;
    Ok(Imported::Added(p.id.clone()))
}

/// Add a preset made elsewhere to the configured presets folder.
pub fn import(p: Preset, overwrite: bool) -> Result<Imported> {
    import_in(&default_dir()?, p, overwrite)
}

/// Import a preset file from disk into `dir` (size-capped). The name comes
/// from `name` when given, else the JSON's own `name`, else the file stem.
/// A leading `~` component is the home folder (a quoted `"~/x.json"` from
/// a shell arrives literal; the chat box expands quotes/escapes earlier
/// via `import::expand_path`).
fn expand_tilde(p: &Path) -> PathBuf {
    let mut comps = p.components();
    if let Some(first) = comps.next() {
        if first.as_os_str() == "~" {
            if let Some(home) = dirs::home_dir() {
                let mut out = home;
                out.extend(comps);
                return out;
            }
        }
    }
    p.to_path_buf()
}

pub fn import_file_in(dir: &Path, path: &Path, name: Option<&str>, overwrite: bool) -> Result<Imported> {
    let path_buf = expand_tilde(path);
    let path: &Path = &path_buf;
    let meta = std::fs::metadata(path)
        .with_context(|| format!("reading {}", path.display()))?;
    if meta.len() > MAX_PRESET_BYTES {
        bail!(
            "{} is {} bytes (max {}); refusing to read it as a preset",
            path.display(),
            meta.len(),
            MAX_PRESET_BYTES
        );
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("preset")
        .to_string();
    let given = name.map(|n| n.trim()).filter(|n| !n.is_empty());
    let mut p = parse_text(&text, given.unwrap_or(""))?;
    if given.is_none() && p.name == "preset" {
        p.name = stem;
    }
    if p.prompts.len() > MAX_BLOCKS {
        bail!(
            "{} prompt blocks (max {})",
            p.prompts.len(),
            MAX_BLOCKS
        );
    }
    import_in(dir, p, overwrite)
}

/// Import a preset file into the configured presets folder.
pub fn import_file(path: &Path, name: Option<&str>, overwrite: bool) -> Result<Imported> {
    import_file_in(&default_dir()?, path, name, overwrite)
}

// ------------------------------------------------------------------- samplers

/// What applying a preset's sampler fields to one connection kind came to:
/// the snapped `(param key, value)` pairs to set, extra request fields to
/// merge into the connection's `extra_body`-style JSON, and human notes
/// for everything that was clamped or dropped.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SamplerMap {
    pub sets: Vec<(String, Value)>,
    pub extra_fields: Vec<(String, Value)>,
    pub clamped: Vec<String>,
    pub dropped: Vec<String>,
}

impl SamplerMap {
    /// One-line summary for a status line.
    pub fn summary(&self) -> String {
        let mut s = format!("{} sampler setting{} applied", self.sets.len(), if self.sets.len() == 1 { "" } else { "s" });
        if !self.extra_fields.is_empty() {
            s.push_str(&format!(", {} extra field{} merged", self.extra_fields.len(), if self.extra_fields.len() == 1 { "" } else { "s" }));
        }
        if !self.clamped.is_empty() {
            s.push_str(&format!(", {} clamped", self.clamped.len()));
        }
        if !self.dropped.is_empty() {
            s.push_str(&format!(", {} dropped", self.dropped.len()));
        }
        s
    }
}

/// Map a preset's ST sampler fields onto one provider kind's parameter
/// names, snapping every value through its `ParamDef`. Pure: the caller
/// decides whether to apply the result.
pub fn sampler_map(p: &Preset, provider: &dyn crate::conn::Provider) -> SamplerMap {
    let defs = provider.params();
    let def = |key: &str| defs.iter().find(|d| d.key == key);
    let mut out = SamplerMap::default();

    let put_num = |out: &mut SamplerMap, st_key: &str, target_keys: &[&str]| {
        let Some(raw) = p.field_f64(st_key) else { return };
        let Some((key, d)) = target_keys
            .iter()
            .filter_map(|k| def(k).map(|d| (*k, d)))
            .next()
        else {
            out.dropped
                .push(format!("{st_key} (no such setting on {})", provider.label()));
            return;
        };
        let snapped = d.snap(raw);
        if snapped.as_f64().map(|s| (s - raw).abs() > 1e-9).unwrap_or(false) {
            out.clamped
                .push(format!("{key} {raw} -> {}", snapped));
        }
        out.sets.push((key.to_string(), snapped));
    };

    put_num(&mut out, "temperature", &["temperature"]);
    put_num(&mut out, "top_p", &["top_p"]);
    put_num(&mut out, "top_k", &["top_k"]);
    put_num(&mut out, "min_p", &["min_p"]);
    put_num(&mut out, "typical_p", &["typical_p"]);
    put_num(&mut out, "top_a", &["top_a"]);
    put_num(
        &mut out,
        "repetition_penalty",
        &["repetition_penalty", "repeat_penalty"],
    );
    put_num(&mut out, "frequency_penalty", &["frequency_penalty"]);
    put_num(&mut out, "presence_penalty", &["presence_penalty"]);
    put_num(&mut out, "seed", &["seed"]);
    put_num(&mut out, "openai_max_context", &["max_context"]);
    put_num(
        &mut out,
        "openai_max_tokens",
        &["max_tokens", "n_predict", "num_predict"],
    );
    if let Some(stream) = p.field_bool("stream_openai") {
        if def("stream").is_some() {
            out.sets.push(("stream".into(), json!(stream)));
        }
    }
    // Reasoning controls: `reasoning_effort` sets the kind's own setting
    // where it has one (Chat completions, OpenRouter); otherwise both
    // ride along as extra request fields where the kind has an extras
    // bucket. `auto` is omission, exactly as in ST.
    for key in ["reasoning_effort", "verbosity"] {
        if let Some(v) = p.field_str(key) {
            let v = v.trim();
            if !v.is_empty() && !v.eq_ignore_ascii_case("auto") {
                if key == "reasoning_effort" && def("reasoning_effort").is_some() {
                    out.sets.push((key.to_string(), json!(v)));
                } else if def("extra_body").is_some() {
                    out.extra_fields.push((key.to_string(), json!(v)));
                } else {
                    out.dropped.push(format!("{key} (no extra-fields setting on {})", provider.label()));
                }
            }
        }
    }
    if let Some(bias) = p.field("logit_bias") {
        if bias.is_object() && def("extra_body").is_some() {
            out.extra_fields.push(("logit_bias".to_string(), bias.clone()));
        } else if bias.is_object() {
            out.dropped.push(format!("logit_bias (no extra-fields setting on {})", provider.label()));
        }
    }
    if p.field("n").is_some_and(|v| v.as_f64().map(|n| n != 1.0).unwrap_or(false)) {
        out.dropped.push("n (use swipes for another reply)".to_string());
    }
    if let Some(bias) = p.field_str("bias_preset_selected") {
        let named = bias.trim();
        if !named.is_empty() && named != "Default (none)" {
            out.dropped.push(format!("logit bias preset '{named}' (no definitions in the file)"));
        }
    }
    out
}

/// Write this preset's sampler fields into `conn` (snapped, per
/// `sampler_map`), merge extra request fields into its extras bucket, and
/// stamp the connection with this preset's name. Returns the report.
/// Applying twice is a no-op the second time (same snapped values).
pub fn apply_to_connection(p: &Preset, conn: &mut crate::conn::Connection) -> SamplerMap {
    let Some(provider) = conn.provider() else {
        return SamplerMap::default();
    };
    let mut map = sampler_map(p, provider);
    for (key, value) in &map.sets {
        conn.set(key, value.clone());
    }
    if !map.extra_fields.is_empty() {
        // Merge into the kind's JSON extras bucket (`extra_body`, or
        // Ollama's `extra_options`+`extra_body` — `extra_body` is the
        // documented bucket; Ollama's body merge lets it through).
        let bucket = if provider.params().iter().any(|d| d.key == "extra_body") {
            "extra_body"
        } else {
            ""
        };
        if bucket.is_empty() {
            for (k, _) in &map.extra_fields {
                map.dropped.push(format!("{k} (nowhere to put it on {})", provider.label()));
            }
            map.extra_fields.clear();
        } else {
            let defs = provider.params();
            let def = defs.iter().find(|d| d.key == bucket).unwrap();
            let existing = crate::conn::text_of(&crate::conn::value_of(&conn.params, def));
            let mut obj = match serde_json::from_str::<Value>(existing.trim()) {
                Ok(Value::Object(o)) => o,
                _ => {
                    if !existing.trim().is_empty() {
                        map.clamped.push(format!("{bucket} replaced (it was not a JSON object)"));
                    }
                    Map::new()
                }
            };
            for (k, v) in &map.extra_fields {
                obj.insert(k.clone(), v.clone());
            }
            conn.set(bucket, json!(Value::Object(obj).to_string()));
        }
    }
    conn.preset_stamp = p.name.clone();
    map
}

/// Sampler keys a preset application can set on some provider kind
/// (fallback when the previously-applied preset file is gone).
const KNOWN_SAMPLER_KEYS: &[&str] = &[
    "temperature",
    "top_p",
    "top_k",
    "min_p",
    "typical_p",
    "top_a",
    "repetition_penalty",
    "repeat_penalty",
    "frequency_penalty",
    "presence_penalty",
    "seed",
    "max_context",
    "max_tokens",
    "reasoning_effort",
];

/// Remove the sampler keys a previous preset stamped onto `conn`
/// (item 2: switching presets must not leave the old preset's samplers
/// behind under the new preset's stamp). Keys come from the stamped
/// preset's own sampler map when its file is still there, else from
/// the known candidate list. Clears the stamp.
///
/// Cleared keys fall back to the provider defaults — the values the
/// user had *before* the old preset was applied were overwritten at
/// apply time and are not restored (the activation status says so).
/// The fallback list may also clear a candidate key the old preset
/// never set; that is safe while the stamp is present, because a
/// present stamp means those keys are preset-owned (a manual `/api`
/// edit clears the stamp and takes ownership back).
pub fn clear_preset_samplers(conn: &mut crate::conn::Connection, old_name: &str) {
    if old_name.trim().is_empty() {
        return;
    }
    let Some(provider) = conn.provider() else {
        conn.preset_stamp.clear();
        return;
    };
    let old = list().into_iter().find(|p| p.name == old_name);
    let (keys, extra_keys): (Vec<String>, Vec<String>) = match &old {
        Some(p) => {
            let m = sampler_map(p, provider);
            (
                m.sets.iter().map(|(k, _)| k.clone()).collect(),
                m.extra_fields.iter().map(|(k, _)| k.clone()).collect(),
            )
        }
        None => (KNOWN_SAMPLER_KEYS.iter().map(|s| s.to_string()).collect(), Vec::new()),
    };
    for k in &keys {
        conn.params.remove(k);
    }
    if !extra_keys.is_empty() {
        if provider.params().iter().any(|d| d.key == "extra_body") {
            let defs = provider.params();
            let def = defs.iter().find(|d| d.key == "extra_body").unwrap();
            let existing = crate::conn::text_of(&crate::conn::value_of(&conn.params, def));
            if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(existing.trim()) {
                for k in &extra_keys {
                    obj.remove(k);
                }
                if obj.is_empty() {
                    conn.params.remove("extra_body");
                } else {
                    conn.set("extra_body", json!(Value::Object(obj).to_string()));
                }
            }
        }
    }
    conn.preset_stamp.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voyage_like() -> Value {
        json!({
            "temperature": 1,
            "top_p": 0.95,
            "top_k": 64,
            "top_a": 0,
            "min_p": 0,
            "repetition_penalty": 1,
            "openai_max_context": 131072,
            "openai_max_tokens": 16384,
            "seed": -1,
            "wi_format": "<lorebook>\n{0}\n</lorebook>",
            "scenario_format": "<scenario>\n{{scenario}}\n</scenario>",
            "personality_format": "<personality>\n{{personality}}\n</personality>",
            "names_behavior": 0,
            "media_inlining": true,
            "bias_preset_selected": "Default (none)",
            "prompts": [
                {"identifier":"main","name":"Main Prompt","role":"system","content":"","system_prompt":true,"marker":true},
                {"identifier":"rule-a","name":"Rule A","role":"system","content":"Be kind.","system_prompt":false,"enabled":false,"injection_position":0,"injection_depth":4,"injection_order":100,"injection_trigger":[],"forbid_overrides":false,"marker":false},
                {"identifier":"rule-b","name":"Rule B","role":"system","content":"Be brave.","system_prompt":false,"enabled":false,"marker":false},
                {"identifier":"orphan","name":"Orphan","role":"system","content":"Unused.","system_prompt":false,"marker":false}
            ],
            "prompt_order": [
                {"character_id":100000,"order":[{"identifier":"main","enabled":true}]},
                {"character_id":100001,"order":[
                    {"identifier":"rule-a","enabled":true},
                    {"identifier":"rule-b","enabled":false},
                    {"identifier":"main","enabled":true},
                    {"identifier":"ghost","enabled":true}
                ]}
            ],
            "extensions": {"regex_scripts":[
                {"id":"x1","scriptName":"Voyage - Header","findRegex":"/(?:)\\*\\*scene\\*\\*:/","replaceString":"<details>$1</details>","trimStrings":[],"placement":[2],"disabled":false,"markdownOnly":true,"promptOnly":false,"runOnEdit":true,"substituteRegex":0,"minDepth":null,"maxDepth":null}
            ]}
        })
    }

    #[test]
    fn parses_voyage_shape_and_prefers_the_global_order() {
        let p = Preset::from_value(&voyage_like(), "Voyage");
        assert_eq!(p.name, "Voyage");
        assert_eq!(p.prompts.len(), 4);
        // 100001 wins over 100000; prompts[].enabled=false does not disable.
        let blocks = p.ordered_blocks();
        let names: Vec<&str> = blocks.iter().map(|(b, _)| b.identifier.as_str()).collect();
        assert_eq!(names, ["rule-a", "rule-b", "main"]);
        assert_eq!(blocks[0].1, true);
        assert_eq!(blocks[1].1, false);
        assert_eq!(p.field_f64("temperature"), Some(1.0));
        assert_eq!(p.field_f64("top_k"), Some(64.0));
        assert_eq!(p.regex_scripts.len(), 1);
        assert_eq!(p.regex_scripts[0].script_name, "Voyage - Header");
        assert_eq!(p.regex_scripts[0].placement, vec![2]);
        assert!(p.regex_scripts[0].markdown_only);
    }

    #[test]
    fn round_trips_unknown_fields_and_is_stable() {
        let p = Preset::from_value(&voyage_like(), "Voyage");
        let once = p.to_value();
        let q = Preset::from_value(&once, "");
        assert_eq!(q.name, "Voyage");
        assert_eq!(q.prompts, p.prompts);
        assert_eq!(q.prompt_order, p.prompt_order);
        assert_eq!(q.regex_scripts, p.regex_scripts);
        assert_eq!(q.extra.get("openai_max_tokens"), Some(&json!(16384)));
        assert_eq!(q.extra.get("seed"), Some(&json!(-1)));
        // Newer ST fields survive untouched.
        let v = once.get("prompts").unwrap()[1]
            .get("some_future_field")
            .cloned();
        assert_eq!(v, None); // the fixture has none; see the case below
        let mut src = voyage_like();
        src.as_object_mut().unwrap().insert("future_top".into(), json!({"x": 1}));
        src["prompts"][1]
            .as_object_mut()
            .unwrap()
            .insert("future_block".into(), json!(true));
        let p2 = Preset::from_value(&src, "V");
        let back = p2.to_value();
        assert_eq!(back["future_top"], json!({"x": 1}));
        assert_eq!(back["prompts"][1]["future_block"], json!(true));
        // Second save is byte-identical to the first.
        let q2 = Preset::from_value(&back, "");
        assert_eq!(
            serde_json::to_string(&q2.to_value()).unwrap(),
            serde_json::to_string(&back).unwrap()
        );
    }

    #[test]
    fn starter_and_none_presets_carry_the_card_markers() {
        // Item 1: a preset created in the UI must not drop the card.
        let st = Preset::starter();
        let ids: Vec<&str> = st.prompts.iter().map(|b| b.identifier.as_str()).collect();
        for want in ["main", "charDescription", "charPersonality", "scenario", "personaDescription", "chatHistory", "jailbreak"] {
            assert!(ids.contains(&want), "starter blocks missing {want}: {ids:?}");
        }
        assert_eq!(st.ordered_blocks().len(), st.prompts.len());
        assert!(st.ordered_blocks().iter().all(|(_, on)| *on));
        // Items 3/9: none's formats resolve through the macro table
        // (not literal "{0}") and it sends no new-chat prompt.
        let none = none_preset();
        assert_eq!(none.scenario_format, "{{scenario}}");
        assert_eq!(none.personality_format, "{{personality}}");
        assert_eq!(none.wi_format, "{0}", "wi format keeps the ST {{0}} placeholder");
        assert!(none.new_chat_prompt.is_empty());
        // Item 11: PromptBlock::default matches the file parser.
        let b = PromptBlock::default();
        assert_eq!((b.role.as_str(), b.injection_depth, b.injection_order, b.system_prompt), ("system", 4, 100, true));
    }

    #[test]
    fn duplicate_order_entries_emit_once_and_lint() {
        // Item 12.
        let v = json!({
            "prompts": [
                {"identifier":"a","name":"A","role":"system","content":"AAA"},
                {"identifier":"b","name":"B","role":"system","content":"BBB"}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"a","enabled":true},
                {"identifier":"b","enabled":true},
                {"identifier":"a","enabled":true}
            ]}]
        });
        let p = Preset::from_value(&v, "T");
        let ids: Vec<&str> = p.ordered_blocks().iter().map(|(b, _)| b.identifier.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"], "duplicate order entry emitted once");
        let joined = lint(&p).iter().map(|l| l.msg.clone()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("more than once"), "{joined}");
    }

    #[test]
    fn lint_flags_empty_prompts_and_bad_roles() {
        let p = Preset::default();
        let joined = lint(&p).iter().map(|l| l.msg.clone()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("no prompt blocks"), "{joined}");
        let v = json!({
            "prompts": [{"identifier":"a","name":"A","role":"narrator","content":"x"}],
            "prompt_order": [{"character_id":100001,"order":[{"identifier":"a","enabled":true}]}]
        });
        let p = Preset::from_value(&v, "T");
        let joined = lint(&p).iter().map(|l| l.msg.clone()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("unknown role 'narrator'"), "{joined}");
    }

    #[test]
    fn clearing_a_presets_samplers_removes_its_stamped_keys() {
        // Item 2 (fallback path: the stamped preset file is not on disk
        // in this test environment, so the known-key list applies).
        let mut c = crate::conn::Connection::new("openai", "x").unwrap();
        let v = json!({"temperature": 1.2, "top_k": 64, "prompts": []});
        let a = Preset::from_value(&v, "Alpha");
        apply_to_connection(&a, &mut c);
        assert_eq!(c.preset_stamp, "Alpha");
        assert_eq!(c.params.get("temperature"), Some(&json!(1.2)));
        clear_preset_samplers(&mut c, "Alpha");
        assert!(c.preset_stamp.is_empty());
        assert!(!c.params.contains_key("temperature"), "temperature cleared: {:?}", c.params);
        assert!(!c.params.contains_key("top_k"), "top_k cleared: {:?}", c.params);
    }

    #[test]
    fn load_in_refuses_traversal_and_oversized_files() {
        let dir = std::env::temp_dir().join(format!("tarpi-preset-load-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big.json"), vec![b'x'; (MAX_PRESET_BYTES + 1) as usize]).unwrap();
        assert!(load_in(&dir, "../big").is_none());
        assert!(load_in(&dir, "..\\big").is_none());
        assert!(load_in(&dir, "big").is_none(), "oversized preset refused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generous_parse_defaults_mistyped_fields() {
        let v = json!({
            "temperature": "hot",
            "names_behavior": "many",
            "prompts": [
                {"identifier":"a","name":"A","content":42,"injection_depth":"deep"},
                "not a prompt",
                {"identifier":"b","name":"B","role":7}
            ],
            "prompt_order": "nope"
        });
        let p = Preset::from_value(&v, "T");
        assert_eq!(p.prompts.len(), 2);
        assert_eq!(p.prompts[0].content, "");
        assert_eq!(p.prompts[0].injection_depth, 4);
        assert_eq!(p.prompts[1].role, "system");
        assert_eq!(p.names_behavior, 0);
        assert_eq!(p.field_f64("temperature"), None);
        // Name fallbacks.
        assert_eq!(Preset::from_value(&json!({"name":"InFile"}), "").name, "InFile");
        assert_eq!(Preset::from_value(&json!({}), "").name, "preset");
        assert_eq!(Preset::from_value(&json!({"name":"InFile"}), "Given").name, "Given");
    }

    #[test]
    fn lint_reports_the_voyage_quirks() {
        let p = Preset::from_value(&voyage_like(), "Voyage");
        let lints = lint(&p);
        let text = |l: &Lint| format!("{}: {}", l.level.word(), l.msg);
        let joined = lints.iter().map(text).collect::<Vec<_>>().join("\n");
        // Orphan block reported inactive.
        assert!(joined.contains("not in the order"), "{joined}");
        assert!(joined.contains("Orphan"), "{joined}");
        // Order entry without a prompt.
        assert!(joined.contains("ghost"), "{joined}");
        // enabled-flag disagreement (the order wins).
        assert!(joined.contains("the order wins"), "{joined}");
        // Deferred media inlining named; bias "Default (none)" stays quiet.
        assert!(joined.contains("media inlining"), "{joined}");
        assert!(!joined.contains("logit bias"), "{joined}");
        // No errors in the fixture.
        assert_eq!(lint_errors(&lints), 0);
    }

    #[test]
    fn dry_run_and_toggle_variables() {
        let v = json!({
            "prompts": [
                {"identifier":"vars","name":"Variables","role":"system","content":"{{ .setting_scene = 0 }}\n{{ .setting_adult = 0 }}","marker":false},
                {"identifier":"opt","name":"Option","role":"system","content":"{{ .setting_scene = 1 }}","marker":false},
                {"identifier":"rule","name":"Rule","role":"system","content":"{{ if .setting_adult }}ADULT{{ /if }}","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"vars","enabled":true},
                {"identifier":"opt","enabled":true},
                {"identifier":"rule","enabled":true}
            ]}]
        });
        let mut p = Preset::from_value(&v, "T");
        let (values, warnings, unassigned) = p.dry_run_vars();
        assert_eq!(values, vec![
            ("setting_scene".to_string(), "1".to_string()),
            ("setting_adult".to_string(), "0".to_string()),
        ]);
        assert!(warnings.is_empty() && unassigned.is_empty());
        // Toggling rewrites the *last* assignment site (the Option block).
        assert!(p.toggle_variable("setting_scene"));
        assert_eq!(p.block("opt").unwrap().content, "{{ .setting_scene = 0 }}");
        assert_eq!(p.dry_run_vars().0[0].1, "0");
        // Toggling a var with no Option site rewrites the Variables block.
        assert!(p.toggle_variable("setting_adult"));
        assert!(p.block("vars").unwrap().content.contains("{{ .setting_adult = 1 }}"));
        // A brand-new var lands in the Variables block too.
        assert!(p.toggle_variable("setting_new"));
        assert!(p.block("vars").unwrap().content.contains("{{ .setting_new = 1 }}"));
        assert!(p.dry_run_vars().0.iter().any(|(n, v)| n == "setting_new" && v == "1"));
    }

    #[test]
    fn toggle_creates_a_variables_block_when_none_exists() {
        let v = json!({"prompts":[{"identifier":"r","name":"R","content":"hello"}]});
        let mut p = Preset::from_value(&v, "T");
        assert!(p.toggle_variable("fresh_var"));
        let first = &p.ordered_blocks()[0].0;
        assert_eq!(first.name, "Variables");
        assert!(first.content.contains("{{ .fresh_var = 1 }}"));
    }

    #[test]
    fn block_order_operations() {
        let mut p = Preset::from_value(&voyage_like(), "Voyage");
        p.set_block_enabled("rule-b", true);
        assert_eq!(p.ordered_blocks()[1].1, true);
        assert!(p.move_block("rule-b", -1));
        assert_eq!(p.ordered_blocks()[0].0.identifier, "rule-b");
        assert!(!p.move_block("rule-b", -1));
        // Markers cannot be deleted; plain blocks can.
        assert!(!p.delete_block("main"));
        assert!(p.delete_block("orphan"));
        assert!(p.block("orphan").is_none());
        let id = p.add_block("New rule", "Be calm.", "system");
        assert_eq!(p.block(&id).unwrap().content, "Be calm.");
        assert!(p.ordered_blocks().iter().any(|(b, _)| b.identifier == id));
    }

    #[test]
    fn sampler_map_translates_voyage_per_kind() {
        let p = Preset::from_value(&voyage_like(), "Voyage");
        let get = |m: &SamplerMap, k: &str| {
            m.sets
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };
        // OpenAI-compatible: ST names mostly pass through.
        let m = sampler_map(&p, &crate::conn::openai::OpenAi);
        assert_eq!(get(&m, "temperature"), Some(json!(1.0)));
        assert_eq!(get(&m, "top_p"), Some(json!(0.95)));
        assert_eq!(get(&m, "top_k"), Some(json!(64)));
        assert_eq!(get(&m, "top_a"), Some(json!(0.0)));
        assert_eq!(get(&m, "max_tokens"), Some(json!(16384)));
        assert_eq!(get(&m, "max_context"), Some(json!(131072)));
        assert_eq!(get(&m, "seed"), Some(json!(-1)));
        assert!(m.dropped.is_empty(), "{:?}", m.dropped);
        assert!(m.clamped.is_empty(), "{:?}", m.clamped);
        // llama.cpp: its own spellings.
        let m = sampler_map(&p, &crate::conn::llamacpp::LlamaCpp);
        assert_eq!(get(&m, "repeat_penalty"), Some(json!(1.0)));
        assert_eq!(get(&m, "n_predict"), Some(json!(16384)));
        assert!(get(&m, "repetition_penalty").is_none());
        // Ollama: num_predict + repeat_penalty.
        let m = sampler_map(&p, &crate::conn::ollama::Ollama);
        assert_eq!(get(&m, "num_predict"), Some(json!(16384)));
        assert_eq!(get(&m, "repeat_penalty"), Some(json!(1.0)));
        // Chat completions share the OpenAI table.
        let m = sampler_map(&p, &crate::conn::chatcompletion::Chat);
        assert_eq!(get(&m, "max_tokens"), Some(json!(16384)));
    }

    #[test]
    fn sampler_map_clamps_and_drops_with_notes() {
        let v = json!({
            "temperature": 99.0,
            "n": 4,
            "bias_preset_selected": "Custom Bias",
            "reasoning_effort": "high",
            "prompts": []
        });
        let p = Preset::from_value(&v, "T");
        let m = sampler_map(&p, &crate::conn::openai::OpenAi);
        assert_eq!(
            m.sets.iter().find(|(k, _)| k == "temperature").unwrap().1,
            json!(5.0)
        );
        assert!(m.clamped.iter().any(|c| c.contains("temperature")), "{:?}", m.clamped);
        assert!(m.dropped.iter().any(|d| d.starts_with("n ")), "{:?}", m.dropped);
        assert!(m.dropped.iter().any(|d| d.contains("Custom Bias")), "{:?}", m.dropped);
        assert_eq!(m.extra_fields, vec![("reasoning_effort".to_string(), json!("high"))]);
        // `auto` reasoning is omission, not a set.
        let v2 = json!({"reasoning_effort": "auto", "prompts": []});
        let m2 = sampler_map(&Preset::from_value(&v2, "T"), &crate::conn::openai::OpenAi);
        assert!(m2.extra_fields.is_empty() && m2.dropped.is_empty());
    }

    #[test]
    fn apply_to_connection_is_idempotent_and_stamps() {
        let v = json!({
            "temperature": 1.0, "top_k": 64, "openai_max_tokens": 16384,
            "reasoning_effort": "high", "prompts": []
        });
        let p = Preset::from_value(&v, "Voyage");
        let mut c = crate::conn::Connection::new("openai", "x").unwrap();
        let first = apply_to_connection(&p, &mut c);
        assert_eq!(c.params["temperature"], json!(1.0));
        assert_eq!(c.params["max_tokens"], json!(16384));
        assert_eq!(c.preset_stamp, "Voyage");
        let extra: Value =
            serde_json::from_str(c.params["extra_body"].as_str().unwrap()).unwrap();
        assert_eq!(extra["reasoning_effort"], json!("high"));
        let params_once = c.params.clone();
        let second = apply_to_connection(&p, &mut c);
        assert_eq!(c.params, params_once);
        assert_eq!(first.sets, second.sets);
        // The stamp serializes only when set (old api.yaml files load fine).
        let text = serde_yaml::to_string(&c).unwrap();
        assert!(text.contains("preset_stamp: Voyage"), "{text}");
        let back: crate::conn::Connection = serde_yaml::from_str(&text).unwrap();
        assert_eq!(back.preset_stamp, "Voyage");
        let mut plain = crate::conn::Connection::new("openai", "y").unwrap();
        plain.preset_stamp.clear();
        assert!(!serde_yaml::to_string(&plain).unwrap().contains("preset_stamp"));
    }

    #[test]
    fn lint_full_adds_sampler_regex_and_residue_notes() {
        let v = json!({
            "temperature": 99.0,
            "n": 3,
            "prompts": [
                {"identifier":"r","name":"R","role":"system","content":"{{unknownmacro}} {{if .never_set}}x{{/if}}","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[{"identifier":"r","enabled":true}]}],
            "extensions": {"regex_scripts":[
                {"id":"bad","scriptName":"Broken","findRegex":"/(/","replaceString":"x","placement":[2],"markdownOnly":true,"promptOnly":false}
            ]}
        });
        let p = Preset::from_value(&v, "T");
        let lints = lint_full(&p, Some(&crate::conn::openai::OpenAi));
        let joined = lints.iter().map(|l| l.msg.clone()).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("temperature 99 -> 5"), "{joined}");
        assert!(joined.contains("Broken"), "{joined}");
        assert!(joined.contains("unknown macros"), "{joined}");
        assert!(joined.contains("never_set"), "{joined}");
        // Without a provider the sampler notes disappear (regex/dry-run stay).
        let lints2 = lint_full(&p, None);
        assert!(!lints2.iter().any(|l| l.msg.contains("temperature 99")));
        assert!(lints2.iter().any(|l| l.msg.contains("Broken")));
    }

    #[test]
    fn lint_flags_duplicates_as_errors() {
        let v = json!({"prompts":[
            {"identifier":"a","name":"A"},
            {"identifier":"a","name":"A again"}
        ]});
        let p = Preset::from_value(&v, "T");
        let lints = lint(&p);
        assert_eq!(lint_errors(&lints), 1);
        assert!(lints[0].msg.contains("duplicate"));
    }

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tarpi-preset-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn import_dedups_and_overwrites() {
        let root = scratch("dedup");
        let dir = root.join("presets");
        let p = Preset::from_value(&voyage_like(), "Voyage");
        let first = import_in(&dir, p.clone(), false).unwrap();
        assert!(matches!(first, Imported::Added(_)), "{first:?}");
        let again = import_in(&dir, p.clone(), false).unwrap();
        assert!(matches!(again, Imported::Skipped(_)), "{again:?}");
        assert_eq!(list_in(&dir).len(), 1);
        // Same name, changed content: new file without overwrite…
        let mut changed = p.clone();
        changed.prompts[1].content = "Be kinder.".to_string();
        let second = import_in(&dir, changed.clone(), false).unwrap();
        assert!(matches!(second, Imported::Added(_)));
        assert_eq!(list_in(&dir).len(), 2);
        // …and replacement with overwrite (same name, case-insensitive):
        // fresh content again, so the identical-skip does not fire first.
        let mut changed2 = changed.clone();
        changed2.prompts[1].content = "Be kindest.".to_string();
        let third = import_in(&dir, changed2, true).unwrap();
        assert!(matches!(third, Imported::Updated(_)), "{third:?}");
        assert_eq!(list_in(&dir).len(), 2);
        // The updated content is what is on disk now.
        let updated = load_in(&dir, third.id()).unwrap();
        assert_eq!(updated.prompts[1].content, "Be kindest.");
        // Active pointer round-trips.
        let id = list_in(&dir)[0].id.clone();
        set_active_in(&dir, Some(&id)).unwrap();
        assert_eq!(active_id_in(&dir).as_deref(), Some(id.as_str()));
        assert_eq!(current_in(&dir).unwrap().id, id);
        set_active_in(&dir, None).unwrap();
        assert_eq!(active_id_in(&dir), None);
        // remove_in deletes the file; a missing one is not an error.
        remove_in(&dir, &id).unwrap();
        assert!(load_in(&dir, &id).is_none());
        remove_in(&dir, &id).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn none_is_a_builtin_editable_undeletable_preset() {
        let root = scratch("none");
        let dir = root.join("presets");
        // Built in: present with no files at all, classic-equivalent blocks.
        let none = none_preset_in(&dir);
        assert_eq!(none.id, NONE_ID);
        assert_eq!(none.name, "none");
        assert!(none.ordered_blocks().iter().all(|(_, on)| *on));
        assert!(none
            .ordered_blocks()
            .iter()
            .any(|(b, _)| b.identifier == "chatHistory"));
        assert!(!none.show_thoughts && !none.apply_samplers);
        // Not deletable, and refusing leaves no trace.
        assert!(remove_in(&dir, NONE_ID).is_err());
        // Saving edits is its backing store: load prefers it, the file
        // listing still excludes it, and load_in("none") sees the edits.
        let mut edited = none.clone();
        edited.prompts[0].content = "Be yourself.".to_string();
        save_in(&dir, &mut edited).unwrap();
        assert_eq!(load_in(&dir, NONE_ID).unwrap().prompts[0].content, "Be yourself.");
        assert!(list_in(&dir).is_empty(), "none.json is not a listed preset file");
        // A file preset can never take the reserved id.
        let imported = import_in(
            &dir,
            Preset::from_value(&voyage_like(), "none"),
            false,
        )
        .unwrap();
        assert_ne!(imported.id(), NONE_ID);
        // Activating none round-trips through the pointer like any preset.
        set_active_in(&dir, Some(NONE_ID)).unwrap();
        assert_eq!(current_in(&dir).unwrap().id, NONE_ID);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tilde_expands_to_home() {
        if let Some(home) = dirs::home_dir() {
            assert_eq!(
                expand_tilde(Path::new("~/cards/a.json")),
                home.join("cards/a.json")
            );
            assert_eq!(expand_tilde(Path::new("~")), home);
        }
        assert_eq!(expand_tilde(Path::new("~x/a.json")), PathBuf::from("~x/a.json"));
        assert_eq!(expand_tilde(Path::new("/tmp/a.json")), PathBuf::from("/tmp/a.json"));
        assert_eq!(expand_tilde(Path::new("rel/a.json")), PathBuf::from("rel/a.json"));
    }

    #[test]
    fn import_file_enforces_caps() {
        let root = scratch("cap");
        let dir = root.join("presets");
        // Too many blocks.
        let many = json!({"prompts": (0..(MAX_BLOCKS + 1)).map(|i| json!({"identifier": format!("b{i}")})).collect::<Vec<_>>()});
        let path = root.join("many.json");
        std::fs::write(&path, many.to_string()).unwrap();
        assert!(import_file_in(&dir, &path, None, false).is_err());
        // Broken JSON is a clean error, nothing saved.
        let bad = root.join("bad.json");
        std::fs::write(&bad, "{nope").unwrap();
        assert!(import_file_in(&dir, &bad, None, false).is_err());
        assert!(list_in(&dir).is_empty());
        // Missing file.
        assert!(import_file_in(&dir, &root.join("gone.json"), None, false).is_err());
        // A good file imports under its stem name.
        let good = root.join("My Preset.json");
        std::fs::write(&good, voyage_like().to_string()).unwrap();
        let out = import_file_in(&dir, &good, None, false).unwrap();
        assert!(matches!(out, Imported::Added(_)));
        assert_eq!(load_in(&dir, out.id()).unwrap().name, "My Preset");
        let _ = std::fs::remove_dir_all(&root);
    }
}
