use super::chat_format::*;
use super::classic::*;
use super::instruct::*;
use super::summary::*;
use super::template::*;
use super::POST_MESSAGES;
use crate::character::Character;
use crate::chat;
use crate::note;
use crate::preset::{PromptBlock, MAX_INJECTION_DEPTH};
use crate::prompt::{strip_unknown_macros, subst, subst_s, ChatMsg, Ctx, MacroState};
use crate::settings::SysPromptSettings;

fn sys_hmsg(text: String) -> HMsg {
    HMsg {
        name: None,
        is_user: false,
        narrator: true,
        role: "system",
        mes: text,
        injected: false,
        force_avatar: false,
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_error: false,
        attachments: Vec::new(),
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
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        },
        "assistant" => HMsg {
            name: Some(chn.to_string()),
            is_user: false,
            narrator: false,
            role: "assistant",
            mes: text,
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        },
        _ => sys_hmsg(text),
    }
}

/// `subst_s` plus stripping any unresolved/unknown macro syntax so it never
/// reaches the model literally.
fn subst_clean(text: &str, ctx: &Ctx, state: &mut MacroState) -> String {
    strip_unknown_macros(&subst_s(text, ctx, state))
}

fn role_name(n: u8) -> &'static str {
    match n {
        1 => "user",
        2 => "assistant",
        _ => "system",
    }
}

/// ST `formatWorldInfo` / `stringFormat`: replace every `{0}` with the
/// value; a non-empty format without `{0}` stays as written (the value is
/// ignored). An empty format returns the value as-is.
fn format_world_info(fmt: &str, value: &str) -> String {
    if fmt.trim().is_empty() {
        return value.to_string();
    }
    let chars: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut j = i + 1;
            let mut num = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                num.push(chars[j]);
                j += 1;
            }
            if !num.is_empty() && j < chars.len() && chars[j] == '}' {
                if num.parse::<u64>() == Ok(0) {
                    out.push_str(value);
                } else {
                    out.extend(&chars[i..=j]);
                }
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn emit_block(
    segs: &mut Vec<Seg>,
    depth_blocks: &mut Vec<Inject>,
    seq: &mut usize,
    block: &PromptBlock,
    text: String,
    user: &str,
    chn: &str,
) -> bool {
    if text.is_empty() {
        return false;
    }
    if block.injection_position == 1 {
        depth_blocks.push(Inject {
            depth: block.injection_depth.clamp(0, MAX_INJECTION_DEPTH as i64) as usize,
            role: role_num(&block.role),
            text,
            order: block.injection_order,
            extension: false,
        });
        *seq += 1;
        false
    } else {
        segs.push(Seg::Fixed(role_hmsg(&block.role, text, user, chn)));
        *seq += 1;
        true
    }
}

enum Seg {
    Fixed(HMsg),
    Examples,
    History,
}

#[allow(clippy::too_many_arguments)]
fn eval_examples(
    state: &mut MacroState,
    ctx: &Ctx,
    ch: &Character,
    chat: bool,
    strip_examples: bool,
    is_instruct: bool,
    ins: &Instruct,
    example_sep_legacy: &str,
    user: &str,
    chn: &str,
    preset: &crate::preset::Preset,
) -> (Vec<String>, Vec<Vec<ChatMsg>>) {
    if strip_examples {
        return (Vec::new(), Vec::new());
    }
    let mes = subst_clean(&ch.mes_example, ctx, state);
    if chat {
        let marker = subst_clean(&preset.new_example_chat_prompt, ctx, state);
        (Vec::new(), st_example_blocks(&mes, user, chn, &marker))
    } else {
        let parsed = parse_mes_examples(&mes, is_instruct, example_sep_legacy);
        let text_ex = if is_instruct {
            format_instruct_examples(ins, &parsed, example_sep_legacy, user, chn)
        } else {
            parsed
        };
        (text_ex, Vec::new())
    }
}

/// The prompt under an active RP preset, aligned with SillyTavern's Chat
/// Completion pipeline (`preparePromptsForChatCompletion`,
/// `populateChatCompletion`, `populateChatHistory`,
/// `populateDialogueExamples`, `squashSystemMessages`): ordered prompt
/// blocks and markers with card overrides, ST example message shape,
/// ST-style names behavior/history, depth injection order groups, control
/// prompts, budgeting and stop strings. The classic text-completion path is
/// still built from the same segments when the connection is not a chat kind.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn build_preset_prompt(
    a: &TgArgs,
    preset: &crate::preset::Preset,
    ins: &Instruct,
    ch: &Character,
    ctx: &Ctx,
    chat: bool,
    is_instruct: bool,
    semantic: Option<&crate::embeddings::SemanticLore>,
    semantic_memory: Option<&crate::embeddings::SemanticMemory>,
) -> TgPrompt {
    let cfg = a.config;
    let pu_view = &cfg.power;
    let pi = &pu_view.persona;
    let ctx_t = &cfg.context;
    let sysp = &cfg.sysprompt;
    let user = a.user_name;
    let chn = ch.name.as_str();
    let prefer_char_prompt = pu_view.prefer_character_prompt;
    let prefer_char_jb = pu_view.prefer_character_jailbreak;
    let sys_enabled = sysp.enabled;
    let is_none_preset = preset.id == crate::preset::NONE_ID;
    let gen_type = a.effective_gen_type();
    let claude_like = cfg.api.model.to_lowercase().contains("claude")
        || cfg.api.server_url.to_lowercase().contains("anthropic");

    // The tarpi system prompt / post-history used only by the built-in
    // `none` preset (tarpi's classic prompt in preset clothing).
    fn legacy_piece(
        state: &mut MacroState,
        ctx: &Ctx,
        ch: &Character,
        sysp: &SysPromptSettings,
        enabled: bool,
        prefer_card: bool,
        post: bool,
    ) -> String {
        if !enabled {
            return String::new();
        }
        let (own, card) = if post {
            (sysp.post_history.clone(), &ch.post_history_instructions)
        } else {
            (sysp.content.clone(), &ch.system_prompt)
        };
        let original = own.clone();
        let chosen = if prefer_card && !card.trim().is_empty() {
            card.clone()
        } else {
            own
        };
        let mut c2 = ctx_clone(ctx);
        c2.original = original;
        subst_clean(&chosen, &c2, state)
    }

    let owned_engine;
    let engine = if let Some(e) = a.regex_engine {
        e
    } else {
        owned_engine = crate::regexscript::RegexEngine::from_preset(preset);
        &owned_engine
    };
    let (wi_before_raw, wi_after_raw, lore_depth_raw) = lore_raw_entries(a, ch, semantic);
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

    let mut state = MacroState::from_lists(&a.local_variables, &a.global_variables);
    let mut segs: Vec<Seg> = Vec::new();
    let mut depth_blocks: Vec<Inject> = Vec::new();
    let mut seq = 0usize;
    let mut seen_history = false;
    let mut main_anchor: Option<usize> = None;
    let mut main_pushed = false;
    let mut main_abs: Option<(String, usize, i64, bool)> = None;
    let mut main_depth_pos: Option<usize> = None;

    let ordered = preset.ordered_blocks_for(ch.effective_character_id());
    let has_char_description = ordered.iter().any(|(b, enabled)| {
        *enabled
            && b.identifier == "charDescription"
            && crate::preset::trigger_matches(&b.injection_trigger, gen_type)
    });
    for (block, enabled) in ordered {
        let id = block.identifier.as_str();
        let trigger_ok = crate::preset::trigger_matches(&block.injection_trigger, gen_type);
        if id == "main" {
            main_anchor = Some(segs.len());
        }
        if !enabled || !trigger_ok {
            continue;
        }
        match id {
            "main" => {
                let original = subst_clean(&block.content, ctx, &mut state);
                let text = if is_none_preset {
                    if original.trim().is_empty() {
                        legacy_piece(
                            &mut state,
                            ctx,
                            ch,
                            sysp,
                            sys_enabled,
                            prefer_char_prompt,
                            false,
                        )
                    } else {
                        original
                    }
                } else if prefer_char_prompt
                    && !ch.system_prompt.trim().is_empty()
                    && !block.forbid_overrides
                {
                    let mut c2 = ctx_clone(ctx);
                    c2.original = original;
                    subst_clean(&ch.system_prompt, &c2, &mut state)
                } else {
                    original
                };
                let before = segs.len();
                let before_depth = depth_blocks.len();
                if block.injection_position == 1 {
                    main_depth_pos = Some(before_depth);
                }
                emit_block(
                    &mut segs,
                    &mut depth_blocks,
                    &mut seq,
                    block,
                    text,
                    user,
                    chn,
                );
                if segs.len() > before {
                    main_pushed = true;
                }
                if block.injection_position == 1 {
                    main_abs = Some((
                        block.role.clone(),
                        block.injection_depth.clamp(0, MAX_INJECTION_DEPTH as i64) as usize,
                        block.injection_order,
                        depth_blocks.len() > before_depth,
                    ));
                }
            }
            "jailbreak" => {
                let original = subst_clean(&block.content, ctx, &mut state);
                let text = if is_none_preset {
                    if original.trim().is_empty() {
                        legacy_piece(&mut state, ctx, ch, sysp, sys_enabled, prefer_char_jb, true)
                    } else {
                        original
                    }
                } else if prefer_char_jb
                    && !ch.post_history_instructions.trim().is_empty()
                    && !block.forbid_overrides
                {
                    let mut c2 = ctx_clone(ctx);
                    c2.original = original;
                    subst_clean(&ch.post_history_instructions, &c2, &mut state)
                } else {
                    original
                };
                emit_block(
                    &mut segs,
                    &mut depth_blocks,
                    &mut seq,
                    block,
                    text,
                    user,
                    chn,
                );
            }
            "charDescription" => {
                let mut text = subst_clean(&ch.description, ctx, &mut state);
                if a.persona_position == 1 && !a.persona.trim().is_empty() {
                    let persona = subst_clean(a.persona, ctx, &mut state);
                    if !persona.trim().is_empty() {
                        text = if text.trim().is_empty() {
                            persona
                        } else {
                            format!("{}\n{}", text.trim_end(), persona)
                        };
                    }
                }
                emit_block(
                    &mut segs,
                    &mut depth_blocks,
                    &mut seq,
                    block,
                    text,
                    user,
                    chn,
                );
            }
            "charPersonality" | "scenario" => {
                let (raw, fmt) = if id == "charPersonality" {
                    (&ch.personality, &preset.personality_format)
                } else {
                    (&ch.scenario, &preset.scenario_format)
                };
                let evald = subst_clean(raw, ctx, &mut state);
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
                        subst_clean(fmt, &c2, &mut state)
                    };
                    emit_block(
                        &mut segs,
                        &mut depth_blocks,
                        &mut seq,
                        block,
                        text,
                        user,
                        chn,
                    );
                }
            }
            "personaDescription" => {
                if a.persona_position == 0 || (a.persona_position == 1 && !has_char_description) {
                    let text = subst_clean(a.persona, ctx, &mut state);
                    emit_block(
                        &mut segs,
                        &mut depth_blocks,
                        &mut seq,
                        block,
                        text,
                        user,
                        chn,
                    );
                }
            }
            "worldInfoBefore" | "worldInfoAfter" => {
                let raws = if id == "worldInfoBefore" {
                    &wi_before_raw
                } else {
                    &wi_after_raw
                };
                let mut seen: Vec<String> = Vec::new();
                let mut parts: Vec<String> = Vec::new();
                for raw in raws {
                    let evaluated = subst_clean(raw, ctx, &mut state);
                    let text = engine
                        .apply_prompt_state(&evaluated, 5, None, ctx, &mut state)
                        .trim()
                        .to_string();
                    if text.is_empty() || seen.contains(&text) {
                        continue;
                    }
                    seen.push(text.clone());
                    parts.push(text);
                }
                if !parts.is_empty() {
                    let joined = parts.join("\n");
                    let formatted = format_world_info(&preset.wi_format, &joined);
                    let text = subst_clean(&formatted, ctx, &mut state);
                    emit_block(
                        &mut segs,
                        &mut depth_blocks,
                        &mut seq,
                        block,
                        text,
                        user,
                        chn,
                    );
                }
            }
            "dialogueExamples" => {
                if block.injection_position != 1 {
                    segs.push(Seg::Examples);
                }
            }
            "chatHistory" => {
                if !seen_history && block.injection_position != 1 {
                    seen_history = true;
                    segs.push(Seg::History);
                }
            }
            _ => {
                if block.marker {
                    continue;
                }
                let text = subst_clean(&block.content, ctx, &mut state);
                emit_block(
                    &mut segs,
                    &mut depth_blocks,
                    &mut seq,
                    block,
                    text,
                    user,
                    chn,
                );
            }
        }
    }

    // ---- examples: ST Chat Completion shape (system heading + system
    // example_user/example_assistant messages). Evaluate them in ST budget
    // order: examples before history when pinned, after when not pinned.
    let pin_examples = pu_view.pin_examples;
    let strip_examples = pu_view.strip_examples;
    let example_sep_legacy = {
        let s = &ctx_t.example_separator;
        if s.is_empty() {
            String::new()
        } else {
            subst(s, ctx)
        }
    };
    let mut final_state = state.snapshot();
    let mut text_examples: Vec<String> = Vec::new();
    let mut chat_example_blocks: Vec<Vec<ChatMsg>> = Vec::new();
    if pin_examples {
        let (te, cb) = eval_examples(
            &mut final_state,
            ctx,
            ch,
            chat,
            strip_examples,
            is_instruct,
            ins,
            &example_sep_legacy,
            user,
            chn,
            preset,
        );
        text_examples = te;
        chat_example_blocks = cb;
    }

    // ---- history (ST substitutes chat prompts with chat macros; history's
    // own assignments persist into the saved variable maps).
    let mut history_state = final_state.snapshot();
    let mut hist_msgs: Vec<HMsg> = Vec::new();
    let hist_total = a.history.iter().filter(|m| !chat::is_system(m)).count();
    let mut hist_idx = 0usize;
    for m in a.history {
        if chat::is_system(m) {
            continue;
        }
        let depth_from_end = hist_total.saturating_sub(1 + hist_idx);
        hist_idx += 1;
        if !chat && chat::is_tool_result(m) {
            continue;
        }
        if chat && chat::is_tool_result(m) {
            hist_msgs.push(HMsg {
                name: None,
                is_user: false,
                narrator: false,
                role: "tool",
                mes: chat::mes(m).to_string(),
                injected: false,
                force_avatar: false,
                tool_calls: Vec::new(),
                tool_call_id: chat::tool_call_id(m).map(str::to_string),
                tool_name: Some(chat::tool_name(m).to_string()),
                tool_error: chat::tool_error(m),
                attachments: Vec::new(),
            });
            continue;
        }
        if !chat && chat::has_tool_calls(m) && chat::mes(m).trim().is_empty() {
            continue;
        }
        if chat && chat::has_tool_calls(m) {
            let mut snap = history_state.snapshot();
            let evaluated = subst_clean(chat::mes(m), ctx, &mut snap);
            let mes =
                engine.apply_prompt_state(&evaluated, 2, Some(depth_from_end), ctx, &mut snap);
            hist_msgs.push(HMsg {
                name: Some(chn.to_string()),
                is_user: false,
                narrator: false,
                role: "assistant",
                mes,
                injected: false,
                force_avatar: false,
                tool_calls: chat::tool_calls(m),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
            });
            continue;
        }
        let is_user = chat::is_user(m);
        let nm = chat::name(m);
        let name = if nm.is_empty() {
            if is_user {
                Some(user.to_string())
            } else {
                Some(chn.to_string())
            }
        } else {
            Some(nm)
        };
        let evaluated = subst_clean(chat::mes(m), ctx, &mut history_state);
        let mes = engine.apply_prompt_state(
            &evaluated,
            if is_user { 1 } else { 2 },
            Some(depth_from_end),
            ctx,
            &mut history_state,
        );
        let (mes, attachments) = crate::attachment::fold_prompt_attachments(m, mes);
        let force_avatar = m
            .get("force_avatar")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        hist_msgs.push(HMsg {
            name,
            is_user,
            narrator: false,
            role: if is_user { "user" } else { "assistant" },
            mes,
            injected: false,
            force_avatar,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments,
        });
    }
    final_state.replace_maps_with(&history_state);
    if !pin_examples {
        let (te, cb) = eval_examples(
            &mut final_state,
            ctx,
            ch,
            chat,
            strip_examples,
            is_instruct,
            ins,
            &example_sep_legacy,
            user,
            chn,
            preset,
        );
        text_examples = te;
        chat_example_blocks = cb;
    }
    let send_if_empty_raw = if a.empty_send
        && a.continue_text.is_none()
        && !a.impersonate
        && last_is_character(a.history)
    {
        let configured = preset.send_if_empty.trim();
        if !configured.is_empty() {
            Some(configured)
        } else if chat {
            Some(crate::preset::DEFAULT_SEND_IF_EMPTY)
        } else {
            None
        }
    } else {
        None
    };
    let send_if_empty_msg = if let Some(raw) = send_if_empty_raw {
        let mut snap = state.snapshot();
        let text = engine.apply_prompt_state(
            &subst_clean(raw, ctx, &mut snap),
            1,
            Some(0),
            ctx,
            &mut snap,
        );
        if text.trim().is_empty() {
            None
        } else {
            Some(HMsg {
                name: Some(user.to_string()),
                is_user: true,
                narrator: false,
                role: "user",
                mes: text,
                injected: true,
                force_avatar: false,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
            })
        }
    } else {
        None
    };

    // ST inserts new_chat_prompt at the start of chatHistory on every
    // request (not only when history is empty); it is exempt from squashing.
    let new_chat_text = if seen_history && !preset.new_chat_prompt.trim().is_empty() {
        let mut snap = state.snapshot();
        let text = subst_clean(&preset.new_chat_prompt, ctx, &mut snap);
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    } else {
        None
    };

    // ---- Author's Note (fixed before/in prompt segment or depth injection)
    let note_full = {
        let mut snap = state.snapshot();
        let note_eval = subst_clean(&note_raw, ctx, &mut snap);
        let persona_eval = subst_clean(a.persona, ctx, &mut snap);
        note::compose(&note_eval, &persona_eval, a.persona_position)
    };

    // ---- depth injections from every source (extension prompts order 100).
    let mut injects: Vec<Inject> = std::mem::take(&mut depth_blocks);
    {
        let mut snap = state.snapshot();
        if let Some(dp) = &ch.depth_prompt {
            let text = subst_clean(&dp.prompt, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject {
                    depth: dp.depth.min(MAX_INJECTION_DEPTH),
                    role: role_num(&dp.role),
                    text,
                    order: 100,
                    extension: true,
                });
            }
        }
        if a.persona_position == 4 && !a.persona.trim().is_empty() {
            let text = subst_clean(a.persona, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject {
                    depth: pi.depth_usize().min(MAX_INJECTION_DEPTH),
                    role: pi.role_u8(),
                    text,
                    order: 100,
                    extension: true,
                });
            }
        }
        if a.note.position == note::IN_CHAT && !note_full.trim().is_empty() {
            injects.push(Inject {
                depth: a.note.depth.min(MAX_INJECTION_DEPTH),
                role: a.note.role,
                text: note_full.clone(),
                order: 100,
                extension: true,
            });
        }
        let mut seen_depth: Vec<(usize, u8, String)> = Vec::new();
        for (d, r, raw) in &lore_depth_raw {
            let eval = subst_clean(raw, ctx, &mut snap);
            let text = engine
                .apply_prompt_state(&eval, 5, Some(*d), ctx, &mut snap)
                .trim()
                .to_string();
            if text.is_empty() || seen_depth.contains(&(*d, *r, text.clone())) {
                continue;
            }
            seen_depth.push((*d, *r, text.clone()));
            injects.push(Inject {
                depth: (*d).min(MAX_INJECTION_DEPTH),
                role: *r,
                text,
                order: 100,
                extension: true,
            });
        }
        if let Some((depth, role, raw)) = vector_memory_raw(a, semantic_memory) {
            let text = subst_clean(&raw, ctx, &mut snap);
            if !text.trim().is_empty() {
                injects.push(Inject {
                    depth: depth.min(MAX_INJECTION_DEPTH),
                    role,
                    text,
                    order: 100,
                    extension: true,
                });
            }
        }
    }
    // Put BEFORE_PROMPT / IN_PROMPT Author's Note relative to main. When
    // main is an absolute/depth prompt, ST copies main's role/depth/order and
    // inserts the note next to main in the absolute prompt list.
    if !note_full.trim().is_empty()
        && matches!(a.note.position, note::BEFORE_PROMPT | note::IN_PROMPT)
    {
        if let Some((role, depth, order, emitted)) = main_abs {
            let pos = main_depth_pos.unwrap_or(injects.len());
            let at = if a.note.position == note::BEFORE_PROMPT {
                pos
            } else {
                pos + usize::from(emitted)
            };
            let at = at.min(injects.len());
            injects.insert(
                at,
                Inject {
                    depth,
                    role: role_num(&role),
                    text: note_full,
                    order,
                    extension: false,
                },
            );
        } else {
            let role = role_name(a.note.role);
            let h = role_hmsg(role, note_full, user, chn);
            match a.note.position {
                note::BEFORE_PROMPT => {
                    let at = main_anchor.unwrap_or(0).min(segs.len());
                    segs.insert(at, Seg::Fixed(h));
                }
                note::IN_PROMPT => {
                    let at = match main_anchor {
                        Some(i) => i + usize::from(main_pushed),
                        None => segs
                            .iter()
                            .position(|s| matches!(s, Seg::History))
                            .unwrap_or(segs.len()),
                    };
                    segs.insert(at.min(segs.len()), Seg::Fixed(h));
                }
                _ => {}
            }
        }
    }
    if seen_history {
        inject_into_chat(&mut hist_msgs, &injects, user, chn);
    }
    // Synthetic empty-send tail turn: appended after depth injection so
    // depth-based entries stay placed against the real history.
    if let Some(msg) = send_if_empty_msg {
        hist_msgs.push(msg);
    }

    // ---- continue / impersonation / prefill / nudge control prompts.
    let cont_present = a.continue_text.is_some();
    let cont_text: String = match a.continue_text {
        Some(t) => {
            let mut snap = state.snapshot();
            subst_clean(t, ctx, &mut snap)
        }
        None => String::new(),
    };
    let cycle_last_message = if !cont_text.ends_with(' ') && !preset.continue_postfix.is_empty() {
        format!("{}{}", cont_text, preset.continue_postfix)
    } else {
        cont_text.clone()
    };
    let mut extra_fields: Vec<(String, serde_json::Value)> = Vec::new();
    let mut tail_fixed: Vec<HMsg> = Vec::new();
    if cont_present && !cont_text.trim().is_empty() {
        if chat {
            if preset.continue_prefill {
                let mut content = cont_text.clone();
                if claude_like {
                    let mut snap = state.snapshot();
                    let p = subst_clean(&preset.assistant_prefill, ctx, &mut snap);
                    if !p.is_empty() {
                        content = format!("{}\n\n{}", p, cont_text);
                    }
                }
                tail_fixed.push(role_hmsg("assistant", content, user, chn));
            } else {
                tail_fixed.push(role_hmsg("assistant", cont_text.clone(), user, chn));
                let nraw = preset
                    .continue_nudge_prompt
                    .replace("{{lastChatMessage}}", cycle_last_message.trim());
                let mut snap = state.snapshot();
                let text = subst_clean(&nraw, ctx, &mut snap);
                if !text.trim().is_empty() {
                    tail_fixed.push(sys_hmsg(text));
                }
            }
        } else if !preset.continue_prefill {
            let nraw = preset
                .continue_nudge_prompt
                .replace("{{lastChatMessage}}", cycle_last_message.trim());
            let mut snap = state.snapshot();
            let text = subst_clean(&nraw, ctx, &mut snap);
            if !text.trim().is_empty() {
                tail_fixed.push(sys_hmsg(text));
            }
        }
    }
    if a.impersonate {
        let raw = if preset.impersonation_prompt.trim().is_empty() {
            crate::preset::DEFAULT_IMPERSONATION_PROMPT
        } else {
            &preset.impersonation_prompt
        };
        let mut snap = state.snapshot();
        let text = subst_clean(raw, ctx, &mut snap);
        if !text.trim().is_empty() {
            tail_fixed.push(sys_hmsg(text));
        }
    }
    if let Some(n) = a.nudge {
        let mut snap = state.snapshot();
        let n = subst_clean(n, ctx, &mut snap).trim().to_string();
        if !n.is_empty() {
            tail_fixed.push(sys_hmsg(format!(
                "[Direction for {}'s next reply: {}]",
                chn, n
            )));
        }
    }
    let prefill_text: String = if cont_present || a.impersonate {
        String::new()
    } else {
        let mut snap = state.snapshot();
        subst_clean(&preset.assistant_prefill, ctx, &mut snap)
    };
    if chat {
        if a.impersonate {
            if claude_like {
                let mut snap = state.snapshot();
                let p = subst_clean(&preset.assistant_impersonation, ctx, &mut snap);
                if !p.is_empty() {
                    extra_fields.push((
                        "assistant_prefill".to_string(),
                        serde_json::Value::String(p),
                    ));
                }
            }
        } else if !cont_present && claude_like && !prefill_text.is_empty() {
            extra_fields.push((
                "assistant_prefill".to_string(),
                serde_json::Value::String(prefill_text.clone()),
            ));
        }
    }

    let final_local = final_state.values();
    let final_global = final_state.global_values();
    let mut all_warnings = state.warnings.clone();
    for w in &final_state.warnings {
        if !all_warnings.contains(w) {
            all_warnings.push(w.clone());
        }
    }
    let macro_warn = if all_warnings.is_empty() {
        None
    } else {
        Some(all_warnings.join("; "))
    };

    // ---- budget inputs: ST presets carry openai_max_context /
    // openai_max_tokens; fall back to the connection's limits when absent.
    let max_ctx = preset
        .field_f64("openai_max_context")
        .filter(|v| *v >= 1.0)
        .map(|v| v as usize)
        .unwrap_or_else(|| cfg.api.context_window());
    let amount = preset
        .field_f64("openai_max_tokens")
        .filter(|v| *v >= 1.0)
        .map(|v| v as usize)
        .unwrap_or_else(|| cfg.api.reply_budget());
    let budget_cpt = if a.chars_per_token < 1.0 {
        3.2
    } else {
        a.chars_per_token
    };
    let max_prompt = max_ctx.saturating_sub(amount);

    let finish = |prompt: String,
                  messages: Vec<ChatMsg>,
                  split: usize,
                  view: usize,
                  hidden: usize,
                  warn: Option<String>,
                  extra_fields: Vec<(String, serde_json::Value)>|
     -> TgPrompt {
        let mut stop: Vec<String> = Vec::new();
        if chat {
            // ST Chat Completion uses only getCustomStoppingStrings()
            // (OpenAI caps at 4; Claude-style endpoints have no cap).
            stop.extend(custom_stop_strings(pu_view, ctx));
            if !claude_like {
                stop.truncate(4);
            }
        } else {
            if ctx_t.names_as_stop_strings {
                stop.push(format!("\n{}:", user));
            }
            stop.extend(instruct_stop_strings(ins, ctx_t, user, chn));
            stop.extend(custom_stop_strings(pu_view, ctx));
            if pu_view.single_line {
                stop.insert(0, "\n".to_string());
            }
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
            local_variables: final_local.clone(),
            global_variables: final_global.clone(),
            extra_fields,
            split,
            view,
            hidden,
            warn: warn.or_else(|| macro_warn.clone()),
            lore_state: a.lore_state.borrow().clone(),
        }
    };

    if chat {
        enum Chunk {
            Fixed(ChatMsg, bool, bool), // message, squash-exempt, is-history
            Examples(usize),
            History(Vec<ChatMsg>),
        }
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut hist_chat: Vec<ChatMsg> = Vec::new();
        for m in &hist_msgs {
            let cm = if m.injected {
                fixed_to_chat(m)
            } else {
                history_to_chat(m, user, chn, preset.names_behavior)
            };
            if let Some(cm) = cm {
                hist_chat.push(cm);
            }
        }
        for seg in &segs {
            match seg {
                Seg::Fixed(h) => {
                    if let Some(cm) = fixed_to_chat(h) {
                        chunks.push(Chunk::Fixed(cm, false, false));
                    }
                }
                Seg::Examples => {
                    for i in 0..chat_example_blocks.len() {
                        chunks.push(Chunk::Examples(i));
                    }
                }
                Seg::History => {
                    if let Some(nc) = &new_chat_text {
                        chunks.push(Chunk::Fixed(chat_msg("system", nc), true, true));
                    }
                    chunks.push(Chunk::History(hist_chat.clone()));
                }
            }
        }
        for h in &tail_fixed {
            if let Some(cm) = fixed_to_chat(h) {
                chunks.push(Chunk::Fixed(cm, false, false));
            }
        }

        let chars = |m: &ChatMsg| {
            m.content.chars().count()
                + m.role.chars().count()
                + m.tool_calls
                    .iter()
                    .map(|c| c.name.chars().count() + c.arguments.chars().count())
                    .sum::<usize>()
                + 4
        };
        let ex_chars: Vec<usize> = chat_example_blocks
            .iter()
            .map(|b| b.iter().map(chars).sum())
            .collect();
        let hist_chars: Vec<usize> = hist_chat.iter().map(chars).collect();
        let fixed_chars: usize = chunks
            .iter()
            .filter_map(|c| match c {
                Chunk::Fixed(m, _, _) => Some(chars(m)),
                _ => None,
            })
            .sum();
        let budget = (max_prompt as f32 * budget_cpt - a.tool_schema_chars as f32).max(0.0);

        let mut ex_kept = ex_chars.len();
        let mut ex_chars_kept: usize = ex_chars.iter().sum();
        let mut hist_from = 0usize;
        let mut hist_chars_kept: usize = hist_chars.iter().sum();
        let drop_history = |hist_from: &mut usize, hist_chars_kept: &mut usize| {
            let end = history_unit_end(&hist_chat, *hist_from);
            *hist_chars_kept -= hist_chars[*hist_from..end].iter().sum::<usize>();
            *hist_from = end;
        };
        if pin_examples {
            // Examples are added before history: reserve them first, then
            // fit the newest history suffix into what remains.
            while (fixed_chars + ex_chars_kept) as f32 > budget && ex_kept > 0 {
                ex_kept -= 1;
                ex_chars_kept -= ex_chars[ex_kept];
            }
            while (fixed_chars + ex_chars_kept + hist_chars_kept) as f32 > budget
                && hist_from < hist_chat.len()
            {
                drop_history(&mut hist_from, &mut hist_chars_kept);
            }
        } else {
            // History is added first: trim the oldest history to fit the
            // budget, then let examples use the leftover space.
            while (fixed_chars + hist_chars_kept) as f32 > budget && hist_from < hist_chat.len() {
                drop_history(&mut hist_from, &mut hist_chars_kept);
            }
            while (fixed_chars + hist_chars_kept + ex_chars_kept) as f32 > budget && ex_kept > 0 {
                ex_kept -= 1;
                ex_chars_kept -= ex_chars[ex_kept];
            }
        }
        let warn = if (fixed_chars as f32) > budget {
            Some("the preset's own blocks fill the context: older chat was cut to fit".to_string())
        } else {
            None
        };

        let mut out_msgs: Vec<(ChatMsg, bool, bool)> = Vec::new();
        let mut history_fallback: Option<usize> = None;
        for c in &chunks {
            match c {
                Chunk::Fixed(m, exempt, is_hist) => {
                    out_msgs.push((m.clone(), *exempt, *is_hist));
                }
                Chunk::Examples(i) => {
                    if *i < ex_kept {
                        if let Some(b) = chat_example_blocks.get(*i) {
                            for m in b {
                                // The heading message (`newChat`) is exempt;
                                // example turns have a name and never squash.
                                let exempt = m.name.is_none();
                                out_msgs.push((m.clone(), exempt, false));
                            }
                        }
                    }
                }
                Chunk::History(hist) => {
                    if history_fallback.is_none() {
                        history_fallback = Some(out_msgs.len());
                    }
                    for m in hist.iter().skip(hist_from) {
                        out_msgs.push((m.clone(), false, true));
                    }
                }
            }
        }

        // ST squashSystemMessages: flattened final message list, no-name
        // system messages only, excluding newMainChat/newChat/groupNudge,
        // dropping empty system messages; only on live (non-dry-run) builds.
        let mut orig_indexes: Vec<usize> = (0..out_msgs.len()).collect();
        if preset.squash_system_messages && !a.dry_run {
            let mut squashed: Vec<(ChatMsg, bool, bool, usize)> = Vec::new();
            let mut last_squashable = false;
            for ((m, exempt, is_hist), orig_idx) in
                out_msgs.into_iter().zip(std::mem::take(&mut orig_indexes))
            {
                if m.role == "system" && m.content.is_empty() {
                    continue;
                }
                let should_squash = m.role == "system" && m.name.is_none() && !exempt;
                if should_squash && last_squashable {
                    if let Some((prev, _, _, _)) = squashed.last_mut() {
                        prev.content.push('\n');
                        prev.content.push_str(&m.content);
                    }
                } else {
                    last_squashable = should_squash;
                    squashed.push((m, exempt, is_hist, orig_idx));
                }
            }
            let before = squashed.len();
            let _ = before;
            out_msgs = Vec::new();
            let mut new_idx = 0usize;
            for (m, exempt, is_hist, orig_idx) in squashed {
                out_msgs.push((m, exempt, is_hist));
                orig_indexes.push(orig_idx);
                new_idx += 1;
            }
            let _ = new_idx;
        }
        let history_start = out_msgs.iter().position(|(_, _, h)| *h).unwrap_or_else(|| {
            let anchor = history_fallback.unwrap_or(orig_indexes.len());
            orig_indexes
                .iter()
                .position(|i| *i >= anchor)
                .unwrap_or(out_msgs.len())
        });
        let mut messages: Vec<ChatMsg> = out_msgs.into_iter().map(|(m, _, _)| m).collect();
        let media_warnings =
            crate::media::inline_chat_messages(&mut messages, a.preset, a.media, a.vision);
        let warn = if media_warnings.is_empty() {
            warn
        } else {
            let m = media_warnings.join("; ");
            Some(match warn {
                Some(prev) => format!("{prev}; {m}"),
                None => m,
            })
        };
        if let Some(w) = engine.poll_big_input_warning() {
            // surface once via the warn line
            let warn = Some(match warn {
                Some(prev) => format!("{prev}; {w}"),
                None => w,
            });
            let (prompt, split, view, hidden) = render_chat_messages(&messages, history_start);
            return finish(prompt, messages, split, view, hidden, warn, extra_fields);
        }
        let (prompt, split, view, hidden) = render_chat_messages(&messages, history_start);
        return finish(prompt, messages, split, view, hidden, warn, extra_fields);
    }

    // ---- text-completion assembly.
    #[derive(Clone, Copy, PartialEq)]
    enum PieceKind {
        Fixed,
        Hist,
        Examples,
    }
    let mut flat: Vec<(PieceKind, HMsg)> = Vec::new();
    let mut history_slot: Option<usize> = None;
    for seg in &segs {
        match seg {
            Seg::Fixed(h) => flat.push((PieceKind::Fixed, h.clone())),
            Seg::Examples => flat.push((PieceKind::Examples, sys_hmsg(String::new()))),
            Seg::History => {
                if let Some(nc) = &new_chat_text {
                    flat.push((PieceKind::Fixed, sys_hmsg(nc.clone())));
                }
                if history_slot.is_none() {
                    history_slot = Some(flat.len());
                }
                for h in &hist_msgs {
                    flat.push((PieceKind::Hist, h.clone()));
                }
            }
        }
    }
    for h in &tail_fixed {
        flat.push((PieceKind::Fixed, h.clone()));
    }
    let last_user_idx = flat.iter().rposition(|(_, m)| m.is_user);
    let mut pieces: Vec<(PieceKind, String)> = Vec::new();
    let mut msg_pos = 0usize;
    for (flat_idx, (kind, m)) in flat.iter().enumerate() {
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
            if Some(flat_idx) == last_user_idx {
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
    let chat_start = {
        let s = &ctx_t.chat_start;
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
            .or(history_slot)
            .unwrap_or(pieces.len());
        pieces.insert(at, (PieceKind::Fixed, chat_start));
    }
    if let Some((_, last)) = pieces.last_mut() {
        if !is_instruct || ins.wrap {
            chop_one_newline(last);
        }
    }
    let mut tail = String::new();
    let last_piece_text = pieces.last().map(|(_, t)| t.clone()).unwrap_or_default();
    if a.impersonate {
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
    let ex_total: usize = text_examples.iter().map(|e| e.chars().count()).sum();
    let clen = |s: &str| s.chars().count();
    let fixed_chars: usize = pieces
        .iter()
        .filter(|(k, _)| *k != PieceKind::Hist && *k != PieceKind::Examples)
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
    let budget_chars = (max_prompt as f32 * budget_cpt - a.tool_schema_chars as f32).max(0.0);
    let mut ex_kept = text_examples.len();
    let mut ex_kept_chars = ex_total;
    let mut hist_from = 0usize;
    let mut hist_kept_chars: usize = hist_lens.iter().sum();
    if pin_examples {
        while (fixed_chars + ex_kept_chars) as f32 > budget_chars && ex_kept > 0 {
            ex_kept -= 1;
            ex_kept_chars -= text_examples[ex_kept].chars().count();
        }
        while (fixed_chars + ex_kept_chars + hist_kept_chars) as f32 > budget_chars
            && hist_from < hist_lens.len()
        {
            hist_kept_chars -= hist_lens[hist_from];
            hist_from += 1;
        }
    } else {
        while (fixed_chars + hist_kept_chars) as f32 > budget_chars && hist_from < hist_lens.len() {
            hist_kept_chars -= hist_lens[hist_from];
            hist_from += 1;
        }
        while (fixed_chars + hist_kept_chars + ex_kept_chars) as f32 > budget_chars && ex_kept > 0 {
            ex_kept -= 1;
            ex_kept_chars -= text_examples[ex_kept].chars().count();
        }
    }
    let warn = if (fixed_chars as f32) > budget_chars {
        Some("the preset's own blocks fill the context: older chat was cut to fit".to_string())
    } else {
        None
    };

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
    let collapse = pu_view.collapse_newlines;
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
    finish(prompt, Vec::new(), split, view, hidden, warn, extra_fields)
}
