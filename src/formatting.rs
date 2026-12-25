//! Formatting: the context template (story string), the instruct template and
//! a few reply-cleanup switches.
//!
//! These are tarpi's own. They are kept in
//! `~/.config/tarpi/formatting.yaml` (all settings are written out, hand
//! edits are fine) and edited with `/formatting` in a chat. [`normalize`]
//! writes them into the in-memory settings the prompt builders read
//! (`power_user.context`, `power_user.instruct`, `power_user.trim_sentences`,
//! ...), so those keep reading the place they always did while the values
//! come from here.
//!
//! Until the file exists, the built-in defaults of each setting are used, and
//! `/formatting` starts from them.

use crate::config;
use anyhow::{anyhow, Context, Result};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// Which section of the formatting a setting belongs to (and where it sits
/// in the in-memory settings, under `power_user`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sec {
    /// `power_user.context`
    Context,
    /// `power_user.instruct`
    Instruct,
    /// Keys directly in `power_user`.
    Reply,
    /// Keys directly in `power_user`, read by the chat screen itself (how a
    /// reply is shown), not by the prompt builders.
    Display,
}

impl Sec {
    pub fn title(self) -> &'static str {
        match self {
            Sec::Context => "Context template",
            Sec::Instruct => "Instruct template",
            Sec::Reply => "Reply cleanup",
            Sec::Display => "Display",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Toggle,
    Choice(&'static [&'static str]),
}

pub struct Field {
    pub sec: Sec,
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// `"true"` / `"false"` for toggles.
    pub default: &'static str,
    pub help: &'static str,
}

const fn fld(
    sec: Sec,
    key: &'static str,
    label: &'static str,
    kind: Kind,
    default: &'static str,
    help: &'static str,
) -> Field {
    Field {
        sec,
        key,
        label,
        kind,
        default,
        help,
    }
}

const NAMES: &[&str] = &["none", "force", "always"];
const STORY_POS: &[&str] = &["prompt", "chat"];
const ROLES: &[&str] = &["system", "user", "assistant"];
const EXAMPLES: &[&str] = &["gradual push-out", "always include", "never include"];

const STORY: &str = "{{#if system}}{{system}}\n{{/if}}{{#if wiBefore}}{{wiBefore}}\n{{/if}}\
{{#if description}}{{description}}\n{{/if}}{{#if personality}}{{char}}'s personality: {{personality}}\n{{/if}}\
{{#if scenario}}Scenario: {{scenario}}\n{{/if}}{{#if wiAfter}}{{wiAfter}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

/// Every setting, in the order `/formatting` shows them (grouped by `sec`).
pub static FIELDS: &[Field] = &[
    fld(Sec::Context, "story_string", "Story string", Kind::Text, STORY,
        "Top of the prompt. Fields: {{system}} {{description}} {{personality}} {{scenario}} {{persona}} {{char}} {{user}}, and {{#if x}}...{{/if}}."),
    fld(Sec::Context, "story_string_position", "Story string position", Kind::Choice(STORY_POS), "prompt",
        "prompt: at the top of the prompt. chat: inserted into the chat history at the depth below."),
    fld(Sec::Context, "story_string_depth", "Story string depth", Kind::Text, "1",
        "Only for position chat: messages from the end (0 = after the last message)."),
    fld(Sec::Context, "story_string_role", "Story string role", Kind::Choice(ROLES), "system",
        "Only for position chat: sent as a system, user or assistant message."),
    fld(Sec::Context, "always_force_name2", "Always add the name", Kind::Toggle, "true",
        "Without instruct mode, end the prompt with \"{{char}}:\" so the reply starts as the character."),
    fld(Sec::Context, "examples", "Example messages", Kind::Choice(EXAMPLES), "gradual push-out",
        "gradual push-out: dropped first when the context is full. always include: kept, older chat is cut instead. never include: left out."),
    fld(Sec::Context, "example_separator", "Example separator", Kind::Text, "***",
        "Line put before each block of example dialogue."),
    fld(Sec::Context, "chat_start", "Chat start", Kind::Text, "***",
        "Line put before the chat history."),
    fld(Sec::Context, "use_stop_strings", "Stop on separators", Kind::Toggle, "false",
        "Also stop the reply at the example separator and chat start."),
    fld(Sec::Context, "names_as_stop_strings", "Stop on names", Kind::Toggle, "true",
        "Stop the reply when it starts to speak as you (or anyone else in the chat)."),
    fld(Sec::Instruct, "enabled", "Instruct mode", Kind::Toggle, "false",
        "Wrap every message in the sequences below. Off: plain \"Name: text\" lines."),
    fld(Sec::Instruct, "names_behavior", "Names", Kind::Choice(NAMES), "force",
        "none: no names. force: name only before the reply. always: name in every message."),
    fld(Sec::Instruct, "wrap", "Wrap with newlines", Kind::Toggle, "true",
        "Put a line break between a sequence and its text."),
    fld(Sec::Instruct, "macro", "Expand macros", Kind::Toggle, "true",
        "Replace {{char}}, {{user}} and {{name}} inside the sequences."),
    fld(Sec::Instruct, "input_sequence", "User prefix", Kind::Text, "",
        "Goes before each of your messages."),
    fld(Sec::Instruct, "input_suffix", "User suffix", Kind::Text, "",
        "Goes after each of your messages."),
    fld(Sec::Instruct, "output_sequence", "Assistant prefix", Kind::Text, "",
        "Goes before each reply; the last one cues the character to speak."),
    fld(Sec::Instruct, "output_suffix", "Assistant suffix", Kind::Text, "",
        "Goes after each reply."),
    fld(Sec::Instruct, "system_sequence", "System prefix", Kind::Text, "",
        "Goes before system messages."),
    fld(Sec::Instruct, "system_suffix", "System suffix", Kind::Text, "",
        "Goes after system messages."),
    fld(Sec::Instruct, "first_output_sequence", "First assistant prefix", Kind::Text, "",
        "Used instead of the assistant prefix for the first reply. Empty = same."),
    fld(Sec::Instruct, "last_output_sequence", "Last assistant prefix", Kind::Text, "",
        "Used instead of the assistant prefix for the reply being written. Empty = same."),
    fld(Sec::Instruct, "first_input_sequence", "First user prefix", Kind::Text, "",
        "Used instead of the user prefix for your first message. Empty = same."),
    fld(Sec::Instruct, "last_input_sequence", "Last user prefix", Kind::Text, "",
        "Used instead of the user prefix for your newest message. Empty = same."),
    fld(Sec::Instruct, "last_system_sequence", "Last system prefix", Kind::Text, "",
        "Used instead of the system prefix for the newest system message. Empty = same."),
    fld(Sec::Instruct, "system_same_as_user", "System same as user", Kind::Toggle, "false",
        "Send system messages with the user prefix and suffix."),
    fld(Sec::Instruct, "skip_examples", "Skip examples", Kind::Toggle, "false",
        "Leave the instruct sequences off the example dialogue (plain text)."),
    fld(Sec::Instruct, "stop_sequence", "Stop sequence", Kind::Text, "",
        "Ends the reply (several: one per line, type \\n between them)."),
    fld(Sec::Instruct, "sequences_as_stop_strings", "Sequences as stops", Kind::Toggle, "false",
        "Also stop at the user, assistant and system prefixes."),
    fld(Sec::Instruct, "story_string_prefix", "Story string prefix", Kind::Text, "",
        "Goes before the story string."),
    fld(Sec::Instruct, "story_string_suffix", "Story string suffix", Kind::Text, "",
        "Goes after the story string."),
    fld(Sec::Reply, "trim_sentences", "Trim unfinished sentences", Kind::Toggle, "false",
        "Cut a reply back to its last complete sentence."),
    fld(Sec::Reply, "collapse_newlines", "Collapse blank lines", Kind::Toggle, "false",
        "Turn runs of blank lines in the prompt into one line break."),
    fld(Sec::Reply, "single_line", "Single line", Kind::Toggle, "false",
        "Stop the reply at its first line break."),
    fld(Sec::Reply, "custom_stopping_strings", "Custom stop strings", Kind::Text, "",
        "Extra strings that end the reply, one per line (type \\n between them)."),
    fld(Sec::Reply, "custom_stopping_strings_macro", "Macros in stop strings", Kind::Toggle, "true",
        "Replace {{char}} and {{user}} inside the custom stop strings."),
    fld(Sec::Display, "preset_display", "Preset display", Kind::Choice(&["native", "raw"]), "native",
        "How an RP preset's regex display scripts (tracker cards, dialogue colour) are shown: native renders them, raw shows the model's text as-is."),
    fld(Sec::Display, "thinking_display", "Thinking blocks", Kind::Choice(&["hidden", "collapsed", "expanded"]), "collapsed",
        "How reasoning (thinking) blocks are shown: hidden shows none, collapsed shows just the header (click it to expand), expanded shows all. Pick with \u{2190} / \u{2192}. Display only: this never changes what is sent to the model or whether it reasons (that is the Reasoning effort in /api)."),
    fld(Sec::Display, "markup_render", "HTML/Markdown rendering", Kind::Choice(&["render", "strip", "raw"]), "render",
        "How HTML and Markdown in chat messages are shown: render parses them into terminal styling (headings bold, emphasis, lists, quotes, code, tables, links, <details> dimmed, <font color> colours); strip removes the markup and hides markup blocks (HTML comments, <details>/tracker panels, style/script); raw shows the text exactly as written. Display only — the stored message is unchanged, and editing a message always shows the raw markup. Preset display transforms run only in render mode."),
    fld(Sec::Display, "image_render", "Image rendering", Kind::Choice(&["render", "text", "hide"]), "render",
        "How images in chat messages are shown: render loads and draws them; text shows [Image] instead without loading them; hide shows nothing and does not load them. Only applies while HTML/Markdown rendering is render; strip and raw never render or load images. Display only — the stored message is unchanged."),
    fld(Sec::Display, "streaming_speed", "Streaming speed", Kind::Text, "0",
        "Streamed tokens per second shown while a reply streams in (one streamed piece is one token, as the server sends it). Left/Right step by 1 (Shift: 10), Enter types an exact number. 0 = as fast as it arrives. Display only: the reply itself is not slowed down; when the stream ends the rest still types out at this speed (Esc skips the wait)."),
];

impl Field {
    pub fn default_value(&self) -> Value {
        match self.kind {
            Kind::Toggle => json!(self.default == "true"),
            _ => json!(self.default),
        }
    }

    /// `v` as a value of this setting's kind, else the default. A hand-edited
    /// file is read generously: `story_string_depth: 3` (a number), an empty
    /// `chat_start:` (nothing), `wrap: no` or `names_behavior: Force` all mean
    /// what they say.
    fn coerce(&self, v: &Value) -> Value {
        match self.kind {
            Kind::Toggle => match v {
                Value::Bool(_) => v.clone(),
                Value::String(s) => match s.trim().to_lowercase().as_str() {
                    "true" | "yes" | "on" => json!(true),
                    "false" | "no" | "off" => json!(false),
                    _ => self.default_value(),
                },
                _ => self.default_value(),
            },
            Kind::Text => match v {
                Value::String(_) => v.clone(),
                Value::Null => json!(""),
                Value::Number(n) => json!(n.to_string()),
                Value::Bool(b) => json!(b.to_string()),
                _ => self.default_value(),
            },
            Kind::Choice(opts) => match v {
                Value::String(s) => opts
                    .iter()
                    .find(|o| o.eq_ignore_ascii_case(s.trim()))
                    .map(|o| json!(*o))
                    .unwrap_or_else(|| self.default_value()),
                _ => self.default_value(),
            },
        }
    }
}

/// Whether `text` may be stored as the value of a text setting: `Err` is a
/// message for the person (the editor stays open on it).
pub fn validate(fd: &Field, text: &str) -> Result<(), String> {
    if fd.key == "story_string_depth" {
        match text.trim().parse::<i64>() {
            Ok(n) if (0..=9999).contains(&n) => {}
            _ => return Err("a whole number from 0 to 9999 (messages from the end)".to_string()),
        }
    }
    if fd.key == "streaming_speed" {
        match text.trim().parse::<i64>() {
            Ok(n) if (0..=9999).contains(&n) => {}
            _ => {
                return Err(
                    "a whole number from 0 to 9999 (tokens per second shown, 0 = instant)"
                        .to_string(),
                )
            }
        }
    }
    Ok(())
}

/// Things worth a second look in a text that is accepted anyway.
pub fn warnings(fd: &Field, text: &str) -> Vec<String> {
    if fd.key == "story_string" {
        return crate::textgen::check_template(text);
    }
    Vec::new()
}

// ---- presets ----------------------------------------------------------------

pub struct Preset {
    /// Which template it fills: `Context` or `Instruct`.
    pub sec: Sec,
    pub name: &'static str,
    pub help: &'static str,
    /// `(key, value)`; toggles as `"true"` / `"false"`. Every other setting of
    /// the template goes back to its default first (a context preset keeps the
    /// stop switches).
    pub values: &'static [(&'static str, &'static str)],
}

/// The presets of one template, in the order they are offered.
pub fn presets(sec: Sec) -> Vec<&'static Preset> {
    PRESETS.iter().filter(|p| p.sec == sec).collect()
}

const fn ins(
    name: &'static str,
    help: &'static str,
    values: &'static [(&'static str, &'static str)],
) -> Preset {
    Preset {
        sec: Sec::Instruct,
        name,
        help,
        values,
    }
}

const fn ctx(
    name: &'static str,
    help: &'static str,
    values: &'static [(&'static str, &'static str)],
) -> Preset {
    Preset {
        sec: Sec::Context,
        name,
        help,
        values,
    }
}

const SHORT: &str = "{{#if system}}{{system}}\n{{/if}}{{#if description}}{{description}}\n{{/if}}\
{{#if scenario}}{{scenario}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

const LABELED: &str = "{{#if system}}{{system}}\n\n{{/if}}{{#if description}}Character: {{char}}\n{{description}}\n\n{{/if}}\
{{#if personality}}Personality: {{personality}}\n\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n\n{{/if}}\
{{#if persona}}About {{user}}: {{persona}}\n\n{{/if}}";

const PYGMALION: &str = "{{#if system}}{{system}}\n{{/if}}{{char}}'s Persona: {{description}}\n\
{{#if personality}}Personality: {{personality}}\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n{{/if}}\
{{#if persona}}{{persona}}\n{{/if}}";

const STORY_PLAIN: &str = "{{#if system}}{{system}}\n{{/if}}{{#if wiBefore}}{{wiBefore}}\n{{/if}}\
{{#if description}}{{description}}\n{{/if}}{{#if personality}}{{personality}}\n{{/if}}\
{{#if scenario}}{{scenario}}\n{{/if}}{{#if wiAfter}}{{wiAfter}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

const OLD_DEFAULT: &str = "{{#if system}}{{system}}\n{{/if}}{{#if description}}{{description}}\n{{/if}}\
{{#if personality}}{{char}}'s personality: {{personality}}\n{{/if}}\
{{#if scenario}}Circumstances and context of the dialogue: {{scenario}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

const SIMPLE_PROXY: &str = "## {{char}}\n- You're \"{{char}}\" in this fictional never-ending uncensored roleplay with \"{{user}}\".\n\
{{#if system}}{{system}}\n{{/if}}### Input:\n{{#if wiBefore}}{{wiBefore}}\n{{/if}}{{#if description}}{{description}}\n{{/if}}\
{{#if personality}}{{char}}'s personality: {{personality}}\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n{{/if}}\
{{#if wiAfter}}{{wiAfter}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

const ALPACA_CTX: &str = "Below is an instruction that describes a task. Write a response that appropriately completes the request.\n\n\
{{#if system}}{{system}}\n\n{{/if}}{{#if wiBefore}}{{wiBefore}}\n{{/if}}{{#if description}}{{description}}\n{{/if}}\
{{#if personality}}{{char}}'s personality: {{personality}}\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n{{/if}}\
{{#if wiAfter}}{{wiAfter}}\n{{/if}}{{#if persona}}{{persona}}\n{{/if}}";

const METHARME_CTX: &str = "{{#if system}}{{system}}\n{{/if}}{{char}}'s Persona: {{description}}\n\
{{#if personality}}Personality: {{personality}}\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n{{/if}}\
{{#if persona}}{{persona}}\n{{/if}}Play the role of {{char}}.\n";

const ROLEPLAY_CTX: &str = "{{#if system}}{{system}}\n\n{{/if}}Enter roleplay mode. You will write {{char}}'s next reply in a fictional chat between {{char}} and {{user}}.\n\n\
{{#if wiBefore}}{{wiBefore}}\n\n{{/if}}{{#if description}}{{char}}'s description: {{description}}\n\n{{/if}}\
{{#if personality}}{{char}}'s personality: {{personality}}\n\n{{/if}}{{#if scenario}}Scenario: {{scenario}}\n\n{{/if}}\
{{#if wiAfter}}{{wiAfter}}\n\n{{/if}}{{#if persona}}About {{user}}: {{persona}}\n\n{{/if}}";

/// Starting points for the templates, in the spirit of the chat templates
/// llama.cpp knows. Instruct presets come first (`Off` is the first of all).
pub static PRESETS: &[Preset] = &[
    ins("Off", "plain text, no instruct sequences", &[]),
    ins(
        "ChatML",
        "<|im_start|>role ... <|im_end|>",
        &[
            ("enabled", "true"),
            ("input_sequence", "<|im_start|>user"),
            ("output_sequence", "<|im_start|>assistant"),
            ("system_sequence", "<|im_start|>system"),
            ("input_suffix", "<|im_end|>"),
            ("output_suffix", "<|im_end|>"),
            ("system_suffix", "<|im_end|>"),
            ("stop_sequence", "<|im_end|>"),
            ("sequences_as_stop_strings", "true"),
            ("story_string_prefix", "<|im_start|>system"),
            ("story_string_suffix", "<|im_end|>"),
        ],
    ),
    ins(
        "Llama 3",
        "<|start_header_id|>role<|end_header_id|> ... <|eot_id|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            (
                "input_sequence",
                "<|start_header_id|>user<|end_header_id|>\n\n",
            ),
            (
                "output_sequence",
                "<|start_header_id|>assistant<|end_header_id|>\n\n",
            ),
            (
                "system_sequence",
                "<|start_header_id|>system<|end_header_id|>\n\n",
            ),
            ("input_suffix", "<|eot_id|>"),
            ("output_suffix", "<|eot_id|>"),
            ("system_suffix", "<|eot_id|>"),
            ("stop_sequence", "<|eot_id|>"),
            (
                "story_string_prefix",
                "<|start_header_id|>system<|end_header_id|>\n\n",
            ),
            ("story_string_suffix", "<|eot_id|>"),
        ],
    ),
    ins(
        "Llama 2",
        "[INST] user [/INST] reply</s>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "[INST] "),
            ("input_suffix", " [/INST]"),
            ("output_suffix", "</s>"),
            ("stop_sequence", "</s>"),
        ],
    ),
    ins(
        "Mistral",
        "[INST] user [/INST]reply</s> (v1, v3)",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "[INST] "),
            ("input_suffix", " [/INST]"),
            ("output_suffix", "</s>"),
            ("stop_sequence", "</s>"),
        ],
    ),
    ins(
        "Mistral V7",
        "[SYSTEM_PROMPT]..[/SYSTEM_PROMPT][INST]..[/INST]",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "[INST]"),
            ("input_suffix", "[/INST]"),
            ("output_suffix", "</s>"),
            ("system_sequence", "[SYSTEM_PROMPT]"),
            ("system_suffix", "[/SYSTEM_PROMPT]"),
            ("stop_sequence", "</s>"),
            ("story_string_prefix", "[SYSTEM_PROMPT]"),
            ("story_string_suffix", "[/SYSTEM_PROMPT]"),
        ],
    ),
    ins(
        "Phi-3",
        "<|user|> ... <|end|> <|assistant|>",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<|user|>"),
            ("output_sequence", "<|assistant|>"),
            ("system_sequence", "<|system|>"),
            ("input_suffix", "<|end|>"),
            ("output_suffix", "<|end|>"),
            ("system_suffix", "<|end|>"),
            ("stop_sequence", "<|end|>"),
            ("story_string_prefix", "<|system|>"),
            ("story_string_suffix", "<|end|>"),
        ],
    ),
    ins(
        "Phi-4",
        "<|im_start|>role<|im_sep|> ... <|im_end|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|im_start|>user<|im_sep|>"),
            ("output_sequence", "<|im_start|>assistant<|im_sep|>"),
            ("system_sequence", "<|im_start|>system<|im_sep|>"),
            ("input_suffix", "<|im_end|>"),
            ("output_suffix", "<|im_end|>"),
            ("system_suffix", "<|im_end|>"),
            ("stop_sequence", "<|im_end|>"),
            ("story_string_prefix", "<|im_start|>system<|im_sep|>"),
            ("story_string_suffix", "<|im_end|>"),
        ],
    ),
    ins(
        "Gemma",
        "<start_of_turn>user/model ... <end_of_turn>",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<start_of_turn>user"),
            ("output_sequence", "<start_of_turn>model"),
            ("system_sequence", "<start_of_turn>user"),
            ("input_suffix", "<end_of_turn>"),
            ("output_suffix", "<end_of_turn>"),
            ("system_suffix", "<end_of_turn>"),
            ("stop_sequence", "<end_of_turn>"),
            ("story_string_prefix", "<start_of_turn>user"),
            ("story_string_suffix", "<end_of_turn>"),
        ],
    ),
    ins(
        "Zephyr",
        "<|user|> ... </s> <|assistant|>",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<|user|>"),
            ("output_sequence", "<|assistant|>"),
            ("system_sequence", "<|system|>"),
            ("input_suffix", "</s>"),
            ("output_suffix", "</s>"),
            ("system_suffix", "</s>"),
            ("stop_sequence", "</s>"),
            ("story_string_prefix", "<|system|>"),
            ("story_string_suffix", "</s>"),
        ],
    ),
    ins(
        "Command R",
        "<|START_OF_TURN_TOKEN|><|USER_TOKEN|> ...",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|START_OF_TURN_TOKEN|><|USER_TOKEN|>"),
            (
                "output_sequence",
                "<|START_OF_TURN_TOKEN|><|CHATBOT_TOKEN|>",
            ),
            ("system_sequence", "<|START_OF_TURN_TOKEN|><|SYSTEM_TOKEN|>"),
            ("input_suffix", "<|END_OF_TURN_TOKEN|>"),
            ("output_suffix", "<|END_OF_TURN_TOKEN|>"),
            ("system_suffix", "<|END_OF_TURN_TOKEN|>"),
            ("stop_sequence", "<|END_OF_TURN_TOKEN|>"),
            (
                "story_string_prefix",
                "<|START_OF_TURN_TOKEN|><|SYSTEM_TOKEN|>",
            ),
            ("story_string_suffix", "<|END_OF_TURN_TOKEN|>"),
        ],
    ),
    ins(
        "DeepSeek V3",
        "<｜User｜> ... <｜Assistant｜> ... <｜end▁of▁sentence｜>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<｜User｜>"),
            ("output_sequence", "<｜Assistant｜>"),
            ("output_suffix", "<｜end▁of▁sentence｜>"),
            ("stop_sequence", "<｜end▁of▁sentence｜>"),
        ],
    ),
    ins(
        "OpenChat",
        "GPT4 Correct User: ... <|end_of_turn|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "GPT4 Correct User: "),
            ("output_sequence", "GPT4 Correct Assistant: "),
            ("input_suffix", "<|end_of_turn|>"),
            ("output_suffix", "<|end_of_turn|>"),
            ("stop_sequence", "<|end_of_turn|>"),
        ],
    ),
    ins(
        "Granite",
        "<|start_of_role|>user<|end_of_role|> ... <|end_of_text|>",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<|start_of_role|>user<|end_of_role|>"),
            (
                "output_sequence",
                "<|start_of_role|>assistant<|end_of_role|>",
            ),
            ("system_sequence", "<|start_of_role|>system<|end_of_role|>"),
            ("input_suffix", "<|end_of_text|>"),
            ("output_suffix", "<|end_of_text|>"),
            ("system_suffix", "<|end_of_text|>"),
            ("stop_sequence", "<|end_of_text|>"),
            (
                "story_string_prefix",
                "<|start_of_role|>system<|end_of_role|>",
            ),
            ("story_string_suffix", "<|end_of_text|>"),
        ],
    ),
    ins(
        "Vicuna",
        "USER: ... ASSISTANT: ...</s>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "USER: "),
            ("input_suffix", "\n"),
            ("output_sequence", "ASSISTANT: "),
            ("output_suffix", "</s>\n"),
        ],
    ),
    ins(
        "Alpaca",
        "### Instruction: / ### Response:",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "### Instruction:"),
            ("output_sequence", "### Response:"),
            ("system_sequence", "### Input:"),
        ],
    ),
    ins(
        "Metharme",
        "<|system|> <|user|> <|model|> (Pygmalion)",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|user|>"),
            ("output_sequence", "<|model|>"),
            ("system_sequence", "<|system|>"),
        ],
    ),
    ins(
        "ChatML Names",
        "ChatML with the speaker's name in every message",
        &[
            ("enabled", "true"),
            ("names_behavior", "always"),
            ("input_sequence", "<|im_start|>user"),
            ("output_sequence", "<|im_start|>assistant"),
            ("system_sequence", "<|im_start|>system"),
            ("input_suffix", "<|im_end|>"),
            ("output_suffix", "<|im_end|>"),
            ("system_suffix", "<|im_end|>"),
            ("stop_sequence", "<|im_end|>"),
            ("sequences_as_stop_strings", "true"),
            ("story_string_prefix", "<|im_start|>system"),
            ("story_string_suffix", "<|im_end|>"),
        ],
    ),
    ins(
        "Llama 3 Names",
        "Llama 3 with the speaker's name in every message",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "always"),
            (
                "input_sequence",
                "<|start_header_id|>user<|end_header_id|>\n\n",
            ),
            (
                "output_sequence",
                "<|start_header_id|>assistant<|end_header_id|>\n\n",
            ),
            (
                "system_sequence",
                "<|start_header_id|>system<|end_header_id|>\n\n",
            ),
            ("input_suffix", "<|eot_id|>"),
            ("output_suffix", "<|eot_id|>"),
            ("system_suffix", "<|eot_id|>"),
            ("stop_sequence", "<|eot_id|>"),
            (
                "story_string_prefix",
                "<|start_header_id|>system<|end_header_id|>\n\n",
            ),
            ("story_string_suffix", "<|eot_id|>"),
        ],
    ),
    ins(
        "Llama 4",
        "<|header_start|>role<|header_end|> ... <|eot|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|header_start|>user<|header_end|>\n\n"),
            (
                "output_sequence",
                "<|header_start|>assistant<|header_end|>\n\n",
            ),
            (
                "system_sequence",
                "<|header_start|>system<|header_end|>\n\n",
            ),
            ("input_suffix", "<|eot|>"),
            ("output_suffix", "<|eot|>"),
            ("system_suffix", "<|eot|>"),
            ("stop_sequence", "<|eot|>"),
            (
                "story_string_prefix",
                "<|header_start|>system<|header_end|>\n\n",
            ),
            ("story_string_suffix", "<|eot|>"),
        ],
    ),
    ins(
        "Llama 2 Chat",
        "[INST] <<SYS>> ... <</SYS>> user [/INST] reply</s>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "[INST] "),
            ("input_suffix", " [/INST]"),
            ("output_suffix", "</s>"),
            ("stop_sequence", "</s>"),
            ("story_string_prefix", "[INST] <<SYS>>\n"),
            ("story_string_suffix", "\n<</SYS>>\n"),
        ],
    ),
    ins(
        "Gemma 2",
        "Gemma with a system turn of its own",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<start_of_turn>user"),
            ("output_sequence", "<start_of_turn>model"),
            ("system_sequence", "<start_of_turn>system"),
            ("input_suffix", "<end_of_turn>"),
            ("output_suffix", "<end_of_turn>"),
            ("system_suffix", "<end_of_turn>"),
            ("stop_sequence", "<end_of_turn>"),
            ("story_string_prefix", "<start_of_turn>system"),
            ("story_string_suffix", "<end_of_turn>"),
        ],
    ),
    ins(
        "GLM-4",
        "<|user|> ... <|assistant|> ... (no end tokens)",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|user|>\n"),
            ("output_sequence", "<|assistant|>\n"),
            ("system_sequence", "<|system|>\n"),
            ("stop_sequence", "<|user|>"),
            ("story_string_prefix", "[gMASK]<sop><|system|>\n"),
        ],
    ),
    ins(
        "Kimi K2",
        "<|im_user|>user<|im_middle|> ... <|im_end|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "<|im_user|>user<|im_middle|>"),
            ("output_sequence", "<|im_assistant|>assistant<|im_middle|>"),
            ("system_sequence", "<|im_system|>system<|im_middle|>"),
            ("input_suffix", "<|im_end|>"),
            ("output_suffix", "<|im_end|>"),
            ("system_suffix", "<|im_end|>"),
            ("stop_sequence", "<|im_end|>"),
            ("story_string_prefix", "<|im_system|>system<|im_middle|>"),
            ("story_string_suffix", "<|im_end|>"),
        ],
    ),
    ins(
        "Alpaca Roleplay",
        "### Instruction: / ### Response: with names",
        &[
            ("enabled", "true"),
            ("names_behavior", "force"),
            ("input_sequence", "### Instruction:"),
            ("output_sequence", "### Response:"),
            ("system_sequence", "### Input:"),
            ("story_string_prefix", "### Input:"),
        ],
    ),
    ins(
        "Vicuna 1.0",
        "### Human: ... ### Assistant: ...",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "### Human:"),
            ("output_sequence", "### Assistant:"),
            ("system_sequence", "### Human:"),
        ],
    ),
    ins(
        "Koala",
        "USER: ... GPT: ...</s>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "USER: "),
            ("input_suffix", " "),
            ("output_sequence", "GPT: "),
            ("output_suffix", "</s>"),
            ("stop_sequence", "</s>"),
        ],
    ),
    ins(
        "Synthia",
        "SYSTEM: / USER: / ASSISTANT:",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "USER:"),
            ("output_sequence", "ASSISTANT:"),
            ("system_sequence", "SYSTEM:"),
            ("story_string_prefix", "SYSTEM:"),
        ],
    ),
    ins(
        "Tulu",
        "<|user|> ... <|assistant|> ...</s>",
        &[
            ("enabled", "true"),
            ("names_behavior", "none"),
            ("input_sequence", "<|user|>"),
            ("output_sequence", "<|assistant|>"),
            ("system_sequence", "<|system|>"),
            ("output_suffix", "</s>"),
            ("stop_sequence", "</s>"),
            ("story_string_prefix", "<|system|>"),
        ],
    ),
    ins(
        "OpenOrca OpenChat",
        "User: ... Assistant: ... <|end_of_turn|>",
        &[
            ("enabled", "true"),
            ("wrap", "false"),
            ("names_behavior", "none"),
            ("input_sequence", "User: "),
            ("output_sequence", "Assistant: "),
            ("input_suffix", "<|end_of_turn|>"),
            ("output_suffix", "<|end_of_turn|>"),
            ("stop_sequence", "<|end_of_turn|>"),
        ],
    ),
    ctx(
        "Default",
        "system, description, personality, scenario, persona",
        &[
            ("story_string", STORY),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "Short",
        "system, description, scenario, persona (no labels)",
        &[
            ("story_string", SHORT),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "Labeled",
        "Character: / Personality: / Scenario: / About you:",
        &[
            ("story_string", LABELED),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "Pygmalion",
        "{{char}}'s Persona: ..., <START> separators",
        &[
            ("story_string", PYGMALION),
            ("example_separator", "<START>"),
            ("chat_start", "<START>"),
        ],
    ),
    ctx(
        "Story",
        "no labels, for story writing",
        &[
            ("story_string", STORY_PLAIN),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "Old Default",
        "the older SillyTavern wording, <START> separators",
        &[
            ("story_string", OLD_DEFAULT),
            ("example_separator", "<START>"),
            ("chat_start", "<START>"),
        ],
    ),
    ctx(
        "Simple Proxy",
        "Simple Proxy for Tavern: ## char, ### Input:",
        &[
            ("story_string", SIMPLE_PROXY),
            ("example_separator", "### New Roleplay:"),
            ("chat_start", "### New Roleplay:"),
        ],
    ),
    ctx(
        "Alpaca",
        "an Alpaca instruction line, then the card",
        &[
            ("story_string", ALPACA_CTX),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "Metharme",
        "{{char}}'s Persona: ... Play the role of {{char}}.",
        &[
            ("story_string", METHARME_CTX),
            ("example_separator", "<START>"),
            ("chat_start", "<START>"),
        ],
    ),
    ctx(
        "Roleplay",
        "Enter roleplay mode ... with labelled card parts",
        &[
            ("story_string", ROLEPLAY_CTX),
            ("example_separator", "***"),
            ("chat_start", "***"),
        ],
    ),
    ctx(
        "No separators",
        "the default story string, nothing between parts",
        &[
            ("story_string", STORY),
            ("example_separator", ""),
            ("chat_start", ""),
        ],
    ),
];

// ---- the settings -------------------------------------------------------------

/// Typed storage for every formatting setting (the values in `FIELDS`).
///
/// The on-disk YAML still has the `context` / `instruct` / `reply` /
/// `display` sections of key/value maps for hand-edit compatibility, but in
/// memory every setting has a field of its own. No runtime code reads or
/// writes a `Map<String, Value>` of settings.
#[derive(Clone, PartialEq, Debug)]
pub struct FormattingConfig {
    // context
    pub story_string: String,
    pub story_string_position: String,
    pub story_string_depth: String,
    pub story_string_role: String,
    pub always_force_name2: bool,
    pub examples: String,
    pub example_separator: String,
    pub chat_start: String,
    pub use_stop_strings: bool,
    pub names_as_stop_strings: bool,
    // instruct
    pub enabled: bool,
    pub names_behavior: String,
    pub wrap: bool,
    pub macro_on: bool,
    pub input_sequence: String,
    pub input_suffix: String,
    pub output_sequence: String,
    pub output_suffix: String,
    pub system_sequence: String,
    pub system_suffix: String,
    pub first_output_sequence: String,
    pub last_output_sequence: String,
    pub first_input_sequence: String,
    pub last_input_sequence: String,
    pub last_system_sequence: String,
    pub system_same_as_user: bool,
    pub skip_examples: bool,
    pub stop_sequence: String,
    pub sequences_as_stop_strings: bool,
    pub story_string_prefix: String,
    pub story_string_suffix: String,
    // reply
    pub trim_sentences: bool,
    pub collapse_newlines: bool,
    pub single_line: bool,
    pub custom_stopping_strings: String,
    pub custom_stopping_strings_macro: bool,
    // display
    pub preset_display: String,
    pub thinking_display: String,
    pub markup_render: String,
    pub image_render: String,
    pub streaming_speed: String,
}

impl Default for FormattingConfig {
    fn default() -> FormattingConfig {
        FormattingConfig {
            story_string: STORY.to_string(),
            story_string_position: "prompt".to_string(),
            story_string_depth: "1".to_string(),
            story_string_role: "system".to_string(),
            always_force_name2: true,
            examples: "gradual push-out".to_string(),
            example_separator: "***".to_string(),
            chat_start: "***".to_string(),
            use_stop_strings: false,
            names_as_stop_strings: true,
            enabled: false,
            names_behavior: "force".to_string(),
            wrap: true,
            macro_on: true,
            input_sequence: String::new(),
            input_suffix: String::new(),
            output_sequence: String::new(),
            output_suffix: String::new(),
            system_sequence: String::new(),
            system_suffix: String::new(),
            first_output_sequence: String::new(),
            last_output_sequence: String::new(),
            first_input_sequence: String::new(),
            last_input_sequence: String::new(),
            last_system_sequence: String::new(),
            system_same_as_user: false,
            skip_examples: false,
            stop_sequence: String::new(),
            sequences_as_stop_strings: false,
            story_string_prefix: String::new(),
            story_string_suffix: String::new(),
            trim_sentences: false,
            collapse_newlines: false,
            single_line: false,
            custom_stopping_strings: String::new(),
            custom_stopping_strings_macro: true,
            preset_display: "native".to_string(),
            thinking_display: "collapsed".to_string(),
            markup_render: "render".to_string(),
            image_render: "render".to_string(),
            streaming_speed: "0".to_string(),
        }
    }
}

impl FormattingConfig {
    /// The default value for a setting key, as a typed JSON value.
    fn default_for(key: &'static str) -> Value {
        FIELDS
            .iter()
            .find(|f| f.key == key)
            .map(|f| f.default_value())
            .unwrap_or(Value::Null)
    }

    /// Current value of a setting key (already coerced when set).
    pub fn get_key(&self, key: &'static str) -> Value {
        match key {
            "story_string" => json!(self.story_string),
            "story_string_position" => json!(self.story_string_position),
            "story_string_depth" => json!(self.story_string_depth),
            "story_string_role" => json!(self.story_string_role),
            "always_force_name2" => json!(self.always_force_name2),
            "examples" => json!(self.examples),
            "example_separator" => json!(self.example_separator),
            "chat_start" => json!(self.chat_start),
            "use_stop_strings" => json!(self.use_stop_strings),
            "names_as_stop_strings" => json!(self.names_as_stop_strings),
            "enabled" => json!(self.enabled),
            "names_behavior" => json!(self.names_behavior),
            "wrap" => json!(self.wrap),
            "macro" => json!(self.macro_on),
            "input_sequence" => json!(self.input_sequence),
            "input_suffix" => json!(self.input_suffix),
            "output_sequence" => json!(self.output_sequence),
            "output_suffix" => json!(self.output_suffix),
            "system_sequence" => json!(self.system_sequence),
            "system_suffix" => json!(self.system_suffix),
            "first_output_sequence" => json!(self.first_output_sequence),
            "last_output_sequence" => json!(self.last_output_sequence),
            "first_input_sequence" => json!(self.first_input_sequence),
            "last_input_sequence" => json!(self.last_input_sequence),
            "last_system_sequence" => json!(self.last_system_sequence),
            "system_same_as_user" => json!(self.system_same_as_user),
            "skip_examples" => json!(self.skip_examples),
            "stop_sequence" => json!(self.stop_sequence),
            "sequences_as_stop_strings" => json!(self.sequences_as_stop_strings),
            "story_string_prefix" => json!(self.story_string_prefix),
            "story_string_suffix" => json!(self.story_string_suffix),
            "trim_sentences" => json!(self.trim_sentences),
            "collapse_newlines" => json!(self.collapse_newlines),
            "single_line" => json!(self.single_line),
            "custom_stopping_strings" => json!(self.custom_stopping_strings),
            "custom_stopping_strings_macro" => json!(self.custom_stopping_strings_macro),
            "preset_display" => json!(self.preset_display),
            "thinking_display" => json!(self.thinking_display),
            "markup_render" => json!(self.markup_render),
            "image_render" => json!(self.image_render),
            "streaming_speed" => json!(self.streaming_speed),
            _ => Value::Null,
        }
    }

    fn set_key(&mut self, key: &'static str, v: &Value) {
        let fd = FIELDS.iter().find(|f| f.key == key);
        let Some(fd) = fd else { return };
        let v = fd.coerce(v);
        let s = || v.as_str().unwrap_or("").to_string();
        let b = || v.as_bool().unwrap_or(false);
        match key {
            "story_string" => self.story_string = s(),
            "story_string_position" => self.story_string_position = s(),
            "story_string_depth" => self.story_string_depth = s(),
            "story_string_role" => self.story_string_role = s(),
            "always_force_name2" => self.always_force_name2 = b(),
            "examples" => self.examples = s(),
            "example_separator" => self.example_separator = s(),
            "chat_start" => self.chat_start = s(),
            "use_stop_strings" => self.use_stop_strings = b(),
            "names_as_stop_strings" => self.names_as_stop_strings = b(),
            "enabled" => self.enabled = b(),
            "names_behavior" => self.names_behavior = s(),
            "wrap" => self.wrap = b(),
            "macro" => self.macro_on = b(),
            "input_sequence" => self.input_sequence = s(),
            "input_suffix" => self.input_suffix = s(),
            "output_sequence" => self.output_sequence = s(),
            "output_suffix" => self.output_suffix = s(),
            "system_sequence" => self.system_sequence = s(),
            "system_suffix" => self.system_suffix = s(),
            "first_output_sequence" => self.first_output_sequence = s(),
            "last_output_sequence" => self.last_output_sequence = s(),
            "first_input_sequence" => self.first_input_sequence = s(),
            "last_input_sequence" => self.last_input_sequence = s(),
            "last_system_sequence" => self.last_system_sequence = s(),
            "system_same_as_user" => self.system_same_as_user = b(),
            "skip_examples" => self.skip_examples = b(),
            "stop_sequence" => self.stop_sequence = s(),
            "sequences_as_stop_strings" => self.sequences_as_stop_strings = b(),
            "story_string_prefix" => self.story_string_prefix = s(),
            "story_string_suffix" => self.story_string_suffix = s(),
            "trim_sentences" => self.trim_sentences = b(),
            "collapse_newlines" => self.collapse_newlines = b(),
            "single_line" => self.single_line = b(),
            "custom_stopping_strings" => self.custom_stopping_strings = s(),
            "custom_stopping_strings_macro" => self.custom_stopping_strings_macro = b(),
            "preset_display" => self.preset_display = s(),
            "thinking_display" => self.thinking_display = s(),
            "markup_render" => self.markup_render = s(),
            "image_render" => self.image_render = s(),
            "streaming_speed" => self.streaming_speed = s(),
            _ => {}
        }
    }

    fn reset_key(&mut self, key: &'static str) {
        self.set_key(key, &Self::default_for(key));
    }

    /// The prompt-builder context template.
    pub fn context_template(&self) -> crate::settings::ContextTemplate {
        crate::settings::ContextTemplate {
            story_string: self.story_string.clone(),
            story_string_position: if self.story_string_position == "chat" {
                1
            } else {
                0
            },
            story_string_depth: self
                .story_string_depth
                .trim()
                .parse::<i64>()
                .unwrap_or(1)
                .clamp(0, 9999),
            story_string_role: match self.story_string_role.as_str() {
                "user" => 1,
                "assistant" => 2,
                _ => 0,
            },
            example_separator: self.example_separator.clone(),
            chat_start: self.chat_start.clone(),
            use_stop_strings: self.use_stop_strings,
            names_as_stop_strings: self.names_as_stop_strings,
        }
    }

    /// The prompt-builder instruct template.
    pub fn instruct_template(&self) -> crate::settings::InstructTemplate {
        crate::settings::InstructTemplate {
            enabled: self.enabled,
            input_sequence: self.input_sequence.clone(),
            output_sequence: self.output_sequence.clone(),
            first_output_sequence: self.first_output_sequence.clone(),
            last_output_sequence: self.last_output_sequence.clone(),
            system_sequence: self.system_sequence.clone(),
            last_system_sequence: self.last_system_sequence.clone(),
            first_input_sequence: self.first_input_sequence.clone(),
            last_input_sequence: self.last_input_sequence.clone(),
            input_suffix: self.input_suffix.clone(),
            output_suffix: self.output_suffix.clone(),
            system_suffix: self.system_suffix.clone(),
            stop_sequence: self.stop_sequence.clone(),
            wrap: self.wrap,
            macro_on: self.macro_on,
            names_behavior: self.names_behavior.clone(),
            system_same_as_user: self.system_same_as_user,
            skip_examples: self.skip_examples,
            sequences_as_stop_strings: self.sequences_as_stop_strings,
            story_string_prefix: self.story_string_prefix.clone(),
            story_string_suffix: self.story_string_suffix.clone(),
        }
    }

    /// The reply/display part of `PowerUser` (with the given persona block).
    pub fn power_user(
        &self,
        persona: crate::settings::PersonaInjection,
    ) -> crate::settings::PowerUser {
        crate::settings::PowerUser {
            persona,
            streaming_speed: self
                .streaming_speed
                .trim()
                .parse::<i64>()
                .unwrap_or(0)
                .clamp(0, 9999) as usize,
            trim_sentences: self.trim_sentences,
            pin_examples: self.examples == "always include",
            strip_examples: self.examples == "never include",
            markup_render: crate::markup::MarkupMode::from_setting(&self.markup_render),
            image_render: crate::markup::ImageRenderMode::from_setting(&self.image_render),
            always_force_name2: self.always_force_name2,
            prefer_character_prompt: true,
            prefer_character_jailbreak: true,
            single_line: self.single_line,
            collapse_newlines: self.collapse_newlines,
            custom_stopping_strings: self
                .custom_stopping_strings
                .split('\n')
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
            custom_stopping_strings_macro: self.custom_stopping_strings_macro,
            preset_display: self.preset_display.clone(),
            thinking_display: self.thinking_display.clone(),
        }
    }

    /// All fields of one section as a JSON map (for legacy adapters / YAML).
    fn section_values(&self, sec: Sec) -> Map<String, Value> {
        let mut out = Map::new();
        for fd in FIELDS.iter().filter(|f| f.sec == sec) {
            out.insert(fd.key.to_string(), self.get_key(fd.key));
        }
        out
    }
}

/// What `formatting.yaml` holds. Storage is the typed [`FormattingConfig`];
/// the file format stays section maps for hand-edit compatibility.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Formatting {
    pub config: FormattingConfig,
    explicit: BTreeSet<&'static str>,
}

impl Formatting {
    pub fn config(&self) -> &FormattingConfig {
        &self.config
    }

    /// The value of a setting (its default when not set).
    pub fn get(&self, fd: &Field) -> Value {
        if self.explicit.contains(fd.key) {
            self.config.get_key(fd.key)
        } else {
            fd.default_value()
        }
    }

    pub fn set(&mut self, fd: &Field, v: Value) {
        self.config.set_key(fd.key, &v);
        self.explicit.insert(fd.key);
    }

    pub fn reset(&mut self, fd: &Field) {
        self.config.reset_key(fd.key);
        self.explicit.remove(fd.key);
    }

    /// Replace the template a preset belongs to (a context preset keeps the
    /// stop switches).
    pub fn apply_preset(&mut self, p: &Preset) {
        for fd in FIELDS.iter().filter(|f| f.sec == p.sec) {
            let keep = p.sec == Sec::Context
                && !matches!(fd.key, "story_string" | "example_separator" | "chat_start");
            if !keep {
                self.reset(fd);
            }
        }
        for (key, text) in p.values {
            if let Some(fd) = FIELDS.iter().find(|f| f.key == *key) {
                let v = match fd.kind {
                    Kind::Toggle => json!(*text == "true"),
                    _ => json!(*text),
                };
                self.set(fd, v);
            }
        }
    }

    /// The same settings with every one written out, so two of them compare
    /// equal when they mean the same (a default stored or left out alike).
    pub fn normalized(&self) -> Formatting {
        let mut out = self.clone();
        for fd in FIELDS {
            out.config.set_key(fd.key, &self.get(fd));
            out.explicit.insert(fd.key);
        }
        out
    }

    /// Does the template of `p` hold exactly what applying `p` would give
    /// (the preset in use)?
    pub fn preset_is_current(&self, p: &Preset) -> bool {
        let mut applied = self.clone();
        applied.apply_preset(p);
        applied.section(p.sec) == self.section(p.sec)
    }

    /// Every setting of section `s` with its value, as a JSON object.
    fn section(&self, s: Sec) -> Map<String, Value> {
        let mut out = Map::new();
        for fd in FIELDS.iter().filter(|f| f.sec == s) {
            out.insert(fd.key.to_string(), self.get(fd));
        }
        out
    }

    /// Write every setting into an in-memory SillyTavern settings value.
    /// This is the legacy/import compatibility boundary; runtime config is
    /// assembled from [`FormattingConfig`] directly.
    pub fn apply(&self, settings: &mut Value) {
        if !settings
            .get("power_user")
            .map(|v| v.is_object())
            .unwrap_or(false)
        {
            settings["power_user"] = json!({});
        }
        let pu = &mut settings["power_user"];
        let mut context = self.section(Sec::Context);
        let text_of = |m: &Map<String, Value>, k: &str| -> String {
            m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
        };
        // The prompt builder reads these three as numbers.
        let pos = if text_of(&context, "story_string_position") == "chat" {
            1
        } else {
            0
        };
        let depth = text_of(&context, "story_string_depth")
            .trim()
            .parse::<i64>()
            .unwrap_or(1)
            .clamp(0, 9999);
        let role = match text_of(&context, "story_string_role").as_str() {
            "user" => 1,
            "assistant" => 2,
            _ => 0,
        };
        context.insert("story_string_position".into(), json!(pos));
        context.insert("story_string_depth".into(), json!(depth));
        context.insert("story_string_role".into(), json!(role));
        let examples = text_of(&context, "examples");
        pu["context"] = Value::Object(context);
        pu["instruct"] = Value::Object(self.section(Sec::Instruct));
        let mut reply = self.section(Sec::Reply);
        // The prompt builder reads the custom stop strings as a JSON list in a string.
        let stops: Vec<String> = text_of(&reply, "custom_stopping_strings")
            .split('\n')
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect();
        reply.insert(
            "custom_stopping_strings".into(),
            json!(if stops.is_empty() {
                String::new()
            } else {
                json!(stops).to_string()
            }),
        );
        for (k, v) in reply {
            pu[k] = v;
        }
        let mut display = self.section(Sec::Display);
        // The chat screen reads the streaming speed as a number.
        let speed = text_of(&display, "streaming_speed")
            .trim()
            .parse::<i64>()
            .unwrap_or(0)
            .clamp(0, 9999);
        display.insert("streaming_speed".into(), json!(speed));
        for (k, v) in display {
            pu[k] = v;
        }
        pu["always_force_name2"] = self.get(field_of("always_force_name2"));
        pu["pin_examples"] = json!(examples == "always include");
        pu["strip_examples"] = json!(examples == "never include");
    }

    // ---- the file

    /// `None` when there is no file yet.
    pub fn load_in(root: &config::StorageRoot) -> Result<Option<Formatting>> {
        let Some(path) = root.formatting_path() else {
            return Ok(None);
        };
        crate::store::SingleFileStore::<Formatting>::new(path).load()
    }

    pub fn load() -> Result<Option<Formatting>> {
        Self::load_in(&config::storage_root())
    }

    fn to_text(&self) -> Result<String> {
        // Write every setting, so the file shows what there is to edit.
        let full = self.normalized();
        let mut text = String::from(
            "# tarpi formatting. Edited with /formatting in a chat; hand edits are fine too.\n",
        );
        text.push_str(&serde_yaml::to_string(&full).context("writing formatting.yaml")?);
        Ok(text)
    }

    pub fn save_in(&self, root: &config::StorageRoot) -> Result<()> {
        let path = root
            .formatting_path()
            .ok_or_else(|| anyhow!("no config directory on this system"))?;
        crate::store::SingleFileStore::<Formatting>::new(path).save(self)
    }

    pub fn save(&self) -> Result<()> {
        self.save_in(&config::storage_root())
    }
}

impl crate::store::SingleFileStored for Formatting {
    fn decode(bytes: &[u8]) -> Result<Formatting> {
        serde_yaml::from_slice(bytes).context("parsing formatting.yaml")
    }

    fn encode(&self) -> Result<Vec<u8>> {
        Ok(self.to_text()?.into_bytes())
    }
}

impl Serialize for Formatting {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let full = self.normalized();
        let mut m = serializer.serialize_map(Some(4))?;
        m.serialize_entry("context", &full.config.section_values(Sec::Context))?;
        m.serialize_entry("instruct", &full.config.section_values(Sec::Instruct))?;
        m.serialize_entry("reply", &full.config.section_values(Sec::Reply))?;
        m.serialize_entry("display", &full.config.section_values(Sec::Display))?;
        m.end()
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawFormatting {
    context: Map<String, Value>,
    instruct: Map<String, Value>,
    reply: Map<String, Value>,
    display: Map<String, Value>,
}

impl<'de> Deserialize<'de> for Formatting {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let raw = RawFormatting::deserialize(deserializer)?;
        // Older files used the `hide_markup` toggle; true means `strip`.
        let has_markup_render = raw.display.contains_key("markup_render");
        let legacy_hide = raw
            .display
            .get("hide_markup")
            .map(legacy_truthy)
            .unwrap_or(false);
        let mut out = Formatting::default();
        for (sec, map) in [
            (Sec::Context, raw.context),
            (Sec::Instruct, raw.instruct),
            (Sec::Reply, raw.reply),
            (Sec::Display, raw.display),
        ] {
            for fd in FIELDS.iter().filter(|f| f.sec == sec) {
                if let Some(v) = map.get(fd.key) {
                    out.set(fd, v.clone());
                }
            }
        }
        if !has_markup_render && legacy_hide {
            out.set(field_of("markup_render"), json!("strip"));
        }
        Ok(out)
    }
}

fn legacy_truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "on" | "1"
        ),
        Value::Number(n) => n.as_i64().is_some_and(|x| x != 0),
        _ => false,
    }
}

fn field_of(key: &str) -> &'static Field {
    FIELDS.iter().find(|f| f.key == key).expect("known setting")
}

// ---- one-line editing --------------------------------------------------------

/// Text as shown in a one-line editor: a line break is `\n`, a backslash `\\`.
pub fn esc(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// The reverse of [`esc`]; a backslash before anything else stays as it is.
pub fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.peek() {
                Some('n') => {
                    it.next();
                    out.push('\n');
                }
                Some('\\') => {
                    it.next();
                    out.push('\\');
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(key: &str) -> &'static Field {
        FIELDS.iter().find(|f| f.key == key).unwrap()
    }

    #[test]
    fn typed_defaults_match_the_field_table() {
        let c = FormattingConfig::default();
        for fd in FIELDS {
            assert_eq!(c.get_key(fd.key), fd.default_value(), "{}", fd.key);
        }

        // merged: keys_are_unique

        for (i, a) in FIELDS.iter().enumerate() {
            for b in &FIELDS[i + 1..] {
                assert_ne!(a.key, b.key);
            }
        }

        // merged: fields_are_grouped_by_section

        let mut seen: Vec<Sec> = Vec::new();
        for f in FIELDS {
            if seen.last() != Some(&f.sec) {
                assert!(!seen.contains(&f.sec), "{} is split", f.key);
                seen.push(f.sec);
            }
        }
    }

    #[test]
    fn escaping_round_trips() {
        for s in ["", "plain", "a\nb\n\nc", "back\\slash", "\\n", "x\\\ny"] {
            assert_eq!(unesc(&esc(s)), s);
        }
        assert_eq!(unesc("a\\nb"), "a\nb");
        assert_eq!(unesc("a\\qb"), "a\\qb");
    }

    #[test]
    fn apply_fills_what_the_prompt_builder_reads() {
        let mut f = Formatting::default();
        f.set(field("story_string"), json!("{{description}}"));
        f.set(field("enabled"), json!(true));
        f.set(field("trim_sentences"), json!(true));
        let mut s = json!({"power_user": {"context": {"stale": 1}, "other": 5}});
        f.apply(&mut s);
        assert_eq!(
            s["power_user"]["context"]["story_string"],
            "{{description}}"
        );
        assert!(s["power_user"]["context"].get("stale").is_none());
        assert_eq!(s["power_user"]["instruct"]["enabled"], true);
        assert_eq!(s["power_user"]["instruct"]["names_behavior"], "force");
        assert_eq!(s["power_user"]["trim_sentences"], true);
        assert_eq!(s["power_user"]["other"], 5);

        // merged: the_new_settings_reach_the_prompt_builder

        let mut f = Formatting::default();
        f.set(field("story_string_position"), json!("chat"));
        f.set(field("story_string_depth"), json!("3"));
        f.set(field("story_string_role"), json!("user"));
        f.set(field("always_force_name2"), json!(false));
        f.set(field("examples"), json!("never include"));
        f.set(field("custom_stopping_strings"), json!("###\n[END]"));
        let mut s = json!({});
        f.apply(&mut s);
        let pu = &s["power_user"];
        assert_eq!(pu["context"]["story_string_position"], 1);
        assert_eq!(pu["context"]["story_string_depth"], 3);
        assert_eq!(pu["context"]["story_string_role"], 1);
        assert_eq!(pu["always_force_name2"], false);
        assert_eq!(pu["pin_examples"], false);
        assert_eq!(pu["strip_examples"], true);
        assert_eq!(pu["custom_stopping_strings"], "[\"###\",\"[END]\"]");
        f.set(field("examples"), json!("always include"));
        f.set(field("story_string_depth"), json!("abc"));
        f.apply(&mut s);
        assert_eq!(s["power_user"]["pin_examples"], true);
        assert_eq!(s["power_user"]["context"]["story_string_depth"], 1);

        // merged: defaults_keep_the_old_behaviour

        let mut s = json!({});
        Formatting::default().apply(&mut s);
        let pu = &s["power_user"];
        assert_eq!(pu["context"]["story_string_position"], 0);
        assert_eq!(pu["always_force_name2"], true);
        assert_eq!(pu["pin_examples"], false);
        assert_eq!(pu["strip_examples"], false);
        assert_eq!(pu["custom_stopping_strings"], "");
    }

    #[test]
    fn a_preset_replaces_the_whole_instruct_template() {
        let mut f = Formatting::default();
        f.set(field("last_output_sequence"), json!("old"));
        f.set(field("chat_start"), json!("keep"));
        f.apply_preset(PRESETS.iter().find(|p| p.name == "ChatML").unwrap());
        assert_eq!(f.get(field("enabled")), json!(true));
        assert_eq!(f.get(field("input_sequence")), json!("<|im_start|>user"));
        assert_eq!(f.get(field("last_output_sequence")), json!(""));
        assert_eq!(f.get(field("chat_start")), json!("keep"));
        f.apply_preset(&PRESETS[0]);
        assert_eq!(f.get(field("enabled")), json!(false));
    }

    #[test]
    fn a_context_preset_keeps_the_instruct_template_and_the_switches() {
        let mut f = Formatting::default();
        f.apply_preset(PRESETS.iter().find(|p| p.name == "ChatML").unwrap());
        f.set(field("use_stop_strings"), json!(true));
        f.apply_preset(PRESETS.iter().find(|p| p.name == "Pygmalion").unwrap());
        assert_eq!(f.get(field("chat_start")), json!("<START>"));
        assert!(f
            .get(field("story_string"))
            .as_str()
            .unwrap()
            .contains("Persona:"));
        assert_eq!(f.get(field("use_stop_strings")), json!(true));
        assert_eq!(f.get(field("enabled")), json!(true));
    }

    #[test]
    fn every_preset_only_names_settings_of_its_own_template() {
        for p in PRESETS {
            assert!(matches!(p.sec, Sec::Context | Sec::Instruct), "{}", p.name);
            for (key, _) in p.values {
                let fd = FIELDS.iter().find(|f| f.key == *key);
                assert!(fd.is_some(), "{}: unknown setting {}", p.name, key);
                assert_eq!(fd.unwrap().sec, p.sec, "{}: {}", p.name, key);
            }
        }
        assert!(presets(Sec::Context).len() > 1 && presets(Sec::Instruct).len() > 1);
        assert!(presets(Sec::Reply).is_empty());

        // merged: preset_names_are_unique_within_a_template

        for sec in [Sec::Context, Sec::Instruct] {
            let list = presets(sec);
            for (i, a) in list.iter().enumerate() {
                for b in &list[i + 1..] {
                    assert_ne!(a.name, b.name);
                }
            }
        }
    }

    #[test]
    fn the_file_format_round_trips() {
        let mut f = Formatting::default();
        f.set(
            field("story_string"),
            json!("{{#if description}}{{description}}\n{{/if}}"),
        );
        f.set(field("wrap"), json!(false));
        let full = f.normalized();
        let text = serde_yaml::to_string(&full).unwrap();
        let back: Formatting = serde_yaml::from_str(&text).unwrap();
        for fd in FIELDS {
            assert_eq!(back.get(fd), f.get(fd), "{}", fd.key);
        }
    }

    #[test]
    fn wrong_types_fall_back_to_the_default() {
        let mut f = Formatting::default();
        f.set(field("wrap"), json!(5));
        f.set(field("names_behavior"), json!("sometimes"));
        f.set(field("story_string"), json!(["a"]));
        assert_eq!(f.get(field("wrap")), json!(true));
        assert_eq!(f.get(field("names_behavior")), json!("force"));
        assert_eq!(
            f.get(field("story_string")),
            field("story_string").default_value()
        );
    }

    #[test]
    fn a_hand_edited_file_is_read_generously() {
        let f: Formatting = serde_yaml::from_str(
            "context:\n  story_string_depth: 3\n  chat_start:\n  examples: Always Include\ninstruct:\n  wrap: no\n  enabled: 'on'\n  input_sequence: 7\n",
        )
        .unwrap();
        assert_eq!(f.get(field("story_string_depth")), json!("3"));
        assert_eq!(f.get(field("chat_start")), json!(""));
        assert_eq!(f.get(field("examples")), json!("always include"));
        assert_eq!(f.get(field("wrap")), json!(false));
        assert_eq!(f.get(field("enabled")), json!(true));
        assert_eq!(f.get(field("input_sequence")), json!("7"));
        let mut s = json!({});
        f.apply(&mut s);
        assert_eq!(s["power_user"]["context"]["story_string_depth"], 3);
        assert_eq!(s["power_user"]["pin_examples"], true);
    }

    #[test]
    fn legacy_hide_markup_maps_to_strip_and_is_not_written_back() {
        let on: Formatting = serde_yaml::from_str("display:\n  hide_markup: true\n").unwrap();
        assert_eq!(on.get(field("markup_render")), json!("strip"));
        let off: Formatting = serde_yaml::from_str("display:\n  hide_markup: false\n").unwrap();
        assert_eq!(off.get(field("markup_render")), json!("render"));
        // The new key wins when a file has both.
        let both: Formatting =
            serde_yaml::from_str("display:\n  hide_markup: true\n  markup_render: raw\n").unwrap();
        assert_eq!(both.get(field("markup_render")), json!("raw"));
        let saved = serde_yaml::to_string(&on.normalized()).unwrap();
        assert!(!saved.contains("hide_markup"), "{saved}");
        assert!(saved.contains("markup_render: strip"), "{saved}");
    }

    #[test]
    fn image_render_defaults_to_render_and_round_trips() {
        let mut f = Formatting::default();
        assert_eq!(f.get(field("image_render")), json!("render"));
        f.set(field("image_render"), json!("text"));
        let mut s = json!({});
        f.apply(&mut s);
        assert_eq!(s["power_user"]["image_render"], json!("text"));
        let saved = serde_yaml::to_string(&f.normalized()).unwrap();
        assert!(saved.contains("image_render: text"), "{saved}");
        let back: Formatting = serde_yaml::from_str(&saved).unwrap();
        assert_eq!(back.get(field("image_render")), json!("text"));
        // Hand-edited files coerce via the Choice options; unknown values
        // fall back to render.
        let hidden: Formatting = serde_yaml::from_str("display:\n  image_render: hide\n").unwrap();
        assert_eq!(hidden.get(field("image_render")), json!("hide"));
        let bad: Formatting = serde_yaml::from_str("display:\n  image_render: nope\n").unwrap();
        assert_eq!(bad.get(field("image_render")), json!("render"));
    }

    #[test]
    fn the_depth_must_be_a_number() {
        let d = field("story_string_depth");
        assert!(validate(d, "0").is_ok());
        assert!(validate(d, " 12 ").is_ok());
        assert!(validate(d, "9999").is_ok());
        assert!(validate(d, "10000").is_err());
        assert!(validate(d, "-1").is_err());
        assert!(validate(d, "abc").is_err());
        assert!(validate(d, "").is_err());
        assert!(validate(field("chat_start"), "anything").is_ok());
    }

    #[test]
    fn a_broken_story_string_is_reported_but_accepted() {
        let st = field("story_string");
        assert!(warnings(st, st.default_value().as_str().unwrap()).is_empty());
        assert_eq!(warnings(st, "{{#if description}}x").len(), 1);
        assert!(warnings(field("chat_start"), "{{#if x}}").is_empty());
        assert!(validate(st, "{{#if description}}x").is_ok());
    }

    #[test]
    fn the_streaming_speed_reaches_the_chat_screen_as_a_number() {
        // The default is the old behaviour: shown as fast as it arrives.
        let mut s = json!({});
        Formatting::default().apply(&mut s);
        assert_eq!(s["power_user"]["streaming_speed"], 0);
        let mut f = Formatting::default();
        f.set(field("streaming_speed"), json!("120"));
        f.apply(&mut s);
        assert_eq!(s["power_user"]["streaming_speed"], 120);
        // A hand-edited file: a bare number, or rubbish, read generously.
        let mut f: Formatting = serde_yaml::from_str("display:\n  streaming_speed: 45\n").unwrap();
        f.apply(&mut s);
        assert_eq!(s["power_user"]["streaming_speed"], 45);
        f.set(field("streaming_speed"), json!("abc"));
        f.apply(&mut s);
        assert_eq!(s["power_user"]["streaming_speed"], 0);
        // And only a whole number can be typed in.
        let fd = field("streaming_speed");
        assert!(validate(fd, "0").is_ok());
        assert!(validate(fd, " 250 ").is_ok());
        assert!(validate(fd, "9999").is_ok());
        assert!(validate(fd, "10000").is_err());
        assert!(validate(fd, "-1").is_err());
        assert!(validate(fd, "fast").is_err());
        assert!(validate(fd, "").is_err());
    }

    #[test]
    fn settings_compare_equal_when_they_mean_the_same() {
        let mut a = Formatting::default();
        let b = Formatting::default();
        a.set(field("wrap"), json!(true)); // the default, written out
        assert_ne!(a, b);
        assert_eq!(a.normalized(), b.normalized());
        a.set(field("wrap"), json!(false));
        assert_ne!(a.normalized(), b.normalized());
    }
}

#[cfg(test)]
mod single_file_contract_tests {
    use super::*;

    #[test]
    fn formatting_single_file_store_meets_the_contract() {
        let dir = std::env::temp_dir().join(format!("tarpi-contract-fmt-{}", uuid::Uuid::new_v4()));
        let sample = Formatting::default().normalized();
        crate::store::contract::single_file_contract(&dir.join("formatting.yaml"), sample);
    }
}
