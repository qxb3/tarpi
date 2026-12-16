use super::POST_MESSAGES;
use crate::character::Character;
use crate::chat;
use crate::note::{self};
use crate::prompt::{subst, ChatMsg, Ctx};
use crate::settings::SysPromptSettings;
use std::collections::HashSet;
#[allow(unused_imports)]
use super::template::*;
#[allow(unused_imports)]
use super::instruct::*;
#[allow(unused_imports)]
use super::classic::*;
#[allow(unused_imports)]
use super::chat_format::*;
#[allow(unused_imports)]
use super::summary::*;
/// The prompt under an active RP preset: blocks emitted in the preset's
/// order (markers expand to the pieces the classic builder computes —
/// card fields, lore, examples, history — each substituted with the live
/// macro state at its position), then fed through the same formatting,
/// budgeting and stop-string machinery as the classic path. Depth blocks
/// join the history with the usual injections (Author's Note, lore at
/// depth, …), evaluated against a snapshot so their assignments cannot
/// rewrite the instructions.
#[allow(clippy::too_many_lines)]
pub(super) fn build_preset_prompt(
    a: &TgArgs,
    preset: &crate::preset::Preset,
    ins: &Instruct,
    ch: &Character,
    ctx: &Ctx,
    chat: bool,
    is_instruct: bool,
) -> TgPrompt {
    use crate::prompt::{subst_s, MacroState};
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

    // The tarpi system prompt / post-history as the classic builder
    // computes them, but substituted with the preset's live state. Used
    // only to fill an empty `main` / `jailbreak` block (decision D1).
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
        let s = &ctx_t.example_separator;
        if s.is_empty() {
            String::new()
        } else {
            subst(s, ctx)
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
    let max_ctx = cfg.api.context_window();
    let amount = cfg.api.reply_budget();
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
        if ctx_t.names_as_stop_strings {
            stop.push(format!("\n{}:", user));
        }
        if !chat {
            stop.extend(instruct_stop_strings(ins, ctx_t, user, chn));
        }
        stop.extend(custom_stop_strings(pu_view, ctx));
        if pu_view.single_line {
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

