//! Text Completion support (llama.cpp, KoboldCpp, Ooba, TabbyAPI, vLLM, ...).
//!
//! Mirrors SillyTavern's own pipeline for `main_api = "textgenerationwebui"`:
//! context template (story string), instruct template, example dialogue,
//! stop strings and the sampler parameters from the active preset. All of it
//! is read from the in-memory settings (`config::base_settings`) with tarpi's
//! own persona, system prompt, `formatting.yaml` and API connection written
//! over them.

use crate::character::Character;
use crate::chat;
use crate::jv::*;
use crate::lorebook::Place;
use crate::note::{self, Note};
use crate::prompt::{strip_card_comments, subst, ChatMsg, Ctx};
use serde_json::Value;
use std::collections::HashMap;

static NULL: Value = Value::Null;

/// A `chars_per_token` that keeps the history from being trimmed (the status
/// row counts the whole prompt with it).
pub const NO_TRIM: f32 = 1.0e6;

/// The `textgenerationwebui_settings.type` of a connection that takes chat
/// `messages` instead of one text prompt (`conn::chatcompletion`). The story
/// string becomes the system message and every message keeps its role, so
/// tarpi's instruct template is not used for it.
pub const CHAT_TYPE: &str = "chat";

/// Whether `textgenerationwebui_settings.type` is a chat-completion kind.
pub fn is_chat_type(ty: &str) -> bool {
    ty == CHAT_TYPE
}

fn sub<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&NULL)
}

// ------------------------------------------------------------ small helpers

pub fn replace_ci(s: &str, pat: &str, rep: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let pat_l = pat.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut last = 0usize;
    for (i, _) in lower.match_indices(&pat_l) {
        out.push_str(&s[last..i]);
        out.push_str(rep);
        last = i + pat.len();
    }
    out.push_str(&s[last..]);
    out
}

fn names_ctx(user: &str, char_name: &str) -> Ctx {
    Ctx {
        user: user.to_string(),
        char_name: char_name.to_string(),
        ..Ctx::default()
    }
}

fn chop_one_newline(s: &mut String) {
    if s.ends_with('\n') {
        s.pop();
    }
}

// ------------------------------------------------ story string (handlebars)

enum Node {
    Text(String),
    Var(String),
    If {
        name: String,
        negate: bool,
        then: Vec<Node>,
        other: Vec<Node>,
    },
}

fn tokenize(tpl: &str) -> Vec<(bool, String)> {
    let mut toks: Vec<(bool, String)> = Vec::new();
    let mut rest = tpl;
    while let Some(s) = rest.find("{{") {
        if s > 0 {
            toks.push((false, rest[..s].to_string()));
        }
        let after = &rest[s + 2..];
        match after.find("}}") {
            Some(e) => {
                toks.push((true, after[..e].trim().to_string()));
                rest = &after[e + 2..];
            }
            None => {
                toks.push((false, rest[s..].to_string()));
                rest = "";
                break;
            }
        }
    }
    if !rest.is_empty() {
        toks.push((false, rest.to_string()));
    }
    toks
}

/// Names a story string can test with `{{#if name}}` (the ones `build_prompt`
/// fills in).
pub const STORY_FIELDS: &[&str] = &[
    "system",
    "description",
    "personality",
    "scenario",
    "persona",
    "char",
    "user",
    "wiBefore",
    "wiAfter",
    "loreBefore",
    "loreAfter",
    "anchorBefore",
    "anchorAfter",
    "mesExamples",
    "mesExamplesRaw",
];

/// What is wrong with a story string, in words for the `/formatting` editor.
/// The renderer is forgiving (an unclosed `{{#if}}` runs to the end, a stray
/// `{{/if}}` is printed as it is, a name that is never set is always empty),
/// so a typo gives a strange prompt and no error: this says so up front.
pub fn check_template(tpl: &str) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let mut open = 0usize;
    for (is_tag, c) in tokenize(tpl) {
        if !is_tag {
            continue;
        }
        if let Some(n) = c.strip_prefix("#if ").or_else(|| c.strip_prefix("#unless ")) {
            let n = n.trim();
            if !STORY_FIELDS.contains(&n) {
                problems.push(format!("{{{{#if {}}}}} tests a name that is never filled in", n));
            }
            open += 1;
        } else if c == "else" {
            if open == 0 {
                problems.push("{{else}} is outside of any {{#if}}".to_string());
            }
        } else if c.starts_with('/') {
            if open == 0 {
                problems.push(format!("{{{{{}}}}} closes nothing", c));
            } else {
                open -= 1;
            }
        }
    }
    if open > 0 {
        problems.push(format!(
            "{} {{{{#if}}}} {} never closed with {{{{/if}}}}",
            open,
            if open == 1 { "is" } else { "are" }
        ));
    }
    problems
}

fn parse_block(toks: &[(bool, String)], pos: &mut usize) -> Vec<Node> {
    let mut out = Vec::new();
    while *pos < toks.len() {
        let (is_tag, c) = &toks[*pos];
        if !*is_tag {
            out.push(Node::Text(c.clone()));
            *pos += 1;
            continue;
        }
        if c == "else" || c.starts_with('/') {
            break;
        }
        let head = if let Some(n) = c.strip_prefix("#if ") {
            Some((n.trim().to_string(), false))
        } else {
            c.strip_prefix("#unless ")
                .map(|n| (n.trim().to_string(), true))
        };
        if let Some((name, negate)) = head {
            *pos += 1;
            let then = parse_block(toks, pos);
            let mut other = Vec::new();
            if *pos < toks.len() && toks[*pos].0 && toks[*pos].1 == "else" {
                *pos += 1;
                other = parse_block(toks, pos);
            }
            if *pos < toks.len() && toks[*pos].0 && toks[*pos].1.starts_with('/') {
                *pos += 1;
            }
            out.push(Node::If {
                name,
                negate,
                then,
                other,
            });
            continue;
        }
        out.push(Node::Var(c.clone()));
        *pos += 1;
    }
    out
}

fn parse_template(tpl: &str) -> Vec<Node> {
    let toks = tokenize(tpl);
    let mut pos = 0usize;
    let mut nodes = Vec::new();
    while pos < toks.len() {
        nodes.extend(parse_block(&toks, &mut pos));
        if pos < toks.len() {
            // Stray `else` / closing tag: keep it as literal text.
            nodes.push(Node::Text(format!("{{{{{}}}}}", toks[pos].1)));
            pos += 1;
        }
    }
    nodes
}

fn render_nodes(nodes: &[Node], vars: &HashMap<&str, String>, out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Var(name) => match vars.get(name.as_str()) {
                Some(v) => out.push_str(v),
                None => {
                    // Not a story-string field (e.g. {{trim}}): leave for macro substitution.
                    out.push_str("{{");
                    out.push_str(name);
                    out.push_str("}}");
                }
            },
            Node::If {
                name,
                negate,
                then,
                other,
            } => {
                let truthy = vars
                    .get(name.as_str())
                    .map(|v| !v.is_empty())
                    .unwrap_or(false);
                if truthy != *negate {
                    render_nodes(then, vars, out);
                } else {
                    render_nodes(other, vars, out);
                }
            }
        }
    }
}

// ------------------------------------------------------------ instruct mode

#[derive(Default)]
struct Instruct {
    enabled: bool,
    input_sequence: String,
    output_sequence: String,
    first_output_sequence: String,
    last_output_sequence: String,
    system_sequence: String,
    last_system_sequence: String,
    first_input_sequence: String,
    last_input_sequence: String,
    input_suffix: String,
    output_suffix: String,
    system_suffix: String,
    stop_sequence: String,
    wrap: bool,
    macro_on: bool,
    names_behavior: String,
    system_same_as_user: bool,
    skip_examples: bool,
    sequences_as_stop_strings: bool,
    story_string_prefix: String,
    story_string_suffix: String,
}

impl Instruct {
    fn from_value(v: &Value) -> Instruct {
        let nb = jstr(v, "names_behavior");
        Instruct {
            enabled: jbool(v, "enabled", false),
            input_sequence: jstr(v, "input_sequence"),
            output_sequence: jstr(v, "output_sequence"),
            first_output_sequence: jstr(v, "first_output_sequence"),
            last_output_sequence: jstr(v, "last_output_sequence"),
            system_sequence: jstr(v, "system_sequence"),
            last_system_sequence: jstr(v, "last_system_sequence"),
            first_input_sequence: jstr(v, "first_input_sequence"),
            last_input_sequence: jstr(v, "last_input_sequence"),
            input_suffix: jstr(v, "input_suffix"),
            output_suffix: jstr(v, "output_suffix"),
            system_suffix: jstr(v, "system_suffix"),
            stop_sequence: jstr(v, "stop_sequence"),
            wrap: jbool(v, "wrap", true),
            macro_on: jbool(v, "macro", true),
            names_behavior: if nb.is_empty() {
                "force".to_string()
            } else {
                nb
            },
            system_same_as_user: jbool(v, "system_same_as_user", false),
            skip_examples: jbool(v, "skip_examples", false),
            sequences_as_stop_strings: jbool(v, "sequences_as_stop_strings", false),
            story_string_prefix: jstr(v, "story_string_prefix"),
            story_string_suffix: jstr(v, "story_string_suffix"),
        }
    }

    fn sep(&self) -> &'static str {
        if self.wrap {
            "\n"
        } else {
            ""
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Force {
    None,
    First,
    Last,
}

/// `{{macros}}` + `{{name}}` expansion used for instruct sequences.
fn expand_seq(ins: &Instruct, text: &str, user: &str, ch: &str, name: &str) -> String {
    if !ins.macro_on {
        return text.to_string();
    }
    let c = names_ctx(user, ch);
    let s = subst(text, &c);
    replace_ci(
        &s,
        "{{name}}",
        if name.is_empty() { "System" } else { name },
    )
}

fn format_instruct_chat(
    ins: &Instruct,
    user: &str,
    ch: &str,
    name: &str,
    mes: &str,
    is_user: bool,
    narrator: bool,
    force: Force,
) -> String {
    let include_names = !narrator && ins.names_behavior == "always";

    let prefix_raw: &str = if narrator {
        if ins.system_same_as_user {
            &ins.input_sequence
        } else {
            &ins.system_sequence
        }
    } else if is_user {
        match force {
            Force::First if !ins.first_input_sequence.is_empty() => &ins.first_input_sequence,
            Force::Last if !ins.last_input_sequence.is_empty() => &ins.last_input_sequence,
            _ => &ins.input_sequence,
        }
    } else {
        match force {
            Force::First if !ins.first_output_sequence.is_empty() => &ins.first_output_sequence,
            Force::Last if !ins.last_output_sequence.is_empty() => &ins.last_output_sequence,
            _ => &ins.output_sequence,
        }
    };
    let suffix_raw: &str = if narrator {
        if ins.system_same_as_user {
            &ins.input_suffix
        } else {
            &ins.system_suffix
        }
    } else if is_user {
        &ins.input_suffix
    } else {
        &ins.output_suffix
    };

    let prefix = expand_seq(ins, prefix_raw, user, ch, name);
    let mut suffix = expand_seq(ins, suffix_raw, user, ch, name);
    if suffix.is_empty() && ins.wrap {
        suffix = "\n".to_string();
    }

    let body = if include_names && !name.is_empty() {
        format!("{}: {}{}", name, mes, suffix)
    } else {
        format!("{}{}", mes, suffix)
    };
    [prefix, body]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<String>>()
        .join(ins.sep())
}

/// The line appended after the chat that cues the character to speak.
fn format_instruct_prompt(ins: &Instruct, user: &str, ch: &str) -> String {
    let include_names = !ch.is_empty() && ins.names_behavior == "always";
    let sequence_raw: &str = if !ins.last_output_sequence.is_empty() {
        &ins.last_output_sequence
    } else {
        &ins.output_sequence
    };

    let mut name_filler = String::new();
    if include_names
        && !ins.last_output_sequence.is_empty()
        && !ins.output_sequence.is_empty()
        && sequence_raw == ins.last_output_sequence
        && ins.output_sequence.ends_with(char::is_whitespace)
        && !ins.last_output_sequence.ends_with(char::is_whitespace)
    {
        if let Some(c) = ins.output_sequence.chars().last() {
            name_filler = c.to_string();
        }
    }

    let sequence = expand_seq(ins, sequence_raw, user, ch, ch);
    let sep = ins.sep();
    let text = if include_names {
        format!("{}{}{}{}{}:", sep, sequence, sep, name_filler, ch)
    } else {
        format!("{}{}", sep, sequence)
    };
    let text = if ins.wrap {
        text.trim_end().to_string()
    } else {
        text
    };
    if include_names {
        text
    } else {
        format!("{}{}", text, sep)
    }
}

/// Stop strings derived from instruct sequences and the context template.
fn instruct_stop_strings(ins: &Instruct, ctx_v: &Value, user: &str, ch: &str) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    if ins.enabled {
        let mut combined: Vec<String> = vec![ins.stop_sequence.clone()];
        if ins.sequences_as_stop_strings {
            let in_seq = replace_ci(&ins.input_sequence, "{{name}}", user);
            let out_seq = replace_ci(&ins.output_sequence, "{{name}}", ch);
            let first_out = replace_ci(&ins.first_output_sequence, "{{name}}", ch);
            let last_out = replace_ci(&ins.last_output_sequence, "{{name}}", ch);
            let sys = replace_ci(&ins.system_sequence, "{{name}}", "System");
            let last_sys = replace_ci(&ins.last_system_sequence, "{{name}}", "System");
            combined.extend([in_seq, out_seq, first_out, last_out, sys, last_sys]);
        }
        let mut seen: Vec<String> = Vec::new();
        for line in combined.join("\n").split('\n') {
            if seen.iter().any(|s| s == line) {
                continue;
            }
            seen.push(line.to_string());
            if line.trim().is_empty() {
                continue;
            }
            let wrapped = if ins.wrap {
                format!("\n{}", line)
            } else {
                line.to_string()
            };
            result.push(if ins.macro_on {
                subst(&wrapped, &names_ctx(user, ch))
            } else {
                wrapped
            });
        }
    }
    if jbool(ctx_v, "use_stop_strings", false) {
        let c = names_ctx(user, ch);
        for key in ["chat_start", "example_separator"] {
            let s = jstr(ctx_v, key);
            if !s.is_empty() {
                result.push(format!("\n{}", subst(&s, &c)));
            }
        }
    }
    result
}

/// What is left of a template line when its `<...>` and `[...]` tokens are
/// taken out: `<|im_start|>assistant` gives `assistant`.
fn control_residue(line: &str) -> String {
    let mut out = String::new();
    let mut close: Option<char> = None;
    for c in line.chars() {
        match close {
            Some(end) => {
                if c == end {
                    close = None;
                }
            }
            None => match c {
                '<' => close = Some('>'),
                '[' => close = Some(']'),
                _ => out.push(c),
            },
        }
    }
    out.trim().to_string()
}

/// What a reply must never contain, beyond the stop strings: the user's name
/// at the start of a line, and the instruct template's own turn markers. A
/// model that starts writing these has lost the thread and is about to play
/// the user or run on into a new turn; the reply is cut there.
fn guard_markers(ins: &Instruct, user: &str, ch: &str) -> Vec<String> {
    fn add(out: &mut Vec<String>, m: String) {
        if !m.is_empty() && !out.contains(&m) {
            out.push(m);
        }
    }
    let mut out: Vec<String> = Vec::new();
    if user.trim().chars().count() >= 2 {
        add(&mut out, format!("\n{}:", user.trim()));
    }
    if !ins.enabled {
        return out;
    }
    // Prefixes: a marker on a line of its own. Plain words (`User:`) only
    // count at the start of a line; control tokens (`<|im_start|>`) anywhere.
    let seqs: [(&String, &str, bool); 8] = [
        (&ins.input_sequence, user, false),
        (&ins.first_input_sequence, user, false),
        (&ins.last_input_sequence, user, false),
        (&ins.system_sequence, "System", false),
        (&ins.last_system_sequence, "System", false),
        (&ins.output_sequence, ch, true),
        (&ins.first_output_sequence, ch, true),
        (&ins.last_output_sequence, ch, true),
    ];
    for (raw, name, is_bot) in seqs {
        for line in expand_seq(ins, raw, user, ch, name).split('\n') {
            let t = line.trim();
            let control = t.starts_with('<') || t.starts_with('[');
            // The character's own name line is ordinary text in some styles.
            if is_bot && !control && !ch.is_empty() && t.contains(ch) {
                continue;
            }
            if control && t.chars().count() >= 3 {
                add(&mut out, t.to_string());
                // A server that hides special tokens leaves only the role
                // word of a header behind (`assistant` of
                // `<|start_header_id|>assistant<|end_header_id|>`), alone on
                // a line. Not the user's or the character's own name.
                let word = control_residue(t);
                let w = word.to_lowercase();
                if (3..=24).contains(&word.chars().count())
                    && word.chars().all(char::is_alphabetic)
                    && w != user.trim().to_lowercase()
                    && w != ch.trim().to_lowercase()
                {
                    add(&mut out, format!("\n{}\n", word));
                }
            } else if !control && t.chars().count() >= 4 {
                add(&mut out, format!("\n{}", t));
            }
        }
    }
    // Suffixes close a turn: only the control-token kind is a safe marker.
    for raw in [&ins.input_suffix, &ins.output_suffix, &ins.system_suffix, &ins.stop_sequence] {
        for line in expand_seq(ins, raw, user, ch, "").split('\n') {
            let t = line.trim();
            if (t.starts_with('<') || t.starts_with('[')) && t.chars().count() >= 3 {
                add(&mut out, t.to_string());
            }
        }
    }
    out
}

// ---------------------------------------------------------------- examples

/// Port of `parseExampleIntoIndividual` (used by instruct example formatting).
fn split_example_block(text: &str, name1: &str, name2: &str) -> Vec<(bool, String)> {
    // The first line is always the "{Example Dialogue:}" heading.
    split_example_lines(text.lines().skip(1), name1, name2)
}

/// The turns of a `Name: text` example block whose heading line (if any) has
/// already been taken off.
fn split_example_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    name1: &str,
    name2: &str,
) -> Vec<(bool, String)> {
    let mut result: Vec<(bool, String)> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut in_user = false;
    let mut in_bot = false;
    let user_prefix = format!("{}:", name1);
    let bot_prefix = format!("{}:", name2);

    let flush = |cur: &mut Vec<&str>, is_user: bool, result: &mut Vec<(bool, String)>| {
        let name_prefix = if is_user { &user_prefix } else { &bot_prefix };
        let joined = cur.join("\n").replacen(name_prefix.as_str(), "", 1);
        result.push((is_user, joined.trim().to_string()));
        cur.clear();
    };

    for line in lines {
        if line.starts_with(&user_prefix) {
            in_user = true;
            if in_bot {
                flush(&mut cur, false, &mut result);
            }
            in_bot = false;
        } else if line.starts_with(&bot_prefix) {
            in_bot = true;
            if in_user {
                flush(&mut cur, true, &mut result);
            }
            in_user = false;
        }
        cur.push(line);
    }
    if in_user {
        flush(&mut cur, true, &mut result);
    } else if in_bot {
        flush(&mut cur, false, &mut result);
    }
    result
}

/// Case-insensitive replace of the first occurrence only.
fn replace_first_ci(s: &str, pat: &str, rep: &str) -> String {
    let lower = s.to_ascii_lowercase();
    match lower.find(&pat.to_ascii_lowercase()) {
        Some(i) => format!("{}{}{}", &s[..i], rep, &s[i + pat.len()..]),
        None => s.to_string(),
    }
}

fn parse_mes_examples(raw: &str, is_instruct: bool, example_sep: &str) -> Vec<String> {
    let raw = raw.to_string();
    if raw.is_empty() || raw == "<START>" {
        return Vec::new();
    }
    let text = if raw.starts_with("<START>") {
        raw
    } else {
        format!("<START>\n{}", raw.trim())
    };
    let heading = if is_instruct {
        "<START>\n".to_string()
    } else if example_sep.is_empty() {
        String::new()
    } else {
        format!("{}\n", example_sep)
    };
    let lower = text.to_ascii_lowercase();
    let mut starts: Vec<usize> = lower.match_indices("<start>").map(|(i, _)| i).collect();
    starts.push(text.len());
    starts
        .windows(2)
        .map(|w| format!("{}{}\n", heading, text[w[0] + 7..w[1]].trim()))
        .collect()
}

fn format_instruct_examples(
    ins: &Instruct,
    items: &[String],
    example_sep: &str,
    user: &str,
    ch: &str,
) -> Vec<String> {
    let heading = if example_sep.is_empty() {
        String::new()
    } else {
        format!("{}\n", example_sep)
    };
    let fallback = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|x| replace_first_ci(x, "<START>\n", &heading))
            .collect()
    };
    if ins.skip_examples {
        return fallback(items);
    }

    let include_names = ins.names_behavior == "always";
    let mut in_p = expand_seq(ins, &ins.input_sequence, user, ch, user);
    let mut out_p = expand_seq(ins, &ins.output_sequence, user, ch, ch);
    let mut in_s = expand_seq(ins, &ins.input_suffix, user, ch, user);
    let mut out_s = expand_seq(ins, &ins.output_suffix, user, ch, ch);
    if ins.macro_on {
        if in_s.is_empty() && ins.wrap {
            in_s = "\n".to_string();
        }
        if out_s.is_empty() && ins.wrap {
            out_s = "\n".to_string();
        }
    }
    if !ins.macro_on {
        in_p = ins.input_sequence.clone();
        out_p = ins.output_sequence.clone();
        in_s = ins.input_suffix.clone();
        out_s = ins.output_suffix.clone();
    }

    let sep = ins.sep();
    let mut formatted: Vec<String> = Vec::new();
    for item in items {
        let cleaned = replace_first_ci(item, "<START>", "{Example Dialogue:}").replace('\r', "");
        let block = split_example_block(&cleaned, user, ch);
        if block.is_empty() {
            continue;
        }
        if !heading.is_empty() {
            formatted.push(heading.clone());
        }
        for (is_user, content) in block {
            let this_names = include_names || (ins.names_behavior == "force" && is_user);
            let (prefix, suffix, name) = if is_user {
                (&in_p, &in_s, user)
            } else {
                (&out_p, &out_s, ch)
            };
            let content = if this_names {
                format!("{}: {}", name, content)
            } else {
                content
            };
            let msg = [prefix.clone(), format!("{}{}", content, suffix)]
                .into_iter()
                .filter(|x| !x.is_empty())
                .collect::<Vec<String>>()
                .join(sep);
            formatted.push(msg);
        }
    }
    if formatted.is_empty() {
        return fallback(items);
    }
    formatted
}

// ------------------------------------------------------------ chat building

struct HMsg {
    name: Option<String>,
    is_user: bool,
    narrator: bool,
    /// The role a chat-completion request gives this message: `system`,
    /// `user` or `assistant`. (The text prompt tells them apart by `is_user`
    /// and `narrator`; a chat request has to say it out loud.)
    role: &'static str,
    mes: String,
}

struct Inject {
    depth: usize,
    role: u8, // 0 system, 1 user, 2 assistant
    text: String,
}

/// Port of `doChatInject`: insert depth-based prompts into the history.
fn inject_into_chat(msgs: &mut Vec<HMsg>, injects: &[Inject], user: &str, ch: &str) {
    if injects.is_empty() {
        return;
    }
    let max_depth = injects.iter().map(|i| i.depth).max().unwrap_or(0);
    msgs.reverse(); // newest first
    let mut total_inserted = 0usize;
    for depth in 0..=max_depth {
        let mut role_msgs: Vec<HMsg> = Vec::new();
        for role in 0u8..3 {
            let text: String = injects
                .iter()
                .filter(|i| i.depth == depth && i.role == role)
                .map(|i| i.text.as_str())
                .collect::<Vec<&str>>()
                .join("\n");
            let text = text.trim_start().to_string();
            if text.is_empty() {
                continue;
            }
            role_msgs.push(HMsg {
                name: match role {
                    1 => Some(user.to_string()),
                    2 => Some(ch.to_string()),
                    _ => None,
                },
                is_user: role == 1,
                narrator: role == 0,
                role: match role {
                    1 => "user",
                    2 => "assistant",
                    _ => "system",
                },
                mes: text,
            });
        }
        if role_msgs.is_empty() {
            continue;
        }
        let idx = (depth + total_inserted).min(msgs.len());
        total_inserted += role_msgs.len();
        for (k, m) in role_msgs.into_iter().enumerate() {
            msgs.insert(idx + k, m);
        }
    }
    msgs.reverse();
}

fn role_num(s: &str) -> u8 {
    match s {
        "user" => 1,
        "assistant" => 2,
        _ => 0,
    }
}

// ------------------------------------------------------------ prompt output

pub struct TgArgs<'a> {
    /// The user's full settings.json.
    pub settings: &'a Value,
    pub ch: &'a Character,
    pub user_name: &'a str,
    pub persona: &'a str,
    pub persona_position: i64,
    /// The Author's Note of this chat (`/note`).
    pub note: &'a Note,
    pub history: &'a [Value],
    pub chars_per_token: f32,
    /// Text of the reply being continued. `history` then excludes that reply
    /// and the prompt ends with it, right after the character cue.
    pub continue_text: Option<&'a str>,
    /// `/regen <nudge>`: a direction for this reply only. It goes in as the
    /// very last system message, right before the character cue, and is never
    /// saved to the chat.
    pub nudge: Option<&'a str>,
    /// The standalone lorebooks (`/lore`) that are on for this character, as
    /// `lorestore::active_books` gives them.
    pub standalone: Vec<crate::lorebook::Lorebook>,
    /// Whether a standalone copy of the card's own lorebook is on for this
    /// character (`lorestore::replaces_card_book`), so the card's book is left out.
    pub card_copied: bool,
}

pub struct TgPrompt {
    /// The prompt as text (the reply is generated from this on a Text
    /// Completion connection). For a chat-completion kind it is the same
    /// prompt written out as `[role]` blocks, so `/prompt` and the token
    /// count still show everything that is sent.
    pub prompt: String,
    /// The prompt as chat messages, for a chat-completion connection (empty
    /// for Text Completion). See [`CHAT_TYPE`].
    pub messages: Vec<ChatMsg>,
    pub stop: Vec<String>,
    /// Text a reply must never contain (the user's own `\nName:` line, the
    /// instruct template's turn markers). Unlike `stop` it is not sent to the
    /// server: the reply is cut here if the model writes it anyway. See
    /// [`crate::leakguard`].
    pub guard: Vec<String>,
    /// Byte offset in `prompt` where its messages start: before it is the
    /// pre-prompt (system prompt, card, examples; no messages) of the
    /// `/prompt` window. `0` when not worked out.
    pub split: usize,
    /// Byte offset where the last [`POST_MESSAGES`] messages start: from it
    /// on is the post-prompt page (those messages and the cue). `0` when not
    /// worked out.
    pub view: usize,
    /// How many messages are in the prompt between `split` and `view`: in the
    /// request, but on neither page.
    pub hidden: usize,
}

/// How many messages from the end of the prompt the `/prompt` window's
/// post-prompt page shows.
pub const POST_MESSAGES: usize = 20;

pub fn build_prompt(a: &TgArgs) -> TgPrompt {
    let pu = sub(a.settings, "power_user");
    let ctx_v = sub(pu, "context");
    let ins = Instruct::from_value(sub(pu, "instruct"));
    let sysp = sub(pu, "sysprompt");
    let user = a.user_name;
    // `//` and `/* */` notes in the card are cut here: they are shown in
    // `/char` but never reach the model (see `prompt::strip_comments`).
    let ch = strip_card_comments(a.ch);
    let chn = ch.name.as_str();
    // A chat-completion connection is sent `messages`: the server writes the
    // model's own chat template around them, so tarpi's instruct template is
    // not used (the roles say who speaks).
    let chat = is_chat_type(&api_type(a.settings));
    let is_instruct = ins.enabled && !chat;

    // ---- macro context
    let mut ctx = names_ctx(user, chn);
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

    // ---- examples
    let example_sep = {
        let s = jstr(ctx_v, "example_separator");
        if s.is_empty() {
            String::new()
        } else {
            subst(&s, &ctx)
        }
    };
    let mut examples = parse_mes_examples(&ctx.mes_examples, is_instruct, &example_sep);
    let examples_raw = examples.clone();
    if is_instruct {
        examples = format_instruct_examples(&ins, &examples, &example_sep, user, chn);
    }

    // ---- system prompt (power_user.sysprompt)
    let prefer_char_prompt = jbool(pu, "prefer_character_prompt", true);
    let prefer_char_jb = jbool(pu, "prefer_character_jailbreak", true);
    let sys_enabled = jbool(sysp, "enabled", false);
    let mut system = String::new();
    let mut post_history = String::new();
    if sys_enabled {
        let content = jstr(sysp, "content");
        let mut c = ctx_clone(&ctx);
        c.original = content.clone();
        system = if prefer_char_prompt && !ch.system_prompt.trim().is_empty() {
            subst(&ch.system_prompt, &c)
        } else {
            subst(&content, &ctx)
        };
        let ph = jstr(sysp, "post_history");
        c.original = ph.clone();
        post_history = if prefer_char_jb && !ch.post_history_instructions.trim().is_empty() {
            subst(&ch.post_history_instructions, &c)
        } else {
            subst(&ph, &ctx)
        };
    }

    // ---- author's note (plus the persona, when its position is in the note)
    let user_msgs = a
        .history
        .iter()
        .filter(|m| !chat::is_system(m) && chat::is_user(m))
        .count();
    // No text, nothing sent from the note itself.
    let persona_position = a.persona_position;
    let note_text = if a.note.due(user_msgs) {
        subst(&a.note.text, &ctx).trim().to_string()
    } else {
        String::new()
    };
    let note_full = note::compose(&note_text, &ctx.persona, persona_position);
    let mut anchor_before = String::new();
    let mut anchor_after = String::new();
    match a.note.position {
        note::BEFORE_PROMPT => anchor_before = note_full.clone(),
        note::IN_PROMPT => anchor_after = note_full.clone(),
        _ => {}
    }

    // ---- lorebooks: the card's own, then the standalone ones (`/lore`) that
    // are on for this character; the entries whose keys are in the latest
    // messages
    let mut wi_before: Vec<String> = Vec::new();
    let mut wi_after: Vec<String> = Vec::new();
    let mut lore_injects: Vec<Inject> = Vec::new();
    let mut books: Vec<&crate::lorebook::Lorebook> = Vec::new();
    // A copy of the card's own book that is on for this character (made with
    // `/lore` or after `/import`) takes its place, so nothing is sent twice.
    if let Some(book) = &a.ch.lorebook {
        if !a.card_copied {
            books.push(book);
        }
    }
    books.extend(a.standalone.iter());
    if !books.is_empty() {
        let mut scanned: Vec<String> = a
            .history
            .iter()
            .filter(|m| !chat::is_system(m))
            .map(|m| chat::mes(m).to_string())
            .collect();
        if let Some(t) = a.continue_text {
            scanned.push(t.to_string());
        }
        // The token count of the status row builds the prompt with a huge
        // `chars_per_token` so that nothing is trimmed; entries must not all
        // cost one token there, or the budget would not count.
        let lore_cpt = if a.chars_per_token >= NO_TRIM { 3.2 } else { a.chars_per_token };
        // A book with no token budget of its own shares a quarter of the room
        // the prompt has (as SillyTavern's default), so that lore cannot push
        // the whole chat out of the context.
        let mut room = {
            let max_ctx = ji64(a.settings, "max_context", 8192).max(256) as usize;
            let amount = ji64(a.settings, "amount_gen", 350).max(1) as usize;
            (max_ctx.saturating_sub(amount) / 4).max(1)
        };
        let mut seen: Vec<(Place, String)> = Vec::new();
        for book in books {
            for e in book.activate_within(&scanned, lore_cpt, room) {
                room = room
                    .saturating_sub(crate::prompt::est_tokens(&e.content, lore_cpt))
                    .max(1);
                let text = subst(&e.content, &ctx).trim().to_string();
                if text.is_empty() {
                    continue;
                }
                // The same text twice in the same place (a card's book and a
                // file of the same book imported by hand, say) is sent once.
                if seen.iter().any(|(p, t)| *p == e.place && *t == text) {
                    continue;
                }
                seen.push((e.place, text.clone()));
                match e.place {
                    Place::Before => wi_before.push(text),
                    Place::After => wi_after.push(text),
                    Place::Depth { depth, role } => lore_injects.push(Inject { depth, role, text }),
                }
            }
        }
    }
    let wi_before = wi_before.join("\n");
    let wi_after = wi_after.join("\n");

    // ---- story string
    let persona_in_prompt = persona_position == 0;
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("description", ctx.description.clone());
    vars.insert("personality", ctx.personality.clone());
    vars.insert(
        "persona",
        if persona_in_prompt {
            ctx.persona.clone()
        } else {
            String::new()
        },
    );
    vars.insert("scenario", ctx.scenario.clone());
    vars.insert("system", system);
    vars.insert("char", chn.to_string());
    vars.insert("user", user.to_string());
    vars.insert("wiBefore", wi_before.clone());
    vars.insert("loreBefore", wi_before);
    vars.insert("wiAfter", wi_after.clone());
    vars.insert("loreAfter", wi_after);
    vars.insert("anchorBefore", anchor_before.clone());
    vars.insert("anchorAfter", anchor_after.clone());
    vars.insert("mesExamples", examples.join(""));
    vars.insert("mesExamplesRaw", examples_raw.join(""));

    let story_pos = ji64(ctx_v, "story_string_position", 0);
    let template = jstr(ctx_v, "story_string");
    let mut story = String::new();
    render_nodes(&parse_template(&template), &vars, &mut story);
    // A template that has no {{anchorBefore}} / {{anchorAfter}} of its own
    // still gets the note: before the story string, or after it.
    if !anchor_before.is_empty() && !template.contains("anchorBefore") {
        story = format!("{}\n{}", anchor_before, story);
    }
    if !anchor_after.is_empty() && !template.contains("anchorAfter") {
        if !story.is_empty() && !story.ends_with('\n') {
            story.push('\n');
        }
        story.push_str(&anchor_after);
        story.push('\n');
    }
    let mut story = subst(&story, &ctx);
    story = story.trim_start_matches('\n').to_string();
    if !story.is_empty()
        && !story.ends_with('\n')
        && story_pos != 1
        && (!is_instruct || (ins.wrap && ins.story_string_suffix.is_empty()))
    {
        story.push('\n');
    }
    let mut combined_story = story;
    if is_instruct && !combined_story.is_empty() && story_pos != 1 {
        if !ins.story_string_prefix.is_empty() {
            let p = replace_ci(&subst(&ins.story_string_prefix, &ctx), "{{name}}", "System");
            combined_story = format!("{}{}{}", p, ins.sep(), combined_story);
        }
        if !ins.story_string_suffix.is_empty() {
            combined_story.push_str(&subst(&ins.story_string_suffix, &ctx));
        }
    }
    // The system message of a chat-completion request: the story string as it
    // is. With position `chat` it is injected into the history below instead.
    let chat_story = if story_pos == 1 {
        String::new()
    } else {
        combined_story.clone()
    };

    // ---- depth injections
    let mut injects: Vec<Inject> = Vec::new();
    if story_pos == 1 && !combined_story.is_empty() {
        injects.push(Inject {
            depth: ji64(ctx_v, "story_string_depth", 1).max(0) as usize,
            role: ji64(ctx_v, "story_string_role", 0).clamp(0, 2) as u8,
            text: std::mem::take(&mut combined_story),
        });
    }
    if let Some(dp) = &ch.depth_prompt {
        let text = subst(&dp.prompt, &ctx);
        if !text.trim().is_empty() {
            injects.push(Inject {
                depth: dp.depth,
                role: role_num(&dp.role),
                text,
            });
        }
    }
    if persona_position == 4 && !ctx.persona.is_empty() {
        injects.push(Inject {
            depth: ji64(pu, "persona_description_depth", 2).max(0) as usize,
            role: ji64(pu, "persona_description_role", 0).clamp(0, 2) as u8,
            text: ctx.persona.clone(),
        });
    }
    if a.note.position == note::IN_CHAT && !note_full.is_empty() {
        injects.push(Inject {
            depth: a.note.depth,
            role: a.note.role,
            text: note_full.clone(),
        });
    }
    injects.extend(lore_injects);

    // ---- vector memory: older messages close in meaning to the latest ones
    // (off unless switched on in the `/memory` window)
    if let Some(vm) = Some(crate::config::load_vector_memory()).filter(|v| v.enabled) {
        // What is compared is the text alone: a speaker's name in front of
        // every message would make all of that speaker's messages match any
        // question that mentions the name. The name only goes into the note.
        let texts: Vec<String> = a
            .history
            .iter()
            .filter(|m| !chat::is_system(m))
            .map(|m| chat::mes(m).to_string())
            .collect();
        let said: Vec<String> = a
            .history
            .iter()
            .filter(|m| !chat::is_system(m))
            .map(|m| {
                let n = chat::name(m);
                if n.is_empty() {
                    chat::mes(m).to_string()
                } else {
                    format!("{}: {}", n, chat::mes(m))
                }
            })
            .collect();
        // The query is the latest two messages (or the reply being continued).
        let mut query: Vec<&str> = a.history.iter().rev().filter(|m| !chat::is_system(m)).take(2).map(|m| chat::mes(m)).collect();
        if let Some(t) = a.continue_text {
            query.push(t);
        }
        // The two messages the query is made of are never searched, whatever
        // Skip says: they would come back as the best match for themselves.
        let hits = crate::memory::recall(
            &texts,
            &query.join(" "),
            vm.results,
            vm.recent.max(2),
            vm.min_score.min(100) as f32 / 100.0,
        );
        let lines: Vec<String> = hits.into_iter().map(|i| said[i].clone()).collect();
        if let Some(text) = crate::memory::render(&vm.template, &lines).map(|t| subst(&t, &ctx)) {
            injects.push(Inject {
                depth: vm.depth,
                role: note::parse_role(&vm.role).unwrap_or(0),
                text,
            });
        }
    }

    // ---- budget (context size, reply length, characters per token)
    let max_ctx = ji64(a.settings, "max_context", 8192).max(256) as usize;
    let amount = ji64(a.settings, "amount_gen", 350).max(1) as usize;
    let budget_chars_per_tok = if a.chars_per_token < 1.0 {
        3.2
    } else {
        a.chars_per_token
    };
    let max_prompt = max_ctx.saturating_sub(amount);
    let pin_examples = jbool(pu, "pin_examples", false);
    let strip_examples = jbool(pu, "strip_examples", false);
    let cont_text: String = a
        .continue_text
        .map(|t| subst(t, &ctx).trim_end().to_string())
        .unwrap_or_default();

    // ---- history
    let mut msgs: Vec<HMsg> = Vec::new();
    for m in a.history.iter() {
        if chat::is_system(m) {
            continue;
        }
        let is_user = chat::is_user(m);
        let nm = chat::name(m);
        let name = if nm.is_empty() {
            if is_user {
                None
            } else {
                Some(chn.to_string())
            }
        } else {
            Some(nm)
        };
        msgs.push(HMsg {
            name,
            is_user,
            narrator: false,
            role: if is_user { "user" } else { "assistant" },
            mes: subst(chat::mes(m), &ctx),
        });
    }
    inject_into_chat(&mut msgs, &injects, user, chn);
    if !post_history.trim().is_empty() {
        // Tarpi's jailbreak: an instruction from nobody in particular, so it
        // is a system message in a chat request (not one of your messages).
        msgs.push(HMsg {
            name: None,
            is_user: true,
            narrator: false,
            role: "system",
            mes: post_history,
        });
    }
    if let Some(n) = a.nudge {
        let n = subst(n, &ctx).trim().to_string();
        if !n.is_empty() {
            msgs.push(HMsg {
                name: None,
                is_user: false,
                narrator: true,
                role: "system",
                mes: format!("[Direction for {}'s next reply: {}]", chn, n),
            });
        }
    }

    // ---- the same prompt as chat messages, for a chat-completion connection
    let (chat_messages, chat_history_start) = if chat {
        build_chat_messages(
            &chat_story,
            &examples_raw,
            &example_sep,
            template_uses_examples(&template),
            &msgs,
            user,
            chn,
            strip_examples,
            pin_examples,
            &cont_text,
            max_prompt,
            budget_chars_per_tok,
        )
    } else {
        (Vec::new(), 0)
    };

    let last_user_idx = msgs.iter().rposition(|m| m.is_user);
    let mut formatted: Vec<String> = Vec::with_capacity(msgs.len());
    for (i, m) in msgs.iter().enumerate() {
        let name = m.name.clone().unwrap_or_default();
        let text = if is_instruct {
            let mut force = Force::None;
            if i == 0 {
                force = Force::First;
            }
            if Some(i) == last_user_idx {
                force = Force::Last;
            }
            format_instruct_chat(&ins, user, chn, &name, &m.mes, m.is_user, m.narrator, force)
        } else if !name.is_empty() && !m.narrator {
            format!("{}: {}\n", name, m.mes)
        } else {
            format!("{}\n", m.mes)
        };
        formatted.push(text.replace('\r', ""));
    }

    // Last line: cue for the character.
    if let Some(last) = formatted.last_mut() {
        if !is_instruct || ins.wrap {
            chop_one_newline(last);
        }
    }
    let mut tail = String::new();
    if is_instruct {
        tail.push_str(&format_instruct_prompt(&ins, user, chn));
    } else if jbool(
        ctx_v,
        "always_force_name2",
        jbool(pu, "always_force_name2", true),
    ) {
        tail = if formatted.last().map(|l| l.ends_with('\n')).unwrap_or(true) {
            String::new()
        } else {
            "\n".to_string()
        };
        tail.push_str(&format!("{}:", chn));
    }

    // ---- assembly
    let chat_start = {
        let s = jstr(ctx_v, "chat_start");
        if s.is_empty() {
            String::new()
        } else {
            subst(&format!("{}\n", s), &ctx)
        }
    };
    if strip_examples {
        examples.clear();
    }

    let clen = |s: &str| s.chars().count();
    let fixed_chars =
        clen(&combined_story) + clen(&chat_start) + clen(&tail) + clen(&cont_text) + 1;
    let ex_chars: Vec<usize> = examples.iter().map(|e| clen(e)).collect();
    let msg_chars: Vec<usize> = formatted.iter().map(|m| clen(m)).collect();
    let mut ex_n = examples.len();
    let mut start = 0usize;
    let mut ex_sum: usize = ex_chars.iter().sum();
    let mut msg_sum: usize = msg_chars.iter().sum();
    loop {
        let total = fixed_chars + ex_sum + msg_sum;
        let tokens = ((total as f32) / budget_chars_per_tok).ceil() as usize;
        if tokens <= max_prompt {
            break;
        }
        if !pin_examples && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
            continue;
        }
        if start + 1 < formatted.len() {
            msg_sum -= msg_chars[start];
            start += 1;
            continue;
        }
        break;
    }

    let mut prompt = String::new();
    prompt.push_str(&combined_story);
    for e in examples.iter().take(ex_n) {
        prompt.push_str(e);
    }
    prompt.push_str(&chat_start);
    // Where the last `POST_MESSAGES` messages of the prompt begin.
    let post_from = start.max(formatted.len().saturating_sub(POST_MESSAGES));
    let mut first_len: Option<usize> = None;
    let mut view_len: Option<usize> = None;
    for (i, m) in formatted.iter().enumerate().skip(start) {
        if i == start {
            first_len = Some(prompt.len());
        }
        if i == post_from {
            view_len = Some(prompt.len());
        }
        prompt.push_str(m);
    }
    let first_len = first_len.unwrap_or(prompt.len());
    let view_len = view_len.unwrap_or(prompt.len());
    let first_raw = prompt[..first_len].to_string();
    let view_raw = prompt[..view_len].to_string();
    let hidden = post_from.saturating_sub(start).min(formatted.len().saturating_sub(start));
    prompt.push_str(&tail);
    if !cont_text.is_empty() {
        if !prompt.ends_with(char::is_whitespace) {
            prompt.push(' ');
        }
        prompt.push_str(&cont_text);
    }
    let collapse = jbool(pu, "collapse_newlines", false);
    let tidy = |t: &str| -> String {
        let mut t = t.replace('\r', "");
        if collapse {
            while t.contains("\n\n") {
                t = t.replace("\n\n", "\n");
            }
        }
        t
    };
    let prompt = tidy(&prompt);
    // The same cleaning of a first part gives where the rest begins (the
    // text both share, in case collapsing changed the seam).
    let seam = |raw: &str| -> usize {
        let pre = tidy(raw);
        prompt
            .char_indices()
            .zip(pre.chars())
            .find(|((_, a), b)| a != b)
            .map(|((i, _), _)| i)
            .unwrap_or_else(|| pre.len().min(prompt.len()))
    };
    let split = seam(&first_raw);
    let view = seam(&view_raw).max(split);

    // ---- stop strings (getStoppingStrings for Text Completion)
    let mut stop: Vec<String> = Vec::new();
    if jbool(ctx_v, "names_as_stop_strings", false) {
        stop.push(format!("\n{}:", user));
        stop.push(format!("\n{}:", user));
    }
    // A chat request holds no instruct sequences: the server writes the
    // model's own template around the messages, so its markers are not stops.
    if !chat {
        stop.extend(instruct_stop_strings(&ins, ctx_v, user, chn));
    }
    stop.extend(custom_stop_strings(pu, &ctx));
    if jbool(pu, "single_line", false) {
        stop.insert(0, "\n".to_string());
    }
    let mut uniq: Vec<String> = Vec::new();
    for s in stop {
        if !s.is_empty() && !uniq.contains(&s) {
            uniq.push(s);
        }
    }

    // `/prompt` and the token count show the messages of a chat request.
    let (prompt, split, view, hidden) = if chat {
        render_chat_messages(&chat_messages, chat_history_start)
    } else {
        (prompt, split, view, hidden)
    };

    TgPrompt {
        prompt,
        messages: chat_messages,
        stop: uniq,
        // For a chat request the server writes its own template, so tarpi's
        // instruct markers are not the server's turns to leak: only the
        // user's own name line is guarded (the leak guard's built-in tokens
        // still cover the usual control tokens).
        guard: if chat {
            guard_markers(&Instruct::default(), user, chn)
        } else {
            guard_markers(&ins, user, chn)
        },
        split,
        view,
        hidden,
    }
}

/// Whether the story-string template itself places the example dialogue
/// (`{{mesExamples}}` / `{{mesExamplesRaw}}` as a tag, not the word in prose:
/// a substring test would also fire on `{{mesExamplesRaw}}` and on a passing
/// mention, in the second case dropping the examples altogether).
fn template_uses_examples(template: &str) -> bool {
    tokenize(template)
        .iter()
        .any(|(tag, c)| *tag && (c == "mesExamples" || c == "mesExamplesRaw"))
}

/// One message of a chat-completion request.
fn chat_msg(role: &str, content: &str) -> ChatMsg {
    ChatMsg {
        role: role.to_string(),
        content: content.to_string(),
        name: None,
    }
}

/// The messages of a chat-completion request, built from the same parts as the
/// text prompt: the story string (system prompt, card, persona, lorebooks,
/// Note anchors) as the system message, the example dialogue as turns, then
/// the history with its depth injections (Author's Note, character note, lore
/// at depth, vector memory). Returns the messages and where the history starts
/// (the system message and the examples come before it).
#[allow(clippy::too_many_arguments)]
fn build_chat_messages(
    story: &str,
    examples: &[String],
    example_sep: &str,
    examples_in_story: bool,
    msgs: &[HMsg],
    user: &str,
    ch: &str,
    strip_examples: bool,
    pin_examples: bool,
    continue_text: &str,
    max_prompt: usize,
    chars_per_token: f32,
) -> (Vec<ChatMsg>, usize) {
    let mut head: Vec<ChatMsg> = Vec::new();
    let system = story.trim();
    if !system.is_empty() {
        head.push(chat_msg("system", system));
    }

    // Example dialogue: a `Name: text` block becomes one turn per speaker. A
    // template that already puts {{mesExamples}} in the story string keeps
    // them there (sending them twice would be wrong, and confusing). Blocks
    // stay together: trimming drops whole blocks, never half an exchange
    // (which would leave a dangling question as the last example turn).
    let mut ex_blocks: Vec<Vec<ChatMsg>> = Vec::new();
    if !strip_examples && !examples_in_story {
        let sep = example_sep.trim();
        let user_prefix = format!("{}:", user);
        let bot_prefix = format!("{}:", ch);
        for block in examples {
            let block = block.trim_start_matches('\n');
            // The separator line of the example block is a heading, not part
            // of a message (`split_example_block` skips one by design).
            let first = block.lines().next().unwrap_or("").trim();
            let heading = first == "<START>"
                || first == "{Example Dialogue:}"
                || (!sep.is_empty() && first == sep);
            let lines: Vec<&str> = if heading {
                block.lines().skip(1).collect()
            } else {
                block.lines().collect()
            };
            // Lines before the first named turn are narration, not the first
            // speaker's words (which is where `split_example_lines` would
            // put them): they become this block's system message.
            let first_named = lines
                .iter()
                .position(|l| l.starts_with(&user_prefix) || l.starts_with(&bot_prefix))
                .unwrap_or(lines.len());
            let mut msgs: Vec<ChatMsg> = Vec::new();
            let prelude = lines[..first_named].join("\n");
            if !prelude.trim().is_empty() {
                msgs.push(chat_msg("system", prelude.trim()));
            }
            for (is_user, content) in
                split_example_lines(lines[first_named..].iter().copied(), user, ch)
            {
                if content.trim().is_empty() {
                    continue;
                }
                msgs.push(chat_msg(if is_user { "user" } else { "assistant" }, &content));
            }
            if msgs.is_empty() {
                // A block that names nobody (plain narration): keep its text
                // as a system message rather than losing it.
                let text = lines.join("\n");
                let text = text.trim();
                if !text.is_empty() {
                    msgs.push(chat_msg("system", text));
                }
            }
            if !msgs.is_empty() {
                ex_blocks.push(msgs);
            }
        }
    }

    let mut hist: Vec<ChatMsg> = Vec::new();
    for m in msgs {
        let content = m.mes.trim_end();
        if content.trim().is_empty() {
            continue;
        }
        // A speaker who is neither the user nor the character (a narrator in
        // an imported chat, a renamed card) would be misattributed to one of
        // them by the role alone: keep their name in front of their words.
        // (The `name` field is not used instead: the OpenAI API only allows
        // [A-Za-z0-9_-] there, and names with spaces would be refused.)
        let content = match &m.name {
            Some(n) if m.role != "system" && !n.is_empty() && n != user && n != ch => {
                format!("{}: {}", n, content)
            }
            _ => content.to_string(),
        };
        hist.push(chat_msg(m.role, &content));
    }
    let cont = continue_text.trim_end();
    if !cont.is_empty() {
        // The reply being continued is the last assistant turn, so the model
        // carries on from it instead of starting it over.
        hist.push(chat_msg("assistant", cont));
    }

    // ---- budget: examples go first (unless pinned), then the oldest messages
    let cpt = if chars_per_token < 1.0 {
        3.2
    } else {
        chars_per_token
    };
    let budget = max_prompt as f32 * cpt;
    let chars = |m: &ChatMsg| m.content.chars().count() + m.role.chars().count() + 4;
    let mut ex_blocks_n = ex_blocks.len();
    let mut start = 0usize;
    loop {
        let total: usize = head
            .iter()
            .chain(ex_blocks[..ex_blocks_n].iter().flatten())
            .chain(hist[start..].iter())
            .map(chars)
            .sum();
        if total as f32 <= budget {
            break;
        }
        if !pin_examples && ex_blocks_n > 0 {
            ex_blocks_n -= 1;
            continue;
        }
        // Never drop the last message: a request needs something to answer.
        if start + 1 < hist.len() {
            start += 1;
            continue;
        }
        break;
    }

    let mut out = head;
    for block in ex_blocks.into_iter().take(ex_blocks_n) {
        out.extend(block);
    }
    let history_start = out.len();
    out.extend(hist.into_iter().skip(start));
    (out, history_start)
}

/// What `/prompt` shows for a chat-completion request: every message with its
/// role above it, and where the history (and its last page) begin.
fn render_chat_messages(
    messages: &[ChatMsg],
    history_start: usize,
) -> (String, usize, usize, usize) {
    let from = history_start.max(messages.len().saturating_sub(POST_MESSAGES));
    let mut text = String::new();
    let mut split = None;
    let mut view = None;
    for (i, m) in messages.iter().enumerate() {
        if !text.is_empty() {
            text.push('\n');
        }
        if i == history_start {
            split = Some(text.len());
        }
        if i == from {
            view = Some(text.len());
        }
        text.push_str(&format!("[{}]\n{}\n", m.role, m.content));
    }
    let split = split.unwrap_or(text.len());
    let view = view.unwrap_or(text.len()).max(split);
    (text, split, view, from.saturating_sub(history_start))
}

/// The prompt of `/summarize`: `body` (the instructions and the text to
/// digest) as one turn from the user, answered from the character's side of
/// the instruct template. The character card, the system prompt and the
/// persona are left out on purpose: they would only pull the reply towards
/// role-play and take room from the chat that is being summarized. A
/// chat-completion connection is sent the same text as a single user message
/// (the server writes the chat template itself).
pub fn build_summary_prompt(settings: &Value, user: &str, ch: &str, body: &str) -> TgPrompt {
    let pu = sub(settings, "power_user");
    let ctx_v = sub(pu, "context");
    let ins = Instruct::from_value(sub(pu, "instruct"));
    let chat = is_chat_type(&api_type(settings));
    let mut prompt = String::new();
    let mut stop: Vec<String> = Vec::new();
    let mut messages: Vec<ChatMsg> = Vec::new();
    if chat {
        prompt.push_str(body);
        messages.push(chat_msg("user", body));
    } else if ins.enabled {
        let mut turn = format_instruct_chat(&ins, user, ch, "", body, true, false, Force::Last);
        // The cue below starts with a line break of its own.
        if ins.wrap {
            chop_one_newline(&mut turn);
        }
        prompt.push_str(&turn);
        prompt.push_str(&format_instruct_prompt(&ins, user, ch));
        stop = instruct_stop_strings(&ins, ctx_v, user, ch);
    } else {
        prompt.push_str(body);
        prompt.push_str("\n\nSUMMARY:\n");
        stop.push(format!("\n{}:", user));
        stop.push(format!("\n{}:", ch));
    }
    let mut uniq: Vec<String> = Vec::new();
    for s in stop {
        if !s.is_empty() && !uniq.contains(&s) {
            uniq.push(s);
        }
    }
    TgPrompt {
        prompt: prompt.replace('\r', ""),
        messages,
        stop: uniq,
        guard: Vec::new(),
        split: 0,
        view: 0,
        hidden: 0,
    }
}

fn ctx_clone(c: &Ctx) -> Ctx {
    Ctx {
        user: c.user.clone(),
        char_name: c.char_name.clone(),
        description: c.description.clone(),
        personality: c.personality.clone(),
        scenario: c.scenario.clone(),
        persona: c.persona.clone(),
        mes_examples: c.mes_examples.clone(),
        last_message: c.last_message.clone(),
        last_user_message: c.last_user_message.clone(),
        last_char_message: c.last_char_message.clone(),
        original: c.original.clone(),
    }
}

fn custom_stop_strings(pu: &Value, ctx: &Ctx) -> Vec<String> {
    let raw = jstr(pu, "custom_stopping_strings");
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let macros = jbool(pu, "custom_stopping_strings_macro", true);
    arr.iter()
        .filter_map(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| if macros { subst(s, ctx) } else { s.to_string() })
        .collect()
}

// ------------------------------------------------------------------ backend

pub fn api_type(settings: &Value) -> String {
    jstr(sub(settings, "textgenerationwebui_settings"), "type")
}

pub fn server_url(settings: &Value) -> String {
    let t = sub(settings, "textgenerationwebui_settings");
    jstr(sub(t, "server_urls"), &jstr(t, "type"))
}

/// The model name the in-memory settings hold for the selected Text Completion type
/// (empty for types that have none).
pub fn current_model(settings: &Value) -> String {
    let t = sub(settings, "textgenerationwebui_settings");
    model_name(t, &jstr(t, "type"))
}

fn model_name(t: &Value, ty: &str) -> String {
    let key = match ty {
        "ooba" => "custom_model",
        "generic" => "generic_model",
        "vllm" => "vllm_model",
        "aphrodite" => "aphrodite_model",
        "ollama" => "ollama_model",
        "tabby" => "tabby_model",
        "llamacpp" => "llamacpp_model",
        _ => "",
    };
    if key.is_empty() {
        String::new()
    } else {
        jstr(t, key)
    }
}

// -------------------------------------------------------------- post-process

/// Port of SillyTavern's `trimToEndSentence`.
pub fn trim_to_end_sentence(input: &str) -> String {
    const PUNCT: &[char] = &[
        '.', '!', '?', '*', '"', ')', '}', '`', ']', '$', '。', '！', '？', '”', '）', '】', '’',
        '」', '_',
    ];
    let chars: Vec<char> = input.chars().collect();
    let mut last: Option<usize> = None;
    for i in (0..chars.len()).rev() {
        let c = chars[i];
        let emoji = !c.is_ascii()
            && !c.is_alphanumeric()
            && !PUNCT.contains(&c)
            && !c.is_whitespace()
            && (c as u32) >= 0x1F000;
        if PUNCT.contains(&c) || emoji {
            if !emoji && i > 0 && chars[i - 1].is_whitespace() {
                last = Some(i - 1);
            } else {
                last = Some(i);
            }
            break;
        }
    }
    match last {
        None => input.trim_end().to_string(),
        Some(i) => chars[..=i]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::posedit::{BOTTOM_NOTE, TOP_NOTE};
    use serde_json::json;

    fn settings(story: &str) -> Value {
        json!({
            "main_api": "textgenerationwebui",
            "max_context": 100000,
            "amount_gen": 100,
            "power_user": { "context": { "story_string": story } },
        })
    }

    #[test]
    fn guard_has_the_role_words_of_a_template_whose_tokens_are_hidden() {
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|start_header_id|>user<|end_header_id|>\n\n",
            "output_sequence": "<|start_header_id|>assistant<|end_header_id|>\n\n",
            "system_sequence": "<|start_header_id|>system<|end_header_id|>\n\n",
            "input_suffix": "<|eot_id|>",
            "output_suffix": "<|eot_id|>",
            "stop_sequence": "<|eot_id|>",
        }));
        let g = guard_markers(&ins, "Bob", "Sofia");
        for want in ["\nassistant\n", "\nuser\n", "\nsystem\n", "\nBob:", "<|eot_id|>"] {
            assert!(g.iter().any(|m| m == want), "missing {want:?} in {g:?}");
        }
        // Names the user or the card goes by are ordinary text.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|im_start|>Bob",
            "output_sequence": "<|im_start|>Sofia",
        }));
        let g = guard_markers(&ins, "Bob", "Sofia");
        assert!(!g.iter().any(|m| m == "\nBob\n" || m == "\nSofia\n"), "{g:?}");
        // Tokens with no word beside them leave nothing to catch.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "[INST] ",
            "output_sequence": "<|assistant|>",
        }));
        let g = guard_markers(&ins, "Bob", "Sofia");
        assert!(!g.iter().any(|m| m.starts_with('\n') && m.ends_with('\n')), "{g:?}");
    }

    #[test]
    fn control_residue_keeps_only_the_words() {
        assert_eq!(control_residue("<|im_start|>assistant"), "assistant");
        assert_eq!(control_residue("<|start_header_id|>user<|end_header_id|>"), "user");
        assert_eq!(control_residue("[INST] "), "");
        assert_eq!(control_residue("<start_of_turn>model"), "model");
        assert_eq!(control_residue("<|broken"), "");
    }

    fn card() -> Character {
        Character {
            name: "Sofia".into(),
            description: "A baker.".into(),
            ..Character::default()
        }
    }

    fn history() -> Vec<Value> {
        vec![
            chat::user_message("Bob", "Hi"),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ]
    }

    fn note(text: &str, position: i64, depth: usize) -> Note {
        Note {
            text: text.into(),
            position,
            depth,
            role: 0,
            interval: 1,
        }
    }

    fn build(
        story: &str,
        note: &Note,
        persona: &str,
        persona_position: i64,
        history: &[Value],
    ) -> String {
        let settings = settings(story);
        let ch = card();
        build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona,
            persona_position,
            note,
            history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
        })
        .prompt
    }

    fn alternating(n: usize) -> Vec<Value> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    chat::user_message("Bob", &format!("m{}", i))
                } else {
                    chat::assistant_message("Sofia", &format!("m{}", i), "m", "t", "t")
                }
            })
            .collect()
    }

    fn pages(h: &[Value]) -> (String, String, usize) {
        let settings = settings("{{description}}");
        let ch = card();
        let tp = build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
        });
        (
            tp.prompt[..tp.split].to_string(),
            tp.prompt[tp.view..].to_string(),
            tp.hidden,
        )
    }

    #[test]
    fn the_pre_prompt_has_no_messages_and_the_post_prompt_has_them_all() {
        let (pre, post, hidden) = pages(&alternating(7));
        assert_eq!(pre, "A baker.\n");
        assert!(post.starts_with("Bob: m0\n"), "{}", post);
        assert!(post.ends_with("Bob: m6\nSofia:"), "{}", post);
        assert_eq!(hidden, 0);
    }

    #[test]
    fn the_post_prompt_shows_only_the_latest_twenty_messages() {
        let (pre, post, hidden) = pages(&alternating(23));
        assert_eq!(pre, "A baker.\n");
        assert_eq!(hidden, 3);
        assert!(post.starts_with("Sofia: m3\n"), "{}", post);
        assert!(!post.contains("m2\n"), "{}", post);
        assert!(post.ends_with("m22\nSofia:") || post.contains("m22\n"), "{}", post);
    }

    #[test]
    fn no_note_adds_nothing() {
        let p = build("{{description}}", &Note::default(), "", 0, &history());
        assert!(p.starts_with("A baker.\n"));
        assert!(p.ends_with("Bob: Go on\nSofia:"));
    }

    #[test]
    fn the_note_goes_into_the_chat_at_its_depth() {
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.contains("Sofia: Hello\nKeep it slow.\nBob: Go on\nSofia:"), "{}", p);
        let n = note("Keep it slow.", note::IN_CHAT, 0);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.ends_with("Bob: Go on\nKeep it slow.\nSofia:"), "{}", p);
    }

    #[test]
    fn the_note_goes_before_or_after_the_story_string() {
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.starts_with("Keep it slow.\nA baker."), "{}", p);
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.starts_with("A baker.\nKeep it slow.\n"), "{}", p);
    }

    #[test]
    fn a_template_with_its_own_anchor_gets_the_note_once() {
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = build("{{description}}\n{{anchorAfter}}", &n, "", 0, &history());
        assert_eq!(p.matches("Keep it slow.").count(), 1, "{}", p);
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = build("{{anchorBefore}}\n{{description}}", &n, "", 0, &history());
        assert_eq!(p.matches("Keep it slow.").count(), 1, "{}", p);
        assert!(p.starts_with("Keep it slow.\nA baker."), "{}", p);
    }

    #[test]
    fn the_interval_counts_your_messages() {
        let mut n = note("Keep it slow.", note::IN_CHAT, 1);
        n.interval = 2;
        // Two messages of yours: due.
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.contains("Keep it slow."), "{}", p);
        // One message of yours: not due.
        let h = history();
        let p = build("{{description}}", &n, "", 0, &h[..1]);
        assert!(!p.contains("Keep it slow."), "{}", p);
        // Interval 0: never.
        n.interval = 0;
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(!p.contains("Keep it slow."), "{}", p);
    }

    #[test]
    fn the_persona_joins_the_note_above_or_below_its_text() {
        let story = "{{description}}{{#if persona}}\n{{persona}}{{/if}}";
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = build(story, &n, "Bob is tall.", TOP_NOTE, &history());
        assert!(p.contains("Hello\nBob is tall.\nKeep it slow.\nBob: Go on"), "{}", p);
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
        let p = build(story, &n, "Bob is tall.", BOTTOM_NOTE, &history());
        assert!(p.contains("Hello\nKeep it slow.\nBob is tall.\nBob: Go on"), "{}", p);
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
    }

    #[test]
    fn a_persona_in_the_note_is_sent_even_without_note_text() {
        let n = note("", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "Bob is tall.", TOP_NOTE, &history());
        assert!(p.contains("Hello\nBob is tall.\nBob: Go on"), "{}", p);
    }

    // ---- lorebook

    fn lore_prompt(entries: Value, story: &str, history: &[Value]) -> String {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(
            &json!({ "character_book": { "entries": entries } }),
        );
        let settings = settings(story);
        let n = note("", note::IN_CHAT, 1);
        build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
        })
        .prompt
    }

    #[test]
    fn an_embedded_book_nobody_copied_is_used_as_it_is() {
        // The card's own book, no copy in /lore and nothing standalone: it is
        // used without any setup (only a copy that is on for the character
        // takes its place, see `card_copied`).
        let entries = json!([
            { "keys": ["dragon"], "content": "Embedded secret lore.", "position": "before_char" },
        ]);
        let story = "{{wiBefore}}|{{description}}";
        let h = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = lore_prompt(entries, story, &h);
        assert!(p.contains("Embedded secret lore.|A baker."), "{}", p);
    }

    #[test]
    fn a_lore_entry_fills_its_story_string_slot_when_its_key_is_said() {
        let entries = json!([
            { "keys": ["dragon"], "content": "Dragons hoard gold.", "position": "before_char" },
            { "keys": ["dragon"], "content": "Sofia fears them.", "position": "after_char" },
            { "keys": ["unicorn"], "content": "Never shown." },
        ]);
        let story = "{{wiBefore}}|{{description}}|{{wiAfter}}";
        let h = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = lore_prompt(entries, story, &h);
        assert!(p.contains("Dragons hoard gold.|A baker.|Sofia fears them."), "{}", p);
        assert!(!p.contains("Never shown."), "{}", p);
    }

    #[test]
    fn lore_stays_out_until_a_key_shows_up() {
        let entries = json!([{ "keys": ["dragon"], "content": "Dragons hoard gold." }]);
        let story = "{{wiBefore}}|{{description}}";
        let p = lore_prompt(entries, story, &history());
        assert!(!p.contains("Dragons hoard gold."), "{}", p);
    }

    #[test]
    fn a_lore_entry_at_a_depth_goes_into_the_chat() {
        let entries = json!([{ "keys": ["hello"], "content": "The oven is magic.",
            "extensions": { "position": 4, "depth": 1, "role": 0 } }]);
        let p = lore_prompt(entries, "{{description}}", &history());
        assert!(p.contains("Hello\nThe oven is magic.\nBob: Go on"), "{}", p);
    }

    #[test]
    fn lore_text_gets_its_macros_filled_in() {
        let entries = json!([{ "keys": [], "constant": true, "content": "{{char}} knows {{user}}." }]);
        let p = lore_prompt(entries, "{{wiBefore}}", &history());
        assert!(p.contains("Sofia knows Bob."), "{}", p);
    }

    #[test]
    fn a_copy_of_the_card_book_is_sent_once_through_build_prompt() {
        let card_book = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Card dragons hoard gold.", "position": "before_char" }] } }))
        .unwrap();
        let copy = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Copy dragons hoard gold.", "position": "before_char" }] } }))
        .unwrap();
        let mut ch = card();
        ch.lorebook = Some(card_book);
        let settings = settings("{{wiBefore}}|{{description}}");
        let n = note("", note::IN_CHAT, 1);
        let h = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let prompt_with = |standalone: Vec<crate::lorebook::Lorebook>, card_copied: bool| {
            build_prompt(&TgArgs {
                settings: &settings,
                ch: &ch,
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &n,
                history: &h,
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone,
                card_copied,
            })
            .prompt
        };
        // The copy replaces the card's book: only the copy's text is sent.
        let p = prompt_with(vec![copy.clone()], true);
        assert!(p.contains("Copy dragons hoard gold."), "{}", p);
        assert!(!p.contains("Card dragons hoard gold."), "{}", p);
        // Not a copy: both books contribute, each text once.
        let p = prompt_with(vec![copy], false);
        assert_eq!(p.matches("Copy dragons hoard gold.").count(), 1, "{}", p);
        assert_eq!(p.matches("Card dragons hoard gold.").count(), 1, "{}", p);
    }

    #[test]
    fn a_repaired_copy_reaches_the_prompt_once() {
        use crate::lorestore;
        let root = std::env::temp_dir().join(format!("tarpi-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let card_json = json!({ "name": "Sofia", "avatar": "Sofia.png", "data": { "name": "Sofia",
            "character_book": { "entries": [
                { "keys": ["dragon"], "content": "Copy dragons hoard gold.", "position": "before_char" }] } } });
        // A copy made by the old code: its source names the file, and it is on for Sofia.
        let mut copy = lorestore::from_card(&card_json, "Sofia.png", "Sofia.png").unwrap().book;
        copy.id = "sofia-copy".into();
        copy.source = "card".into();
        copy.characters = vec!["Sofia".into()];
        lorestore::save_in(&root, &copy).unwrap();
        let books = || lorestore::list_in(&root).0;
        assert!(!lorestore::replaces_from(books().iter(), "Sofia.png"));
        assert_eq!(lorestore::repair_sources_in(&root, std::slice::from_ref(&card_json)), 1);
        let after = books();
        assert!(lorestore::replaces_from(after.iter(), "Sofia.png"));
        let mut ch = card();
        ch.avatar = "Sofia.png".into();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Card dragons hoard gold.", "position": "before_char" }] } }));
        let settings = settings("{{wiBefore}}|{{description}}");
        let n = note("", note::IN_CHAT, 1);
        let h = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history: &h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: lorestore::active_from(after.iter(), "Sofia.png"),
            card_copied: lorestore::replaces_from(after.iter(), "Sofia.png"),
        })
        .prompt;
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(p.matches("Copy dragons hoard gold.").count(), 1, "{}", p);
        assert!(!p.contains("Card dragons hoard gold."), "{}", p);
    }

    // ---- chat completions

    fn chat_settings(story: &str) -> Value {
        let mut s = settings(story);
        s["textgenerationwebui_settings"] = json!({ "type": "chat" });
        s
    }

    fn chat_prompt(settings: &Value, ch: &Character, h: &[Value], note: &Note) -> TgPrompt {
        build_prompt(&TgArgs {
            settings,
            ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note,
            history: h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
        })
    }

    fn roles(p: &TgPrompt) -> Vec<(&str, &str)> {
        p.messages
            .iter()
            .map(|m| (m.role.as_str(), m.content.as_str()))
            .collect()
    }

    #[test]
    fn a_chat_request_is_messages_with_roles() {
        let s = chat_settings("{{description}}");
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("user", "Go on"),
            ]
        );
        // `/prompt` shows the same messages with their roles.
        assert!(p.prompt.starts_with("[system]\nA baker."), "{}", p.prompt);
        assert!(!p.prompt.contains("Sofia:"), "{}", p.prompt);
    }

    #[test]
    fn the_instruct_template_is_not_used_in_a_chat_request() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["instruct"] = json!({
            "enabled": true,
            "input_sequence": "<|im_start|>user\n",
            "output_sequence": "<|im_start|>assistant\n",
            "stop_sequence": "<|im_end|>",
        });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert!(!p.messages.iter().any(|m| m.content.contains("<|im_start|")));
        assert!(p.stop.iter().all(|x| x != "<|im_end|>"), "{:?}", p.stop);
    }

    #[test]
    fn the_system_prompt_is_the_first_system_message() {
        let mut s = chat_settings("{{#if system}}{{system}}\n{{/if}}{{description}}");
        s["power_user"]["sysprompt"] = json!({ "enabled": true, "content": "Stay in character." });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert_eq!(p.messages[0].role, "system");
        assert_eq!(p.messages[0].content, "Stay in character.\nA baker.");
    }

    #[test]
    fn lore_entries_keep_their_place_in_a_chat_request() {
        let entries = json!([
            { "keys": ["dragon"], "content": "Dragons hoard gold.", "position": "before_char" },
            { "keys": ["hello"], "content": "The oven is magic.",
              "extensions": { "position": 4, "depth": 1, "role": 0 } },
        ]);
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(
            &json!({ "character_book": { "entries": entries } }),
        );
        let s = chat_settings("{{wiBefore}}|{{description}}");
        let h = vec![
            chat::user_message("Bob", "Tell me about the dragon"),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ];
        let p = chat_prompt(&s, &ch, &h, &Note::default());
        assert_eq!(p.messages[0].content, "Dragons hoard gold.|A baker.");
        // A lore entry at depth 1 is a system message before the last one.
        assert_eq!(
            roles(&p),
            vec![
                ("system", "Dragons hoard gold.|A baker."),
                ("user", "Tell me about the dragon"),
                ("assistant", "Hello"),
                ("system", "The oven is magic."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn the_authors_note_is_a_system_message_at_its_depth() {
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("system", "Keep it slow."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn the_note_before_or_after_the_prompt_joins_the_system_message() {
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(p.messages[0].content, "Keep it slow.\nA baker.");
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(p.messages[0].content, "A baker.\nKeep it slow.");
    }

    #[test]
    fn example_dialogue_becomes_turns() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(&chat_settings("{{description}}"), &ch, &history(), &Note::default());
        assert_eq!(
            roles(&p)[..4],
            [("system", "A baker."), ("user", "Hi"), ("assistant", "Hello there"), ("user", "Hi")]
        );
    }

    #[test]
    fn a_continued_reply_is_the_last_assistant_turn() {
        let h = vec![chat::user_message("Bob", "Hi")];
        let ch = card();
        let settings = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &h,
            chars_per_token: 3.2,
            continue_text: Some("Hello there."),
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
        });
        assert_eq!(p.messages.last().unwrap().role, "assistant");
        assert_eq!(p.messages.last().unwrap().content, "Hello there.");
    }

    #[test]
    fn a_nudge_is_the_last_system_message() {
        let h = vec![chat::user_message("Bob", "Hi")];
        let ch = card();
        let settings = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("make it funny"),
            standalone: Vec::new(),
            card_copied: false,
        });
        assert_eq!(p.messages.last().unwrap().role, "system");
        assert!(p.messages.last().unwrap().content.contains("make it funny"));
    }

    #[test]
    fn a_long_chat_drops_its_oldest_messages_first() {
        let mut s = chat_settings("{{description}}");
        s["max_context"] = json!(300);
        s["amount_gen"] = json!(250);
        let h = alternating(40);
        let p = chat_prompt(&s, &card(), &h, &Note::default());
        assert!(p.messages.len() < h.len() + 1, "{}", p.messages.len());
        assert_eq!(p.messages[0].role, "system");
        assert_eq!(p.messages.last().unwrap().content, "m39");
    }

    #[test]
    fn a_chat_request_is_not_guarded_by_the_instruct_templates_markers() {
        // The server writes its own template; tarpi's configured one (for a
        // text backend) must not cut a chat reply for containing its words.
        let mut s = chat_settings("{{description}}");
        s["power_user"]["instruct"] = json!({
            "enabled": true,
            "input_sequence": "<|start_header_id|>user<|end_header_id|>\n\n",
            "output_sequence": "<|start_header_id|>assistant<|end_header_id|>\n\n",
        });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert!(!p.guard.iter().any(|g| g == "\nassistant\n"), "{:?}", p.guard);
        assert!(!p.guard.iter().any(|g| g.contains("start_header_id")), "{:?}", p.guard);
        // The user's own name line still is guarded.
        assert!(p.guard.iter().any(|g| g == "\nBob:"), "{:?}", p.guard);
    }

    #[test]
    fn a_speaker_who_is_neither_side_keeps_their_name() {
        let h = vec![
            chat::assistant_message("The Narrator", "Once upon a time.", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ];
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &h, &Note::default());
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("assistant", "The Narrator: Once upon a time."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn lines_before_the_first_example_turn_are_not_a_speakers_words() {
        let mut ch = card();
        ch.mes_example =
            "<START>\n*The bakery opens at dawn.*\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(&chat_settings("{{description}}"), &ch, &history(), &Note::default());
        assert_eq!(
            roles(&p)[..4],
            [
                ("system", "A baker."),
                ("system", "*The bakery opens at dawn.*"),
                ("user", "Hi"),
                ("assistant", "Hello there"),
            ]
        );
    }

    #[test]
    fn mes_examples_raw_also_counts_as_examples_in_the_story() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        // Only the raw form is placed: the examples travel inside the system
        // message and must not be sent again as turns.
        let p = chat_prompt(&chat_settings("{{mesExamplesRaw}}"), &ch, &history(), &Note::default());
        assert!(p.messages[0].content.contains("Bob: Hi"), "{}", p.messages[0].content);
        assert_eq!(roles(&p).iter().filter(|(r, _)| *r == "user").count(), 2);
    }

    #[test]
    fn the_word_mes_examples_in_prose_does_not_swallow_the_examples() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(
            &chat_settings("About the mesExamples field.\n{{description}}"),
            &ch,
            &history(),
            &Note::default(),
        );
        // The example dialogue is sent as turns...
        assert!(roles(&p).contains(&("assistant", "Hello there")), "{:?}", roles(&p));
        // ...and only the prose mention is in the system message.
        assert!(p.messages[0].content.starts_with("About the mesExamples field."));
        assert!(!p.messages[0].content.contains("Hello there"), "{}", p.messages[0].content);
    }

    #[test]
    fn trimming_drops_whole_example_blocks_not_half_an_exchange() {
        let hmsg = |role: &'static str, mes: &str| HMsg {
            name: None,
            is_user: role == "user",
            narrator: false,
            role,
            mes: mes.to_string(),
        };
        let examples = vec![
            "Bob: one\nSofia: reply-one".to_string(),
            "Bob: two\nSofia: reply-two".to_string(),
        ];
        // Sizes (content + role + 4): each example block is 33 chars, the
        // history message 13. A budget of 18 * 3.2 = 57.6 fits the first
        // block plus the history (46) and not both blocks (79); dropping
        // single turns instead would leave the second block's user turn
        // dangling (57).
        let (msgs, _) = build_chat_messages(
            "",
            &examples,
            "",
            false,
            &[hmsg("user", "Go on")],
            "Bob",
            "Sofia",
            false,
            false,
            "",
            18,
            3.2,
        );
        let got: Vec<(&str, &str)> =
            msgs.iter().map(|m| (m.role.as_str(), m.content.as_str())).collect();
        assert_eq!(got, vec![("user", "one"), ("assistant", "reply-one"), ("user", "Go on")]);
    }

    #[test]
    fn a_story_string_positioned_in_the_chat_is_one_message_there() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"]["story_string_position"] = json!(1);
        s["power_user"]["context"]["story_string_depth"] = json!(1);
        s["power_user"]["context"]["story_string_role"] = json!(0);
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        // Not a leading system message, not duplicated: one system message
        // at its depth, before the last message.
        assert_eq!(
            roles(&p),
            vec![
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("system", "A baker."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn a_summary_for_a_chat_connection_is_one_user_message() {
        let s = chat_settings("{{description}}");
        let p = build_summary_prompt(&s, "Bob", "Sofia", "Digest this chat.");
        assert_eq!(roles(&p), vec![("user", "Digest this chat.")]);
        assert_eq!(p.prompt, "Digest this chat.");
        assert!(p.stop.is_empty(), "{:?}", p.stop);
    }

    #[test]
    fn the_prompt_window_shows_the_system_prompt_separately() {
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &Note::default(),
        );
        assert_eq!(p.prompt[..p.split].trim_end(), "[system]\nA baker.");
        assert_eq!(p.hidden, 0);
        assert!(p.prompt[p.view..].starts_with("[user]\nHi"), "{}", p.prompt);
    }
}
