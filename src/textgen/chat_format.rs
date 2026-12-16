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

/// One history-shaped message as a chat message, or `None` when it is blank.
/// `names_behavior` is the preset's: 0 = no names (the classic builder's
/// behaviour, including keeping a third speaker's name in front of their
/// words so the role alone does not misattribute them), 1 = the `name`
/// field for the user/character, 2 = a `Name:` prefix on every turn.
pub(super) fn hmsg_to_chat(m: &HMsg, user: &str, ch: &str, names_behavior: i64) -> Option<ChatMsg> {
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
pub(super) const DEFAULT_CONTINUE_NUDGE: &str = "[Continue your last message seamlessly from exactly where it stopped \u{2014} same sentence, same speaker, same point of view, without repeating its original content. Do not start a new sentence unless the last one was already complete. Output only the continuation.]";

/// The messages of a chat-completion request, built from the same parts as the
/// text prompt: the story string (system prompt, card, persona, lorebooks,
/// Note anchors) as the system message, the example dialogue as turns, then
/// the history with its depth injections (Author's Note, character note, lore
/// at depth, vector memory). Returns the messages and where the history starts
/// (the system message and the examples come before it).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_chat_messages(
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

