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
use std::collections::{HashMap, HashSet};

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

/// The cue that ends a text prompt when the model should write as the
/// *user* (`/impersonate`): the input sequence (or `Name:` plain), mirroring
/// [`format_instruct_prompt`] for the other side.
fn user_cue_tail(
    ins: &Instruct,
    user: &str,
    chn: &str,
    is_instruct: bool,
    last_ends_newline: bool,
    has_pieces: bool,
) -> String {
    if is_instruct {
        let seq_raw: &str = if !ins.last_input_sequence.is_empty() {
            &ins.last_input_sequence
        } else {
            &ins.input_sequence
        };
        let seq = expand_seq(ins, seq_raw, user, chn, user);
        let mut t = format!("{}{}", ins.sep(), seq);
        if ins.wrap {
            t = t.trim_end().to_string();
        }
        if ins.names_behavior == "always" {
            t.push_str(&format!("{}:", user));
        } else if !ins.wrap {
            t.push_str(ins.sep());
        }
        t
    } else if last_ends_newline || !has_pieces {
        format!("{}:", user)
    } else {
        format!("\n{}:", user)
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
    /// The active RP preset, when one is in use (`/presets`). `None` keeps
    /// the classic story-string pipeline byte for byte.
    pub preset: Option<&'a crate::preset::Preset>,
    /// `/impersonate`: the model writes as the user; the preset builder
    /// ends the prompt with the user cue instead of the character's.
    pub impersonate: bool,
    /// The active preset's compiled regex scripts (prompt-side transforms
    /// in the preset builder). `None` compiles from the preset per build.
    pub regex_engine: Option<&'a crate::regexscript::RegexEngine>,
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
    /// Something the prompt builder wants the user told (the preset's static
    /// blocks alone exceed the context, macro warnings). `None` normally.
    pub warn: Option<String>,
}

/// Owned snapshot of everything [`build_prompt`] reads:
/// built on the UI task at dispatch, built *from* on a lane worker, so
/// the prompt build never borrows `App`. Byte-identical output to the
/// borrowed path by construction (same builder, owned copies).
pub struct PromptInputs {
    pub settings: serde_json::Value,
    pub ch: Character,
    pub user_name: String,
    pub persona: String,
    pub persona_position: i64,
    pub note: crate::note::Note,
    pub history: Vec<serde_json::Value>,
    pub chars_per_token: f32,
    pub continue_text: Option<String>,
    pub nudge: Option<String>,
    /// Card avatar file name: the standalone lorebooks are resolved from
    /// it inside the job (their files are read on the lane, not the UI).
    pub avatar: String,
    pub preset: Option<crate::preset::Preset>,
    pub impersonate: bool,
    pub regex_engine: Option<std::sync::Arc<crate::regexscript::RegexEngine>>,
}

/// [`build_prompt`] over owned inputs (same logic, owned args).
pub fn build_prompt_owned(inputs: &PromptInputs) -> TgPrompt {
    build_prompt(&TgArgs {
        settings: &inputs.settings,
        ch: &inputs.ch,
        user_name: &inputs.user_name,
        persona: &inputs.persona,
        persona_position: inputs.persona_position,
        note: &inputs.note,
        history: &inputs.history,
        chars_per_token: inputs.chars_per_token,
        continue_text: inputs.continue_text.as_deref(),
        nudge: inputs.nudge.as_deref(),
        standalone: crate::lorestore::active_books(&inputs.avatar),
        card_copied: crate::lorestore::replaces_card_book(&inputs.avatar),
        preset: inputs.preset.as_ref(),
        impersonate: inputs.impersonate,
        regex_engine: inputs.regex_engine.as_deref(),
    })
}

/// How many messages from the end of the prompt the `/prompt` window's
/// post-prompt page shows.
pub const POST_MESSAGES: usize = 20;

/// The activated lorebook entries' raw texts, split by place: before the
/// card, after it, and at a depth `(depth, role, text)`. Macro substitution
/// is the caller's job (the classic builder substitutes with the plain
/// context; an RP preset substitutes at the marker's position with its
/// variable state). Budgeting here matches the classic builder exactly.
fn lore_raw_entries(
    a: &TgArgs,
    ch: &Character,
) -> (Vec<String>, Vec<String>, Vec<(usize, u8, String)>) {
    let mut before: Vec<String> = Vec::new();
    let mut after: Vec<String> = Vec::new();
    let mut depth: Vec<(usize, u8, String)> = Vec::new();
    let mut books: Vec<&crate::lorebook::Lorebook> = Vec::new();
    // A copy of the card's own book that is on for this character (made with
    // `/lore` or after `/import`) takes its place, so nothing is sent twice.
    if let Some(book) = &ch.lorebook {
        if !a.card_copied {
            books.push(book);
        }
    }
    books.extend(a.standalone.iter());
    if books.is_empty() {
        return (before, after, depth);
    }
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
    for book in books {
        for e in book.activate_within(&scanned, lore_cpt, room) {
            room = room
                .saturating_sub(crate::prompt::est_tokens(&e.content, lore_cpt))
                .max(1);
            if e.content.trim().is_empty() {
                continue;
            }
            match e.place {
                Place::Before => before.push(e.content.clone()),
                Place::After => after.push(e.content.clone()),
                Place::Depth { depth: d, role } => depth.push((d, role, e.content.clone())),
            }
        }
    }
    (before, after, depth)
}

/// The vector-memory recall rendered with its template (macros not yet
/// filled in): `(depth, role, text)`. `None` when vector memory is off or
/// recalls nothing.
fn vector_memory_raw(a: &TgArgs) -> Option<(usize, u8, String)> {
    let vm = crate::config::load_vector_memory();
    if !vm.enabled {
        return None;
    }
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
    let mut query: Vec<&str> = a
        .history
        .iter()
        .rev()
        .filter(|m| !chat::is_system(m))
        .take(2)
        .map(|m| chat::mes(m))
        .collect();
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
    let text = crate::memory::render(&vm.template, &lines)?;
    Some((vm.depth, note::parse_role(&vm.role).unwrap_or(0), text))
}

/// The prompt under an active RP preset: blocks emitted in the preset's
/// order (markers expand to the pieces the classic builder computes —
/// card fields, lore, examples, history — each substituted with the live
/// macro state at its position), then fed through the same formatting,
/// budgeting and stop-string machinery as the classic path. Depth blocks
/// join the history with the usual injections (Author's Note, lore at
/// depth, …), evaluated against a snapshot so their assignments cannot
/// rewrite the instructions.
#[allow(clippy::too_many_lines)]
fn build_preset_prompt(
    a: &TgArgs,
    preset: &crate::preset::Preset,
    ins: &Instruct,
    ch: &Character,
    ctx: &Ctx,
    chat: bool,
    is_instruct: bool,
) -> TgPrompt {
    use crate::prompt::{subst_s, MacroState};
    let pu = sub(a.settings, "power_user");
    let pu_view = crate::settings::power_user(a.settings);
    let pi = &pu_view.persona;
    let ctx_v = sub(pu, "context");
    let sysp = sub(pu, "sysprompt");
    let user = a.user_name;
    let chn = ch.name.as_str();
    let prefer_char_prompt = jbool(pu, "prefer_character_prompt", true);
    let prefer_char_jb = jbool(pu, "prefer_character_jailbreak", true);
    let sys_enabled = jbool(sysp, "enabled", false);

    // The tarpi system prompt / post-history as the classic builder
    // computes them, but substituted with the preset's live state. Used
    // only to fill an empty `main` / `jailbreak` block (decision D1).
    fn legacy_piece(
        state: &mut MacroState,
        ctx: &Ctx,
        ch: &Character,
        sysp: &Value,
        enabled: bool,
        prefer_card: bool,
        post: bool,
    ) -> String {
        if !enabled {
            return String::new();
        }
        let (own, card) = if post {
            (jstr(sysp, "post_history"), &ch.post_history_instructions)
        } else {
            (jstr(sysp, "content"), &ch.system_prompt)
        };
        let chosen = if prefer_card && !card.trim().is_empty() {
            card.clone()
        } else {
            own
        };
        let mut c2 = ctx_clone(ctx);
        c2.original = chosen.clone();
        subst_s(&chosen, &c2, state)
    }

    fn sys_hmsg(text: String) -> HMsg {
        HMsg {
            name: None,
            is_user: false,
            narrator: true,
            role: "system",
            mes: text,
        }
    }
    fn role_hmsg(role: &str, text: String, user: &str, chn: &str) -> HMsg {
        match role {
            "user" => HMsg {
                name: Some(user.to_string()),
                is_user: true,
                narrator: false,
                role: "user",
                mes: text,
            },
            "assistant" => HMsg {
                name: Some(chn.to_string()),
                is_user: false,
                narrator: false,
                role: "assistant",
                mes: text,
            },
            _ => sys_hmsg(text),
        }
    }

    enum Seg {
        Fixed(HMsg),
        Examples,
        History,
    }

    // Compile the preset's scripts only when the caller did not hand us
    // an engine: building one here recompiled every script (hundreds of
    // ms for script-heavy presets) on every single prompt build.
    let owned_engine;
    let engine = if let Some(e) = a.regex_engine {
        e
    } else {
        owned_engine = crate::regexscript::RegexEngine::from_preset(preset);
        &owned_engine
    };
    let (wi_before_raw, wi_after_raw, lore_depth_raw) = lore_raw_entries(a, ch);
    let user_msgs = a
        .history
        .iter()
        .filter(|m| !chat::is_system(m) && chat::is_user(m))
        .count();
    let note_raw: String = if a.note.due(user_msgs) {
        a.note.text.clone()
    } else {
        String::new()
    };

    let mut state = MacroState::new();
    let mut segs: Vec<Seg> = Vec::new();
    let mut depth_blocks: Vec<(i64, usize, Inject)> = Vec::new();
    let mut seq = 0usize;
    let mut history_snapshot: Option<MacroState> = None;
    let mut example_snapshot: Option<MacroState> = None;
    let mut main_at: Option<usize> = None;
    let mut seen_history = false;

    let push_wi = |segs: &mut Vec<Seg>, state: &mut MacroState, raws: &[String], fmt: &str| {
        let mut seen: Vec<String> = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        for raw in raws {
            let text = engine
                .apply_prompt(&subst_s(raw, ctx, state), 4, None)
                .trim()
                .to_string();
            if text.is_empty() || seen.contains(&text) {
                continue;
            }
            seen.push(text.clone());
            parts.push(text);
        }
        if parts.is_empty() {
            return;
        }
        let joined = parts.join("\n");
        let text = if fmt.contains("{0}") {
            fmt.replace("{0}", &joined)
        } else if !fmt.trim().is_empty() {
            format!("{fmt}\n{joined}")
        } else {
            joined
        };
        if !text.trim().is_empty() {
            segs.push(Seg::Fixed(sys_hmsg(text)));
        }
    };

    for (block, enabled) in preset.ordered_blocks() {
        if !enabled || !block.injection_trigger.is_empty() {
            continue;
        }
        let id = block.identifier.as_str();
        let is_marker = block.marker
            || matches!(
                id,
                "main"
                    | "jailbreak"
                    | "worldInfoBefore"
                    | "worldInfoAfter"
                    | "charDescription"
                    | "charPersonality"
                    | "scenario"
                    | "personaDescription"
                    | "dialogueExamples"
                    | "chatHistory"
            );
        if !is_marker && block.injection_position == 1 {
            let text = subst_s(&block.content, ctx, &mut state);
            if !text.trim().is_empty() {
                depth_blocks.push((
                    block.injection_order,
                    seq,
                    Inject {
                        depth: block.injection_depth.max(0) as usize,
                        role: role_num(&block.role),
                        text,
                    },
                ));
                seq += 1;
            }
            continue;
        }
        match id {
            "main" => {
                let mut text = subst_s(&block.content, ctx, &mut state);
                if text.trim().is_empty() {
                    text = legacy_piece(
                        &mut state,
                        ctx,
                        ch,
                        sysp,
                        sys_enabled,
                        prefer_char_prompt,
                        false,
                    );
                }
                if !text.trim().is_empty() {
                    main_at = Some(segs.len());
                    segs.push(Seg::Fixed(role_hmsg(&block.role, text, user, chn)));
                }
            }
            "jailbreak" => {
                let mut text = subst_s(&block.content, ctx, &mut state);
                if text.trim().is_empty() {
                    text = legacy_piece(
                        &mut state,
                        ctx,
                        ch,
                        sysp,
                        sys_enabled,
                        prefer_char_jb,
                        true,
                    );
                }
                if !text.trim().is_empty() {
                    segs.push(Seg::Fixed(role_hmsg(&block.role, text, user, chn)));
                }
            }
            "charDescription" => {
                let text = subst_s(&ch.description, ctx, &mut state);
                if !text.trim().is_empty() {
                    segs.push(Seg::Fixed(sys_hmsg(text)));
                }
            }
            "charPersonality" | "scenario" => {
                let (raw, fmt) = if id == "charPersonality" {
                    (&ch.personality, &preset.personality_format)
                } else {
                    (&ch.scenario, &preset.scenario_format)
                };
                let evald = subst_s(raw, ctx, &mut state);
                if !evald.trim().is_empty() {
                    let text = if fmt.trim().is_empty() {
                        evald
                    } else {
                        let mut c2 = ctx_clone(ctx);
                        if id == "charPersonality" {
                            c2.personality = evald;
                        } else {
                            c2.scenario = evald;
                        }
                        subst_s(fmt, &c2, &mut state)
                    };
                    if !text.trim().is_empty() {
                        segs.push(Seg::Fixed(sys_hmsg(text)));
                    }
                }
            }
            "personaDescription" => {
                if a.persona_position == 0 {
                    let text = subst_s(a.persona, ctx, &mut state);
                    if !text.trim().is_empty() {
                        segs.push(Seg::Fixed(sys_hmsg(text)));
                    }
                }
            }
            "worldInfoBefore" => push_wi(&mut segs, &mut state, &wi_before_raw, &preset.wi_format),
            "worldInfoAfter" => push_wi(&mut segs, &mut state, &wi_after_raw, &preset.wi_format),
            "dialogueExamples" => {
                if example_snapshot.is_none() {
                    example_snapshot = Some(state.snapshot());
                }
                segs.push(Seg::Examples);
            }
            "chatHistory" => {
                if !seen_history {
                    history_snapshot = Some(state.snapshot());
                    seen_history = true;
                    segs.push(Seg::History);
                }
            }
            _ => {
                if block.marker {
                    continue;
                }
                let text = subst_s(&block.content, ctx, &mut state);
                if !text.trim().is_empty() {
                    segs.push(Seg::Fixed(role_hmsg(&block.role, text, user, chn)));
                }
            }
        }
    }
    if !seen_history {
        history_snapshot = Some(state.snapshot());
        segs.push(Seg::History);
    }
    let hist_snapshot = history_snapshot.unwrap_or_default();

    // The Author's Note in its prompt positions has no marker in a preset:
    // before = very first segment, in-prompt = right after `main`.
    let note_full = {
        let mut snap = hist_snapshot.clone();
        let note_eval = subst_s(&note_raw, ctx, &mut snap);
        let persona_eval = subst_s(a.persona, ctx, &mut snap);
        note::compose(&note_eval, &persona_eval, a.persona_position)
    };
    if !note_full.trim().is_empty() {
        match a.note.position {
            note::BEFORE_PROMPT => segs.insert(0, Seg::Fixed(sys_hmsg(note_full.clone()))),
            note::IN_PROMPT => {
                let at = main_at.map(|i| i + 1).unwrap_or_else(|| {
                    segs.iter().position(|s| matches!(s, Seg::History)).unwrap_or(segs.len())
                });
                segs.insert(at, Seg::Fixed(sys_hmsg(note_full.clone())));
            }
            _ => {}
        }
    }

    // ---- history (snapshot state: reads allowed, assignments discarded)
    let mut hs = hist_snapshot.clone();
    let mut hist_msgs: Vec<HMsg> = Vec::new();
    let hist_total = a.history.iter().filter(|m| !chat::is_system(m)).count();
    let mut hist_idx = 0usize;
    for m in a.history {
        if chat::is_system(m) {
            continue;
        }
        let is_user = chat::is_user(m);
        let depth_from_end = hist_total.saturating_sub(1 + hist_idx);
        hist_idx += 1;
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
        let evaluated = subst_s(chat::mes(m), ctx, &mut hs);
        let mes = engine.apply_prompt(
            &evaluated,
            if is_user { 1 } else { 2 },
            Some(depth_from_end),
        );
        hist_msgs.push(HMsg {
            name,
            is_user,
            narrator: false,
            role: if is_user { "user" } else { "assistant" },
            mes,
        });
    }
    let hist_was_empty = hist_msgs.is_empty();
    if !preset.send_if_empty.trim().is_empty()
        && a.continue_text.is_none()
        && a.nudge.is_none()
        && a.history
            .iter()
            .rev()
            .find(|m| !chat::is_system(m))
            .map(|m| !chat::is_user(m))
            .unwrap_or(false)
    {
        let text = engine.apply_prompt(
            &subst_s(&preset.send_if_empty, ctx, &mut hs),
            1,
            Some(0),
        );
        if !text.trim().is_empty() {
            hist_msgs.push(HMsg {
                name: Some(user.to_string()),
                is_user: true,
                narrator: false,
                role: "user",
                mes: text,
            });
        }
    }
    if hist_was_empty && !preset.new_chat_prompt.trim().is_empty() {
        // Inserted right before the history segment.
        let text = subst_s(&preset.new_chat_prompt, ctx, &mut state);
        if !text.trim().is_empty() {
            let at = segs
                .iter()
                .position(|s| matches!(s, Seg::History))
                .unwrap_or(segs.len());
            segs.insert(at, Seg::Fixed(sys_hmsg(text)));
        }
    }

    // ---- depth injections from every source, all snapshot-substituted.
    let mut injects: Vec<Inject> = Vec::new();
    depth_blocks.sort_by(|x, y| x.0.cmp(&y.0).then(x.1.cmp(&y.1)));
    injects.extend(depth_blocks.into_iter().map(|(_, _, i)| i));
    {
        let mut snap = hist_snapshot.clone();
        if let Some(dp) = &ch.depth_prompt {
            let text = subst_s(&dp.prompt, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject {
                    depth: dp.depth,
                    role: role_num(&dp.role),
                    text,
                });
            }
        }
        if a.persona_position == 4 && !a.persona.trim().is_empty() {
            let text = subst_s(a.persona, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject {
                    depth: pi.depth_usize(),
                    role: pi.role_u8(),
                    text,
                });
            }
        }
        if a.note.position == note::IN_CHAT && !note_full.trim().is_empty() {
            injects.push(Inject {
                depth: a.note.depth,
                role: a.note.role,
                text: note_full.clone(),
            });
        }
        let mut seen_depth: Vec<(usize, u8, String)> = Vec::new();
        for (d, r, raw) in &lore_depth_raw {
            let text = engine
                .apply_prompt(&subst_s(raw, ctx, &mut snap), 4, None)
                .trim()
                .to_string();
            if text.is_empty() || seen_depth.contains(&(*d, *r, text.clone())) {
                continue;
            }
            seen_depth.push((*d, *r, text.clone()));
            injects.push(Inject {
                depth: *d,
                role: *r,
                text,
            });
        }
        if let Some((depth, role, raw)) = vector_memory_raw(a) {
            let text = subst_s(&raw, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject { depth, role, text });
            }
        }
    }
    inject_into_chat(&mut hist_msgs, &injects, user, chn);

    // ---- continue nudge and the one-reply direction, as final segments.
    let cont_present = a.continue_text.is_some();
    // On a chat request without preset prefill the nudge goes in as the
    // final user message after the partial assistant turn (below),
    // not as a system segment: hosted gateways that drop a trailing
    // assistant prefill keep this shape in context. Text requests keep
    // the segment, where it lands before the continued text in the tail.
    let mut cont_nudge_text = String::new();
    if cont_present && !preset.continue_prefill {
        let nraw = preset
            .continue_nudge_prompt
            .replace("{{lastChatMessage}}", &ctx.last_message);
        let text = subst_s(&nraw, ctx, &mut state);
        if !text.trim().is_empty() {
            if chat {
                cont_nudge_text = text;
            } else {
                segs.push(Seg::Fixed(sys_hmsg(text)));
            }
        }
    }
    if let Some(n) = a.nudge {
        let mut snap = hist_snapshot.clone();
        let n = subst_s(n, ctx, &mut snap).trim().to_string();
        if !n.is_empty() {
            segs.push(Seg::Fixed(sys_hmsg(format!(
                "[Direction for {}'s next reply: {}]",
                chn, n
            ))));
        }
    }
    // `/impersonate`: the final segment is the preset's impersonation
    // prompt — a user message on a chat request, a system segment before
    // the user cue on a text prompt.
    if a.impersonate {
        let raw = if preset.impersonation_prompt.trim().is_empty() {
            crate::preset::DEFAULT_IMPERSONATION_PROMPT
        } else {
            &preset.impersonation_prompt
        };
        let text = subst_s(raw, ctx, &mut state);
        if !text.trim().is_empty() {
            if chat {
                segs.push(Seg::Fixed(role_hmsg("user", text, user, chn)));
            } else {
                segs.push(Seg::Fixed(sys_hmsg(text)));
            }
        }
    }

    // ---- examples, evaluated against their marker's snapshot.
    let pin_examples = pu_view.pin_examples;
    let strip_examples = pu_view.strip_examples;
    let example_sep_legacy = {
        let s = jstr(ctx_v, "example_separator");
        if s.is_empty() {
            String::new()
        } else {
            subst(&s, ctx)
        }
    };
    let (text_examples, chat_example_blocks) = if strip_examples {
        (Vec::new(), Vec::new())
    } else {
        let mut snap = example_snapshot
            .clone()
            .unwrap_or_else(|| hist_snapshot.clone());
        let mes = subst_s(&ch.mes_example, ctx, &mut snap);
        let marker_text = subst_s(&preset.new_example_chat_prompt, ctx, &mut snap);
        let sep = if !marker_text.trim().is_empty() {
            marker_text
        } else {
            example_sep_legacy.clone()
        };
        let parsed = parse_mes_examples(&mes, is_instruct, &sep);
        let text_ex = if is_instruct {
            format_instruct_examples(&ins, &parsed, &sep, user, chn)
        } else {
            parsed.clone()
        };
        let chat_blocks = example_turn_blocks(&parsed, &sep, user, chn);
        (text_ex, chat_blocks)
    };

    // ---- shared budget inputs
    let max_ctx = ji64(a.settings, "max_context", 8192).max(256) as usize;
    let amount = ji64(a.settings, "amount_gen", 350).max(1) as usize;
    let budget_cpt = if a.chars_per_token < 1.0 {
        3.2
    } else {
        a.chars_per_token
    };
    let max_prompt = max_ctx.saturating_sub(amount);
    let cont_text: String = match a.continue_text {
        Some(t) => {
            let mut snap = hist_snapshot.clone();
            let base = subst_s(t, ctx, &mut snap).trim_end().to_string();
            if base.is_empty() {
                base
            } else {
                format!("{base}{}", preset.continue_postfix)
            }
        }
        None => String::new(),
    };
    let prefill_text: String = if cont_present || a.impersonate {
        String::new()
    } else {
        let mut snap = state.clone();
        let t = subst_s(&preset.assistant_prefill, ctx, &mut snap);
        t
    };
    let macro_warn = if state.warnings.is_empty() {
        None
    } else {
        Some(state.warnings.join("; "))
    };

    // Stop strings and the leak guard are shared with the classic path.
    let finish = |prompt: String,
                  messages: Vec<ChatMsg>,
                  split: usize,
                  view: usize,
                  hidden: usize,
                  warn: Option<String>|
     -> TgPrompt {
        let mut stop: Vec<String> = Vec::new();
        if jbool(ctx_v, "names_as_stop_strings", false) {
            stop.push(format!("\n{}:", user));
        }
        if !chat {
            stop.extend(instruct_stop_strings(ins, ctx_v, user, chn));
        }
        stop.extend(custom_stop_strings(pu, ctx));
        if jbool(pu, "single_line", false) {
            stop.insert(0, "\n".to_string());
        }
        let mut uniq: Vec<String> = Vec::new();
        for s in stop {
            if !s.is_empty() && !uniq.contains(&s) {
                uniq.push(s);
            }
        }
        TgPrompt {
            prompt,
            messages,
            stop: uniq,
            guard: if chat {
                guard_markers(&Instruct::default(), user, chn)
            } else {
                guard_markers(ins, user, chn)
            },
            split,
            view,
            hidden,
            warn: warn.or_else(|| macro_warn.clone()),
        }
    };

    if chat {
        // ---- chat-completion assembly: chunks in segment order.
        enum Chunk {
            Fixed(ChatMsg),
            Examples(usize), // index into chat_example_blocks
            History,
        }
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut hist_chat: Vec<ChatMsg> = Vec::new();
        let mut ex_idx = 0usize;
        let squash = preset.squash_system_messages;
        let mut last_fixed_system = false;
        let push_fixed = |chunks: &mut Vec<Chunk>, cm: ChatMsg, last_fixed_system: &mut bool| {
            if squash && cm.role == "system" && *last_fixed_system {
                if let Some(Chunk::Fixed(prev)) = chunks.last_mut() {
                    prev.content.push('\n');
                    prev.content.push_str(&cm.content);
                    return;
                }
            }
            *last_fixed_system = cm.role == "system";
            chunks.push(Chunk::Fixed(cm));
        };
        for seg in &segs {
            match seg {
                Seg::Fixed(h) => {
                    if let Some(cm) = hmsg_to_chat(h, user, chn, preset.names_behavior) {
                        push_fixed(&mut chunks, cm, &mut last_fixed_system);
                    }
                }
                Seg::Examples => {
                    last_fixed_system = false;
                    if ex_idx < chat_example_blocks.len() {
                        // One Examples chunk per block keeps trimming whole.
                        for _ in &chat_example_blocks {
                            chunks.push(Chunk::Examples(ex_idx));
                            ex_idx += 1;
                        }
                    }
                }
                Seg::History => {
                    last_fixed_system = false;
                    chunks.push(Chunk::History);
                }
            }
        }
        for m in &hist_msgs {
            if let Some(cm) = hmsg_to_chat(m, user, chn, preset.names_behavior) {
                hist_chat.push(cm);
            }
        }
        if !prefill_text.trim().is_empty() {
            push_fixed(
                &mut chunks,
                chat_msg("assistant", prefill_text.trim_end()),
                &mut last_fixed_system,
            );
        }
        if !cont_text.trim().is_empty() {
            chunks.push(Chunk::Fixed(chat_msg("assistant", cont_text.trim_end())));
            if chat && cont_present && !preset.continue_prefill {
                // No native prefill: the continue instruction as the
                // final user message (see `build_chat_messages`).
                let nudge = if cont_nudge_text.trim().is_empty() {
                    DEFAULT_CONTINUE_NUDGE
                } else {
                    cont_nudge_text.trim()
                };
                chunks.push(Chunk::Fixed(chat_msg("user", nudge)));
            }
        }

        let chars = |m: &ChatMsg| m.content.chars().count() + m.role.chars().count() + 4;
        // Linear trimming (was O(n^2): the old loop re-summed every
        // chunk and the whole history suffix on each one-message drop).
        // Per-message/per-block char counts are precomputed once and the
        // running total is decremented per drop — integer-identical to
        // re-summing, so the kept history is exactly the same.
        let ex_chars: Vec<usize> = chat_example_blocks
            .iter()
            .map(|b| b.iter().map(chars).sum())
            .collect();
        let hist_chars: Vec<usize> = hist_chat.iter().map(chars).collect();
        let mut total: usize = chunks
            .iter()
            .map(|c| match c {
                Chunk::Fixed(m) => chars(m),
                Chunk::Examples(i) => ex_chars.get(*i).copied().unwrap_or(0),
                Chunk::History => hist_chars.iter().sum(),
            })
            .sum();
        let mut dropped_ex: HashSet<usize> = HashSet::new();
        let mut hist_from = 0usize;
        let mut warn = None;
        loop {
            if (total as f32) <= max_prompt as f32 * budget_cpt {
                break;
            }
            if !pin_examples {
                // Drop the last remaining example block.
                let victim = chunks.iter().rev().find_map(|c| match c {
                    Chunk::Examples(i) if !dropped_ex.contains(i) => Some(*i),
                    _ => None,
                });
                if let Some(i) = victim {
                    total -= ex_chars.get(i).copied().unwrap_or(0);
                    dropped_ex.insert(i);
                    continue;
                }
            }
            if hist_from + 1 < hist_chat.len() {
                total -= hist_chars[hist_from];
                hist_from += 1;
                continue;
            }
            warn = Some(
                "the preset's own blocks fill the context: older chat was cut to fit"
                    .to_string(),
            );
            break;
        }
        let mut messages: Vec<ChatMsg> = Vec::new();
        let mut history_start = usize::MAX;
        for c in &chunks {
            match c {
                Chunk::Fixed(m) => messages.push(m.clone()),
                Chunk::Examples(i) => {
                    if !dropped_ex.contains(i) {
                        if let Some(b) = chat_example_blocks.get(*i) {
                            messages.extend(b.iter().cloned());
                        }
                    }
                }
                Chunk::History => {
                    if history_start == usize::MAX {
                        history_start = messages.len();
                    }
                    messages.extend(hist_chat.iter().skip(hist_from).cloned());
                }
            }
        }
        if history_start == usize::MAX {
            history_start = messages.len();
        }
        if let Some(w) = engine.poll_big_input_warning() {
            warn = Some(match warn {
                Some(prev) => format!("{prev}; {w}"),
                None => w,
            });
        }
        let (prompt, split, view, hidden) = render_chat_messages(&messages, history_start);
        return finish(prompt, messages, split, view, hidden, warn);
    }

    // ---- text-completion assembly.
    #[derive(Clone, Copy, PartialEq)]
    enum PieceKind {
        Fixed,
        Hist,
        Examples,
    }
    let mut flat: Vec<(PieceKind, HMsg)> = Vec::new();
    for seg in &segs {
        match seg {
            Seg::Fixed(h) => flat.push((
                PieceKind::Fixed,
                HMsg {
                    name: h.name.clone(),
                    is_user: h.is_user,
                    narrator: h.narrator,
                    role: h.role,
                    mes: h.mes.clone(),
                },
            )),
            Seg::Examples => flat.push((
                PieceKind::Examples,
                HMsg {
                    name: None,
                    is_user: false,
                    narrator: true,
                    role: "system",
                    mes: String::new(),
                },
            )),
            Seg::History => {
                for h in &hist_msgs {
                    flat.push((
                        PieceKind::Hist,
                        HMsg {
                            name: h.name.clone(),
                            is_user: h.is_user,
                            narrator: h.narrator,
                            role: h.role,
                            mes: h.mes.clone(),
                        },
                    ));
                }
            }
        }
    }
    let last_user_idx = flat.iter().rposition(|(_, m)| m.is_user);
    let mut pieces: Vec<(PieceKind, String)> = Vec::new();
    let mut msg_pos = 0usize;
    for (kind, m) in &flat {
        if *kind == PieceKind::Examples {
            pieces.push((PieceKind::Examples, String::new()));
            continue;
        }
        let name = m.name.clone().unwrap_or_default();
        let text = if is_instruct {
            let mut force = Force::None;
            if msg_pos == 0 {
                force = Force::First;
            }
            if Some(msg_pos) == last_user_idx {
                force = Force::Last;
            }
            format_instruct_chat(ins, user, chn, &name, &m.mes, m.is_user, m.narrator, force)
        } else if !name.is_empty() && !m.narrator {
            format!("{}: {}\n", name, m.mes)
        } else {
            format!("{}\n", m.mes)
        };
        msg_pos += 1;
        pieces.push((*kind, text.replace('\r', "")));
    }
    // The formatting chat-start line rides right before the history.
    let chat_start = {
        let s = jstr(ctx_v, "chat_start");
        if s.is_empty() {
            String::new()
        } else {
            subst(&format!("{}\n", s), ctx)
        }
    };
    if !chat_start.is_empty() {
        let at = pieces
            .iter()
            .position(|(k, _)| *k == PieceKind::Hist)
            .unwrap_or(pieces.len());
        pieces.insert(at, (PieceKind::Fixed, chat_start));
    }
    // Cue for the character (the classic tail logic).
    let mut tail = String::new();
    let last_piece_text = pieces.last().map(|(_, t)| t.clone()).unwrap_or_default();
    if a.impersonate {
        // The cue is the user's turn, not the character's.
        tail.push_str(&user_cue_tail(
            ins,
            user,
            chn,
            is_instruct,
            last_piece_text.ends_with('\n'),
            !pieces.is_empty(),
        ));
    } else if is_instruct {
        tail.push_str(&format_instruct_prompt(ins, user, chn));
    } else if pu_view.always_force_name2 {
        if !last_piece_text.ends_with('\n') && !pieces.is_empty() {
            tail.push('\n');
        }
        tail.push_str(&format!("{}:", chn));
    }
    if let Some((_, last)) = pieces.last_mut() {
        if !is_instruct || ins.wrap {
            chop_one_newline(last);
        }
    }
    // Examples ride as one droppable piece holding every block.
    let ex_total: usize = text_examples.iter().map(|e| e.chars().count()).sum();
    let ex_piece_at = pieces.iter().position(|(k, _)| *k == PieceKind::Examples);
    let clen = |s: &str| s.chars().count();
    let fixed_chars: usize = pieces
        .iter()
        .filter(|(k, _)| *k != PieceKind::Hist)
        .map(|(_, t)| clen(t))
        .sum::<usize>()
        + clen(&tail)
        + clen(&prefill_text)
        + clen(&cont_text)
        + 1;
    let hist_lens: Vec<usize> = pieces
        .iter()
        .filter(|(k, _)| *k == PieceKind::Hist)
        .map(|(_, t)| clen(t))
        .collect();
    let mut ex_kept = text_examples.len();
    let mut ex_kept_chars = ex_total;
    let mut hist_from = 0usize;
    let mut hist_kept_chars: usize = hist_lens.iter().sum();
    let mut warn = None;
    loop {
        let total = fixed_chars + ex_kept_chars + hist_kept_chars;
        let tokens = ((total as f32) / budget_cpt).ceil() as usize;
        if tokens <= max_prompt {
            break;
        }
        if !pin_examples && ex_kept > 0 {
            ex_kept -= 1;
            ex_kept_chars -= text_examples[ex_kept].chars().count();
            continue;
        }
        if hist_from + 1 < hist_lens.len() {
            hist_kept_chars -= hist_lens[hist_from];
            hist_from += 1;
            continue;
        }
        warn = Some(
            "the preset's own blocks fill the context: older chat was cut to fit".to_string(),
        );
        break;
    }
    let _ = ex_piece_at;
    let mut prompt = String::new();
    let mut split = prompt.len();
    let mut view = prompt.len();
    let mut hidden = 0usize;
    let mut split_set = false;
    let kept_hist = hist_lens.len().saturating_sub(hist_from);
    let view_hist_idx = kept_hist.saturating_sub(POST_MESSAGES);
    let mut hist_seen = 0usize;
    for (kind, text) in &pieces {
        match kind {
            PieceKind::Fixed => prompt.push_str(text),
            PieceKind::Examples => {
                for e in text_examples.iter().take(ex_kept) {
                    prompt.push_str(e);
                }
            }
            PieceKind::Hist => {
                if hist_seen < hist_from {
                    hist_seen += 1;
                    continue;
                }
                let kept_idx = hist_seen - hist_from;
                if !split_set {
                    split = prompt.len();
                    split_set = true;
                }
                if kept_idx == view_hist_idx {
                    view = prompt.len();
                    hidden = kept_idx;
                }
                prompt.push_str(text);
                hist_seen += 1;
            }
        }
    }
    if !split_set {
        split = prompt.len();
        view = split;
    }
    prompt.push_str(&tail);
    if !prefill_text.is_empty() {
        if !prompt.ends_with(char::is_whitespace) {
            prompt.push(' ');
        }
        prompt.push_str(prefill_text.trim_end());
    }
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
    let raw_prompt = prompt.clone();
    let prompt = tidy(&raw_prompt);
    // Offsets were measured pre-tidy; recompute them on the tidy text by
    // re-running the same seam trick as the classic path when collapsing
    // changed anything, else they already line up.
    let (split, view) = if collapse {
        let seam = |off: usize| -> usize {
            let pre = tidy(&raw_prompt[..off.min(raw_prompt.len())]);
            prompt
                .char_indices()
                .zip(pre.chars())
                .find(|((_, a), b)| a != b)
                .map(|((i, _), _)| i)
                .unwrap_or_else(|| pre.len().min(prompt.len()))
        };
        (seam(split), seam(view).max(split))
    } else {
        (split, view.max(split))
    };
    finish(prompt, Vec::new(), split, view, hidden, warn)
}

pub fn build_prompt(a: &TgArgs) -> TgPrompt {
    let pu = sub(a.settings, "power_user");
    let pu_view = crate::settings::power_user(a.settings);
    let pi = &pu_view.persona;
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

    // ---- an RP preset owns the prompt's shape from here on.
    if let Some(preset) = a.preset {
        return build_preset_prompt(a, preset, &ins, &ch, &ctx, chat, is_instruct);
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
    // messages. Substitution and dedup happen here (post-substitution, as
    // always); an RP preset substitutes at its markers instead (see
    // `build_preset_prompt`).
    let (wi_before_raw, wi_after_raw, lore_depth_raw) = lore_raw_entries(a, &ch);
    let mut wi_before: Vec<String> = Vec::new();
    let mut wi_after: Vec<String> = Vec::new();
    let mut lore_injects: Vec<Inject> = Vec::new();
    {
        let mut seen: Vec<(u8, usize, u8, String)> = Vec::new();
        let mut take = |place: u8,
                        depth: usize,
                        role: u8,
                        raw: &str,
                        sink_before: &mut Vec<String>,
                        sink_after: &mut Vec<String>,
                        sink_depth: &mut Vec<Inject>| {
            let text = subst(raw, &ctx).trim().to_string();
            if text.is_empty() {
                return;
            }
            // The same text twice in the same place (a card's book and a
            // file of the same book imported by hand, say) is sent once.
            if seen.iter().any(|(p, d, r, t)| *p == place && *d == depth && *r == role && *t == text) {
                return;
            }
            seen.push((place, depth, role, text.clone()));
            match place {
                0 => sink_before.push(text),
                1 => sink_after.push(text),
                _ => sink_depth.push(Inject { depth, role, text }),
            }
        };
        for raw in &wi_before_raw {
            take(0, 0, 0, raw, &mut wi_before, &mut wi_after, &mut lore_injects);
        }
        for raw in &wi_after_raw {
            take(1, 0, 0, raw, &mut wi_before, &mut wi_after, &mut lore_injects);
        }
        for (d, r, raw) in &lore_depth_raw {
            take(2, *d, *r, raw, &mut wi_before, &mut wi_after, &mut lore_injects);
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
            depth: pi.depth_usize(),
            role: pi.role_u8(),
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
    if let Some((depth, role, raw)) = vector_memory_raw(a) {
        let text = subst(&raw, &ctx);
        if !text.trim().is_empty() {
            injects.push(Inject { depth, role, text });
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
    if a.impersonate {
        // No preset is active on this path (the preset branch returned
        // above), so the built-in default prompt is the impersonation
        // instruction: a narrator segment on a text prompt (the user cue
        // follows in the tail), the final user message on a chat request.
        let text = subst(crate::preset::DEFAULT_IMPERSONATION_PROMPT, &ctx);
        if !text.trim().is_empty() {
            if chat {
                msgs.push(HMsg {
                    name: Some(user.to_string()),
                    is_user: true,
                    narrator: false,
                    role: "user",
                    mes: text,
                });
            } else {
                msgs.push(HMsg {
                    name: None,
                    is_user: false,
                    narrator: true,
                    role: "system",
                    mes: text,
                });
            }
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
    if a.impersonate {
        tail.push_str(&user_cue_tail(
            &ins,
            user,
            chn,
            is_instruct,
            formatted.last().map(|l| l.ends_with('\n')).unwrap_or(true),
            !formatted.is_empty(),
        ));
    } else if is_instruct {
        tail.push_str(&format_instruct_prompt(&ins, user, chn));
    } else if pu_view.always_force_name2 {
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
        warn: None,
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

/// Example dialogue blocks as chat turns: a `Name: text` block becomes one
/// turn per speaker; lines before the first named turn are narration and
/// become the block's system message. Blocks stay non-empty here; callers
/// budget by dropping whole blocks.
fn example_turn_blocks(
    examples: &[String],
    example_sep: &str,
    user: &str,
    ch: &str,
) -> Vec<Vec<ChatMsg>> {
    let mut ex_blocks: Vec<Vec<ChatMsg>> = Vec::new();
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
    ex_blocks
}

/// One history-shaped message as a chat message, or `None` when it is blank.
/// `names_behavior` is the preset's: 0 = no names (the classic builder's
/// behaviour, including keeping a third speaker's name in front of their
/// words so the role alone does not misattribute them), 1 = the `name`
/// field for the user/character, 2 = a `Name:` prefix on every turn.
fn hmsg_to_chat(m: &HMsg, user: &str, ch: &str, names_behavior: i64) -> Option<ChatMsg> {
    let content = m.mes.trim_end();
    if content.trim().is_empty() {
        return None;
    }
    let name = m.name.as_deref().unwrap_or("");
    let third_party = m.role != "system" && !name.is_empty() && name != user && name != ch;
    if m.role != "system" && !name.is_empty() && names_behavior == 2 {
        return Some(chat_msg(m.role, &format!("{}: {}", name, content)));
    }
    if m.role != "system"
        && !name.is_empty()
        && names_behavior == 1
        && (name == user || name == ch)
    {
        return Some(ChatMsg {
            role: m.role.to_string(),
            content: content.to_string(),
            name: Some(name.to_string()),
        });
    }
    // A speaker who is neither the user nor the character (a narrator in
    // an imported chat, a renamed card) would be misattributed to one of
    // them by the role alone: keep their name in front of their words.
    // (The `name` field is not used instead: the OpenAI API only allows
    // [A-Za-z0-9_-] there, and names with spaces would be refused.)
    let content = if third_party {
        format!("{}: {}", name, content)
    } else {
        content.to_string()
    };
    Some(chat_msg(m.role, &content))
}

/// The built-in continue instruction for chat-completion requests: the
/// final user message after the partial assistant turn (see
/// `build_chat_messages`).
const DEFAULT_CONTINUE_NUDGE: &str = "[Continue your last message seamlessly from exactly where it stopped \u{2014} same sentence, same speaker, same point of view, without repeating its original content. Do not start a new sentence unless the last one was already complete. Output only the continuation.]";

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
        ex_blocks = example_turn_blocks(examples, example_sep, user, ch);
    }

    let mut hist: Vec<ChatMsg> = Vec::new();
    for m in msgs {
        if let Some(cm) = hmsg_to_chat(m, user, ch, 0) {
            hist.push(cm);
        }
    }
    let cont = continue_text.trim_end();
    if !cont.is_empty() {
        // The reply being continued is an assistant turn, and the final
        // user message asks for its continuation, output only. A trailing
        // assistant turn alone (native prefill) is dropped or ignored by
        // many hosted chat gateways — refuseless/GLM among them, verified
        // live: the model restarted the reply from scratch — while this
        // shape is kept in context everywhere and still continues it.
        hist.push(chat_msg("assistant", cont));
        hist.push(chat_msg("user", DEFAULT_CONTINUE_NUDGE));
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
        warn: None,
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
            chat::user_message("Bob", "Hi").into(),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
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
            preset: None,
            impersonate: false,
            regex_engine: None,
        })
        .prompt
    }

    fn alternating(n: usize) -> Vec<Value> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    chat::user_message("Bob", &format!("m{}", i)).into()
                } else {
                    chat::assistant_message("Sofia", &format!("m{}", i), "m", "t", "t").into()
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
            preset: None,
            impersonate: false,
            regex_engine: None,
        });
        (
            tp.prompt[..tp.split].to_string(),
            tp.prompt[tp.view..].to_string(),
            tp.hidden,
        )
    }

    #[test]
    fn thinking_display_setting_does_not_change_the_prompt() {
        // /formatting's Thinking blocks is display-only: hidden vs
        // expanded must produce byte-identical prompts (and messages)
        // — the setting never reaches the request.
        let base = settings("S {{description}}");
        let ch = card();
        let history = alternating(4);
        let mut hidden = base.clone();
        hidden["power_user"]["thinking_display"] = json!("hidden");
        let mut expanded = base.clone();
        expanded["power_user"]["thinking_display"] = json!("expanded");
        let build = |st: &Value| {
            build_prompt_owned(&PromptInputs {
                settings: st.clone(),
                ch: ch.clone(),
                user_name: "Bob".to_string(),
                persona: "a tester".to_string(),
                persona_position: 0,
                note: Note::default(),
                history: history.clone(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: Some("be brief".to_string()),
                avatar: "Sofia.png".to_string(),
                preset: None,
                impersonate: false,
                regex_engine: None,
            })
        };
        let a = build(&hidden);
        let b = build(&expanded);
        assert_eq!(a.prompt, b.prompt, "thinking_display must not change the prompt");
        assert_eq!(a.messages.len(), b.messages.len());
        for (x, y) in a.messages.iter().zip(b.messages.iter()) {
            assert_eq!((&x.role, &x.content, &x.name), (&y.role, &y.content, &y.name));
        }
    }

    #[test]
    fn owned_inputs_build_identically_to_borrowed() {
        // the lane-built owned path must be byte-identical
        // to the borrowed path that ran on the UI task.
        let settings = settings("S {{description}}");
        let ch = card();
        let history = alternating(4);
        let standalone = crate::lorestore::active_books("Sofia.png");
        let card_copied = crate::lorestore::replaces_card_book("Sofia.png");
        let borrowed = build_prompt(&TgArgs {
            settings: &settings,
            ch: &ch,
            user_name: "Bob",
            persona: "a tester",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("be brief"),
            standalone: standalone.clone(),
            card_copied,
            preset: None,
            impersonate: false,
            regex_engine: None,
        });
        let owned = build_prompt_owned(&PromptInputs {
            settings: settings.clone(),
            ch: ch.clone(),
            user_name: "Bob".to_string(),
            persona: "a tester".to_string(),
            persona_position: 0,
            note: Note::default(),
            history: history.clone(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("be brief".to_string()),
            avatar: "Sofia.png".to_string(),
            preset: None,
            impersonate: false,
            regex_engine: None,
        });
        assert_eq!(borrowed.prompt, owned.prompt);
        assert_eq!(borrowed.stop, owned.stop);
        assert_eq!(borrowed.messages.len(), owned.messages.len());
        for (a, b) in borrowed.messages.iter().zip(owned.messages.iter()) {
            assert_eq!((&a.role, &a.content, &a.name), (&b.role, &b.content, &b.name));
        }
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
            preset: None,
            impersonate: false,
            regex_engine: None,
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
        let h: Vec<Value> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
        let h: Vec<Value> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
        let h: Vec<Value> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
                preset: None,
            impersonate: false,
            regex_engine: None,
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
        let h: Vec<Value> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
                preset: None,
            impersonate: false,
            regex_engine: None,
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
            preset: None,
            impersonate: false,
            regex_engine: None,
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
        let h: Vec<Value> = vec![
            chat::user_message("Bob", "Tell me about the dragon").into(),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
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
    fn a_continued_reply_is_assistant_turn_then_continue_instruction() {
        let h: Vec<Value> = vec![chat::user_message("Bob", "Hi").into()];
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
            preset: None,
            impersonate: false,
            regex_engine: None,
        });
        // Hosted chat gateways drop a trailing assistant prefill, so the
        // continuation is asked for in a final user message instead.
        let n = p.messages.len();
        assert_eq!(p.messages[n - 2].role, "assistant");
        assert_eq!(p.messages[n - 2].content, "Hello there.");
        assert_eq!(p.messages[n - 1].role, "user");
        assert!(
            p.messages[n - 1].content.contains("without repeating"),
            "{}",
            p.messages[n - 1].content
        );
    }

    #[test]
    fn a_nudge_is_the_last_system_message() {
        let h: Vec<Value> = vec![chat::user_message("Bob", "Hi").into()];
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
            preset: None,
            impersonate: false,
            regex_engine: None,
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
        let h: Vec<Value> = vec![
            chat::assistant_message("The Narrator", "Once upon a time.", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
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
    fn long_history_trimming_keeps_the_newest_suffix() {
        // Regression for the O(n^2) trimming loop: with a small context
        // and a long history the build must still finish promptly and
        // keep exactly the newest suffix that fits.
        let mut s = settings("{{description}}");
        s["max_context"] = json!(300);
        let preset = preset_of(mini_voyage());
        let ch = card();
        let mut h: Vec<Value> = Vec::new();
        for i in 0..1500 {
            if i % 2 == 0 {
                h.push(chat::user_message("Bob", &format!("message-{i}")).into());
            } else {
                h.push(chat::assistant_message("Sofia", &format!("message-{i}"), "m", "t", "t").into());
            }
        }
        let t0 = std::time::Instant::now();
        let p = preset_build(&s, &ch, &h, &preset, None);
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "trimming a 1500-message history took {:?}",
            t0.elapsed()
        );
        assert!(p.prompt.contains("message-1499"), "newest message kept");
        assert!(!p.prompt.contains("message-0\n"), "oldest message trimmed");
        assert!(p.hidden > 0, "some history was trimmed (hidden={})", p.hidden);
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

    // ---- RP presets

    fn preset_of(v: Value) -> crate::preset::Preset {
        crate::preset::Preset::from_value(&v, "T")
    }

    fn preset_build(
        settings: &Value,
        ch: &Character,
        h: &[Value],
        preset: &crate::preset::Preset,
        continue_text: Option<&str>,
    ) -> TgPrompt {
        build_prompt(&TgArgs {
            settings,
            ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: h,
            chars_per_token: 3.2,
            continue_text,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(preset),
            impersonate: false,
            regex_engine: None,
        })
    }

    fn mini_voyage() -> Value {
        json!({
            "scenario_format": "<scenario>\n{{scenario}}\n</scenario>",
            "wi_format": "<lorebook>\n{0}\n</lorebook>",
            "prompts": [
                {"identifier":"vars","name":"Variables","role":"system","content":"{{ .setting_scene = 0 }}{{ .setting_adult = 0 }}","marker":false},
                {"identifier":"opt-scene","name":"Option scene","role":"system","content":"{{ .setting_scene = 1 }}","marker":false},
                {"identifier":"rule-scene","name":"Scene rule","role":"system","content":"{{ if .setting_scene }}RULE_SCENE{{ /if }}","marker":false},
                {"identifier":"rule-adult","name":"Adult rule","role":"system","content":"{{ if .setting_adult }}RULE_ADULT{{ /if }}","marker":false},
                {"identifier":"main","name":"Main Prompt","role":"system","content":"","system_prompt":true,"marker":true},
                {"identifier":"charDescription","name":"Char Description","marker":true},
                {"identifier":"scenario","name":"Scenario","marker":true},
                {"identifier":"worldInfoBefore","name":"World Info (before)","marker":true},
                {"identifier":"chatHistory","name":"Chat History","marker":true},
                {"identifier":"jailbreak","name":"Post-History Instructions","role":"system","content":"POST_RULE","system_prompt":true,"marker":true},
                {"identifier":"recall","name":"Rules recall","role":"system","content":"RECALL_RULE","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"vars","enabled":true},
                {"identifier":"opt-scene","enabled":true},
                {"identifier":"rule-scene","enabled":true},
                {"identifier":"rule-adult","enabled":true},
                {"identifier":"main","enabled":true},
                {"identifier":"worldInfoBefore","enabled":true},
                {"identifier":"charDescription","enabled":true},
                {"identifier":"scenario","enabled":true},
                {"identifier":"chatHistory","enabled":true},
                {"identifier":"jailbreak","enabled":true},
                {"identifier":"recall","enabled":true}
            ]}]
        })
    }

    #[test]
    fn preset_text_path_order_macros_and_fallbacks() {
        let mut s = settings("{{description}}");
        s["power_user"]["sysprompt"] =
            json!({"enabled": true, "content": "SYS_MAIN", "post_history": "SYS_POST"});
        let mut ch = card();
        ch.scenario = "A castle.".into();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE_TEXT", "position": "before_char"}]}
        }));
        let preset = preset_of(mini_voyage());
        let p = preset_build(&s, &ch, &history(), &preset, None);
        let t = &p.prompt;
        let at = |needle: &str| t.find(needle).unwrap_or_else(|| panic!("missing {needle} in {t}"));
        // Conditional taken/dropped, no macro residue anywhere.
        assert!(!t.contains("RULE_ADULT"), "{t}");
        assert!(!t.contains("{{"), "{t}");
        // Order: scene rule, main fallback, lore wrapped, description,
        // scenario wrapped, history, jailbreak, recall last before the cue.
        assert!(at("RULE_SCENE") < at("SYS_MAIN"), "{t}");
        assert!(at("SYS_MAIN") < at("<lorebook>\nLORE_TEXT\n</lorebook>"), "{t}");
        assert!(at("LORE_TEXT") < at("A baker."), "{t}");
        assert!(at("A baker.") < at("<scenario>\nA castle.\n</scenario>"), "{t}");
        assert!(at("A castle.") < at("Bob: Hi"), "{t}");
        assert!(at("Bob: Go on") < at("POST_RULE"), "{t}");
        assert!(at("POST_RULE") < at("RECALL_RULE"), "{t}");
        assert!(t.trim_end().ends_with("RECALL_RULE\nSofia:") || t.trim_end().ends_with("RECALL_RULESofia:"), "{t}");
        assert!(p.warn.is_none(), "{:?}", p.warn);
    }

    #[test]
    fn preset_chat_path_roles_and_names_modes() {
        let s = chat_settings("{{description}}");
        let preset = preset_of(mini_voyage());
        let p = preset_build(&s, &card(), &history(), &preset, None);
        let r = roles(&p);
        // Separate system messages (no squash), then the history turns.
        assert_eq!(r[0], ("system", "RULE_SCENE"));
        assert!(r.iter().any(|(role, c)| *role == "user" && *c == "Hi"));
        assert!(r.iter().any(|(role, c)| *role == "assistant" && *c == "Hello"));
        let last = r.last().unwrap();
        assert_eq!(*last, ("system", "RECALL_RULE"));

        // names_behavior 2 prefixes every turn; 1 sets the name field.
        let mut nb2 = mini_voyage();
        nb2["names_behavior"] = json!(2);
        let p2 = preset_build(&s, &card(), &history(), &preset_of(nb2), None);
        assert!(roles(&p2).iter().any(|(_, c)| *c == "Bob: Hi"), "{:?}", roles(&p2));
        let mut nb1 = mini_voyage();
        nb1["names_behavior"] = json!(1);
        let p1 = preset_build(&s, &card(), &history(), &preset_of(nb1), None);
        let named = p1.messages.iter().find(|m| m.content == "Hi").unwrap();
        assert_eq!(named.name.as_deref(), Some("Bob"));
    }

    #[test]
    fn preset_squash_merges_consecutive_system_blocks() {
        let s = chat_settings("{{description}}");
        let mut v = mini_voyage();
        v["squash_system_messages"] = json!(true);
        let p = preset_build(&s, &card(), &history(), &preset_of(v), None);
        let systems: Vec<&str> = roles(&p)
            .iter()
            .filter(|(r, _)| *r == "system")
            .map(|(_, c)| *c)
            .collect();
        // Consecutive system blocks merge; the history between the pre- and
        // post-history blocks keeps them as two messages.
        assert_eq!(systems.len(), 2, "{systems:?}");
        assert!(systems[0].contains("RULE_SCENE") && systems[0].contains("A baker."), "{systems:?}");
        assert!(systems[1].contains("POST_RULE") && systems[1].contains("RECALL_RULE"), "{systems:?}");
    }

    #[test]
    fn preset_depth_block_and_trigger_skip() {
        let s = settings("{{description}}");
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"deep","name":"Deep","role":"system",
            "content":"DEPTH_ONE","marker":false,
            "injection_position":1,"injection_depth":1,"injection_order":100,"injection_trigger":[]
        }));
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"trig","name":"Triggered","role":"system",
            "content":"TRIGGERED_TEXT","marker":false,
            "injection_position":0,"injection_trigger":["first"]
        }));
        v["prompt_order"][0]["order"].as_array_mut().unwrap().push(json!({"identifier":"deep","enabled":true}));
        v["prompt_order"][0]["order"].as_array_mut().unwrap().push(json!({"identifier":"trig","enabled":true}));
        let p = preset_build(&s, &card(), &history(), &preset_of(v), None);
        assert!(p.prompt.contains("Hello\nDEPTH_ONE\nBob: Go on"), "{}", p.prompt);
        assert!(!p.prompt.contains("TRIGGERED_TEXT"), "{}", p.prompt);
    }

    #[test]
    fn preset_budget_keeps_static_blocks_and_warns() {
        let mut s = settings("{{description}}");
        s["max_context"] = json!(300);
        s["amount_gen"] = json!(250);
        let mut v = mini_voyage();
        // A long static rule that alone busts the tiny budget.
        v["prompts"][2]["content"] = json!(format!("{{{{ if .setting_scene }}}}RULE_SCENE {}", "x".repeat(200)));
        let preset = preset_of(v);
        let p = preset_build(&s, &card(), &alternating(10), &preset, None);
        assert!(p.prompt.contains("RULE_SCENE"), "{}", p.prompt);
        assert!(p.prompt.contains("m9"), "{}", p.prompt);
        assert!(p.warn.is_some(), "expected a budget warning");
    }

    #[test]
    fn preset_continue_nudge_prefill_modes() {
        let mut v = mini_voyage();
        v["continue_nudge_prompt"] = json!("[Continue it.]");
        let s = settings("{{description}}");
        let h: Vec<Value> = vec![chat::user_message("Bob", "Hi").into()];
        let p = preset_build(&s, &card(), &h, &preset_of(v.clone()), Some("Hello there."));
        assert!(p.prompt.contains("[Continue it.]"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Hello there."), "{}", p.prompt);
        // Prefill on: no nudge text.
        v["continue_prefill"] = json!(true);
        let p2 = preset_build(&s, &card(), &h, &preset_of(v), Some("Hello there."));
        assert!(!p2.prompt.contains("[Continue it.]"), "{}", p2.prompt);
        // Chat path without prefill: the partial is an assistant turn and
        // the preset's nudge is the final user message asking for its
        // continuation (hosted gateways drop a trailing assistant prefill).
        let cs = chat_settings("{{description}}");
        let mut v2 = mini_voyage();
        v2["continue_nudge_prompt"] = json!("[Continue it.]");
        let pc = preset_build(&cs, &card(), &h, &preset_of(v2), Some("Hello there."));
        let r = roles(&pc);
        assert_eq!(r[r.len() - 2], ("assistant", "Hello there."));
        assert_eq!(r[r.len() - 1], ("user", "[Continue it.]"));
        // Chat path with prefill on: native trailing assistant turn, no nudge.
        let mut v3 = mini_voyage();
        v3["continue_nudge_prompt"] = json!("[Continue it.]");
        v3["continue_prefill"] = json!(true);
        let pc = preset_build(&cs, &card(), &h, &preset_of(v3), Some("Hello there."));
        let r = roles(&pc);
        assert_eq!(r[r.len() - 1], ("assistant", "Hello there."));
        assert!(!r.iter().any(|(_, c)| *c == "[Continue it.]"));
    }

    #[test]
    fn preset_new_chat_and_send_if_empty() {
        let s = settings("{{description}}");
        let mut v = mini_voyage();
        v["new_chat_prompt"] = json!("[Start a new Chat]");
        v["send_if_empty"] = json!("IF_EMPTY_TEXT");
        let preset = preset_of(v);
        // Empty history → the new-chat marker is sent.
        let p = preset_build(&s, &card(), &[], &preset, None);
        assert!(p.prompt.contains("[Start a new Chat]"), "{}", p.prompt);
        // History ending with the character (a greeting) → send_if_empty.
        let h: Vec<Value> = vec![chat::assistant_message("Sofia", "Hello!", "m", "t", "t").into()];
        let p2 = preset_build(&s, &card(), &h, &preset, None);
        assert!(p2.prompt.contains("IF_EMPTY_TEXT"), "{}", p2.prompt);
        // History ending with the user → not sent.
        let p3 = preset_build(&s, &card(), &history(), &preset, None);
        assert!(!p3.prompt.contains("IF_EMPTY_TEXT"), "{}", p3.prompt);
    }

    #[test]
    fn preset_impersonate_ends_with_user_cue() {
        let mut v = mini_voyage();
        v["impersonation_prompt"] = json!("[Write as {{user}}.]");
        let preset = preset_of(v);
        let build = |settings: &Value| {
            build_prompt(&TgArgs {
                settings,
                ch: &card(),
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: &history(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone: Vec::new(),
                card_copied: false,
                preset: Some(&preset),
                impersonate: true,
                regex_engine: None,
            })
        };
        // Plain text path: impersonation segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(p.prompt.contains("[Write as Bob.]"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        assert!(!p.prompt.trim_end().ends_with("Sofia:"), "{}", p.prompt);
        // Chat path: final message is the user-role impersonation prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap(), &("user", "[Write as Bob.]"));
        assert!(!r.iter().any(|(_, c)| c.ends_with("Sofia:")));
    }

    #[test]
    fn preset_assistant_prefill_chat_and_text() {
        let mut v = mini_voyage();
        v["assistant_prefill"] = json!("PREFILLED_START");
        let preset = preset_of(v);
        // Chat: trailing assistant message with the prefill.
        let pc = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert_eq!(roles(&pc).last().unwrap(), &("assistant", "PREFILLED_START"));
        // Text: appended right after the cue.
        let p = preset_build(&settings("{{description}}"), &card(), &history(), &preset, None);
        assert!(p.prompt.trim_end().ends_with("PREFILLED_START"), "{}", p.prompt);
        // Continuing: no prefill (the continued text is the prefill).
        let pc2 = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            Some("Hello there."),
        );
        assert!(!roles(&pc2).iter().any(|(_, c)| *c == "PREFILLED_START"));
    }

    #[test]
    fn impersonate_without_preset_uses_the_default_prompt() {
        let build = |settings: &Value| {
            build_prompt(&TgArgs {
                settings,
                ch: &card(),
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: &history(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone: Vec::new(),
                card_copied: false,
                preset: None,
                impersonate: true,
                regex_engine: None,
            })
        };
        // Text path: default prompt segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(
            p.prompt.contains("point of view of Bob"),
            "{}",
            p.prompt
        );
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        // Chat path: final user message is the default prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap().0, "user");
        assert!(r.last().unwrap().1.contains("point of view of Bob"));
    }

    #[test]
    fn preset_impersonate_with_empty_prompt_uses_the_default() {
        // mini_voyage carries no impersonation_prompt: the default applies.
        let preset = preset_of(mini_voyage());
        let p = build_prompt(&TgArgs {
            settings: &settings("{{description}}"),
            ch: &card(),
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset),
            impersonate: true,
            regex_engine: None,
        });
        assert!(p.prompt.contains("point of view of Bob"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
    }

    #[test]
    fn preset_reasoning_never_enters_the_prompt_history() {
        // A stored reply's reasoning is display-only: build_prompt reads
        // `mes`, never `extra.reasoning`.
        let mut s = settings("{{description}}");
        let preset = preset_of(mini_voyage());
        let mut greeted = chat::assistant_message("Sofia", "Hello!", "m", "t", "t");
        chat::set_reasoning(&mut greeted, Some("SECRET_THOUGHT"));
        let h: Vec<Value> = vec![
            greeted.into(),
            chat::user_message("Bob", "Hi").into(),
        ];
        for st in [&s, &chat_settings("{{description}}")] {
            let p = preset_build(st, &card(), &h, &preset, None);
            assert!(!p.prompt.contains("SECRET_THOUGHT"), "{}", p.prompt);
            assert!(!p.messages.iter().any(|m| m.content.contains("SECRET_THOUGHT")));
        }
        let _ = &mut s;
    }

    #[test]
    fn preset_prompt_regex_transforms_history_not_display_scripts() {
        let mut v = mini_voyage();
        v["extensions"] = json!({"regex_scripts": [
            {"id":"p1","scriptName":"prompt","findRegex":"/Hi/g","replaceString":"Hey","placement":[1],"disabled":false,"markdownOnly":false,"promptOnly":true},
            {"id":"d1","scriptName":"display","findRegex":"/Hello/g","replaceString":"Howdy","placement":[2],"disabled":false,"markdownOnly":true,"promptOnly":false}
        ]});
        let preset = preset_of(v);
        let p = preset_build(&settings("{{description}}"), &card(), &history(), &preset, None);
        // Prompt-side script ran on the user's message…
        assert!(p.prompt.contains("Bob: Hey"), "{}", p.prompt);
        // …the display script did not touch the prompt text.
        assert!(p.prompt.contains("Sofia: Hello"), "{}", p.prompt);
        assert!(!p.prompt.contains("Howdy"), "{}", p.prompt);
    }

    #[test]
    fn preset_empty_main_falls_back_to_card_system_prompt() {
        // D1: the card fills an empty main (Voyage's own expectation). The
        // app always writes an enabled sysprompt (possibly empty) into the
        // settings, so mirror that here.
        let mut s = settings("{{description}}");
        s["power_user"]["sysprompt"] = json!({"enabled": true, "content": "", "post_history": ""});
        let mut ch = card();
        ch.system_prompt = "CARD_MAIN_RULE".into();
        let p = preset_build(&s, &ch, &history(), &preset_of(mini_voyage()), None);
        assert!(p.prompt.contains("CARD_MAIN_RULE"), "{}", p.prompt);
    }
}
