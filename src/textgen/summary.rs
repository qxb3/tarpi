use super::chat_format::*;
use super::classic::*;
use super::instruct::*;
use super::template::*;
use crate::character::Character;
use crate::preset::Preset;
use crate::prompt::{strip_unknown_macros, subst, subst_s, ChatMsg, Ctx, MacroState};
use crate::settings::PromptConfig;
/// The prompt of `/summarize`: `body` (the instructions and the text to
/// digest) as one turn from the user, answered from the character's side of
/// the instruct template. The character card, the system prompt and the
/// persona are left out on purpose: they would only pull the reply towards
/// role-play and take room from the chat that is being summarized. A
/// chat-completion connection is sent the same text as a single user message
/// (the server writes the chat template itself).
#[cfg(test)]
pub fn build_summary_prompt(cfg: &PromptConfig, user: &str, ch: &str, body: &str) -> TgPrompt {
    build_summary_prompt_with(cfg, user, ch, body, None, None, "")
}

/// Like [`build_summary_prompt`], plus the active preset's `quiet`-triggered
/// prompt blocks. `/summarize` is tarpi's quiet generation path: blocks whose
/// `injection_trigger` matches `quiet` are evaluated and sent as system
/// context (chat connections) or prepended text (text completions) without
/// pulling in the card/persona roleplay prompt.
#[cfg(test)]
pub fn build_summary_prompt_with(
    cfg: &PromptConfig,
    user: &str,
    ch: &str,
    body: &str,
    preset: Option<&Preset>,
    character: Option<&Character>,
    persona: &str,
) -> TgPrompt {
    build_summary_prompt_with_vars(cfg, user, ch, body, preset, character, persona, &[], &[])
}

/// Like [`build_summary_prompt_with`], seeding the quiet blocks' macro state
/// with the chat's persisted local and global preset variables.
#[allow(clippy::too_many_arguments)]
pub fn build_summary_prompt_with_vars(
    cfg: &PromptConfig,
    user: &str,
    ch: &str,
    body: &str,
    preset: Option<&Preset>,
    character: Option<&Character>,
    persona: &str,
    local_variables: &[(String, String)],
    global_variables: &[(String, String)],
) -> TgPrompt {
    let mut quiet_blocks: Vec<String> = Vec::new();
    if let Some(preset) = preset {
        let mut ctx = Ctx {
            user: user.to_string(),
            char_name: ch.to_string(),
            persona: persona.to_string(),
            ..Ctx::default()
        };
        if let Some(c) = character {
            let c = crate::prompt::strip_card_comments(c);
            ctx.description = subst(&c.description, &ctx).trim().to_string();
            ctx.personality = subst(&c.personality, &ctx).trim().to_string();
            ctx.scenario = subst(&c.scenario, &ctx).trim().to_string();
            ctx.mes_examples = subst(&c.mes_example, &ctx);
            ctx.char_prompt = if c.system_prompt.trim().is_empty() {
                String::new()
            } else {
                subst(&c.system_prompt, &ctx).trim().to_string()
            };
            ctx.char_instruction = if c.post_history_instructions.trim().is_empty() {
                String::new()
            } else {
                subst(&c.post_history_instructions, &ctx).trim().to_string()
            };
            ctx.char_depth_prompt = c
                .depth_prompt
                .as_ref()
                .map(|d| subst(&d.prompt, &ctx).trim().to_string())
                .unwrap_or_default();
            ctx.first_message = subst(&c.first_mes, &ctx).trim().to_string();
            ctx.alternate_greetings = c
                .alternate_greetings
                .iter()
                .map(|g| subst(g, &ctx).trim().to_string())
                .collect();
        }
        let mut state = MacroState::from_lists(local_variables, global_variables);
        for (block, enabled) in
            preset.ordered_blocks_for(character.and_then(|c| c.effective_character_id()))
        {
            if !enabled || !crate::preset::trigger_matches(&block.injection_trigger, "quiet") {
                continue;
            }
            let text = subst_s(&block.content, &ctx, &mut state);
            let text = strip_unknown_macros(&text).trim().to_string();
            if !text.is_empty() {
                quiet_blocks.push(text);
            }
        }
    }
    let text_body = if quiet_blocks.is_empty() {
        body.to_string()
    } else {
        format!("{}\n\n{}", quiet_blocks.join("\n\n"), body)
    };
    let ctx_t = &cfg.context;
    let ins = Instruct::from_template(&cfg.instruct);
    let chat = cfg.api.is_chat_completion();
    let mut prompt = String::new();
    let mut stop: Vec<String> = Vec::new();
    let mut messages: Vec<ChatMsg> = Vec::new();
    if chat {
        prompt.push_str(body);
        for q in &quiet_blocks {
            messages.push(chat_msg("system", q));
        }
        messages.push(chat_msg("user", body));
    } else if ins.enabled {
        let mut turn =
            format_instruct_chat(&ins, user, ch, "", &text_body, true, false, Force::Last);
        // The cue below starts with a line break of its own.
        if ins.wrap {
            chop_one_newline(&mut turn);
        }
        prompt.push_str(&turn);
        prompt.push_str(&format_instruct_prompt(&ins, user, ch));
        stop = instruct_stop_strings(&ins, ctx_t, user, ch);
    } else {
        prompt.push_str(&text_body);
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
        lore_state: crate::lorebook::LoreState::default(),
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
