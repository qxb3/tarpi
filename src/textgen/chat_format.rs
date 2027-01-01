use super::instruct::*;
use super::template::*;
use super::POST_MESSAGES;
use crate::prompt::ChatMsg;

/// Whether the last non-system history message is the character's reply.
/// An empty send then needs a user turn in a chat-completion request: leaving
/// the history ending on an assistant message makes many backends continue
/// that message (or return nothing) instead of asking for the next reply.
pub(super) fn last_is_character(history: &[crate::chat::Message]) -> bool {
    history
        .iter()
        .rev()
        .find(|m| {
            !crate::chat::is_system(m)
                && !crate::chat::is_tool_result(m)
                && !crate::chat::has_tool_calls(m)
        })
        .is_some_and(|m| !crate::chat::is_user(m))
}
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
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_error: false,
        attachments: Vec::new(),
        local_media_trusted: false,
    }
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
    if m.mes.is_empty() && m.attachments.is_empty() {
        return None;
    }
    let mut msg = chat_msg(m.role, &m.mes);
    // Fixed blocks never get names_behavior, but an explicit name (narrator
    // etc.) is not set by ST either; keep it empty.
    msg.name = None;
    msg.attachments = m.attachments.clone();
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
    // Tool result rows: keep role `tool`, id / name / error flag; empty
    // content is allowed (the provider still gets the call id).
    if m.role == "tool" || m.tool_call_id.is_some() {
        if content.is_empty() && m.tool_call_id.is_none() {
            return None;
        }
        return Some(ChatMsg {
            role: "tool".to_string(),
            content: content.clone(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: m.tool_call_id.clone(),
            tool_name: m.tool_name.clone(),
            tool_error: m.tool_error,
            attachments: Vec::new(),
            local_media_trusted: false,
        });
    }
    // Assistant tool-call rows may have empty prose but must stay in the
    // request so their calls line up with the following tool results.
    if !m.tool_calls.is_empty() {
        let mut msg = ChatMsg {
            role: "assistant".to_string(),
            content: content.clone(),
            name: None,
            tool_calls: m.tool_calls.clone(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: m.attachments.clone(),
            local_media_trusted: false,
        };
        if names_behavior == 1 {
            let raw_name = m.name.as_deref().unwrap_or(ch);
            if !raw_name.is_empty() {
                msg.name = Some(sanitize_name(raw_name));
            }
        }
        return Some(msg);
    }
    if content.is_empty() && m.attachments.is_empty() {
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
    let trusted = m.is_user && !m.injected && m.role == "user";
    let mark = |mut msg: ChatMsg| {
        msg.local_media_trusted = trusted;
        msg.attachments = m.attachments.clone();
        Some(msg)
    };
    match names_behavior {
        -1 => mark(chat_msg(m.role, content)),
        2 => {
            if m.role != "system" && !display_name.is_empty() {
                mark(chat_msg(m.role, &format!("{}: {}", display_name, content)))
            } else {
                mark(chat_msg(m.role, content))
            }
        }
        1 => {
            let mut msg = chat_msg(m.role, content);
            if !display_name.is_empty() {
                msg.name = Some(sanitize_name(display_name));
            }
            mark(msg)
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
            mark(chat_msg(m.role, &content))
        }
        _ => mark(chat_msg(m.role, content)),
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
        let replaced =
            crate::textgen::replace_ci(&item, "<START>", "{Example Dialogue:}").replace('\r', "");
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
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_error: false,
                    attachments: Vec::new(),
                    local_media_trusted: false,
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
        if result.is_empty() {
            continue;
        }
        let mut msgs: Vec<ChatMsg> = Vec::new();
        if !heading.is_empty() {
            msgs.push(chat_msg("system", heading));
        }
        msgs.extend(result);
        out.push(msgs);
    }
    out
}

/// The built-in continue instruction for chat-completion requests: the
/// final user message after the partial assistant turn (see
/// `build_chat_messages`).
pub(super) const DEFAULT_CONTINUE_NUDGE: &str = crate::preset::DEFAULT_CONTINUE_NUDGE;

/// End (exclusive) of the history unit starting at `from`: an assistant
/// tool-call row and the tool results answering it stay together, and
/// consecutive tool results with no call are dropped as one unit.
pub(super) fn history_unit_end(hist: &[ChatMsg], from: usize) -> usize {
    let mut end = (from + 1).min(hist.len());
    if hist
        .get(from)
        .is_some_and(|m| !m.tool_calls.is_empty() || m.role == "tool")
    {
        while end < hist.len() && hist[end].role == "tool" {
            end += 1;
        }
    }
    end
}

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
    tool_schema_chars: usize,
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
        ex_blocks = st_example_blocks(raw_examples, user, ch, crate::preset::DEFAULT_NEW_EXAMPLE);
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
    let budget = (max_prompt as f32 * cpt - tool_schema_chars as f32).max(0.0);
    let chars = |m: &ChatMsg| {
        m.content.chars().count()
            + m.role.chars().count()
            + m.tool_calls
                .iter()
                .map(|c| c.name.chars().count() + c.arguments.chars().count())
                .sum::<usize>()
            + 4
    };
    let fixed_chars: usize = head.iter().map(chars).sum();
    let ex_chars: Vec<usize> = ex_blocks
        .iter()
        .map(|b| b.iter().map(chars).sum())
        .collect();
    let hist_chars: Vec<usize> = hist.iter().map(chars).collect();
    let mut ex_n = ex_blocks.len();
    let mut ex_sum: usize = ex_chars.iter().sum();
    let mut start = 0usize;
    let mut hist_sum: usize = hist_chars.iter().sum();
    // Drop oldest history in whole units: an assistant tool-call row and
    // the tool results answering it must stay together (a tool message with
    // no preceding call is rejected by providers).
    let drop_oldest = |start: &mut usize, hist_sum: &mut usize| {
        let end = history_unit_end(&hist, *start);
        *hist_sum -= hist_chars[*start..end].iter().sum::<usize>();
        *start = end;
    };
    if pin_examples {
        while (fixed_chars + ex_sum) as f32 > budget && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
        }
        while (fixed_chars + ex_sum + hist_sum) as f32 > budget && start < hist_chars.len() {
            drop_oldest(&mut start, &mut hist_sum);
        }
    } else {
        while (fixed_chars + hist_sum) as f32 > budget && start < hist_chars.len() {
            drop_oldest(&mut start, &mut hist_sum);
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
        for c in &m.tool_calls {
            text.push_str(&format!(
                "  tool_call {} {}({})\n",
                c.id, c.name, c.arguments
            ));
        }
    }
    let split = split.unwrap_or(text.len());
    let view = view.unwrap_or(text.len()).max(split);
    (text, split, view, from.saturating_sub(history_start))
}

#[cfg(test)]
mod tool_tests {
    use super::*;
    use crate::tools::{ToolCall, ROLL_DICE};

    fn hmsg(role: &'static str, mes: &str) -> HMsg {
        HMsg {
            name: None,
            is_user: role == "user",
            narrator: false,
            role,
            mes: mes.to_string(),
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        }
    }

    #[test]
    fn tool_call_and_result_rows_survive_chat_history_building() {
        let call = ToolCall::new("call_1", ROLL_DICE, r#"{"formula":"2d6"}"#);
        let mut a = hmsg("assistant", "");
        a.tool_calls = vec![call];
        let mut t = hmsg("tool", r#"{"total":7}"#);
        t.tool_call_id = Some("call_1".into());
        t.tool_name = Some(ROLL_DICE.into());
        let msgs = vec![hmsg("user", "roll"), a, t];
        let (out, start) = build_chat_messages(
            "sys", "", false, &msgs, "U", "A", true, false, "", 10000, 3.2, 0,
        );
        assert_eq!(start, 1);
        let roles: Vec<&str> = out.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert!(out[2].content.is_empty());
        assert_eq!(out[2].tool_calls[0].id, "call_1");
        assert_eq!(out[3].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(out[3].tool_name.as_deref(), Some(ROLL_DICE));
    }

    #[test]
    fn budget_trimming_never_leaves_an_orphan_tool_result() {
        let call = ToolCall::new("call_1", ROLL_DICE, r#"{"formula":"2d6"}"#);
        let mut a = hmsg("assistant", "");
        a.tool_calls = vec![call];
        let mut t = hmsg("tool", r#"{"total":7}"#);
        t.tool_call_id = Some("call_1".into());
        t.tool_name = Some(ROLL_DICE.into());
        let msgs = vec![
            hmsg("user", "a long earlier message that can be trimmed"),
            hmsg("assistant", "an earlier answer that can also be trimmed"),
            hmsg("user", "roll"),
            a,
            t,
        ];
        for budget in 0..160 {
            let (out, _) = build_chat_messages(
                "system prompt",
                "",
                false,
                &msgs,
                "U",
                "A",
                true,
                false,
                "",
                budget,
                3.2,
                0,
            );
            let hist = &out[1..];
            for (i, m) in hist.iter().enumerate() {
                if m.role == "tool" {
                    assert!(
                        i > 0 && !hist[i - 1].tool_calls.is_empty(),
                        "orphan tool result at budget {budget}: {hist:?}"
                    );
                }
            }
        }
    }
    #[test]
    fn tool_schema_chars_are_reserved_in_the_trimming_budget() {
        let msgs = vec![
            hmsg("user", "a long earlier message that can be trimmed away"),
            hmsg("assistant", "an earlier answer that can also be trimmed"),
            hmsg("user", "newest question"),
        ];
        let (without, _) = build_chat_messages(
            "sys", "", false, &msgs, "U", "A", true, false, "", 50, 3.2, 0,
        );
        let (with_tools, _) = build_chat_messages(
            "sys", "", false, &msgs, "U", "A", true, false, "", 50, 3.2, 60,
        );
        assert!(
            with_tools.len() < without.len(),
            "tool schema reserve must trim history: {} vs {}",
            with_tools.len(),
            without.len()
        );
        assert!(with_tools.iter().any(|m| m.content == "newest question"));
        assert!(
            !with_tools
                .iter()
                .any(|m| m.content.contains("long earlier")),
            "oldest history was trimmed for the schema reserve: {with_tools:?}"
        );
    }
}
