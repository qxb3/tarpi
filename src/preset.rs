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

use crate::cache::{dir_fingerprint as cache_dir_fingerprint, CacheSlot};
use crate::config::{self, StorageRoot};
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
/// ST `MAX_INJECTION_DEPTH`: upper bound for a block depth injection.
pub const MAX_INJECTION_DEPTH: usize = 10000;

/// ST's own defaults for the prompt strings a preset may leave out.
pub const DEFAULT_CONTINUE_NUDGE: &str =
    "[Continue your last message without repeating its original content.]";
/// What an empty turn (an empty send, or regenerating/swiping when the kept
/// history ends on the character's message) asks for on a chat-completion
/// connection when the preset leaves `send_if_empty` empty: the request needs
/// a final user turn, otherwise history ends on the character's reply and
/// many backends treat it as a partial assistant message to continue instead
/// of a new turn.
pub const DEFAULT_SEND_IF_EMPTY: &str = "[Continue the story.]";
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
/// the classic builder fills them). Switching it on stamps no samplers,
/// like the classic prompt.
fn starter_blocks() -> Vec<PromptBlock> {
    fn marker(identifier: &str, name: &str) -> PromptBlock {
        let editable_system = matches!(identifier, "main" | "jailbreak");
        PromptBlock {
            identifier: identifier.to_string(),
            name: name.to_string(),
            role: "system".to_string(),
            marker: !editable_system,
            system_prompt: true,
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

/// SillyTavern's stock system prompts (`chatCompletionDefaultPrompts`).
/// Added when a preset file leaves them out (ST's
/// `checkForMissingPrompts` / empty-prompts fallback).
fn default_chat_prompts() -> Vec<PromptBlock> {
    let b = |identifier: &str, name: &str, content: &str, marker: bool, system_prompt: bool| {
        PromptBlock {
            identifier: identifier.to_string(),
            name: name.to_string(),
            role: "system".to_string(),
            content: content.to_string(),
            marker,
            system_prompt,
            ..Default::default()
        }
    };
    vec![
        b(
            "main",
            "Main Prompt",
            "Write {{char}}'s next reply in a fictional chat between {{charIfNotGroup}} and {{user}}.",
            false,
            true,
        ),
        b("nsfw", "Auxiliary Prompt", "", false, true),
        b("dialogueExamples", "Chat Examples", "", true, true),
        b("jailbreak", "Post-History Instructions", "", false, true),
        b("chatHistory", "Chat History", "", true, true),
        b("worldInfoAfter", "World Info (after)", "", true, true),
        b("worldInfoBefore", "World Info (before)", "", true, true),
        b(
            "enhanceDefinitions",
            "Enhance Definitions",
            "If you have more knowledge of {{char}}, add to the character's lore and personality to enhance them but keep the Character Sheet's definitions absolute.",
            false,
            true,
        ),
        b("charDescription", "Char Description", "", true, true),
        b("charPersonality", "Char Personality", "", true, true),
        b("scenario", "Scenario", "", true, true),
        b("personaDescription", "Persona Description", "", true, true),
    ]
}

/// SillyTavern's default global prompt order (`promptManagerDefaultPromptOrder`).
fn default_prompt_order() -> Vec<OrderEntry> {
    [
        ("main", true),
        ("worldInfoBefore", true),
        ("personaDescription", true),
        ("charDescription", true),
        ("charPersonality", true),
        ("scenario", true),
        ("enhanceDefinitions", false),
        ("nsfw", true),
        ("worldInfoAfter", true),
        ("dialogueExamples", true),
        ("chatHistory", true),
        ("jailbreak", true),
    ]
    .iter()
    .map(|(identifier, enabled)| OrderEntry {
        identifier: (*identifier).to_string(),
        enabled: *enabled,
    })
    .collect()
}

fn sanitize_defaults(prompts: &mut Vec<PromptBlock>, prompt_order: &mut Vec<OrderGroup>) {
    let has_global = prompt_order
        .iter()
        .any(|g| g.raw_character_id.is_none() && g.character_id == 100001 && !g.order.is_empty());
    if !has_global {
        let order = default_prompt_order();
        if let Some(g) = prompt_order
            .iter_mut()
            .find(|g| g.raw_character_id.is_none() && g.character_id == 100001)
        {
            g.order = order;
        } else {
            prompt_order.push(OrderGroup {
                character_id: 100001,
                raw_character_id: None,
                order,
            });
        }
    }
    if prompts.is_empty() {
        *prompts = default_chat_prompts();
    } else {
        for d in default_chat_prompts() {
            if !prompts.iter().any(|p| p.identifier == d.identifier) {
                prompts.push(d);
            }
        }
    }
}

pub fn none_preset() -> Preset {
    let blocks = starter_blocks();
    let order = blocks
        .iter()
        .map(|b| OrderEntry {
            identifier: b.identifier.clone(),
            enabled: true,
        })
        .collect();
    Preset {
        id: NONE_ID.to_string(),
        name: "none".to_string(),
        prompts: blocks,
        prompt_order: vec![OrderGroup {
            character_id: 100001,
            raw_character_id: None,
            order,
        }],
        wi_format: "{0}".to_string(),
        scenario_format: "{{scenario}}".to_string(),
        personality_format: "{{personality}}".to_string(),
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
            .map(|b| OrderEntry {
                identifier: b.identifier.clone(),
                enabled: true,
            })
            .collect();
        Preset {
            prompts: blocks,
            prompt_order: vec![OrderGroup {
                character_id: 100001,
                raw_character_id: None,
                order,
            }],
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
    let text = preset_store(dir)
        .path_of(NONE_ID)
        .ok()
        .filter(|p| {
            std::fs::metadata(p)
                .map(|m| m.len() <= MAX_PRESET_BYTES)
                .unwrap_or(false)
        })
        .and_then(|p| std::fs::read_to_string(p).ok());
    let saved = text
        .and_then(|t| parse_preset_json(&t, "parsing preset").ok())
        .map(|v| Preset::from_value(&v, ""))
        .filter(|p| p.prompts.len() <= MAX_BLOCKS);
    match saved {
        Some(mut p) => {
            p.id = NONE_ID.to_string();
            p
        }
        None => none_preset(),
    }
}

fn parse_preset_json(text: &str, context: &str) -> Result<Value> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let v: Value = serde_json::from_str(text).with_context(|| context.to_string())?;
    if !v.is_object() {
        bail!("the preset file is not a JSON object");
    }
    Ok(v)
}

/// The impersonation prompt `/impersonate` falls back to when the active
/// preset carries none (or none is active).
pub const DEFAULT_IMPERSONATION_PROMPT: &str = "[Write your next reply from the point of view of {{user}}, using the chat history so far as a guideline for the writing style of {{user}}. Don't write as {{char}} or system. Don't describe actions of {{char}}.]";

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
    extra: Map<String, Value>,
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
            "worldInfoBefore"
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
        m.insert("injection_trigger".into(), json!(self.injection_trigger));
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
    /// Original non-numeric `character_id` (kept verbatim; ignored by
    /// matching, which only knows numeric SillyTavern ids).
    pub raw_character_id: Option<Value>,
    pub order: Vec<OrderEntry>,
}

impl OrderGroup {
    pub fn label(&self) -> String {
        if let Some(raw) = &self.raw_character_id {
            return format!("custom {}", raw);
        }
        match self.character_id {
            100001 => "global (100001)".to_string(),
            100000 => "default (100000)".to_string(),
            n => format!("character {n}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegexScript {
    pub id: String,
    pub script_name: String,
    pub find_regex: String,
    pub replace_string: String,
    pub trim_strings: Vec<String>,
    /// ST placements: 1 user messages, 2 AI messages, 5 world info
    /// (4 is legacy `sendAs`, 6 reasoning).
    pub placement: Vec<i64>,
    pub disabled: bool,
    pub markdown_only: bool,
    pub prompt_only: bool,
    /// ST `runOnEdit`: run this script when a message is edited. Default
    /// false, like ST.
    pub run_on_edit: bool,
    /// ST `substituteRegex`: 0 none, 1 raw macros, 2 escaped macros.
    pub substitute_regex: i64,
    pub min_depth: Option<i64>,
    pub max_depth: Option<i64>,
    extra: Map<String, Value>,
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
        m.insert("runOnEdit".into(), json!(self.run_on_edit));
        m.insert("substituteRegex".into(), json!(self.substitute_regex));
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
    pub assistant_impersonation: String,
    pub impersonation_prompt: String,
    // ---- behaviour switches
    /// 0 none, 1 `name` field, 2 `Name:` prefix (chat path only).
    pub names_behavior: i64,
    pub continue_prefill: bool,
    pub squash_system_messages: bool,
    pub stream_openai: bool,
    /// Whether the source file explicitly carried `stream_openai` (a preset
    /// that leaves it out must not overwrite the connection's stream switch).
    stream_openai_set: bool,
    /// Inline images in chat/prompt text as model-readable attachments
    /// (SillyTavern `media_inlining`, default true).
    pub media_inlining: bool,
    /// Allow fetching remote http(s) image URLs for inlining
    /// (SillyTavern `request_images`; local files and data URIs need no fetch).
    pub request_images: bool,
    /// tarpi's own switch (not an ST field): applying this preset writes its
    /// sampler fields into the active connection (see `sampler_map`).
    pub apply_samplers: bool,
    pub regex_scripts: Vec<RegexScript>,
    /// Every other top-level field verbatim: the sampler fields
    /// (`temperature`, `top_k`, …), `extensions` extras, and fields from
    /// newer ST versions tarpi has never heard of.
    extra: Map<String, Value>,
    /// Non-`regex_scripts` fields of the `extensions` object.
    extensions_extra: Map<String, Value>,
}

impl Default for Preset {
    fn default() -> Self {
        Preset {
            id: String::new(),
            name: String::new(),
            prompts: Vec::new(),
            prompt_order: Vec::new(),
            wi_format: "{0}".to_string(),
            scenario_format: "{{scenario}}".to_string(),
            personality_format: "{{personality}}".to_string(),
            new_chat_prompt: DEFAULT_NEW_CHAT.to_string(),
            new_example_chat_prompt: DEFAULT_NEW_EXAMPLE.to_string(),
            continue_nudge_prompt: DEFAULT_CONTINUE_NUDGE.to_string(),
            continue_postfix: " ".to_string(),
            send_if_empty: String::new(),
            assistant_prefill: String::new(),
            assistant_impersonation: String::new(),
            impersonation_prompt: String::new(),
            names_behavior: 0,
            continue_prefill: false,
            squash_system_messages: false,
            stream_openai: false,
            stream_openai_set: false,
            media_inlining: true,
            request_images: false,
            apply_samplers: true,
            regex_scripts: Vec::new(),
            extra: Map::new(),
            extensions_extra: Map::new(),
        }
    }
}

impl crate::store::Stored for Preset {
    fn decode(id: &str, bytes: &[u8]) -> Result<Preset> {
        let text = String::from_utf8_lossy(bytes);
        let v = parse_preset_json(&text, "parsing preset")?;
        let mut p = Preset::from_value(&v, "");
        if p.prompts.len() > MAX_BLOCKS {
            bail!("{} prompt blocks (max {})", p.prompts.len(), MAX_BLOCKS);
        }
        p.id = id.to_string();
        Ok(p)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        if self.prompts.len() > MAX_BLOCKS {
            bail!("{} prompt blocks (max {})", self.prompts.len(), MAX_BLOCKS);
        }
        let mut text =
            serde_json::to_string_pretty(&self.to_value()).context("writing the preset")?;
        text.push('\n');
        if text.len() as u64 > MAX_PRESET_BYTES {
            bail!(
                "the preset is {} bytes (max {}); it was not saved",
                text.len(),
                MAX_PRESET_BYTES
            );
        }
        Ok(text.into_bytes())
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn listed(id: &str) -> bool {
        id != NONE_ID
    }

    fn max_bytes() -> Option<u64> {
        Some(MAX_PRESET_BYTES)
    }
}

/// SillyTavern prompt-block injection trigger names.
pub const INJECTION_TRIGGERS: &[&str] = &[
    "normal",
    "continue",
    "impersonate",
    "swipe",
    "regenerate",
    "quiet",
];

/// Whether a prompt block's triggers include this generation type (empty
/// triggers mean every mode).
pub fn trigger_matches(triggers: &[String], gen_type: &str) -> bool {
    let gen_type = gen_type.trim();
    triggers.is_empty()
        || triggers
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(gen_type))
}

/// Whether every trigger is one SillyTavern understands.
pub fn triggers_known(triggers: &[String]) -> bool {
    triggers.iter().all(|t| {
        INJECTION_TRIGGERS
            .iter()
            .any(|k| k.eq_ignore_ascii_case(t.trim()))
    })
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
    "assistant_impersonation",
    "impersonation_prompt",
    "names_behavior",
    "continue_prefill",
    "squash_system_messages",
    "stream_openai",
    "media_inlining",
    "request_images",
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
    "runOnEdit",
    "substituteRegex",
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
        injection_depth: ji64(v, "injection_depth", 4).clamp(0, MAX_INJECTION_DEPTH as i64),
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
        run_on_edit: jbool(v, "runOnEdit", false),
        substitute_regex: {
            let n = ji64(v, "substituteRegex", 0);
            if (0..=2).contains(&n) {
                n
            } else {
                0
            }
        },
        min_depth: depth("minDepth"),
        max_depth: depth("maxDepth"),
        extra: extras_of(v, SCRIPT_KNOWN),
    }
}

impl Preset {
    /// Parse a preset JSON value, generously: wrong-typed or missing fields
    /// take their defaults. `name` is tarpi's (the file has none of its own
    /// in ST exports, unless a `name` string is present and no name given).
    /// Change the display name (kept in sync when a preset is renamed).
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    /// Mutable access to one prompt block, by identifier.
    pub fn block_mut(&mut self, identifier: &str) -> Option<&mut PromptBlock> {
        self.prompts.iter_mut().find(|b| b.identifier == identifier)
    }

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
        let mut prompts: Vec<PromptBlock> = v
            .get("prompts")
            .and_then(|p| p.as_array())
            .map(|a| {
                a.iter()
                    .filter(|x| x.is_object())
                    .map(parse_block)
                    .collect()
            })
            .unwrap_or_default();
        let mut prompt_order: Vec<OrderGroup> = v
            .get("prompt_order")
            .and_then(|p| p.as_array())
            .map(|groups| {
                groups
                    .iter()
                    .filter(|g| g.is_object())
                    .map(|g| {
                        let raw = g.get("character_id");
                        let numeric = raw.and_then(Value::as_i64).or_else(|| {
                            raw.and_then(Value::as_str)
                                .and_then(|s| s.trim().parse::<i64>().ok())
                        });
                        let raw_character_id = match raw {
                            Some(v) if numeric.is_none() => Some(v.clone()),
                            _ => None,
                        };
                        OrderGroup {
                            character_id: numeric.unwrap_or(i64::MIN),
                            raw_character_id,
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
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        sanitize_defaults(&mut prompts, &mut prompt_order);
        let ext = v.get("extensions").cloned().unwrap_or(Value::Null);
        let regex_scripts: Vec<RegexScript> = ext
            .get("regex_scripts")
            .and_then(|p| p.as_array())
            .map(|a| {
                a.iter()
                    .filter(|x| x.is_object())
                    .map(parse_script)
                    .collect()
            })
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
        // Retired preset-local reasoning toggle: reasoning is now stored and
        // shown per `/formatting`'s Thinking blocks setting for every preset.
        extra.remove("show_thoughts");
        Preset {
            id: String::new(),
            name,
            prompts,
            prompt_order,
            wi_format: opt_str("wi_format", "{0}"),
            scenario_format: opt_str("scenario_format", "{{scenario}}"),
            personality_format: opt_str("personality_format", "{{personality}}"),
            new_chat_prompt: opt_str("new_chat_prompt", DEFAULT_NEW_CHAT),
            new_example_chat_prompt: opt_str("new_example_chat_prompt", DEFAULT_NEW_EXAMPLE),
            continue_nudge_prompt: opt_str("continue_nudge_prompt", DEFAULT_CONTINUE_NUDGE),
            continue_postfix: opt_str("continue_postfix", " "),
            send_if_empty: opt_str("send_if_empty", ""),
            assistant_prefill: opt_str("assistant_prefill", ""),
            assistant_impersonation: opt_str("assistant_impersonation", ""),
            impersonation_prompt: opt_str("impersonation_prompt", ""),
            names_behavior: ji64(v, "names_behavior", 0),
            continue_prefill: jbool(v, "continue_prefill", false),
            squash_system_messages: jbool(v, "squash_system_messages", false),
            stream_openai: jbool(v, "stream_openai", false),
            stream_openai_set: v.get("stream_openai").and_then(Value::as_bool).is_some(),
            media_inlining: jbool(v, "media_inlining", true),
            request_images: jbool(v, "request_images", false),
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
                            "character_id": g
                                .raw_character_id
                                .clone()
                                .unwrap_or_else(|| json!(g.character_id)),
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
        put(
            &mut m,
            "new_example_chat_prompt",
            &self.new_example_chat_prompt,
        );
        put(&mut m, "continue_nudge_prompt", &self.continue_nudge_prompt);
        put(&mut m, "continue_postfix", &self.continue_postfix);
        put(&mut m, "send_if_empty", &self.send_if_empty);
        put(&mut m, "assistant_prefill", &self.assistant_prefill);
        put(
            &mut m,
            "assistant_impersonation",
            &self.assistant_impersonation,
        );
        put(&mut m, "impersonation_prompt", &self.impersonation_prompt);
        m.insert("names_behavior".into(), json!(self.names_behavior));
        m.insert("continue_prefill".into(), json!(self.continue_prefill));
        m.insert(
            "squash_system_messages".into(),
            json!(self.squash_system_messages),
        );
        m.insert("stream_openai".into(), json!(self.stream_openai));
        m.insert("media_inlining".into(), json!(self.media_inlining));
        m.insert("request_images".into(), json!(self.request_images));
        m.insert("tarpi_apply_samplers".into(), json!(self.apply_samplers));
        if self.stream_openai || self.stream_openai_set {
            m.insert("stream_openai".into(), json!(self.stream_openai));
        } else {
            m.remove("stream_openai");
        }
        Value::Object(m)
    }

    /// Canonical bytes for dedup comparisons.
    pub fn canonical(&self) -> String {
        serde_json::to_string(&self.to_value()).unwrap_or_default()
    }

    /// The order the builder uses when no per-character group matches: the
    /// global group (100001), else the default group (100000), else the
    /// first group in the file.
    pub fn chosen_order(&self) -> Option<&OrderGroup> {
        let numeric = || {
            self.prompt_order
                .iter()
                .filter(|g| g.raw_character_id.is_none() && g.character_id != i64::MIN)
        };
        numeric()
            .clone()
            .find(|g| g.character_id == 100001)
            .or_else(|| numeric().find(|g| g.character_id == 100000))
            .or_else(|| numeric().next())
    }

    /// The order for a specific character: an explicit group keyed by the
    /// character's numeric id (SillyTavern's per-character `prompt_order`)
    /// wins over the global/default order.
    pub fn chosen_order_for(&self, character_id: Option<i64>) -> Option<&OrderGroup> {
        character_id
            .filter(|id| *id != 100000 && *id != 100001 && *id != i64::MIN)
            .and_then(|id| {
                self.prompt_order
                    .iter()
                    .find(|g| g.raw_character_id.is_none() && g.character_id == id)
            })
            .or_else(|| self.chosen_order())
    }

    /// Index in `prompt_order` of the group `chosen_order_for` selects for
    /// `character_id` (the group the `/presets` blocks page opens on).
    pub fn chosen_order_index_for(&self, character_id: Option<i64>) -> Option<usize> {
        let chosen = self.chosen_order_for(character_id)?;
        self.prompt_order
            .iter()
            .position(|g| std::ptr::eq(g, chosen))
    }

    pub fn block(&self, identifier: &str) -> Option<&PromptBlock> {
        self.prompts.iter().find(|b| b.identifier == identifier)
    }

    fn ordered_blocks_in(&self, group: Option<&OrderGroup>) -> Vec<(&PromptBlock, bool)> {
        let Some(group) = group else {
            // ST's sanitizeServiceSettings fills the missing global order with
            // its default order (and adds the missing default prompts).
            let fallback = default_prompt_order();
            let mut out = Vec::new();
            let mut seen: HashSet<&str> = HashSet::new();
            for e in &fallback {
                if !seen.insert(e.identifier.as_str()) {
                    continue;
                }
                if let Some(b) = self.block(&e.identifier) {
                    out.push((b, e.enabled));
                }
            }
            for b in &self.prompts {
                if seen.insert(b.identifier.as_str()) {
                    out.push((b, true));
                }
            }
            return out;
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

    /// `(block, enabled)` pairs in chosen-order sequence. Order entries with
    /// no matching prompt are skipped (lint reports them); prompts not in
    /// the order are inactive and do not appear.
    pub fn ordered_blocks(&self) -> Vec<(&PromptBlock, bool)> {
        self.ordered_blocks_in(self.chosen_order())
    }

    /// `(block, enabled)` pairs using the active character's per-character
    /// `prompt_order` group when one exists, else the global/default order.
    pub fn ordered_blocks_for(&self, character_id: Option<i64>) -> Vec<(&PromptBlock, bool)> {
        self.ordered_blocks_in(self.chosen_order_for(character_id))
    }

    /// `(block, enabled)` pairs for a specific `prompt_order` group index
    /// (the `/presets` editor's selected group); out of range falls back to
    /// the chosen global/default group.
    pub fn ordered_blocks_in_group(&self, group: Option<usize>) -> Vec<(&PromptBlock, bool)> {
        match group.and_then(|i| self.prompt_order.get(i)) {
            Some(g) => self.ordered_blocks_in(Some(g)),
            None => self.ordered_blocks_in(self.chosen_order()),
        }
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
            let mut seen = HashSet::new();
            let mut order: Vec<OrderEntry> = default_prompt_order()
                .into_iter()
                .filter(|e| self.block(&e.identifier).is_some())
                .filter(|e| seen.insert(e.identifier.clone()))
                .collect();
            for b in &self.prompts {
                if seen.insert(b.identifier.clone()) {
                    order.push(OrderEntry {
                        identifier: b.identifier.clone(),
                        enabled: true,
                    });
                }
            }
            self.prompt_order.push(OrderGroup {
                character_id: 100001,
                raw_character_id: None,
                order,
            });
        }
        let idx = self
            .prompt_order
            .iter()
            .position(|g| g.raw_character_id.is_none() && g.character_id == 100001)
            .or_else(|| {
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id == 100000)
            })
            .unwrap_or(0);
        &mut self.prompt_order[idx]
    }

    fn ensure_group_at(&mut self, group: Option<usize>) -> &mut OrderGroup {
        if self.prompt_order.is_empty() {
            self.ensure_group();
            return &mut self.prompt_order[0];
        }
        let idx = match group {
            Some(i) => i.min(self.prompt_order.len().saturating_sub(1)),
            None => self
                .prompt_order
                .iter()
                .position(|g| g.raw_character_id.is_none() && g.character_id == 100001)
                .or_else(|| {
                    self.prompt_order
                        .iter()
                        .position(|g| g.raw_character_id.is_none() && g.character_id == 100000)
                })
                .or_else(|| {
                    self.prompt_order
                        .iter()
                        .position(|g| g.raw_character_id.is_none() && g.character_id != i64::MIN)
                })
                .unwrap_or(0),
        };
        &mut self.prompt_order[idx]
    }

    /// Toggle a block in a specific `prompt_order` group (used by the
    /// per-character order editor).
    pub fn set_block_enabled_in_group(
        &mut self,
        group: Option<usize>,
        identifier: &str,
        enabled: bool,
    ) {
        let g = self.ensure_group_at(group);
        match g.order.iter_mut().find(|e| e.identifier == identifier) {
            Some(e) => e.enabled = enabled,
            None => g.order.push(OrderEntry {
                identifier: identifier.to_string(),
                enabled,
            }),
        }
    }

    /// Move a block one step in a specific `prompt_order` group.
    pub fn move_block_in_group(
        &mut self,
        group: Option<usize>,
        identifier: &str,
        delta: i64,
    ) -> bool {
        let g = self.ensure_group_at(group);
        let Some(pos) = g.order.iter().position(|e| e.identifier == identifier) else {
            return false;
        };
        let next = pos as i64 + delta;
        if next < 0 || next as usize >= g.order.len() {
            return false;
        }
        g.order.swap(pos, next as usize);
        true
    }

    /// Add a copy of the chosen order as a per-character group; an existing
    /// group with the same numeric id is returned instead.
    pub fn add_order_group(&mut self, character_id: i64) -> usize {
        if let Some(i) = self
            .prompt_order
            .iter()
            .position(|g| g.raw_character_id.is_none() && g.character_id == character_id)
        {
            return i;
        }
        let order = self
            .ordered_blocks()
            .into_iter()
            .map(|(b, on)| OrderEntry {
                identifier: b.identifier.clone(),
                enabled: on,
            })
            .collect();
        self.prompt_order.push(OrderGroup {
            character_id,
            raw_character_id: None,
            order,
        });
        self.prompt_order.len() - 1
    }

    /// Enable or disable a block in the chosen order (inserting the entry
    /// at the end when the order lacks it). Block contents are untouched.
    #[cfg(test)]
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
    #[cfg(test)]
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

    /// Add a plain block to `prompts` without touching any order group;
    /// returns its new identifier.
    fn push_new_block(&mut self, name: &str, content: &str, role: &str) -> String {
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
            system_prompt: false,
            ..PromptBlock::default()
        });
        identifier
    }

    /// Add a plain system block at the end of the chosen global order;
    /// returns its new identifier.
    #[allow(dead_code)] // convenience wrapper used by tests
    pub fn add_block(&mut self, name: &str, content: &str, role: &str) -> String {
        self.add_block_in_group(None, name, content, role)
    }

    /// Add a plain block at the end of a specific `prompt_order` group
    /// (`None` or out of range appends to the chosen global/default group);
    /// returns its new identifier.
    pub fn add_block_in_group(
        &mut self,
        group: Option<usize>,
        name: &str,
        content: &str,
        role: &str,
    ) -> String {
        let identifier = self.push_new_block(name, content, role);
        let selected = group.filter(|i| *i < self.prompt_order.len());
        if let Some(i) = selected {
            self.prompt_order[i].order.push(OrderEntry {
                identifier: identifier.clone(),
                enabled: true,
            });
        } else {
            self.ensure_group().order.push(OrderEntry {
                identifier: identifier.clone(),
                enabled: true,
            });
        }
        identifier
    }

    /// Delete a block and its order entry. Markers (and `main`/`jailbreak`)
    /// cannot be deleted.
    pub fn delete_block(&mut self, identifier: &str) -> bool {
        let Some(pos) = self.prompts.iter().position(|b| b.identifier == identifier) else {
            return false;
        };
        // ST's isPromptDeletionAllowed: only a user prompt
        // (`system_prompt === false`) may be deleted.
        if self.prompts[pos].system_prompt {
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
    #[cfg(test)]
    pub fn dry_run_vars(&self) -> (Vec<(String, String)>, Vec<String>, Vec<String>) {
        self.dry_run_vars_for(None)
    }

    /// Like [`Self::dry_run_vars`], evaluated in the chosen order for
    /// `character_id` (per-character `prompt_order` groups included).
    pub fn dry_run_vars_for(
        &self,
        character_id: Option<i64>,
    ) -> (Vec<(String, String)>, Vec<String>, Vec<String>) {
        let mut state = crate::prompt::MacroState::new();
        let ctx = crate::prompt::Ctx::default();
        for (block, enabled) in self.ordered_blocks_for(character_id) {
            if !enabled {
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
    #[cfg(test)]
    pub fn toggle_variable(&mut self, var: &str) -> bool {
        self.toggle_variable_for(var, None)
    }

    /// Like [`Self::toggle_variable`], using the order selected for
    /// `character_id`.
    pub fn toggle_variable_for(&mut self, var: &str, character_id: Option<i64>) -> bool {
        let (values, _, _) = self.dry_run_vars_for(character_id);
        let current = values
            .iter()
            .find(|(n, _)| n == var)
            .map(|(_, v)| crate::prompt::truthy_value(v))
            .unwrap_or(false);
        let flipped = if current { "0" } else { "1" };
        let target = !current;
        let token = format!("{{{{ .{var} = {flipped} }}}}");
        // Assignment sites in chosen-order sequence.
        let order_ids: Vec<String> = match self.chosen_order_for(character_id) {
            Some(g) => g
                .order
                .iter()
                .filter(|e| e.enabled)
                .map(|e| e.identifier.clone())
                .collect(),
            None => self.prompts.iter().map(|b| b.identifier.clone()).collect(),
        };
        let mut sites: Vec<(usize, usize, usize)> = Vec::new(); // (prompt idx, lo, hi)
        for id in &order_ids {
            if let Some(idx) = self.prompts.iter().position(|b| &b.identifier == id) {
                for (lo, hi) in crate::prompt::assignment_sites(&self.prompts[idx].content, var) {
                    sites.push((idx, lo, hi));
                }
            }
        }
        // Rewrite the last site that actually controls the value: a later
        // assignment inside an inactive conditional branch does not. Verify
        // each candidate with the same dry run the variables panel uses and
        // restore the text if it did not produce the wanted value.
        for (idx, lo, hi) in sites.iter().rev().copied() {
            let original = self.prompts[idx].content.clone();
            self.prompts[idx].content.replace_range(lo..hi, &token);
            let (values, _, _) = self.dry_run_vars_for(character_id);
            let now = values
                .iter()
                .find(|(n, _)| n == var)
                .map(|(_, v)| crate::prompt::truthy_value(v))
                .unwrap_or(false);
            if now == target {
                return true;
            }
            self.prompts[idx].content = original;
        }
        // No usable site: append to the first assignments-only block in order.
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
        // Create a Variables block at the front of the selected order group.
        let mut idx = character_id
            .filter(|id| *id != 100000 && *id != 100001 && *id != i64::MIN)
            .and_then(|id| {
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id == id)
            })
            .or_else(|| {
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id == 100001)
            })
            .or_else(|| {
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id == 100000)
            })
            .or_else(|| {
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id != i64::MIN)
            });
        if idx.is_none() {
            if self.prompt_order.is_empty() {
                self.ensure_group();
            }
            idx = Some(
                self.prompt_order
                    .iter()
                    .position(|g| g.raw_character_id.is_none() && g.character_id != i64::MIN)
                    .unwrap_or(0),
            );
        }
        let identifier = self.push_new_block("Variables", &token, "system");
        if let Some(group) = idx.and_then(|i| self.prompt_order.get_mut(i)) {
            group.order.insert(
                0,
                OrderEntry {
                    identifier,
                    enabled: true,
                },
            );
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
/// and the `/presets` window all read it).
pub fn lint(p: &Preset) -> Vec<Lint> {
    lint_for(p, None)
}

/// Like [`lint`], checking the order selected for `character_id` (so lint
/// matches the prompt the active character would actually receive).
pub fn lint_for(p: &Preset, character_id: Option<i64>) -> Vec<Lint> {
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
        if !b.identifier.is_empty()
            && !seen.insert(b.identifier.as_str())
            && !dupes.contains(&b.identifier)
        {
            dupes.push(b.identifier.clone());
        }
    }
    for d in &dupes {
        out.push(mk_lint(
            LintLevel::Error,
            format!("duplicate prompt identifier '{d}' (the first one wins)"),
        ));
    }
    for g in &p.prompt_order {
        if let Some(raw) = &g.raw_character_id {
            out.push(mk_lint(
                LintLevel::Warn,
                format!(
                    "prompt_order group has non-numeric character_id {raw} (preserved, ignored)"
                ),
            ));
        }
    }
    // Roles the builder understands.
    for b in &p.prompts {
        if !b.role.is_empty() && !matches!(b.role.as_str(), "system" | "user" | "assistant") {
            out.push(mk_lint(
                LintLevel::Warn,
                format!(
                    "block '{}' has unknown role '{}' (expected system/user/assistant)",
                    b.name, b.role
                ),
            ));
        }
    }
    for b in &p.prompts {
        for t in &b.injection_trigger {
            if !triggers_known(std::slice::from_ref(t)) {
                out.push(mk_lint(
                    LintLevel::Warn,
                    format!(
                        "block '{}' has unknown injection trigger '{}' (expected {})",
                        b.name,
                        t,
                        INJECTION_TRIGGERS.join("/")
                    ),
                ));
            }
        }
    }
    // Order vs prompts.
    if let Some(group) = p.chosen_order_for(character_id) {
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
            "no prompt_order in the file: using SillyTavern's default order",
        ));
    }
    // Markers with content are ignored by ST semantics. `main`/`jailbreak`
    // are system prompts even if a file marks them, so their text is used.
    for b in &p.prompts {
        if b.marker
            && !matches!(b.identifier.as_str(), "main" | "jailbreak")
            && !b.content.trim().is_empty()
        {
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
    if p.field("max_context_unlocked") == Some(&json!(true)) {
        out.push(mk_lint(
            LintLevel::Note,
            "max_context_unlocked is a UI-only ST switch: the connection's context size is used",
        ));
    }
    if p.field_bool("function_calling").unwrap_or(false) {
        out.push(mk_lint(
            LintLevel::Note,
            "function_calling: tarpi offers its own built-in tools on chat-completion connections (config.yaml tools:), not preset tool definitions",
        ));
    }
    flag(p, &mut out, "enable_web_search", "web search");
    if let Some(bias) = p.field("bias_preset_selected") {
        let named = bias.as_str().unwrap_or("").trim();
        if !named.is_empty() && named != "Default (none)" {
            out.push(mk_lint(
                LintLevel::Warn,
                format!(
                    "logit bias preset '{named}' cannot be applied (no definitions in the file)"
                ),
            ));
        }
    }
    let group_prompt = p.field_str("new_group_chat_prompt").unwrap_or("").trim();
    let group_nudge = p.field_str("group_nudge_prompt").unwrap_or("").trim();
    let default_group_prompt = "[Start a new group chat. Group members: {{group}}]";
    let default_group_nudge = "[Write the next reply only as {{char}}.]";
    if (!group_prompt.is_empty() && group_prompt != default_group_prompt)
        || (!group_nudge.is_empty() && group_nudge != default_group_nudge)
    {
        out.push(mk_lint(
            LintLevel::Warn,
            "custom group-chat prompts are present; group chats are not supported yet",
        ));
    }
    out
}

/// The full lint: [`lint`] plus what only a dry run or a specific backend
/// kind can tell (sampler fields that would clamp/drop on that kind,
/// macro warnings, blocks left with `{{…}}` residue, unread variables).
/// `provider` may be `None` (sampler notes omitted). Pure and local — no
/// tokenize requests, no network.
#[cfg(test)]
pub fn lint_full(p: &Preset, provider: Option<&dyn crate::conn::Provider>) -> Vec<Lint> {
    lint_full_for(p, provider, None)
}

/// Like [`lint_full`], for the order selected for `character_id`.
pub fn lint_full_for(
    p: &Preset,
    provider: Option<&dyn crate::conn::Provider>,
    character_id: Option<i64>,
) -> Vec<Lint> {
    let mut out = lint_for(p, character_id);
    if let Some(provider) = provider {
        let m = sampler_map(p, provider);
        for c in &m.clamped {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("on {}: {c}", provider.label()),
            ));
        }
        for d in &m.dropped {
            out.push(mk_lint(
                LintLevel::Warn,
                format!("on {}: {d}", provider.label()),
            ));
        }
    }
    let (_values, warnings, unassigned) = p.dry_run_vars_for(character_id);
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
    for (block, enabled) in p.ordered_blocks_for(character_id) {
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
    out
}

pub fn lint_errors(lints: &[Lint]) -> usize {
    lints.iter().filter(|l| l.level == LintLevel::Error).count()
}

// -------------------------------------------------------------------- storage

fn preset_store(dir: &Path) -> crate::store::Store<Preset> {
    crate::store::Store::<Preset>::new(dir, "json", crate::store::IdRule::Path)
}

fn default_dir_in(root: &StorageRoot) -> Result<PathBuf> {
    root.presets_dir()
        .ok_or_else(|| anyhow!("no config directory on this system"))
}

fn default_dir() -> Result<PathBuf> {
    default_dir_in(&config::storage_root())
}

/// Every saved preset in `dir`, sorted by name. A file that cannot be read
/// or parsed is skipped (its neighbors are unaffected).
pub fn list_in_reporting(dir: &Path) -> (Vec<Preset>, Vec<String>) {
    let (items, errors) = preset_store(dir).load_all_reporting();
    let mut out: Vec<Preset> = items.into_iter().map(|(_, p)| p).collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    (out, errors)
}

pub fn list_in(dir: &Path) -> Vec<Preset> {
    list_in_reporting(dir).0
}

/// Metadata fingerprint of a preset's file as it is now: `(size,
/// mtime-nanos)` from one `stat`, never a read (`None`: file gone).
/// Change detection only — callers reload on mismatch, they never
/// trust the fingerprint as content identity.
pub fn disk_fingerprint_in(dir: &Path, id: &str) -> Option<(u64, u128)> {
    let path = preset_store(dir).path_of(id).ok()?;
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// `disk_fingerprint_in` in the configured presets folder.
#[allow(dead_code)] // compatibility wrapper; app paths use a StorageRoot
pub fn disk_fingerprint(id: &str) -> Option<(u64, u128)> {
    disk_fingerprint_in(&default_dir().ok()?, id)
}

pub fn load_in(dir: &Path, id: &str) -> Option<Preset> {
    if id == NONE_ID {
        return Some(none_preset_in(dir));
    }
    preset_store(dir).load(id).ok()
}

/// Delete a preset file from `dir` (test-only helper; production
/// deletion goes through the writer actor in `remove_async`).
#[cfg(test)]
pub fn remove_in(dir: &Path, id: &str) -> Result<()> {
    if id == NONE_ID {
        bail!("the built-in none preset cannot be deleted");
    }
    preset_store(dir).delete(id)
}

/// Write a preset to its file in `dir` (creating the folder if needed),
/// assigning it an id when it has none.
pub fn save_in(dir: &Path, p: &mut Preset) -> Result<()> {
    let store = preset_store(dir);
    if p.id.trim().is_empty() {
        p.id = store.unique_seq(&crate::store::slug(&p.name, "preset", 48), &[NONE_ID]);
    }
    store.save(p)
}

// ---- the configured folder (`~/.config/tarpi/presets/`)

pub fn list_reporting_in(root: &StorageRoot) -> (Vec<Preset>, Vec<String>) {
    match root.presets_dir() {
        Some(d) => list_in_reporting(&d),
        None => (Vec::new(), Vec::new()),
    }
}

pub fn list_reporting() -> (Vec<Preset>, Vec<String>) {
    list_reporting_in(&config::storage_root())
}

pub fn list() -> Vec<Preset> {
    list_reporting().0
}

static LIST_CACHE: CacheSlot<String, std::sync::Arc<Vec<Preset>>> = CacheSlot::new();

/// [`list_in`] with a cache for an explicit root.
pub fn list_cached_in(root: &StorageRoot) -> std::sync::Arc<Vec<Preset>> {
    let Some(dir) = root.presets_dir() else {
        return std::sync::Arc::new(Vec::new());
    };
    let before = cache_dir_fingerprint(&dir, "json");
    let key = format!("{}|{:?}", root.key("presets"), before);
    if let Some(hit) = LIST_CACHE.get(&key) {
        return hit;
    }
    let presets = std::sync::Arc::new(list_in(&dir));
    if cache_dir_fingerprint(&dir, "json") == before {
        LIST_CACHE.set(key, presets.clone());
    }
    presets
}

/// Async facade over `save`, through the preset file's writer actor.
/// Byte-identical output to `save_in` (same pretty JSON + trailing newline).
pub async fn save_async(services: &crate::services::Services, p: &Preset) -> Result<()> {
    let dir = default_dir_in(&services.root())?;
    let mut p = p.clone();
    // Id assignment scans the folder: keep that (and the serialize)
    // off the caller's task.
    let (path, text) = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || -> Result<(PathBuf, String)> {
            let store = preset_store(&dir);
            if p.id.trim().is_empty() {
                p.id = store.unique_seq(&crate::store::slug(&p.name, "preset", 48), &[NONE_ID]);
            }
            let path = store.path_of(&p.id)?;
            let text = String::from_utf8(store.encode(&p)?)?;
            Ok((path, text))
        })
        .await
        .map_err(|e| anyhow!(e))??
    };
    let writer = services.writer_for(&path);
    crate::services::flush_outcome(
        writer
            .write_bytes_and_flush(text.into_bytes(), std::time::Duration::from_secs(2))
            .await,
    )
}

/// Async facade over `remove`, through the preset file's writer actor.
pub async fn remove_async(services: &crate::services::Services, id: &str) -> Result<()> {
    if id == NONE_ID {
        bail!("the built-in none preset cannot be deleted");
    }
    let path = preset_store(&default_dir_in(&services.root())?).path_of(id)?;
    services
        .writer_for(&path)
        .delete()
        .await
        .map_err(|e| anyhow!(e))
}

/// The id in `dir/active`, if one is chosen.
pub fn active_id_in(dir: &Path) -> Option<String> {
    crate::store::ActivePointer::new(dir.join("active"))
        .read()
        .ok()
        .flatten()
}

/// The preset in use in `dir` (loaded fresh), if its file is still there.
pub fn current_in(dir: &Path) -> Option<Preset> {
    active_id_in(dir).and_then(|id| load_in(dir, &id))
}

pub fn set_active_in(dir: &Path, id: Option<&str>) -> Result<()> {
    let pointer = crate::store::ActivePointer::new(dir.join("active"));
    match id {
        Some(id) => pointer.write(id),
        None => pointer.clear(),
    }
}

/// The id in `presets/active`, if one is chosen.
#[allow(dead_code)] // compatibility wrapper; app paths use a StorageRoot
pub fn active_id() -> Option<String> {
    config::presets_dir().and_then(|d| active_id_in(&d))
}

/// The preset in use (loaded fresh), if its file is still there.
#[allow(dead_code)] // compatibility wrapper; app paths use a StorageRoot
pub fn current() -> Option<Preset> {
    config::presets_dir().and_then(|d| current_in(&d))
}

// --------------------------------------------------------------------- import

/// Parse preset JSON text under `name` (the id is assigned on save).
pub fn parse_text(text: &str, name: &str) -> Result<Preset> {
    let v = parse_preset_json(text, "the preset file is not valid JSON")?;
    Ok(Preset::from_value(&v, name))
}

/// Add a preset made elsewhere to `dir`. An identical one (same canonical
/// content) is skipped; with `overwrite`, a saved preset of the same name
/// is replaced instead of getting a second file.
pub fn import_in(dir: &Path, mut p: Preset, overwrite: bool) -> Result<Imported> {
    if p.prompts.len() > MAX_BLOCKS {
        bail!("{} prompt blocks (max {})", p.prompts.len(), MAX_BLOCKS);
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
    p.id = preset_store(dir).unique_seq(&crate::store::slug(&p.name, "preset", 48), &[NONE_ID]);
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
/// Import preset JSON already in memory (the unified `/import`):
/// `stem` names an unnamed preset, as the file name would.
pub fn import_bytes_in(
    dir: &Path,
    bytes: &[u8],
    stem: &str,
    name: Option<&str>,
    overwrite: bool,
) -> Result<Imported> {
    if bytes.len() as u64 > MAX_PRESET_BYTES {
        bail!(
            "{} is {} bytes (max {}); refusing to read it as a preset",
            stem,
            bytes.len(),
            MAX_PRESET_BYTES
        );
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    import_text_in(dir, &text, stem, name, overwrite)
}

fn import_text_in(
    dir: &Path,
    text: &str,
    stem: &str,
    name: Option<&str>,
    overwrite: bool,
) -> Result<Imported> {
    let given = name.map(|n| n.trim()).filter(|n| !n.is_empty());
    let mut p = parse_text(text, given.unwrap_or(""))?;
    if given.is_none() && p.name == "preset" {
        p.name = stem.to_string();
    }
    if p.prompts.len() > MAX_BLOCKS {
        bail!("{} prompt blocks (max {})", p.prompts.len(), MAX_BLOCKS);
    }
    import_in(dir, p, overwrite)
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
        let mut s = format!(
            "{} sampler setting{} applied",
            self.sets.len(),
            if self.sets.len() == 1 { "" } else { "s" }
        );
        if !self.extra_fields.is_empty() {
            s.push_str(&format!(
                ", {} extra field{} merged",
                self.extra_fields.len(),
                if self.extra_fields.len() == 1 {
                    ""
                } else {
                    "s"
                }
            ));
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
        let Some(raw) = p.field_f64(st_key) else {
            return;
        };
        let Some((key, d)) = target_keys
            .iter()
            .filter_map(|k| def(k).map(|d| (*k, d)))
            .next()
        else {
            out.dropped.push(format!(
                "{st_key} (no such setting on {})",
                provider.label()
            ));
            return;
        };
        let snapped = d.snap(raw);
        if snapped
            .as_f64()
            .map(|s| (s - raw).abs() > 1e-9)
            .unwrap_or(false)
        {
            out.clamped.push(format!("{key} {raw} -> {}", snapped));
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
    let stream = if p.stream_openai_set {
        Some(p.stream_openai)
    } else {
        p.stream_openai.then_some(true)
    };
    if let Some(stream) = stream {
        if def("stream").is_some() {
            out.sets.push(("stream".into(), json!(stream)));
        } else {
            out.dropped.push(format!(
                "stream_openai (no such setting on {})",
                provider.label()
            ));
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
                    out.dropped.push(format!(
                        "{key} (no extra-fields setting on {})",
                        provider.label()
                    ));
                }
            }
        }
    }
    if let Some(bias) = p.field("logit_bias") {
        if bias.is_object() && def("extra_body").is_some() {
            out.extra_fields
                .push(("logit_bias".to_string(), bias.clone()));
        } else if bias.is_object() {
            out.dropped.push(format!(
                "logit_bias (no extra-fields setting on {})",
                provider.label()
            ));
        }
    }
    if p.field("n")
        .is_some_and(|v| v.as_f64().map(|n| n != 1.0).unwrap_or(false))
    {
        out.dropped
            .push("n (use swipes for another reply)".to_string());
    }
    if let Some(bias) = p.field_str("bias_preset_selected") {
        let named = bias.trim();
        if !named.is_empty() && named != "Default (none)" {
            out.dropped.push(format!(
                "logit bias preset '{named}' (no definitions in the file)"
            ));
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
                map.dropped
                    .push(format!("{k} (nowhere to put it on {})", provider.label()));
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
                        map.clamped
                            .push(format!("{bucket} replaced (it was not a JSON object)"));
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
    conn.preset_id = if p.id.trim().is_empty() {
        p.name.clone()
    } else {
        p.id.clone()
    };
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
    "n_predict",
    "num_predict",
    "stream",
    "reasoning_effort",
    "verbosity",
    "logit_bias",
];

/// Extra-body keys a preset application may have merged.
const KNOWN_EXTRA_KEYS: &[&str] = &["reasoning_effort", "verbosity", "logit_bias"];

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
    clear_preset_samplers_from(None, conn, old_name);
}

/// Like [`clear_preset_samplers`], resolving the previous preset from `dir`
/// (the services storage root) instead of the process-global config folder.
pub fn clear_preset_samplers_in(dir: &Path, conn: &mut crate::conn::Connection, old_name: &str) {
    clear_preset_samplers_from(Some(dir), conn, old_name);
}

fn clear_preset_samplers_from(
    dir: Option<&Path>,
    conn: &mut crate::conn::Connection,
    old_name: &str,
) {
    if old_name.trim().is_empty() {
        return;
    }
    let Some(provider) = conn.provider() else {
        conn.preset_stamp.clear();
        conn.preset_id.clear();
        return;
    };
    // Resolve by ID first (preset names can change after application), then
    // fall back to a display-name match for older api.yaml stamps.
    let all = match dir {
        Some(d) => list_in(d),
        None => list(),
    };
    let old = if conn.preset_id.trim().is_empty() {
        None
    } else {
        all.iter().find(|p| p.id == conn.preset_id).cloned()
    }
    .or_else(|| {
        all.iter()
            .find(|p| p.id == old_name || p.name == old_name)
            .cloned()
    });
    let (keys, extra_keys): (Vec<String>, Vec<String>) = match &old {
        Some(p) => {
            let m = sampler_map(p, provider);
            (
                m.sets.iter().map(|(k, _)| k.clone()).collect(),
                m.extra_fields.iter().map(|(k, _)| k.clone()).collect(),
            )
        }
        None => (
            KNOWN_SAMPLER_KEYS.iter().map(|s| s.to_string()).collect(),
            KNOWN_EXTRA_KEYS.iter().map(|s| s.to_string()).collect(),
        ),
    };
    for k in &keys {
        conn.params.remove(k);
    }
    if !extra_keys.is_empty() && provider.params().iter().any(|d| d.key == "extra_body") {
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
    conn.preset_stamp.clear();
    conn.preset_id.clear();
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
        // ST's sanitizeServiceSettings adds the missing default system prompts.
        assert_eq!(p.prompts.len(), 15, "4 in file + 11 missing ST defaults");
        // 100001 wins over 100000; prompts[].enabled=false does not disable.
        let blocks = p.ordered_blocks();
        let names: Vec<&str> = blocks.iter().map(|(b, _)| b.identifier.as_str()).collect();
        assert_eq!(&names[..3], ["rule-a", "rule-b", "main"]);
        assert!(blocks[0].1);
        assert!(!blocks[1].1);
        assert_eq!(p.field_f64("temperature"), Some(1.0));
        assert_eq!(p.field_f64("top_k"), Some(64.0));
        assert_eq!(p.regex_scripts.len(), 1);
        assert_eq!(p.regex_scripts[0].script_name, "Voyage - Header");
        assert_eq!(p.regex_scripts[0].placement, vec![2]);
        assert!(p.regex_scripts[0].markdown_only);
    }

    #[test]
    fn trigger_matching_trims_whitespace_and_is_shared_with_lorebook() {
        assert!(trigger_matches(&[" swipe ".into()], "swipe"));
        assert!(triggers_known(&[" swipe ".into()]));
        assert!(!trigger_matches(&["swipe".into()], "regenerate"));
    }

    #[test]
    fn character_order_is_used_by_dry_run_and_lint() {
        let v = json!({
            "prompts": [
                {"identifier":"g","name":"Global var","role":"system","content":"{{ .x = 1 }}","marker":false},
                {"identifier":"c","name":"Char var","role":"system","content":"{{ .x = 2 }}","marker":false}
            ],
            "prompt_order": [
                {"character_id":100001,"order":[{"identifier":"g","enabled":true},{"identifier":"c","enabled":false}]},
                {"character_id":7,"order":[{"identifier":"g","enabled":false},{"identifier":"c","enabled":true},{"identifier":"missing","enabled":true}]}
            ]
        });
        let p = Preset::from_value(&v, "Chars");
        assert_eq!(p.dry_run_vars().0[0].1, "1");
        assert_eq!(p.dry_run_vars_for(Some(7)).0[0].1, "2");
        let global = lint(&p);
        let char_lint = lint_for(&p, Some(7));
        assert!(!global.iter().any(|l| l.msg.contains("'missing'")));
        assert!(char_lint.iter().any(|l| l.msg.contains("'missing'")));
        // Toggling variable follows the character's order too.
        let mut p2 = p.clone();
        assert!(p2.toggle_variable_for("x", Some(7)));
        let text = p2.block("c").unwrap().content.clone();
        assert!(text.contains("= 0") || text.contains("= 1"), "{text}");
        let text_g = p2.block("g").unwrap().content.clone();
        assert_eq!(text_g, "{{ .x = 1 }}", "global block untouched");
    }

    #[test]
    fn native_character_ids_are_stable_and_distinct_from_st_ids() {
        let a = crate::character::native_character_id("Alice.png");
        let b = crate::character::native_character_id("alice.png");
        assert_eq!(a, b);
        assert_ne!(a, crate::character::native_character_id("Bob.png"));
        assert!(a > 1_000_000_000);
        let ch = crate::character::Character {
            name: "Alice".into(),
            avatar: "Alice.png".into(),
            ..Default::default()
        };
        assert_eq!(ch.effective_character_id(), Some(a));
        let explicit = crate::character::Character {
            character_id: Some(7),
            ..ch
        };
        assert_eq!(explicit.effective_character_id(), Some(7));
    }

    #[test]
    fn non_numeric_prompt_order_groups_are_preserved_and_ignored() {
        let v = json!({
            "prompts": [{"identifier":"a","name":"A","content":"x"}],
            "prompt_order": [
                {"character_id":"custom-id","order":[{"identifier":"a","enabled":true}]},
                {"character_id":100001,"order":[{"identifier":"a","enabled":false}]}
            ]
        });
        let mut p = Preset::from_value(&v, "P");
        assert_eq!(p.prompt_order[0].character_id, i64::MIN);
        assert_eq!(p.prompt_order[0].raw_character_id, Some(json!("custom-id")));
        let chosen = p.ordered_blocks_for(None);
        assert_eq!(chosen.len(), 1);
        assert!(!chosen[0].1, "global group is used");
        let out = p.to_value();
        assert_eq!(out["prompt_order"][0]["character_id"], json!("custom-id"));
        let joined = lint(&p)
            .iter()
            .map(|l| l.msg.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("non-numeric character_id"), "{joined}");
        let idx = p.add_order_group(7);
        p.set_block_enabled_in_group(Some(idx), "a", true);
        assert_eq!(p.ordered_blocks_for(Some(7))[0].1, true);
        assert_eq!(p.ordered_blocks_for(None)[0].1, false);
        assert_eq!(p.ordered_blocks_in_group(Some(idx)).len(), 1);
        assert_eq!(p.prompt_order[idx].label(), "character 7");
    }

    #[test]
    fn per_character_prompt_order_group_wins_over_global() {
        let mut v = voyage_like();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier": "char-only", "name": "Char only", "role": "system",
            "content": "For character 7.", "system_prompt": false, "marker": false
        }));
        v["prompt_order"].as_array_mut().unwrap().push(json!({
            "character_id": 7,
            "order": [
                {"identifier": "char-only", "enabled": true},
                {"identifier": "main", "enabled": true}
            ]
        }));
        let p = Preset::from_value(&v, "Voyage");
        // Without a matching character, the global 100001 order is used.
        let global: Vec<&str> = p
            .ordered_blocks()
            .iter()
            .map(|(b, _)| b.identifier.as_str())
            .collect();
        assert_eq!(&global[..3], ["rule-a", "rule-b", "main"]);
        assert!(!global.contains(&"char-only"));
        // The matching character gets its own order.
        let blocks = p.ordered_blocks_for(Some(7));
        let names: Vec<&str> = blocks.iter().map(|(b, _)| b.identifier.as_str()).collect();
        assert_eq!(names, ["char-only", "main"]);
        // Non-matching characters and dummy ids fall back to the global order.
        for id in [Some(8), Some(100000), Some(100001), None] {
            let names: Vec<&str> = p
                .ordered_blocks_for(id)
                .iter()
                .map(|(b, _)| b.identifier.as_str())
                .collect();
            assert_eq!(names, global, "{id:?}");
        }
        // The per-character group survives a round trip.
        let again = Preset::from_value(&p.to_value(), "Voyage");
        let names: Vec<&str> = again
            .ordered_blocks_for(Some(7))
            .iter()
            .map(|(b, _)| b.identifier.as_str())
            .collect();
        assert_eq!(names, ["char-only", "main"]);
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
        src.as_object_mut()
            .unwrap()
            .insert("future_top".into(), json!({"x": 1}));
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
        for want in [
            "main",
            "charDescription",
            "charPersonality",
            "scenario",
            "personaDescription",
            "chatHistory",
            "jailbreak",
        ] {
            assert!(
                ids.contains(&want),
                "starter blocks missing {want}: {ids:?}"
            );
        }
        assert_eq!(st.ordered_blocks().len(), st.prompts.len());
        assert!(st.ordered_blocks().iter().all(|(_, on)| *on));
        // Items 3/9: none's formats resolve through the macro table
        // (not literal "{0}") and it sends no new-chat prompt.
        let none = none_preset();
        assert_eq!(none.scenario_format, "{{scenario}}");
        assert_eq!(none.personality_format, "{{personality}}");
        assert_eq!(
            none.wi_format, "{0}",
            "wi format keeps the ST {{0}} placeholder"
        );
        assert!(none.new_chat_prompt.is_empty());
        // Item 11: PromptBlock::default matches the file parser.
        let b = PromptBlock::default();
        assert_eq!(
            (
                b.role.as_str(),
                b.injection_depth,
                b.injection_order,
                b.system_prompt
            ),
            ("system", 4, 100, true)
        );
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
        let ids: Vec<&str> = p
            .ordered_blocks()
            .iter()
            .map(|(b, _)| b.identifier.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b"], "duplicate order entry emitted once");
        let joined = lint(&p)
            .iter()
            .map(|l| l.msg.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("more than once"), "{joined}");
    }

    #[test]
    fn lint_flags_empty_prompts_and_bad_roles() {
        let p = Preset::default();
        let joined = lint(&p)
            .iter()
            .map(|l| l.msg.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("no prompt blocks"), "{joined}");
        let v = json!({
            "prompts": [{"identifier":"a","name":"A","role":"narrator","content":"x"}],
            "prompt_order": [{"character_id":100001,"order":[{"identifier":"a","enabled":true}]}]
        });
        let p = Preset::from_value(&v, "T");
        let joined = lint(&p)
            .iter()
            .map(|l| l.msg.clone())
            .collect::<Vec<_>>()
            .join("\n");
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
        assert!(
            !c.params.contains_key("temperature"),
            "temperature cleared: {:?}",
            c.params
        );
        assert!(
            !c.params.contains_key("top_k"),
            "top_k cleared: {:?}",
            c.params
        );
    }

    #[test]
    fn load_in_refuses_traversal_and_oversized_files() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-preset-load-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("big.json"),
            vec![b'x'; (MAX_PRESET_BYTES + 1) as usize],
        )
        .unwrap();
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
        assert_eq!(p.prompts.len(), 14, "2 in file + 12 missing ST defaults");
        assert_eq!(p.prompts[0].content, "");
        assert_eq!(p.prompts[0].injection_depth, 4);
        assert_eq!(p.prompts[1].role, "system");
        assert_eq!(p.names_behavior, 0);
        assert_eq!(p.field_f64("temperature"), None);
        // Name fallbacks.
        assert_eq!(
            Preset::from_value(&json!({"name":"InFile"}), "").name,
            "InFile"
        );
        assert_eq!(Preset::from_value(&json!({}), "").name, "preset");
        assert_eq!(
            Preset::from_value(&json!({"name":"InFile"}), "Given").name,
            "Given"
        );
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
        // Stock defaults (media_inlining true) stay quiet; bias "Default (none)"
        // stays quiet too.
        assert!(!joined.contains("media inlining"), "{joined}");
        assert!(!joined.contains("logit bias"), "{joined}");
        assert!(!joined.contains("group-chat"), "{joined}");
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
        assert_eq!(
            values,
            vec![
                ("setting_scene".to_string(), "1".to_string()),
                ("setting_adult".to_string(), "0".to_string()),
            ]
        );
        assert!(warnings.is_empty() && unassigned.is_empty());
        // Toggling rewrites the *last* assignment site (the Option block).
        assert!(p.toggle_variable("setting_scene"));
        assert_eq!(p.block("opt").unwrap().content, "{{ .setting_scene = 0 }}");
        assert_eq!(p.dry_run_vars().0[0].1, "0");
        // Toggling a var with no Option site rewrites the Variables block.
        assert!(p.toggle_variable("setting_adult"));
        assert!(p
            .block("vars")
            .unwrap()
            .content
            .contains("{{ .setting_adult = 1 }}"));
        // A brand-new var lands in the Variables block too.
        assert!(p.toggle_variable("setting_new"));
        assert!(p
            .block("vars")
            .unwrap()
            .content
            .contains("{{ .setting_new = 1 }}"));
        assert!(p
            .dry_run_vars()
            .0
            .iter()
            .any(|(n, v)| n == "setting_new" && v == "1"));
    }

    #[test]
    fn toggle_variable_skips_assignments_in_inactive_branches() {
        let v = json!({
            "prompts": [
                {"identifier":"vars","name":"Vars","role":"system",
                 "content":"{{ .x = 0 }}\n{{ .cond = 0 }}","marker":false},
                {"identifier":"maybe","name":"Maybe","role":"system",
                 "content":"{{ if .cond }}{{ .x = 1 }}{{ /if }}","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"vars","enabled":true},
                {"identifier":"maybe","enabled":true}
            ]}]
        });
        let mut p = Preset::from_value(&v, "T");
        let before_rule = p.block("maybe").unwrap().content.clone();
        assert_eq!(p.dry_run_vars().0[0], ("x".to_string(), "0".to_string()));
        assert!(p.toggle_variable("x"));
        assert_eq!(
            p.dry_run_vars().0[0],
            ("x".to_string(), "1".to_string()),
            "the active assignment site was rewritten"
        );
        assert_eq!(
            p.block("maybe").unwrap().content,
            before_rule,
            "the inactive branch was left alone"
        );
        assert!(p.block("vars").unwrap().content.contains("{{ .x = 1 }}"));

        // Compound updates are toggleable too: rewrite the update as a set.
        let v = json!({
            "prompts": [{"identifier":"inc","name":"Inc","role":"system",
                         "content":"{{ .n += 1 }}","marker":false}],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"inc","enabled":true}
            ]}]
        });
        let mut p = Preset::from_value(&v, "T");
        assert_eq!(p.dry_run_vars().0[0], ("n".to_string(), "1".to_string()));
        assert!(p.toggle_variable("n"));
        assert_eq!(p.dry_run_vars().0[0], ("n".to_string(), "0".to_string()));
        assert!(p.block("inc").unwrap().content.contains("{{ .n = 0 }}"));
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
    fn toggle_variable_creates_the_block_in_the_character_order_group() {
        let v = json!({
            "prompts": [{"identifier":"c","name":"Char","role":"system","content":"hello","marker":false}],
            "prompt_order": [
                {"character_id":100001,"order":[{"identifier":"c","enabled":true}]},
                {"character_id":7,"order":[{"identifier":"c","enabled":true}]}
            ]
        });
        let mut p = Preset::from_value(&v, "P");
        assert!(p.toggle_variable_for("fresh", Some(7)));
        let char_values = p.dry_run_vars_for(Some(7)).0;
        assert!(char_values.iter().any(|(n, v)| n == "fresh" && v == "1"));
        assert!(p.dry_run_vars().0.iter().all(|(n, _)| n != "fresh"));
        let blocks = p.ordered_blocks_for(Some(7));
        assert_eq!(blocks[0].0.name, "Variables");
    }

    #[test]
    fn group_operations_without_an_index_use_the_chosen_global_group() {
        let v = json!({
            "prompts": [
                {"identifier":"a","name":"A","content":"x","marker":false},
                {"identifier":"b","name":"B","content":"y","marker":false}
            ],
            "prompt_order": [
                {"character_id":7,"order":[{"identifier":"a","enabled":true}]},
                {"character_id":100001,"order":[
                    {"identifier":"a","enabled":true},
                    {"identifier":"b","enabled":true}
                ]}
            ]
        });
        let mut p = Preset::from_value(&v, "P");
        p.set_block_enabled_in_group(None, "a", false);
        assert!(!p.prompt_order[1].order[0].enabled);
        assert!(p.prompt_order[0].order[0].enabled);
        assert!(p.move_block_in_group(None, "b", -1));
        assert_eq!(p.prompt_order[1].order[0].identifier, "b");
    }

    #[test]
    fn block_order_operations() {
        let mut p = Preset::from_value(&voyage_like(), "Voyage");
        p.set_block_enabled("rule-b", true);
        assert!(p.ordered_blocks()[1].1);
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
    fn stream_openai_is_mapped_when_present_and_not_invented_when_absent() {
        let provider = crate::conn::openai::OpenAi;
        let present = Preset::from_value(&json!({"stream_openai": false, "prompts": []}), "T");
        let m = sampler_map(&present, &provider);
        assert!(
            m.sets
                .iter()
                .any(|(k, v)| k == "stream" && v == &json!(false)),
            "{:?}",
            m.sets
        );
        assert_eq!(present.to_value()["stream_openai"], json!(false));

        let absent = Preset::from_value(&json!({"prompts": []}), "T");
        let m = sampler_map(&absent, &provider);
        assert!(!m.sets.iter().any(|(k, _)| k == "stream"), "{:?}", m.sets);
        assert!(
            absent.to_value().get("stream_openai").is_none(),
            "an absent stream_openai must not be invented on save"
        );
        assert!(Preset::starter().to_value().get("stream_openai").is_none());

        // A programmatically built preset can still ask for streaming, and a
        // later programmatic change wins over the parsed field.
        let mut manual = Preset::default();
        manual.stream_openai = true;
        let m = sampler_map(&manual, &provider);
        assert!(
            m.sets
                .iter()
                .any(|(k, v)| k == "stream" && v == &json!(true)),
            "{:?}",
            m.sets
        );
        let mut changed = present;
        changed.stream_openai = true;
        let m = sampler_map(&changed, &provider);
        assert!(
            m.sets
                .iter()
                .any(|(k, v)| k == "stream" && v == &json!(true)),
            "{:?}",
            m.sets
        );
    }

    #[test]
    fn clear_preset_samplers_in_uses_the_given_presets_folder() {
        let root = scratch("rootclear");
        let dir = root.join("presets");
        let mut p = Preset::from_value(
            &json!({
                "temperature": 1.2,
                "top_k": 64,
                "stream_openai": false,
                "reasoning_effort": "high",
                "prompts": []
            }),
            "RootPreset",
        );
        p.id = "root-preset".into();
        save_in(&dir, &mut p).unwrap();
        let mut c = crate::conn::Connection::new("openai", "x").unwrap();
        apply_to_connection(&p, &mut c);
        assert_eq!(c.params.get("temperature"), Some(&json!(1.2)));
        assert_eq!(c.params.get("stream"), Some(&json!(false)));
        assert_eq!(c.preset_id, "root-preset");

        clear_preset_samplers_in(&dir, &mut c, "RootPreset");
        for k in ["temperature", "top_k", "stream", "extra_body"] {
            assert!(
                !c.params.contains_key(k),
                "{k} should clear: {:?}",
                c.params
            );
        }
        assert!(c.preset_stamp.is_empty() && c.preset_id.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn add_block_in_group_appends_to_the_selected_order() {
        let v = json!({
            "prompts": [{"identifier":"c","name":"C","content":"hi","marker":false}],
            "prompt_order": [
                {"character_id":100001,"order":[{"identifier":"c","enabled":true}]},
                {"character_id":7,"order":[{"identifier":"c","enabled":true}]}
            ]
        });
        let mut p = Preset::from_value(&v, "P");
        let id = p.add_block_in_group(Some(1), "Only char", "x", "system");
        assert!(p.prompt_order[1].order.iter().any(|e| e.identifier == id));
        assert!(!p.prompt_order[0].order.iter().any(|e| e.identifier == id));
        let global = p.add_block("Global", "y", "system");
        assert!(p.prompt_order[0]
            .order
            .iter()
            .any(|e| e.identifier == global));
        assert!(!p.prompt_order[1]
            .order
            .iter()
            .any(|e| e.identifier == global));
    }

    #[test]
    fn saves_refuse_oversized_presets_and_loads_refuse_too_many_blocks() {
        let root = scratch("caps-save");
        let dir = root.join("presets");
        let mut p = Preset::from_value(&json!({"prompts": []}), "Huge");
        p.prompts[0].content = "x".repeat(MAX_PRESET_BYTES as usize + 100);
        p.id = "huge".into();
        assert!(save_in(&dir, &mut p).is_err());
        assert!(!dir.join("huge.json").exists());

        let many = json!({
            "prompts": (0..=MAX_BLOCKS)
                .map(|i| json!({"identifier": format!("b{i}"), "name": format!("B{i}")}))
                .collect::<Vec<_>>()
        });
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("many.json"), many.to_string()).unwrap();
        assert!(load_in(&dir, "many").is_none());
        let mut too_many = Preset::from_value(&many, "Many");
        too_many.id = "many2".into();
        assert!(save_in(&dir, &mut too_many).is_err());
        let _ = std::fs::remove_dir_all(&root);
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
        assert!(
            m.clamped.iter().any(|c| c.contains("temperature")),
            "{:?}",
            m.clamped
        );
        assert!(
            m.dropped.iter().any(|d| d.starts_with("n ")),
            "{:?}",
            m.dropped
        );
        assert!(
            m.dropped.iter().any(|d| d.contains("Custom Bias")),
            "{:?}",
            m.dropped
        );
        assert_eq!(
            m.extra_fields,
            vec![("reasoning_effort".to_string(), json!("high"))]
        );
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
        let extra: Value = serde_json::from_str(c.params["extra_body"].as_str().unwrap()).unwrap();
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
        assert!(!serde_yaml::to_string(&plain)
            .unwrap()
            .contains("preset_stamp"));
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
        let joined = lints
            .iter()
            .map(|l| l.msg.clone())
            .collect::<Vec<_>>()
            .join("\n");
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
        assert!(!none.apply_samplers);
        // Not deletable, and refusing leaves no trace.
        assert!(remove_in(&dir, NONE_ID).is_err());
        // Saving edits is its backing store: load prefers it, the file
        // listing still excludes it, and load_in("none") sees the edits.
        let mut edited = none.clone();
        edited.prompts[0].content = "Be yourself.".to_string();
        save_in(&dir, &mut edited).unwrap();
        assert_eq!(
            load_in(&dir, NONE_ID).unwrap().prompts[0].content,
            "Be yourself."
        );
        assert!(
            list_in(&dir).is_empty(),
            "none.json is not a listed preset file"
        );
        // A file preset can never take the reserved id.
        let imported = import_in(&dir, Preset::from_value(&voyage_like(), "none"), false).unwrap();
        assert_ne!(imported.id(), NONE_ID);
        // Activating none round-trips through the pointer like any preset.
        set_active_in(&dir, Some(NONE_ID)).unwrap();
        assert_eq!(current_in(&dir).unwrap().id, NONE_ID);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn import_file_enforces_caps() {
        let root = scratch("cap");
        let dir = root.join("presets");
        // Too many blocks.
        let many = json!({"prompts": (0..(MAX_BLOCKS + 1)).map(|i| json!({"identifier": format!("b{i}")})).collect::<Vec<_>>()});
        assert!(import_bytes_in(&dir, many.to_string().as_bytes(), "many", None, false).is_err());
        // Broken JSON is a clean error, nothing saved.
        assert!(import_bytes_in(&dir, b"{nope", "bad", None, false).is_err());
        assert!(list_in(&dir).is_empty());
        // A good file imports under its stem name.
        let out = import_bytes_in(
            &dir,
            voyage_like().to_string().as_bytes(),
            "My Preset",
            None,
            false,
        )
        .unwrap();
        assert!(matches!(out, Imported::Added(_)));
        assert_eq!(load_in(&dir, out.id()).unwrap().name, "My Preset");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preset_parsing_accepts_a_bom_and_rejects_non_objects() {
        let p = parse_text("\u{feff}{\"prompts\": []}", "Bom").unwrap();
        assert_eq!(p.name, "Bom");
        assert!(parse_text("[]", "list").is_err());
        assert!(parse_text("\"str\"", "str").is_err());

        let root = scratch("bom");
        let dir = root.join("presets");
        let imp = import_bytes_in(
            &dir,
            "\u{feff}{\"name\":\"Bom\"}".as_bytes(),
            "bom",
            None,
            false,
        )
        .unwrap();
        assert_eq!(load_in(&dir, imp.id()).unwrap().name, "Bom");
        // A hand-edited file saved with a BOM loads too.
        std::fs::write(dir.join("saved.json"), b"\xef\xbb\xbf{\"name\":\"Saved\"}").unwrap();
        assert_eq!(load_in(&dir, "saved").unwrap().name, "Saved");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn st_defaults_are_used_for_missing_fields() {
    let p = Preset::from_value(&json!({"prompts": []}), "");
    assert_eq!(p.wi_format, "{0}");
    assert_eq!(p.scenario_format, "{{scenario}}");
    assert_eq!(p.personality_format, "{{personality}}");
    assert_eq!(
        p.continue_nudge_prompt,
        "[Continue your last message without repeating its original content.]"
    );
    assert_eq!(p.continue_postfix, " ");
    assert_eq!(p.assistant_impersonation, "");
    assert_eq!(p.impersonation_prompt, "");
    assert_eq!(DEFAULT_IMPERSONATION_PROMPT, "[Write your next reply from the point of view of {{user}}, using the chat history so far as a guideline for the writing style of {{user}}. Don't write as {{char}} or system. Don't describe actions of {{char}}.]");
    // Empty prompts get ST's default prompt set; missing order gets its
    // default order (and missing default prompts are added).
    assert_eq!(p.prompts.len(), 12);
    let ids: Vec<&str> = p
        .ordered_blocks()
        .iter()
        .map(|(b, _)| b.identifier.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "main",
            "worldInfoBefore",
            "personaDescription",
            "charDescription",
            "charPersonality",
            "scenario",
            "enhanceDefinitions",
            "nsfw",
            "worldInfoAfter",
            "dialogueExamples",
            "chatHistory",
            "jailbreak"
        ]
    );
    let v = json!({"assistant_impersonation": "IMP", "prompts": []});
    let p = Preset::from_value(&v, "T");
    assert_eq!(p.assistant_impersonation, "IMP");
    assert_eq!(p.to_value()["assistant_impersonation"], json!("IMP"));
    // Regex script fields parsed/preserved.
    let p = Preset::from_value(
        &json!({
            "extensions": {"regex_scripts": [{
                "id": "r", "scriptName": "R", "findRegex": "/x/", "replaceString": "y",
                "runOnEdit": true, "substituteRegex": 2
            }]}
        }),
        "T",
    );
    assert!(p.regex_scripts[0].run_on_edit);
    assert_eq!(p.regex_scripts[0].substitute_regex, 2);
    let back = Preset::from_value(&p.to_value(), "T");
    assert!(back.regex_scripts[0].run_on_edit);
    assert_eq!(back.regex_scripts[0].substitute_regex, 2);
}

#[test]
fn missing_prompt_order_uses_st_default_order_and_adds_defaults() {
    let v = json!({
        "prompts": [
            {"identifier": "custom", "name": "Custom", "role": "system", "content": "X", "system_prompt": false}
        ]
    });
    let p = Preset::from_value(&v, "T");
    assert!(p.prompts.iter().any(|b| b.identifier == "custom"));
    assert!(p.prompts.iter().any(|b| b.identifier == "main"));
    let ids: Vec<&str> = p
        .ordered_blocks()
        .iter()
        .map(|(b, _)| b.identifier.as_str())
        .collect();
    assert!(ids.contains(&"main"));
    assert!(
        !ids.contains(&"custom"),
        "custom prompt not in default order stays inactive"
    );
    assert!(p.chosen_order().is_some());
    let joined = lint(&p)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!joined.contains("no prompt_order"), "{joined}");
}

#[test]
fn lint_does_not_call_main_or_jailbreak_text_ignored() {
    let v = json!({
        "prompts": [
            {"identifier":"main","name":"Main","marker":true,"content":"USED MAIN"},
            {"identifier":"jailbreak","name":"Jailbreak","marker":true,"content":"USED JB"},
            {"identifier":"charDescription","name":"Desc","marker":true,"content":"IGNORED"}
        ]
    });
    let p = Preset::from_value(&v, "T");
    let joined = lint(&p)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!joined.contains("marker 'main'"), "{joined}");
    assert!(!joined.contains("marker 'jailbreak'"), "{joined}");
    assert!(joined.contains("marker 'charDescription'"), "{joined}");
}

#[test]
fn starter_main_and_jailbreak_are_editable_system_prompts() {
    for p in [Preset::starter(), none_preset()] {
        for id in ["main", "jailbreak"] {
            let b = p.block(id).unwrap();
            assert!(!b.marker, "{id} must be editable (ST marker:false)");
            assert!(b.system_prompt);
        }
        for id in ["worldInfoBefore", "charDescription", "chatHistory"] {
            assert!(p.block(id).unwrap().marker);
            assert!(PromptBlock::is_marker_name(id));
        }
        for id in ["main", "jailbreak"] {
            assert!(!PromptBlock::is_marker_name(id));
        }
    }
}

#[test]
fn system_prompts_cannot_be_deleted_but_user_blocks_can() {
    let mut p = Preset::starter();
    assert!(!p.delete_block("main"));
    assert!(!p.delete_block("chatHistory"));
    let custom_sys = p.add_block("Sys", "text", "system");
    p.block_mut(&custom_sys).unwrap().system_prompt = true;
    assert!(!p.delete_block(&custom_sys));
    p.block_mut(&custom_sys).unwrap().system_prompt = false;
    assert!(p.delete_block(&custom_sys));
}

#[test]
fn lint_warns_on_unknown_block_injection_triggers() {
    let v = json!({
        "prompts": [{"identifier":"a","name":"A","content":"x","injection_trigger":["first"]}],
        "prompt_order": [{"character_id":100001,"order":[{"identifier":"a","enabled":true}]}]
    });
    let p = Preset::from_value(&v, "Bad");
    let joined = lint(&p)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("unknown injection trigger 'first'"),
        "{joined}"
    );
}

#[test]
fn media_inlining_flags_parse_round_trip_and_stay_quiet_in_lint() {
    let mut v = json!({
        "prompts": [],
        "prompt_order": [],
        "media_inlining": false,
        "request_images": true
    });
    let p = Preset::from_value(&v, "M");
    assert!(!p.media_inlining);
    assert!(p.request_images);
    let out = p.to_value();
    assert_eq!(out["media_inlining"], json!(false));
    assert_eq!(out["request_images"], json!(true));
    let back = Preset::from_value(&out, "M");
    assert_eq!(back.media_inlining, false);
    assert_eq!(back.request_images, true);
    let joined = lint(&back)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!joined.contains("image requests"), "{joined}");
    // Defaults: inlining on, remote requests off.
    let d = Preset::from_value(&json!({"prompts": [], "prompt_order": []}), "D");
    assert!(d.media_inlining);
    assert!(!d.request_images);
    v["media_inlining"] = json!(true);
    let p = Preset::from_value(&v, "M2");
    assert!(p.media_inlining);
}

#[test]
fn lint_stock_defaults_are_quiet_for_media_groups_and_extra_fields() {
    let mut v = json!({
        "prompts": [],
        "media_inlining": true,
        "new_group_chat_prompt": "[Start a new group chat. Group members: {{group}}]",
        "group_nudge_prompt": "[Write the next reply only as {{char}}.]",
        "bias_preset_selected": "Default (none)",
        "prompt_order": []
    });
    let p = Preset::from_value(&v, "Stock");
    let joined = lint(&p)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!joined.contains("media inlining"), "{joined}");
    assert!(!joined.contains("group-chat"), "{joined}");
    assert!(!joined.contains("logit bias"), "{joined}");
    // Custom group prompt still warns; max_context_unlocked is documented.
    v["group_nudge_prompt"] = json!("[Custom group nudge]");
    v["max_context_unlocked"] = json!(true);
    let p = Preset::from_value(&v, "Stock");
    let joined = lint(&p)
        .iter()
        .map(|l| l.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("group-chat"), "{joined}");
    assert!(joined.contains("max_context_unlocked"), "{joined}");
}

#[test]
fn clear_preset_samplers_fallback_clears_all_preset_owned_keys() {
    let mut c = crate::conn::Connection::new("openai", "x").unwrap();
    for (k, v) in [
        ("temperature", json!(1.2)),
        ("stream", json!(true)),
        ("n_predict", json!(123)),
        ("max_tokens", json!(123)),
        ("reasoning_effort", json!("high")),
        ("verbosity", json!("high")),
        (
            "extra_body",
            json!("{\"reasoning_effort\":\"high\",\"keep\":1}"),
        ),
    ] {
        c.set(k, v);
    }
    c.preset_stamp = "Gone".into();
    c.preset_id = "gone-id".into();
    clear_preset_samplers(&mut c, "Gone");
    for k in [
        "temperature",
        "stream",
        "n_predict",
        "max_tokens",
        "reasoning_effort",
        "verbosity",
    ] {
        assert!(
            !c.params.contains_key(k),
            "{k} should be cleared: {:?}",
            c.params
        );
    }
    let extra = c.params.get("extra_body").and_then(|v| v.as_str()).unwrap();
    let extra: Value = serde_json::from_str(extra).unwrap();
    assert!(extra.get("reasoning_effort").is_none());
    assert_eq!(extra["keep"], json!(1));
    assert!(c.preset_stamp.is_empty() && c.preset_id.is_empty());
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn preset_store_meets_the_store_contract() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-contract-preset-{}", uuid::Uuid::new_v4()));
        let mut p = Preset::from_value(&json!({"name": "Contract"}), "Contract");
        p.id = "contract".into();
        crate::store::contract::store_contract(&dir, "json", crate::store::IdRule::Path, p);
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    #[test]
    fn preset_mutation_methods_preserve_unknown_fields() {
        let mut p = Preset::default();
        p.set_name("Mine");
        p.extra.insert("openai_max_tokens".into(), json!(2048));
        p.extensions_extra
            .insert("custom_ext".into(), json!({"keep": true}));
        p.add_block("Note", "hello", "system");
        let id = p.prompts.last().unwrap().identifier.clone();
        p.block_mut(&id).unwrap().content = "changed".into();
        let out = p.to_value();
        assert_eq!(out["name"], json!("Mine"));
        assert_eq!(out["openai_max_tokens"], json!(2048));
        assert_eq!(out["extensions"]["custom_ext"], json!({"keep": true}));
        assert_eq!(p.block(&id).unwrap().content, "changed");
    }
}
