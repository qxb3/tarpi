use super::template::*;
use crate::prompt::subst;
use crate::settings::{ContextTemplate, InstructTemplate};
#[cfg(test)]
use serde_json::Value;
// ------------------------------------------------------------ instruct mode

#[derive(Default)]
pub(super) struct Instruct {
    pub(super) enabled: bool,
    pub(super) input_sequence: String,
    pub(super) output_sequence: String,
    pub(super) first_output_sequence: String,
    pub(super) last_output_sequence: String,
    pub(super) system_sequence: String,
    pub(super) last_system_sequence: String,
    pub(super) first_input_sequence: String,
    pub(super) last_input_sequence: String,
    pub(super) input_suffix: String,
    pub(super) output_suffix: String,
    pub(super) system_suffix: String,
    pub(super) stop_sequence: String,
    pub(super) wrap: bool,
    pub(super) macro_on: bool,
    pub(super) names_behavior: String,
    pub(super) system_same_as_user: bool,
    pub(super) skip_examples: bool,
    pub(super) sequences_as_stop_strings: bool,
    pub(super) story_string_prefix: String,
    pub(super) story_string_suffix: String,
}

impl Instruct {
    pub(super) fn from_template(t: &InstructTemplate) -> Instruct {
        Instruct {
            enabled: t.enabled,
            input_sequence: t.input_sequence.clone(),
            output_sequence: t.output_sequence.clone(),
            first_output_sequence: t.first_output_sequence.clone(),
            last_output_sequence: t.last_output_sequence.clone(),
            system_sequence: t.system_sequence.clone(),
            last_system_sequence: t.last_system_sequence.clone(),
            first_input_sequence: t.first_input_sequence.clone(),
            last_input_sequence: t.last_input_sequence.clone(),
            input_suffix: t.input_suffix.clone(),
            output_suffix: t.output_suffix.clone(),
            system_suffix: t.system_suffix.clone(),
            stop_sequence: t.stop_sequence.clone(),
            wrap: t.wrap,
            macro_on: t.macro_on,
            names_behavior: t.names_behavior.clone(),
            system_same_as_user: t.system_same_as_user,
            skip_examples: t.skip_examples,
            sequences_as_stop_strings: t.sequences_as_stop_strings,
            story_string_prefix: t.story_string_prefix.clone(),
            story_string_suffix: t.story_string_suffix.clone(),
        }
    }

    #[cfg(test)]
    pub(super) fn from_value(v: &Value) -> Instruct {
        Instruct::from_template(&InstructTemplate::from_value(v))
    }

    pub(super) fn sep(&self) -> &'static str {
        if self.wrap {
            "\n"
        } else {
            ""
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Force {
    None,
    First,
    Last,
}

/// `{{macros}}` + `{{name}}` expansion used for instruct sequences.
pub(super) fn expand_seq(ins: &Instruct, text: &str, user: &str, ch: &str, name: &str) -> String {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn format_instruct_chat(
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
pub(super) fn format_instruct_prompt(ins: &Instruct, user: &str, ch: &str) -> String {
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
pub(super) fn user_cue_tail(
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
            t.push_str(ins.sep());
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
pub(super) fn instruct_stop_strings(
    ins: &Instruct,
    ctx_t: &ContextTemplate,
    user: &str,
    ch: &str,
) -> Vec<String> {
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
    if ctx_t.use_stop_strings {
        let c = names_ctx(user, ch);
        for s in [&ctx_t.chat_start, &ctx_t.example_separator] {
            if !s.is_empty() {
                result.push(format!("\n{}", subst(s, &c)));
            }
        }
    }
    result
}

/// What is left of a template line when its `<...>` and `[...]` tokens are
/// taken out: `<|im_start|>assistant` gives `assistant`.
pub(super) fn control_residue(line: &str) -> String {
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
pub fn guard_markers(ins: &Instruct, user: &str, ch: &str) -> Vec<String> {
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
    for raw in [
        &ins.input_suffix,
        &ins.output_suffix,
        &ins.system_suffix,
        &ins.stop_sequence,
    ] {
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
pub(super) fn split_example_block(text: &str, name1: &str, name2: &str) -> Vec<(bool, String)> {
    // The first line is always the "{Example Dialogue:}" heading.
    split_example_lines(text.lines().skip(1), name1, name2)
}

/// The turns of a `Name: text` example block whose heading line (if any) has
/// already been taken off.
pub(super) fn split_example_lines<'a>(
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
pub(super) fn replace_first_ci(s: &str, pat: &str, rep: &str) -> String {
    let lower = s.to_ascii_lowercase();
    match lower.find(&pat.to_ascii_lowercase()) {
        Some(i) => format!("{}{}{}", &s[..i], rep, &s[i + pat.len()..]),
        None => s.to_string(),
    }
}

pub(super) fn parse_mes_examples(raw: &str, is_instruct: bool, example_sep: &str) -> Vec<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("<START>") {
        return Vec::new();
    }
    let text = if raw.to_ascii_lowercase().starts_with("<start>") {
        raw.to_string()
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
        .filter_map(|w| {
            let body = text[w[0] + 7..w[1]].trim();
            (!body.is_empty()).then(|| format!("{}{}\n", heading, body))
        })
        .collect()
}

pub(super) fn format_instruct_examples(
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

#[derive(Clone)]
pub(super) struct HMsg {
    pub(super) name: Option<String>,
    pub(super) is_user: bool,
    pub(super) narrator: bool,
    /// The role a chat-completion request gives this message: `system`,
    /// `user` or `assistant`. (The text prompt tells them apart by `is_user`
    /// and `narrator`; a chat request has to say it out loud.)
    pub(super) role: &'static str,
    pub(super) mes: String,
    /// A depth injection (not a chat-history turn: no names_behavior).
    pub(super) injected: bool,
    /// ST chat message `force_avatar`: a send-as speaker in DEFAULT mode.
    pub(super) force_avatar: bool,
    pub(super) tool_calls: Vec<crate::tools::ToolCall>,
    pub(super) tool_call_id: Option<String>,
    pub(super) tool_name: Option<String>,
    pub(super) tool_error: bool,
    /// Explicit image attachments saved on a history user message.
    pub(super) attachments: Vec<crate::media::MediaAttachment>,
}

pub(super) struct Inject {
    pub(super) depth: usize,
    pub(super) role: u8, // 0 system, 1 user, 2 assistant
    pub(super) text: String,
    /// ST `injection_order`: groups at the same depth are emitted highest
    /// order first; extension prompts use 100.
    pub(super) order: i64,
    /// An extension prompt (note/lore/persona/depth/vector): ST trims it
    /// separately from preset prompt blocks before joining.
    pub(super) extension: bool,
}

/// Port of ST's `populationInjectionPrompts`: insert depth-based prompts
/// into the history. At each depth, prompts are grouped by `injection_order`
/// (higher first), then by role (system, user, assistant); each
/// `(order, role)` group is one separate message.
pub(super) fn inject_into_chat(msgs: &mut Vec<HMsg>, injects: &[Inject], user: &str, ch: &str) {
    if injects.is_empty() {
        return;
    }
    let cap = crate::preset::MAX_INJECTION_DEPTH;
    let msg_len = msgs.len();
    let eff_depth = |i: &Inject| i.depth.min(cap).min(msg_len);
    let max_depth = injects.iter().map(eff_depth).max().unwrap_or(0);
    msgs.reverse(); // newest first
    let mut total_inserted = 0usize;
    for depth in 0..=max_depth {
        let at_depth: Vec<&Inject> = injects
            .iter()
            .filter(|i| eff_depth(i) == depth && !i.text.trim().is_empty())
            .collect();
        if at_depth.is_empty() {
            continue;
        }
        let mut orders: Vec<i64> = Vec::new();
        for i in &at_depth {
            if !orders.contains(&i.order) {
                orders.push(i.order);
            }
        }
        orders.sort_by(|a, b| b.cmp(a)); // high priority first
        let mut role_msgs: Vec<HMsg> = Vec::new();
        for order in orders {
            for role in 0u8..3 {
                let join_parts = |extension: bool| -> String {
                    at_depth
                        .iter()
                        .filter(|i| i.order == order && i.role == role && i.extension == extension)
                        .map(|i| i.text.as_str())
                        .collect::<Vec<&str>>()
                        .join("\n")
                        .trim()
                        .to_string()
                };
                let mut parts: Vec<String> = Vec::new();
                for extension in [false, true] {
                    let p = join_parts(extension);
                    if !p.is_empty() {
                        parts.push(p);
                    }
                }
                if parts.is_empty() {
                    continue;
                }
                let text = parts.join("\n");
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
                    injected: true,
                    force_avatar: false,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_error: false,
                    attachments: Vec::new(),
                });
            }
        }
        if role_msgs.is_empty() {
            continue;
        }
        let mut idx = (depth + total_inserted).min(msgs.len());
        // `msgs` is reversed (newest first): an insertion between an
        // assistant tool-call row (older) and its tool results (newer) would
        // orphan the results in the request. Move the injection after the
        // tool result block instead.
        if idx > 0 && idx < msgs.len() && msgs[idx - 1].role == "tool" {
            while idx > 0 && msgs[idx - 1].role == "tool" {
                idx -= 1;
            }
        }
        total_inserted += role_msgs.len();
        for (k, m) in role_msgs.into_iter().enumerate() {
            msgs.insert(idx + k, m);
        }
    }
    msgs.reverse();
}

pub(super) fn role_num(s: &str) -> u8 {
    match s {
        "user" => 1,
        "assistant" => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tool_inject_tests {
    use super::*;

    fn msg(role: &'static str, mes: &str, tool_call_id: Option<&str>) -> HMsg {
        HMsg {
            name: None,
            is_user: role == "user",
            narrator: role == "system",
            role,
            mes: mes.to_string(),
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: tool_call_id.map(str::to_string),
            tool_name: tool_call_id.map(|_| "roll_dice".to_string()),
            tool_error: false,
            attachments: Vec::new(),
        }
    }

    #[test]
    fn depth_injections_do_not_split_a_multi_result_tool_group() {
        for depth in 0..=4 {
            let mut msgs = vec![
                msg("user", "roll twice", None),
                msg("assistant", "", None),
                msg("tool", "{\"total\":3}", Some("c1")),
                msg("tool", "{\"total\":9}", Some("c2")),
                msg("assistant", "done", None),
            ];
            if let Some(assistant) = msgs.get_mut(1) {
                assistant.tool_calls = vec![crate::tools::ToolCall::new("c1", "roll_dice", "{}")];
            }
            let injects = vec![Inject {
                depth,
                role: 0,
                text: "INJECTED".into(),
                order: 100,
                extension: true,
            }];
            inject_into_chat(&mut msgs, &injects, "U", "A");
            let tool_indices: Vec<usize> = msgs
                .iter()
                .enumerate()
                .filter(|(_, m)| m.role == "tool")
                .map(|(i, _)| i)
                .collect();
            assert_eq!(tool_indices.len(), 2);
            assert_eq!(
                tool_indices[1],
                tool_indices[0] + 1,
                "tool results stay adjacent at depth {depth}"
            );
            let call_idx = msgs
                .iter()
                .position(|m| !m.tool_calls.is_empty())
                .expect("assistant tool call");
            assert_eq!(
                call_idx + 1,
                tool_indices[0],
                "call directly precedes results at depth {depth}"
            );
        }
    }
}
