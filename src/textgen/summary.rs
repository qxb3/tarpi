use crate::prompt::{subst, ChatMsg, Ctx};
use crate::settings::PromptConfig;
#[allow(unused_imports)]
use super::template::*;
#[allow(unused_imports)]
use super::instruct::*;
#[allow(unused_imports)]
use super::classic::*;
#[allow(unused_imports)]
use super::preset::*;
#[allow(unused_imports)]
use super::chat_format::*;
/// The prompt of `/summarize`: `body` (the instructions and the text to
/// digest) as one turn from the user, answered from the character's side of
/// the instruct template. The character card, the system prompt and the
/// persona are left out on purpose: they would only pull the reply towards
/// role-play and take room from the chat that is being summarized. A
/// chat-completion connection is sent the same text as a single user message
/// (the server writes the chat template itself).
pub fn build_summary_prompt(cfg: &PromptConfig, user: &str, ch: &str, body: &str) -> TgPrompt {
    let ctx_t = &cfg.context;
    let ins = Instruct::from_template(&cfg.instruct);
    let chat = cfg.api.is_chat_completion();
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
        stop = instruct_stop_strings(&ins, ctx_t, user, ch);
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
        local_variables: Vec::new(),
        global_variables: Vec::new(),
        extra_fields: Vec::new(),
        split: 0,
        view: 0,
        hidden: 0,
        warn: None,
    }
}

pub(super) fn ctx_clone(c: &Ctx) -> Ctx {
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
        char_prompt: c.char_prompt.clone(),
        char_instruction: c.char_instruction.clone(),
        char_depth_prompt: c.char_depth_prompt.clone(),
        creator_notes: c.creator_notes.clone(),
        char_version: c.char_version.clone(),
        first_message: c.first_message.clone(),
        alternate_greetings: c.alternate_greetings.clone(),
    }
}

pub(super) fn custom_stop_strings(pu: &crate::settings::PowerUser, ctx: &Ctx) -> Vec<String> {
    pu.custom_stopping_strings
        .iter()
        .map(|s| {
            if pu.custom_stopping_strings_macro {
                subst(s, ctx)
            } else {
                s.clone()
            }
        })
        .collect()
}

