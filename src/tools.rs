//! Tool calling for chat-completion connections.
//!
//! The model is given a small set of read-only/utility tools with JSON-Schema
//! parameter definitions. A provider returns one or more tool calls; the app
//! executes them locally, records the calls and results in the chat (in the
//! standard assistant `tool_calls` / `tool` message shapes), then asks the
//! model for its follow-up reply with the results in context. Loops are
//! bounded by `tools.max_rounds` in `config.yaml`.

use crate::character::Character;
use crate::chat;
use crate::lorebook::Lorebook;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::fmt;
use uuid::Uuid;

/// One tool call as carried in a chat message and provider request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON-encoded arguments, exactly as the model produced them.
    pub arguments: String,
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
        }
    }

    pub fn new_id() -> String {
        format!("call_{}", &Uuid::new_v4().simple().to_string()[..16])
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
        })
    }
}

impl Serialize for ToolCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_wire_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ToolCall, D::Error> {
        let v = Value::deserialize(deserializer)?;
        ToolCall::from_wire_value(&v)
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
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

pub const ROLL_DICE: &str = "roll_dice";
pub const RANDOM_CHOICE: &str = "random_choice";
pub const TAROT_DRAW: &str = "tarot_draw";
pub const SEARCH_CHAT: &str = "search_chat";
pub const SEARCH_LOREBOOK: &str = "search_lorebook";
pub const CHARACTER_INFO: &str = "character_info";
pub const GET_TIME: &str = "get_time";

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
const TAROT_DECK_LEN: usize = 78;

fn tarot_name(index: usize) -> String {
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
            name: ROLL_DICE,
            description: "Roll dice using standard dice notation such as 2d6+1, d20, or 3d8-2. Returns the individual rolls and total.",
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
            name: RANDOM_CHOICE,
            description: "Pick randomly from a list of options: decisions, loot, encounters, names, or anything else. Returns the chosen option(s).",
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
            name: TAROT_DRAW,
            description: "Draw tarot cards from a shuffled 78-card deck (Major and Minor Arcana) for an in-character reading. Returns each card and whether it is upright or reversed.",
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
            name: SEARCH_CHAT,
            description: "Search earlier messages in this chat for a word or phrase. Returns matching messages with their speaker and position.",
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
            name: SEARCH_LOREBOOK,
            description: "Search the character's lorebook and active standalone lorebook entries for relevant names, places, keys or text.",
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
            name: CHARACTER_INFO,
            description: "Read this character's card profile: description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, depth prompt, or alternate greetings. Use it to recall card details that scrolled out of context.",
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
            name: GET_TIME,
            description: "Get the current local and UTC date/time.",
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        },
    ]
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
        }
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

/// Result handed back to the model and saved as a tool message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub name: String,
    pub content: String,
    pub is_error: bool,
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
                    format!(
                        "error: invalid dice formula '{formula}' (try 2d6+1, d20, or 3d8-2)"
                    ),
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
                    _ => return ToolResult::err(call, "error: count must be an integer from 1 to 10"),
                },
            };
            let unique = args
                .get("unique")
                .and_then(Value::as_bool)
                .unwrap_or(true);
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
                    _ => return ToolResult::err(call, "error: count must be an integer from 1 to 5"),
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
            let clean = |s: &str| snippet(&crate::prompt::strip_comments(s).trim().to_string(), 4000);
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
            ToolResult::ok(call, json!({ "name": ch.name, "field": field, "value": value }))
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
        other => ToolResult::err(
            call,
            format!("error: unknown tool '{other}' (available: roll_dice, search_chat, search_lorebook, get_time)"),
        ),
    }
}

// ------------------------------------------------------- provider wire shapes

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
                }
                out.push(c);
            }
        }
    }
    // Deprecated single `function_call` shape.
    if out.is_empty() {
        if let Some(f) = body.pointer("/choices/0/message/function_call") {
            if let Some(mut c) = ToolCall::from_wire_value(&json!({ "function": f })) {
                c.id = ToolCall::new_id();
                out.push(c);
            }
        }
    }
    out
}

/// Tool calls in a complete Anthropic response (`content[].type == tool_use`).
pub fn parse_anthropic_tool_calls(body: &Value) -> Vec<ToolCall> {
    let mut out = Vec::new();
    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for b in blocks {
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
            let id = b
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(ToolCall::new_id);
            let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
            let arguments = match input {
                Value::String(s) => s,
                other => serde_json::to_string(&other).unwrap_or_else(|_| "{}".to_string()),
            };
            out.push(ToolCall::new(id, name, arguments));
        }
    }
    out
}

/// One Gemini `parts[]` entry that is a `functionCall`.
pub fn parse_gemini_part(part: &Value) -> Option<ToolCall> {
    let fc = part.get("functionCall")?;
    let name = fc.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() {
        return None;
    }
    let id = fc
        .get("id")
        .or_else(|| part.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(ToolCall::new_id);
    let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
    let arguments = match args {
        Value::String(s) => s,
        other => serde_json::to_string(&other).unwrap_or_else(|_| "{}".to_string()),
    };
    Some(ToolCall::new(id, name, arguments))
}

/// Tool calls in a complete Gemini response (`parts[].functionCall`).
pub fn parse_gemini_tool_calls(body: &Value) -> Vec<ToolCall> {
    body.pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .map(|parts| parts.iter().filter_map(parse_gemini_part).collect())
        .unwrap_or_default()
}

/// Format args as an object for providers that require structured input.
pub fn args_object(call: &ToolCall) -> Value {
    match call.parsed_arguments() {
        Ok(v) => v,
        Err(_) => json!({}),
    }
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
        let names: Vec<&str> = s.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            vec![
                ROLL_DICE,
                RANDOM_CHOICE,
                TAROT_DRAW,
                SEARCH_CHAT,
                SEARCH_LOREBOOK,
                CHARACTER_INFO,
                GET_TIME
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
