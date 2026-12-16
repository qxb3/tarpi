use super::POST_MESSAGES;
use crate::prompt::ChatMsg;
#[allow(unused_imports)]
use super::template::*;
#[allow(unused_imports)]
use super::instruct::*;
#[allow(unused_imports)]
use super::classic::*;
#[allow(unused_imports)]
use super::preset::*;
#[allow(unused_imports)]
use super::summary::*;
/// Whether the story-string template itself places the example dialogue
/// (`{{mesExamples}}` / `{{mesExamplesRaw}}` as a tag, not the word in prose:
/// a substring test would also fire on `{{mesExamplesRaw}}` and on a passing
/// mention, in the second case dropping the examples altogether).
pub(super) fn template_uses_examples(template: &str) -> bool {
    tokenize(template)
        .iter()
        .any(|(tag, c)| *tag && (c == "mesExamples" || c == "mesExamplesRaw"))
}

/// One message of a chat-completion request.
pub(super) fn chat_msg(role: &str, content: &str) -> ChatMsg {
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
#[allow(dead_code)]
pub(super) fn example_turn_blocks(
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

/// ST's `sanitizeName` (OpenAI's `name` field only takes
/// `[a-zA-Z0-9_]{1,64}`).
pub(super) fn sanitize_name(name: &str) -> String {
    // ST replace(/[^a-zA-Z0-9_]/g, '_').substring(0, 64) counts UTF-16
    // code units; non-ASCII units become '_' so the result is ASCII.
    name.encode_utf16()
        .take(64)
        .map(|u| {
            let c = char::from_u32(u as u32).unwrap_or('_');
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A fixed prompt block or depth injection as a chat message. ST does not
/// apply `names_behavior` or trailing-whitespace trimming to these.
pub(super) fn fixed_to_chat(m: &HMsg) -> Option<ChatMsg> {
    if m.mes.is_empty() {
        return None;
    }
    let mut msg = chat_msg(m.role, &m.mes);
    // Fixed blocks never get names_behavior, but an explicit name (narrator
    // etc.) is not set by ST either; keep it empty.
    msg.name = None;
    Some(msg)
}

/// One history message as a chat message. `names_behavior` follows ST's
/// `character_names_behavior`: -1 NONE, 0 DEFAULT, 1 COMPLETION (`name`
/// field), 2 CONTENT (`Name:` prefix).
pub(super) fn history_to_chat(
    m: &HMsg,
    user: &str,
    ch: &str,
    names_behavior: i64,
) -> Option<ChatMsg> {
    let content = &m.mes;
    if content.is_empty() {
        return None;
    }
    let raw_name = m.name.as_deref().unwrap_or("");
    let display_name = if !raw_name.is_empty() {
        raw_name
    } else if m.is_user {
        user
    } else if m.role == "assistant" {
        ch
    } else {
        ""
    };
    match names_behavior {
        -1 => Some(chat_msg(m.role, content)),
        2 => {
            if m.role != "system" && !display_name.is_empty() {
                Some(chat_msg(m.role, &format!("{}: {}", display_name, content)))
            } else {
                Some(chat_msg(m.role, content))
            }
        }
        1 => {
            let mut msg = chat_msg(m.role, content);
            if !display_name.is_empty() {
                msg.name = Some(sanitize_name(display_name));
            }
            Some(msg)
        }
        0 => {
            // DEFAULT: ST only prefixes in groups (not supported) or for a
            // force_avatar/send-as speaker whose name differs from the user.
            let send_as = m.role != "system"
                && m.force_avatar
                && !display_name.is_empty()
                && display_name != user;
            let content = if send_as {
                format!("{}: {}", display_name, content)
            } else {
                content.clone()
            };
            Some(chat_msg(m.role, &content))
        }
        _ => Some(chat_msg(m.role, content)),
    }
}

/// Back-compat wrapper used by the classic chat builder.
pub(super) fn hmsg_to_chat(m: &HMsg, user: &str, ch: &str, names_behavior: i64) -> Option<ChatMsg> {
    history_to_chat(m, user, ch, names_behavior)
}

/// ST's `setOpenAIMessageExamples`: split the card's examples on `<START>`,
/// parse each block with `parseExampleIntoIndividual`, and build system
/// messages named `example_user` / `example_assistant`, each block preceded
/// by a `new_example_chat_prompt` system message.
pub(super) fn st_example_blocks(
    raw_examples: &str,
    user: &str,
    ch: &str,
    heading: &str,
) -> Vec<Vec<ChatMsg>> {
    let raw = raw_examples.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("<START>") {
        return Vec::new();
    }
    let text = if raw.to_ascii_lowercase().starts_with("<start>") {
        raw.to_string()
    } else {
        format!("<START>\n{}", raw)
    };
    let lower = text.to_ascii_lowercase();
    let starts: Vec<usize> = lower.match_indices("<start>").map(|(i, _)| i).collect();
    let mut blocks: Vec<String> = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(text.len());
        let block = text[start + 7..end].trim();
        blocks.push(format!("<START>\n{}\n", block));
    }
    let mut out: Vec<Vec<ChatMsg>> = Vec::new();
    for item in blocks {
        let replaced = crate::textgen::replace_ci(&item, "<START>", "{Example Dialogue:}").replace('\r', "");
        let mut result: Vec<ChatMsg> = Vec::new();
        let mut cur: Vec<&str> = Vec::new();
        let mut in_user = false;
        let mut in_bot = false;
        let user_prefix = format!("{}:", user);
        let bot_prefix = format!("{}:", ch);
        let add = |name_prefix: &str,
                   content_lines: &mut Vec<&str>,
                   role_name: &str,
                   result: &mut Vec<ChatMsg>| {
            let joined = content_lines.join("\n").replacen(name_prefix, "", 1);
            let content = joined.trim().to_string();
            if !content.is_empty() {
                result.push(ChatMsg {
                    role: "system".to_string(),
                    content,
                    name: Some(role_name.to_string()),
                });
            }
            content_lines.clear();
        };
        let lines: Vec<&str> = replaced.split('\n').collect();
        for &cur_str in lines.iter().skip(1) {
            if cur_str.starts_with(&user_prefix) {
                in_user = true;
                if in_bot {
                    add(&bot_prefix, &mut cur, "example_assistant", &mut result);
                }
                in_bot = false;
            } else if cur_str.starts_with(&bot_prefix) {
                in_bot = true;
                if in_user {
                    add(&user_prefix, &mut cur, "example_user", &mut result);
                }
                in_user = false;
            }
            cur.push(cur_str);
        }
        if in_user {
            add(&user_prefix, &mut cur, "example_user", &mut result);
        } else if in_bot {
            add(&bot_prefix, &mut cur, "example_assistant", &mut result);
        }
        let mut msgs: Vec<ChatMsg> = Vec::new();
        if !heading.is_empty() {
            msgs.push(chat_msg("system", heading));
        }
        msgs.extend(result);
        if !msgs.is_empty() {
            out.push(msgs);
        }
    }
    out
}

/// The built-in continue instruction for chat-completion requests: the
/// final user message after the partial assistant turn (see
/// `build_chat_messages`).
pub(super) const DEFAULT_CONTINUE_NUDGE: &str = crate::preset::DEFAULT_CONTINUE_NUDGE;

/// The messages of a chat-completion request, built from the same parts as the
/// text prompt: the story string (system prompt, card, persona, lorebooks,
/// Note anchors) as the system message, the example dialogue as turns, then
/// the history with its depth injections (Author's Note, character note, lore
/// at depth, vector memory). Returns the messages and where the history starts
/// (the system message and the examples come before it).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_chat_messages(
    story: &str,
    raw_examples: &str,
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

    // ST Chat Completion examples: system messages named example_user /
    // example_assistant, each block preceded by [Example Chat].
    let mut ex_blocks: Vec<Vec<ChatMsg>> = Vec::new();
    if !strip_examples && !examples_in_story {
        ex_blocks = st_example_blocks(
            raw_examples,
            user,
            ch,
            crate::preset::DEFAULT_NEW_EXAMPLE,
        );
    }

    let mut hist: Vec<ChatMsg> = Vec::new();
    for m in msgs {
        if let Some(cm) = hmsg_to_chat(m, user, ch, 0) {
            hist.push(cm);
        }
    }
    if !continue_text.is_empty() {
        hist.push(chat_msg("assistant", continue_text));
        hist.push(chat_msg("system", DEFAULT_CONTINUE_NUDGE));
    }

    // ST budget priority: pinned examples are added first, otherwise
    // history is added first and examples take whatever room is left.
    let cpt = if chars_per_token < 1.0 {
        3.2
    } else {
        chars_per_token
    };
    let budget = max_prompt as f32 * cpt;
    let chars = |m: &ChatMsg| m.content.chars().count() + m.role.chars().count() + 4;
    let fixed_chars: usize = head.iter().map(chars).sum();
    let ex_chars: Vec<usize> = ex_blocks.iter().map(|b| b.iter().map(chars).sum()).collect();
    let hist_chars: Vec<usize> = hist.iter().map(chars).collect();
    let mut ex_n = ex_blocks.len();
    let mut ex_sum: usize = ex_chars.iter().sum();
    let mut start = 0usize;
    let mut hist_sum: usize = hist_chars.iter().sum();
    if pin_examples {
        while (fixed_chars + ex_sum) as f32 > budget && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
        }
        while (fixed_chars + ex_sum + hist_sum) as f32 > budget && start < hist_chars.len() {
            hist_sum -= hist_chars[start];
            start += 1;
        }
    } else {
        while (fixed_chars + hist_sum) as f32 > budget && start < hist_chars.len() {
            hist_sum -= hist_chars[start];
            start += 1;
        }
        while (fixed_chars + hist_sum + ex_sum) as f32 > budget && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
        }
    }

    let mut out = head;
    for block in ex_blocks.into_iter().take(ex_n) {
        out.extend(block);
    }
    let history_start = out.len();
    out.extend(hist.into_iter().skip(start));
    (out, history_start)
}

/// What `/prompt` shows for a chat-completion request: every message with its
/// role above it, and where the history (and its last page) begin.
pub(super) fn render_chat_messages(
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

