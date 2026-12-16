use crate::prompt::Ctx;
use std::collections::HashMap;
#[allow(unused_imports)]
use super::instruct::*;
#[allow(unused_imports)]
use super::classic::*;
#[allow(unused_imports)]
use super::preset::*;
#[allow(unused_imports)]
use super::chat_format::*;
#[allow(unused_imports)]
use super::summary::*;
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

pub(super) fn names_ctx(user: &str, char_name: &str) -> Ctx {
    Ctx {
        user: user.to_string(),
        char_name: char_name.to_string(),
        ..Ctx::default()
    }
}

pub(super) fn chop_one_newline(s: &mut String) {
    if s.ends_with('\n') {
        s.pop();
    }
}

// ------------------------------------------------ story string (handlebars)

pub(super) enum Node {
    Text(String),
    Var(String),
    If {
        name: String,
        negate: bool,
        then: Vec<Node>,
        other: Vec<Node>,
    },
}

pub(super) fn tokenize(tpl: &str) -> Vec<(bool, String)> {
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

pub(super) fn parse_block(toks: &[(bool, String)], pos: &mut usize) -> Vec<Node> {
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

pub(super) fn parse_template(tpl: &str) -> Vec<Node> {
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

pub(super) fn render_nodes(nodes: &[Node], vars: &HashMap<&str, String>, out: &mut String) {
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

