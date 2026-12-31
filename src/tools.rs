//! Tool calling for chat-completion connections.
//!
//! The model is given a small set of built-in tools with JSON-Schema
//! parameter definitions. A provider returns one or more tool calls; the app
//! executes them locally off the UI task, records the calls and results as
//! turn-local rows (standard assistant `tool_calls` / `tool` shapes) for the
//! immediate follow-up request, then commits only the final prose message.
//! Tool traces are never written to the chat file and never replayed on a
//! later turn; the old reply stays intact until final prose is committed.
//! Loops are bounded by `tools.max_rounds` in `config.yaml` and results by
//! `tools.max_result_chars`. All built-in tools but `ask` are read-only;
//! `ask` is answered by the user in the chat UI before its result is sent.

use crate::character::Character;
use crate::chat;
use crate::lorebook::Lorebook;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::fmt;
use uuid::Uuid;

/// One Anthropic extended-thinking block replayed with a tool_use turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingBlock {
    pub thinking: String,
    #[serde(default)]
    pub signature: String,
}

/// One tool call as carried in a chat message and provider request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON-encoded arguments, exactly as the model produced them.
    pub arguments: String,
    /// True when the provider omitted an id and tarpi synthesized one for
    /// local correlation; protocols that do not require ids omit it again.
    pub synthetic_id: bool,
    /// Gemini function-call thought signature (replayed on the same part).
    pub thought_signature: Option<String>,
    /// Anthropic thinking blocks (text + signature) preceding the tool_use
    /// blocks in the same assistant message; replayed before tool_use when
    /// extended thinking is enabled.
    pub thinking_blocks: Vec<ThinkingBlock>,
}

impl ToolCall {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            synthetic_id: false,
            thought_signature: None,
            thinking_blocks: Vec::new(),
        }
    }

    pub fn new_id() -> String {
        Self::new_id_with_prefix("call")
    }

    pub fn new_id_with_prefix(prefix: &str) -> String {
        format!("{}_{}", prefix, &Uuid::new_v4().simple().to_string()[..16])
    }

    /// A synthesized id for a provider response that omitted one.
    pub fn synthetic_id_with_prefix(prefix: &str) -> String {
        Self::new_id_with_prefix(prefix)
    }

    pub fn with_thought_signature(mut self, signature: Option<String>) -> ToolCall {
        self.thought_signature = signature;
        self
    }

    pub fn with_thinking_blocks(mut self, blocks: Vec<ThinkingBlock>) -> ToolCall {
        self.thinking_blocks = blocks;
        self
    }

    pub fn parsed_arguments(&self) -> Result<Value, String> {
        let t = self.arguments.trim();
        if t.is_empty() {
            return Ok(json!({}));
        }
        let v: Value =
            serde_json::from_str(t).map_err(|e| format!("invalid JSON arguments: {e}"))?;
        if v.is_object() {
            Ok(v)
        } else {
            Err("arguments must be a JSON object".to_string())
        }
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "id": self.id,
            "type": "function",
            "function": {
                "name": self.name,
                "arguments": self.arguments,
            }
        })
    }

    pub fn from_wire_value(v: &Value) -> Option<ToolCall> {
        let name = v
            .pointer("/function/name")
            .and_then(Value::as_str)
            .or_else(|| v.get("name").and_then(Value::as_str))?
            .trim()
            .to_string();
        if name.is_empty() {
            return None;
        }
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let args = v
            .pointer("/function/arguments")
            .or_else(|| v.get("arguments"));
        let arguments = match args {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => "{}".to_string(),
            Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
        };
        Some(ToolCall {
            id,
            name,
            arguments,
            synthetic_id: false,
            thought_signature: None,
            thinking_blocks: Vec::new(),
        })
    }

    /// Deserialize a tool call from stored chat metadata, keeping its replay
    /// metadata (the wire shape itself never carries these extra fields).
    fn from_stored_value(v: &Value) -> Option<ToolCall> {
        let mut call = ToolCall::from_wire_value(v)?;
        call.synthetic_id = v
            .get("synthetic_id")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        call.thought_signature = v
            .get("thought_signature")
            .and_then(Value::as_str)
            .map(str::to_string);
        call.thinking_blocks = v
            .get("thinking_blocks")
            .and_then(|b| serde_json::from_value::<Vec<ThinkingBlock>>(b.clone()).ok())
            .unwrap_or_default();
        Some(call)
    }
}

impl Serialize for ToolCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut v = self.to_wire_value();
        if let Some(obj) = v.as_object_mut() {
            if self.synthetic_id {
                obj.insert("synthetic_id".to_string(), json!(true));
            }
            if let Some(sig) = &self.thought_signature {
                obj.insert("thought_signature".to_string(), json!(sig));
            }
            if !self.thinking_blocks.is_empty() {
                obj.insert("thinking_blocks".to_string(), json!(self.thinking_blocks));
            }
        }
        v.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ToolCall, D::Error> {
        let v = Value::deserialize(deserializer)?;
        ToolCall::from_stored_value(&v)
            .ok_or_else(|| D::Error::custom("invalid tool call (missing function name)"))
    }
}

impl fmt::Display for ToolCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.name, self.arguments)
    }
}

/// A tool definition sent to providers.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[cfg(test)]
pub const ROLL_DICE: &str = "roll_dice";
#[cfg(test)]
pub const RANDOM_CHOICE: &str = "random_choice";
#[cfg(test)]
pub const TAROT_DRAW: &str = "tarot_draw";
#[cfg(test)]
pub const SEARCH_CHAT: &str = "search_chat";
#[cfg(test)]
pub const SEARCH_LOREBOOK: &str = "search_lorebook";
#[cfg(test)]
pub const CHARACTER_INFO: &str = "character_info";
#[cfg(test)]
pub const GET_TIME: &str = "get_time";
#[cfg(test)]
pub const ASK: &str = "ask";
pub const ASK_MAX_CHOICES: usize = 50;

/// A validated `ask` tool call: the question to show in the composer and the
/// answer options. The UI collects one answer before the tool result is sent
/// back to the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskRequest {
    pub title: String,
    pub question: String,
    pub choices: Vec<String>,
    pub allow_custom: bool,
}

/// Result handed back to the model and saved as a tool message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub name: String,
    pub content: String,
    pub is_error: bool,
}

#[cfg(test)]
mod legacy {
    use super::*;
    use crate::character::Character;
    use crate::lorebook::Lorebook;
    use crate::chat;
    use std::cell::OnceCell;


/// Major Arcana; the minor cards are generated from ranks and suits below.
const TAROT_MAJOR: [&str; 22] = [
    "The Fool",
    "The Magician",
    "The High Priestess",
    "The Empress",
    "The Emperor",
    "The Hierophant",
    "The Lovers",
    "The Chariot",
    "Strength",
    "The Hermit",
    "Wheel of Fortune",
    "Justice",
    "The Hanged Man",
    "Death",
    "Temperance",
    "The Devil",
    "The Tower",
    "The Star",
    "The Moon",
    "The Sun",
    "Judgement",
    "The World",
];
const TAROT_RANKS: [&str; 14] = [
    "Ace", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Page",
    "Knight", "Queen", "King",
];
const TAROT_SUITS: [&str; 4] = ["Wands", "Cups", "Swords", "Pentacles"];
pub const TAROT_DECK_LEN: usize = 78;

pub fn tarot_name(index: usize) -> String {
    if index < TAROT_MAJOR.len() {
        return TAROT_MAJOR[index].to_string();
    }
    let minor = index - TAROT_MAJOR.len();
    format!(
        "{} of {}",
        TAROT_RANKS[minor % TAROT_RANKS.len()],
        TAROT_SUITS[minor / TAROT_RANKS.len()]
    )
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: ROLL_DICE.to_string(),
            description: "Roll dice using standard dice notation such as 2d6+1, d20, or 3d8-2. Returns the individual rolls and total.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "formula": {
                        "type": "string",
                        "description": "Dice expression, e.g. 2d6+1, d20, 3d8-2, or a plain integer."
                    }
                },
                "required": ["formula"]
            }),
        },
        ToolSpec {
            name: RANDOM_CHOICE.to_string(),
            description: "Pick randomly from a list of options: decisions, loot, encounters, names, or anything else. Returns the chosen option(s).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Non-empty options to choose from (1-50 strings)."
                    },
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10,
                        "description": "How many choices to return (default 1)."
                    },
                    "unique": {
                        "type": "boolean",
                        "description": "Pick without replacement when count > 1 (default true)."
                    }
                },
                "required": ["options"]
            }),
        },
        ToolSpec {
            name: TAROT_DRAW.to_string(),
            description: "Draw tarot cards from a shuffled 78-card deck (Major and Minor Arcana) for an in-character reading. Returns each card and whether it is upright or reversed.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 5,
                        "description": "Number of cards to draw (default 1)."
                    },
                    "allow_reversed": {
                        "type": "boolean",
                        "description": "Allow reversed cards; each drawn card has a 50% chance to be reversed (default true)."
                    }
                }
            }),
        },
        ToolSpec {
            name: SEARCH_CHAT.to_string(),
            description: "Search earlier messages in this chat for a word or phrase. Returns matching messages with their speaker and position.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Text to look for (case-insensitive)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum matches to return (default 5)." }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: SEARCH_LOREBOOK.to_string(),
            description: "Search the character's lorebook and active standalone lorebook entries for relevant names, places, keys or text.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Text to look for (case-insensitive)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum entries to return (default 5)." }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: CHARACTER_INFO.to_string(),
            description: "Read this character's card profile: description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, depth prompt, or alternate greetings. Use it to recall card details that scrolled out of context.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "field": {
                        "type": "string",
                        "description": "Optional single field to read: name, description, personality, scenario, first_mes, mes_example, system_prompt, post_history_instructions, depth_prompt, or alternate_greetings. Omit for all fields."
                    }
                }
            }),
        },
        ToolSpec {
            name: GET_TIME.to_string(),
            description: "Get the current local and UTC date/time.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        },
        ToolSpec {
            name: ASK.to_string(),
            description: "Ask the user to choose an answer in the chat input box. Pauses the reply until they pick one of the choices, or type their own answer when allow_custom is true. Returns their answer.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Short heading for the question."
                    },
                    "question": {
                        "type": "string",
                        "description": "The question to ask the user."
                    },
                    "choices": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Non-empty choices for the user to choose from (1-50 strings)."
                    },
                    "allow_custom": {
                        "type": "boolean",
                        "description": "Let the user type a custom answer instead of picking a choice (default false)."
                    }
                },
                "required": ["title", "question", "choices"]
            }),
        },
    ]
}

/// Parse and validate the arguments of an `ask` tool call.
pub fn parse_ask_request(call: &ToolCall) -> Result<AskRequest, String> {
    let args = call.parsed_arguments().map_err(|e| format!("error: {e}"))?;
    let title = text_arg(&args, "title")
        .map_err(|e| format!("error: {e}"))?
        .to_string();
    let question = text_arg(&args, "question")
        .map_err(|e| format!("error: {e}"))?
        .to_string();
    let list = match args.get("choices").and_then(Value::as_array) {
        Some(list) if !list.is_empty() && list.len() <= ASK_MAX_CHOICES => list,
        Some(list) if list.is_empty() => {
            return Err("error: choices must contain at least one option".to_string())
        }
        Some(_) => {
            return Err(format!(
                "error: choices must contain at most {ASK_MAX_CHOICES} options"
            ))
        }
        None => return Err("error: choices must be a non-empty array of strings".to_string()),
    };
    let mut choices = Vec::with_capacity(list.len());
    for v in list {
        let Some(s) = v.as_str() else {
            return Err("error: every choice must be a string".to_string());
        };
        let t = s.trim();
        if t.is_empty() {
            return Err("error: choices must not be empty strings".to_string());
        }
        choices.push(t.to_string());
    }
    let allow_custom = match args
        .get("allow_custom")
        .or_else(|| args.get("custom_answer"))
        .or_else(|| args.get("custom"))
    {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("error: allow_custom must be a boolean".to_string()),
    };
    Ok(AskRequest {
        title,
        question,
        choices,
        allow_custom,
    })
}

/// What a tool execution may read. Kept read-only: none of the built-in
/// tools mutate chat state or touch the network/filesystem.
pub struct ToolContext<'a> {
    pub user_name: &'a str,
    pub char_name: &'a str,
    character: &'a Character,
    pub history: &'a [chat::Message],
    /// Enabled entries from every lorebook active for this character: the
    /// card's own book (unless a standalone copy replaces it) plus active
    /// `/lore` books. Disabled books and disabled entries were already
    /// filtered out by the lorebook engine, so the tool never returns them.
    lore_entries: Vec<&'a crate::lorebook::Entry>,
    /// Lowercased message text, built once per turn even when the model
    /// asks for several `search_chat` calls in parallel.
    lower_history: OnceCell<Vec<String>>,
    /// Lowercased lorebook haystacks, likewise reused by repeated
    /// `search_lorebook` calls.
    lore_hay: OnceCell<Vec<String>>,
    /// Maximum characters in one serialized tool result.
    max_result_chars: usize,
}

impl<'a> ToolContext<'a> {
    #[cfg(test)]
    pub fn new(
        user_name: &'a str,
        character: &'a Character,
        history: &'a [chat::Message],
    ) -> ToolContext<'a> {
        let lorebooks: Vec<&'a Lorebook> = character.lorebook.iter().collect();
        ToolContext::with_books(user_name, character, history, lorebooks)
    }

    pub fn with_books(
        user_name: &'a str,
        character: &'a Character,
        history: &'a [chat::Message],
        lorebooks: Vec<&'a Lorebook>,
    ) -> ToolContext<'a> {
        let lore_entries: Vec<&'a crate::lorebook::Entry> = lorebooks
            .iter()
            .flat_map(|book| book.entries.iter())
            .collect();
        ToolContext {
            char_name: character.name.as_str(),
            character,
            user_name,
            history,
            lore_entries,
            lower_history: OnceCell::new(),
            lore_hay: OnceCell::new(),
            max_result_chars: crate::config::DEFAULT_MAX_RESULT_CHARS,
        }
    }

    /// Cap every result this context executes to `max` characters.
    pub fn with_max_result_chars(mut self, max: usize) -> ToolContext<'a> {
        self.max_result_chars = max.max(1);
        self
    }

    fn lower_history(&self) -> &[String] {
        self.lower_history.get_or_init(|| {
            self.history
                .iter()
                .map(|m| chat::mes(m).to_lowercase())
                .collect()
        })
    }

    fn lore_hay(&self) -> &[String] {
        self.lore_hay.get_or_init(|| {
            self.lore_entries
                .iter()
                .map(|e| {
                    format!(
                        "{}\n{}\n{}\n{}",
                        e.title,
                        e.keys.join(" "),
                        e.secondary.join(" "),
                        e.content
                    )
                    .to_lowercase()
                })
                .collect()
        })
    }
}


impl ToolResult {
    fn ok(call: &ToolCall, value: Value) -> ToolResult {
        ToolResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string()),
            is_error: false,
        }
    }

    fn err(call: &ToolCall, message: impl Into<String>) -> ToolResult {
        ToolResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: message.into(),
            is_error: true,
        }
    }
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing or empty string argument `{key}`"))
}

fn limit_arg(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 20) as usize
}

fn snippet(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('\u{2026}');
    }
    out
}

/// Execute one model tool call. Unknown tools, malformed arguments and
/// execution errors become `is_error` tool results instead of aborting the
/// turn, so the model can see what went wrong and recover.
pub fn execute(call: &ToolCall, ctx: &ToolContext<'_>) -> ToolResult {
    let mut result = execute_inner(call, ctx);
    cap_result(&mut result.content, ctx.max_result_chars);
    result
}

/// Cap a serialized result at `max_chars`, keeping valid JSON: an oversized
/// result becomes `{"truncated": true, "original_chars": N, "preview": "..."}`
/// whose serialized form still fits the cap.
pub(crate) fn cap_result(content: &mut String, max_chars: usize) {
    let max_chars = max_chars.max(64);
    let total = content.chars().count();
    if total <= max_chars {
        return;
    }
    let build = |n: usize| -> String {
        let preview: String = content.chars().take(n).collect();
        json!({
            "truncated": true,
            "original_chars": total,
            "preview": preview,
        })
        .to_string()
    };
    let mut lo = 0usize;
    let mut hi = total;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if build(mid).chars().count() <= max_chars {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    *content = build(lo);
}

fn execute_inner(call: &ToolCall, ctx: &ToolContext<'_>) -> ToolResult {
    let args = match call.parsed_arguments() {
        Ok(a) => a,
        Err(e) => return ToolResult::err(call, format!("error: {e}")),
    };
    match call.name.as_str() {
        ROLL_DICE => {
            let formula = match text_arg(&args, "formula") {
                Ok(f) => f,
                Err(e) => return ToolResult::err(call, format!("error: {e}")),
            };
            match crate::prompt::roll_dice_detail(formula) {
                Some((rolls, total)) => ToolResult::ok(
                    call,
                    json!({ "formula": formula, "rolls": rolls, "total": total }),
                ),
                None => ToolResult::err(
                    call,
                    format!("error: invalid dice formula '{formula}' (try 2d6+1, d20, or 3d8-2)"),
                ),
            }
        }
        RANDOM_CHOICE => {
            let options = match args.get("options").and_then(Value::as_array) {
                Some(list) if !list.is_empty() && list.len() <= 50 => list,
                Some(list) if list.is_empty() => {
                    return ToolResult::err(call, "error: options must contain at least one choice")
                }
                Some(_) => {
                    return ToolResult::err(call, "error: options must contain at most 50 choices")
                }
                None => {
                    return ToolResult::err(
                        call,
                        "error: options must be a non-empty array of strings",
                    )
                }
            };
            let mut pool: Vec<String> = Vec::with_capacity(options.len());
            for v in options {
                let Some(s) = v.as_str() else {
                    return ToolResult::err(call, "error: every option must be a string");
                };
                let t = s.trim();
                if t.is_empty() {
                    return ToolResult::err(call, "error: options must not be empty strings");
                }
                pool.push(t.to_string());
            }
            let count = match args.get("count") {
                None | Some(Value::Null) => 1usize,
                Some(v) => match v.as_u64() {
                    Some(n) if (1..=10).contains(&n) => n as usize,
                    _ => {
                        return ToolResult::err(
                            call,
                            "error: count must be an integer from 1 to 10",
                        )
                    }
                },
            };
            let unique = args.get("unique").and_then(Value::as_bool).unwrap_or(true);
            if unique && count > pool.len() {
                return ToolResult::err(
                    call,
                    format!(
                        "error: cannot pick {count} unique choices from {} options",
                        pool.len()
                    ),
                );
            }
            let mut choices: Vec<String> = Vec::with_capacity(count);
            for _ in 0..count {
                let idx = crate::prompt::rand_below(pool.len());
                if unique {
                    choices.push(pool.remove(idx));
                } else {
                    choices.push(pool[idx].clone());
                }
            }
            ToolResult::ok(call, json!({ "choices": choices }))
        }
        TAROT_DRAW => {
            let count = match args.get("count") {
                None | Some(Value::Null) => 1usize,
                Some(v) => match v.as_u64() {
                    Some(n) if (1..=5).contains(&n) => n as usize,
                    _ => {
                        return ToolResult::err(call, "error: count must be an integer from 1 to 5")
                    }
                },
            };
            let allow_reversed = args
                .get("allow_reversed")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut deck: Vec<usize> = (0..TAROT_DECK_LEN).collect();
            let mut cards: Vec<Value> = Vec::with_capacity(count);
            for _ in 0..count {
                let pick = crate::prompt::rand_below(deck.len());
                let index = deck.remove(pick);
                let reversed = allow_reversed && crate::prompt::rand_below(2) == 1;
                cards.push(json!({
                    "name": tarot_name(index),
                    "orientation": if reversed { "reversed" } else { "upright" },
                    "reversed": reversed,
                }));
            }
            ToolResult::ok(call, json!({ "cards": cards }))
        }
        CHARACTER_INFO => {
            let ch = ctx.character;
            let clean = |s: &str| snippet(crate::prompt::strip_comments(s).trim(), 4000);
            let depth = ch.depth_prompt.as_ref().map(|d| {
                json!({
                    "prompt": clean(&d.prompt),
                    "depth": d.depth,
                    "role": d.role,
                })
            });
            let greetings: Vec<String> = ch.alternate_greetings.iter().map(|g| clean(g)).collect();
            let field = match args.get("field") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => {
                    let key = s.trim().to_ascii_lowercase();
                    Some(match key.as_str() {
                        "first_message" => "first_mes".to_string(),
                        "example_dialogue" | "examples" => "mes_example".to_string(),
                        "greetings" => "alternate_greetings".to_string(),
                        "post_history" => "post_history_instructions".to_string(),
                        _ => key,
                    })
                }
                Some(_) => {
                    return ToolResult::err(call, "error: field must be a string");
                }
            };
            let Some(field) = field else {
                let mut out = serde_json::Map::new();
                out.insert("name".into(), json!(ch.name));
                out.insert("description".into(), json!(clean(&ch.description)));
                out.insert("personality".into(), json!(clean(&ch.personality)));
                out.insert("scenario".into(), json!(clean(&ch.scenario)));
                out.insert("first_mes".into(), json!(clean(&ch.first_mes)));
                out.insert("mes_example".into(), json!(clean(&ch.mes_example)));
                out.insert("system_prompt".into(), json!(clean(&ch.system_prompt)));
                out.insert(
                    "post_history_instructions".into(),
                    json!(clean(&ch.post_history_instructions)),
                );
                out.insert("depth_prompt".into(), depth.unwrap_or(Value::Null));
                out.insert("alternate_greetings".into(), json!(greetings));
                return ToolResult::ok(call, Value::Object(out));
            };
            let value = match field.as_str() {
                "name" => json!(ch.name),
                "description" => json!(clean(&ch.description)),
                "personality" => json!(clean(&ch.personality)),
                "scenario" => json!(clean(&ch.scenario)),
                "first_mes" => json!(clean(&ch.first_mes)),
                "mes_example" => json!(clean(&ch.mes_example)),
                "system_prompt" => json!(clean(&ch.system_prompt)),
                "post_history_instructions" => json!(clean(&ch.post_history_instructions)),
                "depth_prompt" => depth.unwrap_or(Value::Null),
                "alternate_greetings" => json!(greetings),
                other => {
                    return ToolResult::err(
                        call,
                        format!(
                            "error: unknown field '{other}' (try name, description, personality, scenario, first_mes, mes_example, system_prompt, post_history_instructions, depth_prompt, alternate_greetings)"
                        ),
                    )
                }
            };
            ToolResult::ok(
                call,
                json!({ "name": ch.name, "field": field, "value": value }),
            )
        }
        SEARCH_CHAT => {
            let query = match text_arg(&args, "query") {
                Ok(q) => q.to_string(),
                Err(e) => return ToolResult::err(call, format!("error: {e}")),
            };
            let needle = query.to_lowercase();
            let limit = limit_arg(&args);
            let mut matches: Vec<Value> = Vec::new();
            let lower = ctx.lower_history();
            for (idx, m) in ctx.history.iter().enumerate() {
                if chat::is_system(m) || chat::is_tool_result(m) || chat::has_tool_calls(m) {
                    continue;
                }
                let text = chat::mes(m);
                if !lower.get(idx).is_some_and(|l| l.contains(&needle)) {
                    continue;
                }
                let n = chat::name(m);
                let speaker = if n.trim().is_empty() {
                    if chat::is_user(m) {
                        ctx.user_name.to_string()
                    } else {
                        ctx.char_name.to_string()
                    }
                } else {
                    n
                };
                matches.push(json!({
                    "message_index": idx,
                    "speaker": speaker,
                    "text": snippet(text, 400),
                }));
                if matches.len() >= limit {
                    break;
                }
            }
            ToolResult::ok(call, json!({ "query": query, "matches": matches }))
        }
        SEARCH_LOREBOOK => {
            let query = match text_arg(&args, "query") {
                Ok(q) => q.to_string(),
                Err(e) => return ToolResult::err(call, format!("error: {e}")),
            };
            let needle = query.to_lowercase();
            let limit = limit_arg(&args);
            let mut matches: Vec<Value> = Vec::new();
            let haystacks = ctx.lore_hay();
            for (i, e) in ctx.lore_entries.iter().enumerate() {
                if !haystacks.get(i).is_some_and(|h| h.contains(&needle)) {
                    continue;
                }
                let title = if e.title.trim().is_empty() {
                    e.keys.first().cloned().unwrap_or_default()
                } else {
                    e.title.clone()
                };
                matches.push(json!({
                    "title": title,
                    "keys": e.keys,
                    "text": snippet(&e.content, 600),
                }));
                if matches.len() >= limit {
                    break;
                }
            }
            ToolResult::ok(call, json!({ "query": query, "matches": matches }))
        }
        GET_TIME => {
            let now = chrono::Utc::now();
            ToolResult::ok(
                call,
                json!({
                    "utc": now.to_rfc3339(),
                    "local": chrono::Local::now().to_rfc3339(),
                    "unix": now.timestamp(),
                }),
            )
        }
        ASK => match parse_ask_request(call) {
            Ok(req) => ToolResult::err(
                call,
                format!(
                    "error: ask '{}' must be answered by the user in the chat UI",
                    req.title
                ),
            ),
            Err(e) => ToolResult::err(call, e),
        },
        other => {
            let names: Vec<String> = specs().into_iter().map(|t| t.name).collect();
            ToolResult::err(
                call,
                format!(
                    "error: unknown tool '{other}' (available: {})",
                    names.join(", ")
                ),
            )
        }
    }
}

}
// ------------------------------------------------------- provider wire shapes

#[cfg(test)]
pub use legacy::*;

/// Cap a serialized result at `max_chars`, keeping valid JSON: an oversized
/// result becomes `{"truncated": true, "original_chars": N, "preview": "..."}`
/// whose serialized form still fits the cap.
pub(crate) fn cap_result(content: &mut String, max_chars: usize) {
    let max_chars = max_chars.max(64);
    let total = content.chars().count();
    if total <= max_chars {
        return;
    }
    let build = |n: usize| -> String {
        let preview: String = content.chars().take(n).collect();
        json!({
            "truncated": true,
            "original_chars": total,
            "preview": preview,
        })
        .to_string()
    };
    let mut lo = 0usize;
    let mut hi = total;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if build(mid).chars().count() <= max_chars {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    *content = build(lo);
}

/// OpenAI Chat Completions `tools` array.
pub fn openai_tools(tools: &[ToolSpec]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect(),
    )
}

/// Anthropic Messages API `tools` array.
pub fn anthropic_tools(tools: &[ToolSpec]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect(),
    )
}

/// Gemini `tools` array.
pub fn gemini_tools(tools: &[ToolSpec]) -> Value {
    json!([{
        "functionDeclarations": tools.iter().map(|t| json!({
            "name": t.name,
            "description": t.description,
            "parameters": t.parameters,
        })).collect::<Vec<_>>()
    }])
}

/// Tool calls in a complete OpenAI chat-completion response.
pub fn parse_openai_tool_calls(body: &Value) -> Vec<ToolCall> {
    let mut out = Vec::new();
    if let Some(arr) = body
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
    {
        for v in arr {
            if let Some(mut c) = ToolCall::from_wire_value(v) {
                if c.id.is_empty() {
                    c.id = ToolCall::new_id();
                    c.synthetic_id = true;
                }
                out.push(c);
            }
        }
    }
    out
}

/// Tool calls in a complete Anthropic response (`content[].type == "tool_use"`).
/// Thinking blocks with signatures are attached to the first tool call so the
/// follow-up request can replay them before the tool_use blocks.
pub fn parse_anthropic_tool_calls(body: &Value) -> Vec<ToolCall> {
    let mut out = Vec::new();
    let mut thinking: Vec<ThinkingBlock> = Vec::new();
    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for b in blocks {
            if b.get("type").and_then(Value::as_str) == Some("thinking") {
                let text = b
                    .get("thinking")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let signature = b
                    .get("signature")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !signature.is_empty() {
                    thinking.push(ThinkingBlock {
                        thinking: text,
                        signature,
                    });
                }
                continue;
            }
            if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let Some(name) = b
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mut synthetic = false;
            let id = match b
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty())
            {
                Some(id) => id,
                None => {
                    synthetic = true;
                    ToolCall::synthetic_id_with_prefix("toolu")
                }
            };
            let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
            let arguments = match input {
                Value::String(s) => s,
                other => serde_json::to_string(&other).unwrap_or_else(|_| "{}".to_string()),
            };
            let mut call = ToolCall::new(id, name, arguments);
            call.synthetic_id = synthetic;
            out.push(call);
        }
    }
    if let Some(first) = out.first_mut() {
        first.thinking_blocks = thinking;
    }
    out
}

/// A Gemini `parts[].thoughtSignature` / `thought_signature` value.
pub fn gemini_thought_signature(part: &Value) -> Option<String> {
    part.get("thoughtSignature")
        .or_else(|| part.get("thought_signature"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// One Gemini `parts[]` entry that is a `functionCall`.
pub fn parse_gemini_part(part: &Value) -> Option<ToolCall> {
    let fc = part.get("functionCall")?;
    let name = fc.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() {
        return None;
    }
    let mut synthetic = false;
    let id = match fc
        .get("id")
        .or_else(|| part.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id,
        None => {
            synthetic = true;
            ToolCall::new_id()
        }
    };
    let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
    let arguments = match args {
        Value::String(s) => s,
        other => serde_json::to_string(&other).unwrap_or_else(|_| "{}".to_string()),
    };
    let mut call = ToolCall::new(id, name, arguments);
    call.synthetic_id = synthetic;
    call.thought_signature = gemini_thought_signature(part);
    Some(call)
}

/// Tool calls in a complete Gemini response (`parts[].functionCall`).
pub fn parse_gemini_tool_calls(body: &Value) -> Vec<ToolCall> {
    let Some(parts) = body
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out: Vec<ToolCall> = Vec::new();
    let mut pending_sig: Option<String> = None;
    for part in parts {
        if let Some(mut call) = parse_gemini_part(part) {
            if call.thought_signature.is_none() {
                call.thought_signature = pending_sig.take();
            }
            out.push(call);
        } else if let Some(sig) = gemini_thought_signature(part) {
            pending_sig = Some(sig);
        }
    }
    out
}

/// Parse args as an object for providers that require structured input.
/// Malformed arguments are an error, never silently rewritten to `{}`.
pub fn args_object(call: &ToolCall) -> Result<Value, String> {
    call.parsed_arguments()
}

/// Wire value for a structured-input provider. Valid object arguments stay
/// as-is; malformed arguments are preserved verbatim as a JSON string (and
/// the request builder normally rejects replaying them to providers that
/// require objects).
pub fn args_wire_value(call: &ToolCall) -> Value {
    match call.parsed_arguments() {
        Ok(v) => v,
        Err(_) => Value::String(call.arguments.clone()),
    }
}

/// Request fields preset extra_fields / user extras must never displace:
/// the built prompt, tool definitions, or stream switch.
pub fn is_protected_request_field(key: &str) -> bool {
    matches!(
        key,
        "messages"
            | "prompt"
            | "contents"
            | "input"
            | "system"
            | "systemInstruction"
            | "tools"
            | "tool_choice"
            | "toolConfig"
            | "functions"
            | "function_call"
            | "stream"
    )
}

/// Characters in the serialized OpenAI tool definitions, used by the prompt
/// builder to reserve room for schemas before trimming history.
pub fn schema_chars(tools: &[ToolSpec]) -> usize {
    if tools.is_empty() {
        return 0;
    }
    serde_json::to_string(&openai_tools(tools))
        .map(|s| s.chars().count())
        .unwrap_or(0)
}

/// A simple JSON response wrapper for Gemini `functionResponse.response`.
pub fn response_object(content: &str, is_error: bool) -> Value {
    if let Ok(v) = serde_json::from_str::<Value>(content.trim()) {
        if v.is_object() {
            return v;
        }
    }
    if is_error {
        json!({ "error": content })
    } else {
        json!({ "result": content })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(ch: &'a Character, history: &'a [chat::Message], user: &'a str) -> ToolContext<'a> {
        ToolContext::new(user, ch, history)
    }

    #[test]
    fn specs_have_stable_names_and_schemas() {
        let s = specs();
        let names: Vec<&str> = s.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                ROLL_DICE,
                RANDOM_CHOICE,
                TAROT_DRAW,
                SEARCH_CHAT,
                SEARCH_LOREBOOK,
                CHARACTER_INFO,
                GET_TIME,
                ASK
            ]
        );
        for t in &s {
            assert_eq!(t.parameters["type"], "object");
            assert!(t.parameters.get("properties").is_some());
        }
        assert!(openai_tools(&s)[0]["function"]["name"] == ROLL_DICE);
        assert!(anthropic_tools(&s)[0]["input_schema"].is_object());
        assert!(gemini_tools(&s)[0]["functionDeclarations"][0]["parameters"].is_object());
    }

    #[test]
    fn roll_dice_tool_returns_rolls_and_errors_cleanly() {
        let ch = Character::default();
        let c = ctx(&ch, &[], "Bob");
        let good = execute(&ToolCall::new("1", ROLL_DICE, r#"{"formula":"2d6+1"}"#), &c);
        assert!(!good.is_error, "{}", good.content);
        let v: Value = serde_json::from_str(&good.content).unwrap();
        assert_eq!(v["rolls"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["total"].as_i64().unwrap(),
            v["rolls"][0].as_i64().unwrap() + v["rolls"][1].as_i64().unwrap() + 1
        );

        let bad = execute(&ToolCall::new("2", ROLL_DICE, r#"{"formula":"0d6"}"#), &c);
        assert!(bad.is_error);
        let malformed = execute(&ToolCall::new("3", ROLL_DICE, "not json"), &c);
        assert!(malformed.is_error);
        let unknown = execute(&ToolCall::new("4", "nope", "{}"), &c);
        assert!(unknown.is_error && unknown.content.contains("unknown tool"));
    }

    #[test]
    fn search_chat_and_lorebook_tools_are_case_insensitive() {
        let mut ch = Character::default();
        ch.name = "Tarpi".into();
        ch.lorebook = Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": ["dragon"], "content": "Dragons hoard gold.", "comment": "Dragon lore"}]}
        }));
        let history = vec![
            chat::user_message("Bob", "Tell me about the Dragon"),
            chat::assistant_message("Tarpi", "It sleeps in a cave", "m", "t", "t"),
        ];
        let c = ctx(&ch, &history, "Bob");
        let r = execute(
            &ToolCall::new("1", SEARCH_CHAT, r#"{"query":"dragon","limit":3}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["matches"][0]["speaker"], "Bob");
        assert_eq!(v["matches"][0]["message_index"], 0);
        let r = execute(
            &ToolCall::new("2", SEARCH_LOREBOOK, r#"{"query":"gold"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["matches"][0]["title"], "Dragon lore");
        let r = execute(&ToolCall::new("3", GET_TIME, "{}"), &c);
        assert!(serde_json::from_str::<Value>(&r.content).unwrap()["utc"].is_string());
    }

    #[test]
    fn complete_response_tool_calls_parse_for_every_provider_shape() {
        let openai = json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[
            {"id":"call_1","type":"function","function":{"name":"roll_dice","arguments":"{\"formula\":\"2d6\"}"}},
            {"id":"call_2","type":"function","function":{"name":"get_time","arguments":"{}"}}
        ]}}]});
        let calls = parse_openai_tool_calls(&openai);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "roll_dice");
        assert_eq!(calls[0].arguments, r#"{"formula":"2d6"}"#);

        let anthropic = json!({"content":[
            {"type":"text","text":"checking"},
            {"type":"tool_use","id":"toolu_1","name":"search_chat","input":{"query":"dragon"}}
        ]});
        let calls = parse_anthropic_tool_calls(&anthropic);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].name, "search_chat");
        assert_eq!(calls[0].parsed_arguments().unwrap()["query"], "dragon");

        let gemini = json!({"candidates":[{"content":{"parts":[
            {"functionCall":{"name":"roll_dice","args":{"formula":"d20"}}},
            {"functionCall":{"id":"g2","name":"get_time","args":{}}}
        ]}}]});
        let calls = parse_gemini_tool_calls(&gemini);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "roll_dice");
        assert!(!calls[0].id.is_empty());
        assert_eq!(calls[1].id, "g2");
        assert_eq!(calls[1].parsed_arguments().unwrap(), json!({}));
    }

    #[test]
    fn chat_message_serialization_uses_standard_openai_tool_shapes() {
        use crate::prompt::ChatMsg;
        let calls = vec![ToolCall::new("call_1", ROLL_DICE, r#"{"formula":"2d6"}"#)];
        let assistant = ChatMsg {
            role: "assistant".into(),
            content: String::new(),
            name: None,
            tool_calls: calls.clone(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        };
        let v = serde_json::to_value(&assistant).unwrap();
        assert_eq!(v["role"], "assistant");
        assert!(v["content"].is_null());
        assert_eq!(v["tool_calls"][0]["id"], "call_1");
        assert_eq!(v["tool_calls"][0]["function"]["name"], "roll_dice");
        let result = ChatMsg {
            role: "tool".into(),
            content: "{\"total\":7}".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: Some("call_1".into()),
            tool_name: Some(ROLL_DICE.into()),
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        };
        let v = serde_json::to_value(&result).unwrap();
        assert_eq!(v["role"], "tool");
        assert_eq!(v["tool_call_id"], "call_1");
        assert!(v.get("tool_calls").is_none());
    }

    #[test]
    fn search_lorebook_includes_active_standalone_books_and_skips_disabled_entries() {
        let mut ch = Character::default();
        ch.name = "Tarpi".into();
        // A disabled card entry is filtered by the lorebook parser.
        ch.lorebook = Lorebook::from_card_data(&json!({
            "character_book": {"entries": [
                {"keys": ["old"], "content": "Disabled card lore.", "comment": "Old", "enabled": false},
                {"keys": ["sun"], "content": "Sun lore.", "comment": "Sun"}
            ]}
        }));
        let standalone = Lorebook::from_card_data(&json!({
            "character_book": {"entries": [
                {"keys": ["luna"], "content": "Luna watches the moon.", "comment": "Moon lore"},
                {"keys": ["luna"], "content": "Disabled duplicate.", "comment": "Off", "enabled": false}
            ]}
        }))
        .unwrap();
        let c = ToolContext::with_books(
            "Bob",
            &ch,
            &[],
            vec![ch.lorebook.as_ref().unwrap(), &standalone],
        );
        let r = execute(
            &ToolCall::new("1", SEARCH_LOREBOOK, r#"{"query":"LUNA"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["matches"].as_array().unwrap().len(), 1);
        assert_eq!(v["matches"][0]["title"], "Moon lore");
        let r = execute(
            &ToolCall::new("2", SEARCH_LOREBOOK, r#"{"query":"old"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert!(v["matches"].as_array().unwrap().is_empty());
        let r = execute(
            &ToolCall::new("3", SEARCH_LOREBOOK, r#"{"query":"sun"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["matches"][0]["title"], "Sun");
    }

    #[test]
    fn random_choice_picks_valid_options_and_tarot_draws_a_unique_deck() {
        let ch = Character::default();
        let c = ctx(&ch, &[], "Bob");
        let r = execute(
            &ToolCall::new(
                "1",
                RANDOM_CHOICE,
                r#"{"options":["red","green","blue"],"count":2}"#,
            ),
            &c,
        );
        assert!(!r.is_error, "{}", r.content);
        let v: Value = serde_json::from_str(&r.content).unwrap();
        let choices = v["choices"].as_array().unwrap();
        assert_eq!(choices.len(), 2);
        assert_ne!(choices[0], choices[1], "unique is the default");
        for choice in choices {
            assert!(["red", "green", "blue"].contains(&choice.as_str().unwrap()));
        }
        let bad = execute(
            &ToolCall::new("2", RANDOM_CHOICE, r#"{"options":["only"],"count":2}"#),
            &c,
        );
        assert!(bad.is_error);

        let r = execute(&ToolCall::new("3", TAROT_DRAW, r#"{"count":5}"#), &c);
        assert!(!r.is_error, "{}", r.content);
        let v: Value = serde_json::from_str(&r.content).unwrap();
        let cards = v["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 5);
        for (i, card) in cards.iter().enumerate() {
            assert!(card["name"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(matches!(
                card["orientation"].as_str(),
                Some("upright" | "reversed")
            ));
            assert_eq!(
                card["reversed"].as_bool(),
                Some(card["orientation"] == "reversed")
            );
            for other in &cards[..i] {
                assert_ne!(
                    card["name"], other["name"],
                    "cards are drawn without replacement"
                );
            }
        }
        let no_reverse = execute(
            &ToolCall::new("4", TAROT_DRAW, r#"{"count":1,"allow_reversed":false}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&no_reverse.content).unwrap();
        assert_eq!(v["cards"][0]["orientation"], "upright");
        assert_eq!(tarot_name(21), "The World");
        assert_eq!(tarot_name(22), "Ace of Wands");
        assert_eq!(tarot_name(77), "King of Pentacles");
    }

    #[test]
    fn character_info_reads_card_fields() {
        let mut ch = Character::default();
        ch.name = "Luna".into();
        ch.description = "A moon witch. // hidden note
She keeps a black cat."
            .into();
        ch.scenario = "A rainy castle.".into();
        ch.depth_prompt = Some(crate::character::DepthPrompt {
            prompt: "Stay wistful.".into(),
            depth: 3,
            role: "system".into(),
        });
        ch.alternate_greetings = vec!["Hello, traveller.".into()];
        let c = ctx(&ch, &[], "Bob");
        let r = execute(&ToolCall::new("1", CHARACTER_INFO, "{}"), &c);
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["name"], "Luna");
        assert_eq!(
            v["description"],
            "A moon witch. 
She keeps a black cat."
        );
        assert_eq!(v["scenario"], "A rainy castle.");
        assert_eq!(v["depth_prompt"]["prompt"], "Stay wistful.");
        assert_eq!(v["depth_prompt"]["depth"], 3);
        assert_eq!(v["alternate_greetings"][0], "Hello, traveller.");
        let r = execute(
            &ToolCall::new("2", CHARACTER_INFO, r#"{"field":"personality"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["field"], "personality");
        assert_eq!(v["value"], "");
        let bad = execute(
            &ToolCall::new("3", CHARACTER_INFO, r#"{"field":"secrets"}"#),
            &c,
        );
        assert!(bad.is_error && bad.content.contains("unknown field"));
    }

    #[test]
    fn tarot_deck_has_78_distinct_cards() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..TAROT_DECK_LEN {
            let name = tarot_name(i);
            assert!(seen.insert(name.clone()), "duplicate card {name}");
        }
        assert_eq!(seen.len(), 78);
        assert!(seen.contains("The Fool"));
        assert!(seen.contains("Queen of Cups"));
        assert!(seen.contains("Ten of Swords"));
    }

    #[test]
    fn random_choice_non_unique_can_repeat_and_validates_arguments() {
        let ch = Character::default();
        let c = ctx(&ch, &[], "Bob");
        let r = execute(
            &ToolCall::new(
                "1",
                RANDOM_CHOICE,
                r#"{"options":["only"],"count":3,"unique":false}"#,
            ),
            &c,
        );
        assert!(!r.is_error, "{}", r.content);
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["choices"], serde_json::json!(["only", "only", "only"]));
        let bad = execute(&ToolCall::new("2", RANDOM_CHOICE, r#"{"options":[]}"#), &c);
        assert!(bad.is_error);
        let bad = execute(
            &ToolCall::new("3", RANDOM_CHOICE, r#"{"options":["a"],"count":0}"#),
            &c,
        );
        assert!(bad.is_error);
        let bad = execute(&ToolCall::new("4", TAROT_DRAW, r#"{"count":6}"#), &c);
        assert!(bad.is_error);
        let r = execute(
            &ToolCall::new("5", SEARCH_LOREBOOK, r#"{"query":"LUNA"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["query"], "LUNA");
    }

    #[test]
    fn character_info_is_case_insensitive_and_validates_field_type() {
        let mut ch = Character::default();
        ch.name = "Luna".into();
        ch.scenario = "A rainy castle.".into();
        ch.alternate_greetings = (0..25).map(|i| format!("Greeting {i}")).collect();
        let c = ctx(&ch, &[], "Bob");
        let r = execute(
            &ToolCall::new("1", CHARACTER_INFO, r#"{"field":"  SCENARIO "}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["field"], "scenario");
        assert_eq!(v["value"], "A rainy castle.");
        let r = execute(&ToolCall::new("2", CHARACTER_INFO, "{}"), &c);
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["alternate_greetings"].as_array().unwrap().len(), 25);
        assert!(v["depth_prompt"].is_null());
        let bad = execute(&ToolCall::new("3", CHARACTER_INFO, r#"{"field":42}"#), &c);
        assert!(bad.is_error && bad.content.contains("field must be a string"));
        let r = execute(
            &ToolCall::new("4", CHARACTER_INFO, r#"{"field":"first_message"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["field"], "first_mes");
    }

    #[test]
    fn ask_tool_parses_arguments_and_validates_choices() {
        let call = ToolCall::new(
            "a1",
            ASK,
            r#"{"title":"Pick a path","question":"Where do we go?","choices":["Left","Right"],"allow_custom":true}"#,
        );
        let req = parse_ask_request(&call).expect("valid ask");
        assert_eq!(req.title, "Pick a path");
        assert_eq!(req.question, "Where do we go?");
        assert_eq!(req.choices, ["Left", "Right"]);
        assert!(req.allow_custom);
        // Custom answers are off by default.
        let plain = ToolCall::new(
            "a2",
            ASK,
            r#"{"title":"Pick","question":"Which?","choices":["Yes"]}"#,
        );
        assert!(!parse_ask_request(&plain).unwrap().allow_custom);

        for bad in [
            r#"{"title":"T","question":"Q","choices":[]}"#,
            r#"{"title":"T","question":"Q","choices":[""]}"#,
            r#"{"title":"T","question":"Q","choices":"Yes"}"#,
            r#"{"title":"T","question":"Q","choices":["Yes"],"allow_custom":"yes"}"#,
            r#"{"title":"","question":"Q","choices":["Yes"]}"#,
            r#"{"title":"T","choices":["Yes"]}"#,
        ] {
            assert!(
                parse_ask_request(&ToolCall::new("bad", ASK, bad)).is_err(),
                "{bad}"
            );
        }
        let ch = Character::default();
        let c = ctx(&ch, &[], "Bob");
        let r = execute(&call, &c);
        assert!(r.is_error);
    }

    #[test]
    fn unknown_tool_error_lists_every_available_tool() {
        let ch = Character::default();
        let c = ctx(&ch, &[], "Bob");
        let r = execute(&ToolCall::new("1", "not_a_tool", "{}"), &c);
        assert!(r.is_error);
        for spec in specs() {
            assert!(
                r.content.contains(&spec.name),
                "{} missing '{}': {}",
                r.content,
                spec.name,
                r.content
            );
        }
    }

    #[test]
    fn max_result_chars_caps_huge_character_info_as_valid_json() {
        let mut ch = Character::default();
        ch.name = "Luna".into();
        ch.alternate_greetings = (0..500)
            .map(|i| format!("Greeting {i}: {}", "word ".repeat(80)))
            .collect();
        let c = ctx(&ch, &[], "Bob").with_max_result_chars(600);
        let r = execute(&ToolCall::new("1", CHARACTER_INFO, "{}"), &c);
        assert!(!r.is_error);
        assert!(
            r.content.chars().count() <= 600,
            "{} chars",
            r.content.chars().count()
        );
        let v: Value = serde_json::from_str(&r.content).expect("cap keeps valid JSON");
        assert_eq!(v["truncated"], true);
        assert!(v["original_chars"].as_u64().unwrap() > 600);
        assert!(v["preview"].as_str().is_some());
    }

    #[test]
    fn malformed_tool_arguments_are_reported_not_rewritten_to_empty_object() {
        let call = ToolCall::new("c1", ROLL_DICE, "not json");
        assert!(args_object(&call).is_err());
        assert_eq!(
            args_wire_value(&call),
            Value::String("not json".to_string()),
            "raw arguments are preserved, not replaced with {{}}"
        );
        let ok = ToolCall::new("c2", ROLL_DICE, r#"{"formula":"d6"}"#);
        assert_eq!(args_object(&ok).unwrap(), json!({"formula":"d6"}));
        assert_eq!(args_wire_value(&ok), json!({"formula":"d6"}));
    }

    #[test]
    fn tool_call_replay_metadata_survives_storage_but_not_wire_chatmsg() {
        use crate::prompt::ChatMsg;
        let mut call = ToolCall::new("toolu_1", ROLL_DICE, r#"{"formula":"d6"}"#);
        call.synthetic_id = true;
        call.thought_signature = Some("sig-gem".into());
        call.thinking_blocks = vec![ThinkingBlock {
            thinking: "why".into(),
            signature: "sig-ant".into(),
        }];
        let stored: ToolCall =
            serde_json::from_value(serde_json::to_value(&call).unwrap()).unwrap();
        assert_eq!(stored, call);
        let msg = ChatMsg {
            role: "assistant".into(),
            content: String::new(),
            name: None,
            tool_calls: vec![call],
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        };
        let wire = serde_json::to_value(&msg).unwrap();
        let c = &wire["tool_calls"][0];
        assert_eq!(c["function"]["name"], ROLL_DICE);
        assert!(c.get("thinking_blocks").is_none());
        assert!(c.get("thought_signature").is_none());
        assert!(c.get("synthetic_id").is_none());
    }

    #[test]
    fn complete_tool_parsers_keep_provider_signatures() {
        let anth = json!({"content": [
            {"type": "thinking", "thinking": "plan", "signature": "sig-1"},
            {"type": "tool_use", "id": "toolu_1", "name": "get_time", "input": {}}
        ]});
        let calls = parse_anthropic_tool_calls(&anth);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].thinking_blocks.len(), 1);
        assert_eq!(calls[0].thinking_blocks[0].signature, "sig-1");

        let gem = json!({"candidates": [{"content": {"parts": [
            {"functionCall": {"name": "get_time", "args": {}}, "thoughtSignature": "gem-sig"}
        ]}}]});
        let calls = parse_gemini_tool_calls(&gem);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].thought_signature.as_deref(), Some("gem-sig"));
        assert!(schema_chars(&specs()) > 100);
        assert!(is_protected_request_field("tools"));
        assert!(is_protected_request_field("messages"));
        assert!(!is_protected_request_field("assistant_prefill"));
    }

    #[test]
    fn search_chat_uses_stored_speaker_names_and_preserves_query() {
        let ch = Character::default();
        let history = vec![
            chat::user_message("Alice", "The Dragon waits."),
            chat::assistant_message("Tarpi", "I hear it.", "m", "t", "t"),
        ];
        let c = ctx(&ch, &history, "Bob");
        let r = execute(
            &ToolCall::new("1", SEARCH_CHAT, r#"{"query":"DRAGON"}"#),
            &c,
        );
        let v: Value = serde_json::from_str(&r.content).unwrap();
        assert_eq!(v["query"], "DRAGON");
        assert_eq!(v["matches"][0]["speaker"], "Alice");
    }
}
