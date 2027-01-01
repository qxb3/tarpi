use super::chat_format::*;
use super::instruct::*;
use super::preset::*;
use super::summary::*;
use super::template::*;
use super::NO_TRIM;
use crate::character::Character;
use crate::chat;
use crate::lorebook::Place;
use crate::note::{self, Note};
use crate::prompt::{strip_card_comments, subst, ChatMsg};
use crate::settings::PromptConfig;
use std::collections::HashMap;
// ------------------------------------------------------------ prompt output

pub struct TgArgs<'a> {
    /// The typed settings a prompt build reads, taken at the boundary from
    /// the full settings blob.
    pub config: &'a PromptConfig,
    pub ch: &'a Character,
    pub user_name: &'a str,
    pub persona: &'a str,
    pub persona_position: i64,
    /// The Author's Note of this chat (`/note`).
    pub note: &'a Note,
    pub history: &'a [chat::Message],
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
    /// Persisted ST-style local/global variables seeded into the macro state.
    pub local_variables: Vec<(String, String)>,
    pub global_variables: Vec<(String, String)>,
    /// True for `/prompt`/token inspection: ST does not squash system
    /// messages or otherwise mutate the live request shape on a dry run.
    pub dry_run: bool,
    /// Generation type for World Info triggers: `normal`, `continue`,
    /// `impersonate`, `swipe`, `regenerate`, `quiet`.
    pub gen_type: &'a str,
    /// Preloaded remote image bytes (keyed by source URL), filled on the
    /// prompt worker when the preset enables `request_images`.
    pub media:
        Option<&'a std::collections::HashMap<String, Result<crate::media::InlineMedia, String>>>,
    /// Whether the connection can accept multimodal image parts (from the
    /// connection's `vision` setting / chat-completion capability).
    pub vision: bool,
    /// Timed lorebook effects state carried into this build (mutated in
    /// place through the returned `TgPrompt`).
    pub lore_state: std::cell::RefCell<crate::lorebook::LoreState>,
    /// This generation needs the send-if-empty cue (an empty input box, or a
    /// regen/swipe whose earlier history still ends on the character's
    /// message): on a chat completion it becomes the final user turn.
    pub empty_send: bool,
    /// Characters reserved for enabled tool schemas in a chat-completion
    /// request, subtracted from the history budget before trimming.
    pub tool_schema_chars: usize,
}

impl<'a> TgArgs<'a> {
    /// Generation mode for triggers: prefer the explicitly threaded `gen_type`
    /// unless it is the default `normal` while `continue_text`/`impersonate`
    /// already say otherwise (synthetic test fixtures and classic callers).
    pub fn effective_gen_type(&self) -> &str {
        let g = self.gen_type.trim();
        if g.is_empty() || g.eq_ignore_ascii_case("normal") {
            if self.continue_text.is_some() {
                return "continue";
            }
            if self.impersonate {
                return "impersonate";
            }
            if g.is_empty() {
                return "normal";
            }
        }
        g
    }
}

#[derive(Clone)]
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
    /// Local/global variable maps after macro evaluation (persist them after
    /// a generation so `setvar` survives across prompts like ST).
    pub local_variables: Vec<(String, String)>,
    pub global_variables: Vec<(String, String)>,
    /// Model request fields produced by the preset builder (for example
    /// Claude's `assistant_prefill`); merged into the wire body by the app.
    pub extra_fields: Vec<(String, serde_json::Value)>,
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
    /// Updated timed lorebook state after activation (persisted per chat).
    pub lore_state: crate::lorebook::LoreState,
}

/// Owned snapshot of everything [`build_prompt`] reads:
/// built on the UI task at dispatch, built *from* on a lane worker, so
/// the prompt build never borrows `App`. Byte-identical output to the
/// borrowed path by construction (same builder, owned copies).
pub struct PromptInputs {
    pub config: PromptConfig,
    pub ch: Character,
    pub user_name: String,
    pub persona: String,
    pub persona_position: i64,
    pub note: crate::note::Note,
    pub history: Vec<chat::Message>,
    pub chars_per_token: f32,
    pub continue_text: Option<String>,
    pub nudge: Option<String>,
    /// Card avatar file name: the standalone lorebooks are resolved from
    /// it inside the job (their files are read on the lane, not the UI).
    pub avatar: String,
    pub preset: Option<crate::preset::Preset>,
    pub impersonate: bool,
    pub regex_engine: Option<std::sync::Arc<crate::regexscript::RegexEngine>>,
    pub local_variables: Vec<(String, String)>,
    pub global_variables: Vec<(String, String)>,
    pub dry_run: bool,
    pub gen_type: String,
    pub media: std::collections::HashMap<String, Result<crate::media::InlineMedia, String>>,
    pub vision: bool,
    pub lore_state: crate::lorebook::LoreState,
    pub empty_send: bool,
    /// Characters reserved for enabled tool schemas in a chat request.
    pub tool_schema_chars: usize,
    /// HTTP embedding settings for semantic lorebook matching, loaded when
    /// the prompt snapshot was taken (`None`: keyword matching only).
    pub embedding_config: Option<crate::embeddings::EmbeddingConfig>,
    /// Precomputed vectors filled in by the async prompt worker before the
    /// blocking builder runs. `None` leaves keyword-only activation.
    pub semantic: Option<crate::embeddings::SemanticLore>,
    /// Precomputed embedding-backed vector-memory recall, when enabled and
    /// available. `None` falls back to the offline word match.
    pub semantic_memory: Option<crate::embeddings::SemanticMemory>,
}

/// [`build_prompt`] over owned inputs (same logic, owned args).
pub fn build_prompt_owned(inputs: &PromptInputs) -> TgPrompt {
    let args = TgArgs {
        config: &inputs.config,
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
        local_variables: inputs.local_variables.clone(),
        global_variables: inputs.global_variables.clone(),
        dry_run: inputs.dry_run,
        gen_type: inputs.gen_type.as_str(),
        media: Some(&inputs.media),
        vision: inputs.vision,
        lore_state: std::cell::RefCell::new(inputs.lore_state.clone()),
        empty_send: inputs.empty_send,
        tool_schema_chars: inputs.tool_schema_chars,
    };
    build_prompt_inner(
        &args,
        inputs.semantic.as_ref(),
        inputs.semantic_memory.as_ref(),
    )
}

/// How many messages from the end of the prompt the `/prompt` window's
/// post-prompt page shows.
pub const POST_MESSAGES: usize = 20;

/// The activated lorebook entries' raw texts, split by place: before the
/// card, after it, and at a depth `(depth, role, text)`. Macro substitution
/// is the caller's job (the classic builder substitutes with the plain
/// context; an RP preset substitutes at the marker's position with its
/// variable state). Budgeting here matches the classic builder exactly.
pub(super) type LoreParts = (Vec<String>, Vec<String>, Vec<(usize, u8, String)>);

pub(super) fn lore_raw_entries(
    a: &TgArgs,
    ch: &Character,
    semantic: Option<&crate::embeddings::SemanticLore>,
) -> LoreParts {
    struct ActivatedLore {
        order: i64,
        seq: usize,
        place: Place,
        content: String,
        ignore_budget: bool,
    }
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
        .filter(|m| !chat::is_system(m) && !chat::is_tool_result(m) && !chat::has_tool_calls(m))
        .map(|m| chat::mes(m).to_string())
        .collect();
    if let Some(t) = a.continue_text {
        scanned.push(t.to_string());
    }
    // The token count of the status row builds the prompt with a huge
    // `chars_per_token` so that nothing is trimmed; entries must not all
    // cost one token there, or the budget would not count.
    let lore_cpt = if a.chars_per_token >= NO_TRIM {
        3.2
    } else {
        a.chars_per_token
    };
    // A book with no token budget of its own shares a quarter of the room
    // the prompt has (as SillyTavern's default), so that lore cannot push
    // the whole chat out of the context. The shared budget is applied once
    // across books, in global insertion order.
    let room = {
        let max_ctx = a.config.api.context_window();
        let amount = a.config.api.reply_budget();
        (max_ctx.saturating_sub(amount) / 4).max(1)
    };
    let gen_type = a.effective_gen_type();
    let query = crate::lorebook::LoreQuery {
        gen_type,
        character_name: &ch.name,
        character_tags: &ch.tags,
        persona_name: a.user_name,
        turn: scanned.len() as i64,
    };
    let mut lore_state = a.lore_state.borrow_mut();
    let mut kept: Vec<ActivatedLore> = Vec::new();
    let mut shared: Vec<ActivatedLore> = Vec::new();
    let mut seq = 0usize;
    for book in books {
        let shares_room = book.token_budget == 0;
        // Let a no-budget book produce all of its entries; the shared room is
        // enforced below over the combined set so another book (the card's
        // book, or an alphabetically earlier file) cannot reserve it first.
        let budget_arg = if shares_room { usize::MAX / 4 } else { room };
        for e in book.activate_with_context(
            &scanned,
            lore_cpt,
            budget_arg,
            semantic,
            &query,
            &mut lore_state,
        ) {
            if e.content.trim().is_empty() {
                continue;
            }
            let item = ActivatedLore {
                order: e.order,
                seq,
                place: e.place,
                content: e.content.clone(),
                ignore_budget: e.ignore_budget,
            };
            seq += 1;
            if shares_room {
                shared.push(item);
            } else {
                kept.push(item);
            }
        }
    }
    if !shared.is_empty() {
        shared.sort_by(|a, b| b.order.cmp(&a.order).then(a.seq.cmp(&b.seq)));
        let mut used = 0usize;
        for item in shared {
            if item.ignore_budget {
                kept.push(item);
                continue;
            }
            let cost = crate::prompt::est_tokens(&item.content, lore_cpt);
            if used + cost > room {
                continue;
            }
            used += cost;
            kept.push(item);
        }
    }
    // Entries from all active books are added by insertion_order, lowest
    // first; equal orders keep book/file order.
    kept.sort_by(|a, b| a.order.cmp(&b.order).then(a.seq.cmp(&b.seq)));
    for item in kept {
        match item.place {
            Place::Before => before.push(item.content),
            Place::After => after.push(item.content),
            Place::Depth { depth: d, role } => depth.push((d, role, item.content)),
        }
    }
    (before, after, depth)
}

/// The vector-memory recall rendered with its template (macros not yet
/// filled in): `(depth, role, text)`. `None` when vector memory is off or
/// recalls nothing. A precomputed embedding recall takes precedence over
/// the offline word match (including when it found no hits).
pub(super) fn vector_memory_raw(
    a: &TgArgs,
    semantic_memory: Option<&crate::embeddings::SemanticMemory>,
) -> Option<(usize, u8, String)> {
    if let Some(semantic) = semantic_memory {
        return semantic.injection.clone();
    }
    let vm = crate::config::load_vector_memory();
    if !vm.enabled {
        return None;
    }
    let source = crate::memory::source(a.history, a.continue_text);
    // The two messages the query is made of are never searched, whatever
    // Skip says: they would come back as the best match for themselves.
    let hits = crate::memory::recall(
        &source.texts,
        &source.query,
        vm.results,
        vm.recent.max(2),
        vm.min_score.min(100) as f32 / 100.0,
    );
    let lines: Vec<String> = hits.into_iter().map(|i| source.said[i].clone()).collect();
    let text = crate::memory::render(&vm.template, &lines)?;
    Some((vm.depth, note::parse_role(&vm.role).unwrap_or(0), text))
}

pub fn build_prompt(a: &TgArgs) -> TgPrompt {
    build_prompt_inner(a, None, None)
}

fn build_prompt_inner(
    a: &TgArgs,
    semantic: Option<&crate::embeddings::SemanticLore>,
    semantic_memory: Option<&crate::embeddings::SemanticMemory>,
) -> TgPrompt {
    let cfg = a.config;
    let pu_view = &cfg.power;
    let strip_examples = pu_view.strip_examples;
    let pi = &pu_view.persona;
    let ctx_t = &cfg.context;
    let ins = Instruct::from_template(&cfg.instruct);
    let sysp = &cfg.sysprompt;
    let user = a.user_name;
    // `//` and `/* */` notes in the card are cut here: they are shown in
    // `/char` but never reach the model (see `prompt::strip_comments`).
    let ch = strip_card_comments(a.ch);
    let chn = ch.name.as_str();
    // A chat-completion connection is sent `messages`: the server writes the
    // model's own chat template around them, so tarpi's instruct template is
    // not used (the roles say who speaks).
    let chat = cfg.api.is_chat_completion();
    let is_instruct = ins.enabled && !chat;

    // ---- macro context
    let mut ctx = names_ctx(user, chn);
    ctx.description = subst(&ch.description, &ctx).trim().to_string();
    ctx.personality = subst(&ch.personality, &ctx).trim().to_string();
    ctx.scenario = subst(&ch.scenario, &ctx).trim().to_string();
    ctx.persona = subst(a.persona, &ctx).trim().to_string();
    ctx.mes_examples = subst(&ch.mes_example, &ctx);
    for m in a.history.iter().rev() {
        if chat::is_system(m) || chat::is_tool_result(m) || chat::has_tool_calls(m) {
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
    // Character-card/context macros (ST charPrompt, charInstruction,
    // charDepthPrompt, firstMessage/greeting, ...).
    ctx.char_prompt = if pu_view.prefer_character_prompt {
        subst(&ch.system_prompt, &ctx).trim().to_string()
    } else {
        String::new()
    };
    ctx.char_instruction = if pu_view.prefer_character_jailbreak {
        subst(&ch.post_history_instructions, &ctx)
            .trim()
            .to_string()
    } else {
        String::new()
    };
    ctx.char_depth_prompt = ch
        .depth_prompt
        .as_ref()
        .map(|d| subst(&d.prompt, &ctx).trim().to_string())
        .unwrap_or_default();
    ctx.first_message = subst(&ch.first_mes, &ctx).trim().to_string();
    ctx.alternate_greetings = ch
        .alternate_greetings
        .iter()
        .map(|g| subst(g, &ctx).trim().to_string())
        .collect();

    // ---- an RP preset owns the prompt's shape from here on.
    if let Some(preset) = a.preset {
        return build_preset_prompt(
            a,
            preset,
            &ins,
            &ch,
            &ctx,
            chat,
            is_instruct,
            semantic,
            semantic_memory,
        );
    }

    // ---- examples
    let example_sep = {
        let s = &ctx_t.example_separator;
        if s.is_empty() {
            String::new()
        } else {
            subst(s, &ctx)
        }
    };
    let mut examples = parse_mes_examples(&ctx.mes_examples, is_instruct, &example_sep);
    let examples_raw = examples.clone();
    if is_instruct {
        examples = format_instruct_examples(&ins, &examples, &example_sep, user, chn);
    }

    // ---- system prompt (power_user.sysprompt)
    let prefer_char_prompt = pu_view.prefer_character_prompt;
    let prefer_char_jb = pu_view.prefer_character_jailbreak;
    let sys_enabled = sysp.enabled;
    let mut system = String::new();
    let mut post_history = String::new();
    if sys_enabled {
        let content = sysp.content.clone();
        let mut c = ctx_clone(&ctx);
        c.original = content.clone();
        system = if prefer_char_prompt && !ch.system_prompt.trim().is_empty() {
            subst(&ch.system_prompt, &c)
        } else {
            subst(&content, &ctx)
        };
        let ph = sysp.post_history.clone();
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
    let (wi_before_raw, wi_after_raw, lore_depth_raw) = lore_raw_entries(a, &ch, semantic);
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
            if seen
                .iter()
                .any(|(p, d, r, t)| *p == place && *d == depth && *r == role && *t == text)
            {
                return;
            }
            seen.push((place, depth, role, text.clone()));
            match place {
                0 => sink_before.push(text),
                1 => sink_after.push(text),
                _ => sink_depth.push(Inject {
                    depth,
                    role,
                    text,
                    order: 100,
                    extension: true,
                }),
            }
        };
        for raw in &wi_before_raw {
            take(
                0,
                0,
                0,
                raw,
                &mut wi_before,
                &mut wi_after,
                &mut lore_injects,
            );
        }
        for raw in &wi_after_raw {
            take(
                1,
                0,
                0,
                raw,
                &mut wi_before,
                &mut wi_after,
                &mut lore_injects,
            );
        }
        for (d, r, raw) in &lore_depth_raw {
            take(
                2,
                *d,
                *r,
                raw,
                &mut wi_before,
                &mut wi_after,
                &mut lore_injects,
            );
        }
    }
    let wi_before = wi_before.join("\n");
    let wi_after = wi_after.join("\n");

    // ---- story string
    let persona_in_prompt = persona_position == 0;
    let template = ctx_t.story_string.clone();
    let persona_after_char = persona_position == 1 && !ctx.persona.trim().is_empty();
    let (description, persona_var) = if persona_after_char {
        let mut description = ctx.description.clone();
        let mut persona_var = String::new();
        if template.contains("{{description}}") {
            if description.trim().is_empty() {
                description = ctx.persona.clone();
            } else {
                description = format!("{}\n{}", description.trim_end(), ctx.persona);
            }
        } else {
            persona_var = ctx.persona.clone();
        }
        (description, persona_var)
    } else if persona_in_prompt {
        (ctx.description.clone(), ctx.persona.clone())
    } else {
        (ctx.description.clone(), String::new())
    };
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("description", description);
    vars.insert("personality", ctx.personality.clone());
    vars.insert("persona", persona_var);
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
    vars.insert(
        "mesExamples",
        if strip_examples {
            String::new()
        } else {
            examples.join("")
        },
    );
    vars.insert(
        "mesExamplesRaw",
        if strip_examples {
            String::new()
        } else {
            examples_raw.join("")
        },
    );

    let story_in_chat = ctx_t.story_in_chat();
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
        && !story_in_chat
        && (!is_instruct || (ins.wrap && ins.story_string_suffix.is_empty()))
    {
        story.push('\n');
    }
    let mut combined_story = story;
    if is_instruct && !combined_story.is_empty() && !story_in_chat {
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
    let chat_story = if story_in_chat {
        String::new()
    } else {
        combined_story.clone()
    };

    // ---- depth injections
    let mut injects: Vec<Inject> = Vec::new();
    if story_in_chat && !combined_story.is_empty() {
        injects.push(Inject {
            depth: ctx_t.story_depth(),
            role: ctx_t.story_role(),
            text: std::mem::take(&mut combined_story),
            order: 100,
            extension: true,
        });
    }
    if let Some(dp) = &ch.depth_prompt {
        let text = subst(&dp.prompt, &ctx);
        if !text.trim().is_empty() {
            injects.push(Inject {
                depth: dp.depth,
                role: role_num(&dp.role),
                text,
                order: 100,
                extension: true,
            });
        }
    }
    if persona_position == 4 && !ctx.persona.is_empty() {
        injects.push(Inject {
            depth: pi.depth_usize(),
            role: pi.role_u8(),
            text: ctx.persona.clone(),
            order: 100,
            extension: true,
        });
    }
    if a.note.position == note::IN_CHAT && !note_full.is_empty() {
        injects.push(Inject {
            depth: a.note.depth,
            role: a.note.role,
            text: note_full,
            order: 100,
            extension: true,
        });
    }
    injects.extend(lore_injects);

    // ---- vector memory: older messages close in meaning to the latest ones
    // (off unless switched on in the `/memory` window)
    if let Some((depth, role, raw)) = vector_memory_raw(a, semantic_memory) {
        let text = subst(&raw, &ctx);
        if !text.trim().is_empty() {
            injects.push(Inject {
                depth,
                role,
                text,
                order: 100,
                extension: true,
            });
        }
    }

    // ---- budget (context size, reply length, characters per token)
    let max_ctx = cfg.api.context_window();
    let amount = cfg.api.reply_budget();
    let budget_chars_per_tok = if a.chars_per_token < 1.0 {
        3.2
    } else {
        a.chars_per_token
    };
    let max_prompt = max_ctx.saturating_sub(amount);
    let pin_examples = pu_view.pin_examples;
    let cont_text: String = a.continue_text.map(|t| subst(t, &ctx)).unwrap_or_default();

    // ---- history
    let mut msgs: Vec<HMsg> = Vec::new();
    for m in a.history.iter() {
        if chat::is_system(m) {
            continue;
        }
        if !chat && chat::is_tool_result(m) {
            continue;
        }
        if chat && chat::is_tool_result(m) {
            msgs.push(HMsg {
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
            msgs.push(HMsg {
                name: Some(chn.to_string()),
                is_user: false,
                narrator: false,
                role: "assistant",
                mes: subst(chat::mes(m), &ctx),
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
                None
            } else {
                Some(chn.to_string())
            }
        } else {
            Some(nm)
        };
        let force_avatar = m
            .get("force_avatar")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let (mes, attachments) =
            crate::attachment::fold_prompt_attachments(m, subst(chat::mes(m), &ctx));
        msgs.push(HMsg {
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
    inject_into_chat(&mut msgs, &injects, user, chn);
    // The empty-send cue is a synthetic tail turn, appended after depth
    // injection so depth-based entries stay placed against the real history.
    if a.empty_send
        && chat
        && a.continue_text.is_none()
        && !a.impersonate
        && last_is_character(a.history)
    {
        msgs.push(HMsg {
            name: Some(user.to_string()),
            is_user: true,
            narrator: false,
            role: "user",
            mes: crate::preset::DEFAULT_SEND_IF_EMPTY.to_string(),
            injected: true,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        });
    }
    if !post_history.trim().is_empty() {
        // Tarpi's jailbreak: an instruction from nobody in particular, so it
        // is a system message in a chat request (not one of your messages).
        msgs.push(HMsg {
            name: None,
            is_user: false,
            narrator: true,
            role: "system",
            mes: post_history,
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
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
                injected: false,
                force_avatar: false,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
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
                    injected: false,
                    force_avatar: false,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_error: false,
                    attachments: Vec::new(),
                });
            } else {
                msgs.push(HMsg {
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
                });
            }
        }
    }

    // ---- the same prompt as chat messages, for a chat-completion connection
    let (mut chat_messages, chat_history_start) = if chat {
        build_chat_messages(
            &chat_story,
            &ctx.mes_examples,
            template_uses_examples(&template),
            &msgs,
            user,
            chn,
            strip_examples,
            pin_examples,
            &cont_text,
            max_prompt,
            budget_chars_per_tok,
            a.tool_schema_chars,
        )
    } else {
        (Vec::new(), 0)
    };
    let media_warnings =
        crate::media::inline_chat_messages(&mut chat_messages, a.preset, a.media, a.vision);
    let media_warn = (!media_warnings.is_empty()).then(|| media_warnings.join("; "));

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
        let s = &ctx_t.chat_start;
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
    let examples_in_story = template_uses_examples(&template);
    let ex_chars: Vec<usize> = if examples_in_story {
        Vec::new()
    } else {
        examples.iter().map(|e| clen(e)).collect()
    };
    let msg_chars: Vec<usize> = formatted.iter().map(|m| clen(m)).collect();
    let mut ex_n = if examples_in_story { 0 } else { examples.len() };
    let mut start = 0usize;
    let mut ex_sum: usize = ex_chars.iter().sum();
    let mut msg_sum: usize = msg_chars.iter().sum();
    let fits = |total: usize| ((total as f32) / budget_chars_per_tok).ceil() as usize <= max_prompt;
    if pin_examples {
        while !fits(fixed_chars + ex_sum) && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
        }
        while !fits(fixed_chars + ex_sum + msg_sum) && start < formatted.len() {
            msg_sum -= msg_chars[start];
            start += 1;
        }
    } else {
        while !fits(fixed_chars + msg_sum) && start < formatted.len() {
            msg_sum -= msg_chars[start];
            start += 1;
        }
        while !fits(fixed_chars + msg_sum + ex_sum) && ex_n > 0 {
            ex_n -= 1;
            ex_sum -= ex_chars[ex_n];
        }
    }

    let mut prompt = String::new();
    prompt.push_str(&combined_story);
    if !examples_in_story {
        for e in examples.iter().take(ex_n) {
            prompt.push_str(e);
        }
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
    let hidden = post_from
        .saturating_sub(start)
        .min(formatted.len().saturating_sub(start));
    prompt.push_str(&tail);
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

    // ---- stop strings (ST getStoppingStrings: Chat Completion uses only
    // custom stops, capped at OpenAI's 4 unless Claude-like; Text Completion
    // also adds names/instruct/single-line stops).
    let mut stop: Vec<String> = Vec::new();
    if chat {
        stop.extend(custom_stop_strings(pu_view, &ctx));
        let claude_like = cfg.api.model.to_lowercase().contains("claude")
            || cfg.api.server_url.to_lowercase().contains("anthropic");
        if !claude_like {
            stop.truncate(4);
        }
    } else {
        if ctx_t.names_as_stop_strings {
            stop.push(format!("\n{}:", user));
        }
        stop.extend(instruct_stop_strings(&ins, ctx_t, user, chn));
        stop.extend(custom_stop_strings(pu_view, &ctx));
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
        local_variables: Vec::new(),
        global_variables: Vec::new(),
        extra_fields: Vec::new(),
        split,
        view,
        hidden,
        warn: media_warn,
        lore_state: a.lore_state.borrow().clone(),
    }
}

// ------------------------------------------------------------------ backend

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
mod semantic_tests {
    use super::*;
    use crate::embeddings::{content_key, SemanticLore, SemanticMemory};
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn chat_prompt_adds_semantic_lore_entries_without_keywords() {
        let settings = json!({
            "main_api": "textgenerationwebui",
            "max_context": 100000,
            "amount_gen": 100,
            "textgenerationwebui_settings": { "type": "chat" },
            "power_user": { "context": { "story_string": "{{description}}\n{{wiBefore}}" } },
        });
        let lore = "The captain is secretly the queen's brother.";
        let mut ch = Character {
            name: "Tarpi".into(),
            description: "A baker.".into(),
            ..Character::default()
        };
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {
                "entries": [{ "keys": ["captain"], "content": lore }]
            }
        }));
        let history = vec![chat::user_message("Bob", "the officer bowed")];
        let args = TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: None,
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal",
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
        };
        let plain = build_prompt_inner(&args, None, None);
        assert!(!plain.prompt.contains(lore), "{}", plain.prompt);
        let semantic = SemanticLore {
            scores: HashMap::from([(content_key(lore), 1.0)]),
            min_score: 0.5,
            margin: 0.0,
            max_results: 1,
        };
        let with_semantic = build_prompt_inner(&args, Some(&semantic), None);
        assert!(
            with_semantic.prompt.contains(lore),
            "{}",
            with_semantic.prompt
        );
        assert!(
            with_semantic
                .messages
                .iter()
                .any(|m| m.content.contains(lore)),
            "{:?}",
            with_semantic.messages
        );
    }

    #[test]
    fn chat_prompt_uses_precomputed_semantic_memory() {
        let settings = json!({
            "main_api": "textgenerationwebui",
            "max_context": 100000,
            "amount_gen": 100,
            "textgenerationwebui_settings": { "type": "chat" },
            "power_user": { "context": { "story_string": "{{description}}" } },
        });
        let ch = Character {
            name: "Tarpi".into(),
            description: "A baker.".into(),
            ..Character::default()
        };
        let history = vec![chat::user_message("Bob", "hello")];
        let args = TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: None,
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal",
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
        };
        let recalled = SemanticMemory {
            injection: Some((4, 0, "EMBED-MEMORY-99".to_string())),
        };
        let with_memory = build_prompt_inner(&args, None, Some(&recalled));
        assert!(with_memory.prompt.contains("EMBED-MEMORY-99"));
        assert!(with_memory
            .messages
            .iter()
            .any(|m| m.content.contains("EMBED-MEMORY-99")));
        // An embedding recall with no match must not fall back to words.
        let empty = SemanticMemory { injection: None };
        let no_memory = build_prompt_inner(&args, None, Some(&empty));
        assert!(!no_memory.prompt.contains("EMBED-MEMORY-99"));
    }

    #[test]
    fn lore_entries_across_books_follow_global_insertion_order() {
        let settings = json!({
            "main_api": "textgenerationwebui",
            "max_context": 100000,
            "amount_gen": 100,
            "power_user": { "context": { "story_string": "{{wiBefore}}|{{description}}|{{wiAfter}}" } },
        });
        let mut ch = Character {
            name: "Tarpi".into(),
            description: "A baker.".into(),
            ..Character::default()
        };
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["dragon"], "content": "CARD-KEY-30", "insertion_order": 30,
                  "position": "before_char" },
                { "keys": ["never"], "content": "CARD-SEM-40", "insertion_order": 40,
                  "position": "before_char" },
                { "keys": ["dragon"], "content": "CARD-AFTER-50", "insertion_order": 50,
                  "position": "after_char" }
            ] }
        }));
        let standalone = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["dragon"], "content": "STAND-KEY-10", "insertion_order": 10,
                  "position": "before_char" },
                { "keys": ["never"], "content": "STAND-SEM-20", "insertion_order": 20,
                  "position": "before_char" },
                { "keys": ["dragon"], "content": "STAND-AFTER-5", "insertion_order": 5,
                  "position": "after_char" }
            ] }
        }))
        .unwrap();
        let history = vec![chat::user_message("Bob", "the dragon woke")];
        let semantic = SemanticLore {
            scores: HashMap::from([
                (content_key("CARD-SEM-40"), 1.0),
                (content_key("STAND-SEM-20"), 1.0),
            ]),
            min_score: 0.5,
            margin: 0.0,
            max_results: 5,
        };
        let args = TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: vec![standalone],
            card_copied: false,
            preset: None,
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal",
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
        };
        let p = build_prompt_inner(&args, Some(&semantic), None);
        let at = |needle: &str| {
            p.prompt
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}: {}", p.prompt))
        };
        assert!(
            at("STAND-KEY-10") < at("STAND-SEM-20")
                && at("STAND-SEM-20") < at("CARD-KEY-30")
                && at("CARD-KEY-30") < at("CARD-SEM-40"),
            "{}",
            p.prompt
        );
        assert!(
            p.prompt.contains("STAND-AFTER-5\nCARD-AFTER-50"),
            "{}",
            p.prompt
        );
    }

    #[test]
    fn shared_lore_room_across_books_uses_global_insertion_order() {
        let settings = json!({
            "main_api": "textgenerationwebui",
            "max_context": 256,
            "amount_gen": 176,
            "power_user": { "context": { "story_string": "{{wiBefore}}" } },
        });
        let stand40 = format!("{:<32}", "STAND40");
        let card30 = format!("{:<32}", "CARD30");
        let card20 = format!("{:<32}", "CARD20");
        let mut ch = Character {
            name: "Tarpi".into(),
            ..Character::default()
        };
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["x"], "content": card30, "insertion_order": 30,
                  "position": "before_char" },
                { "keys": ["x"], "content": card20, "insertion_order": 20,
                  "position": "before_char" }
            ] }
        }));
        let standalone = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["x"], "content": stand40, "insertion_order": 40,
                  "position": "before_char" }
            ] }
        }))
        .unwrap();
        let history = vec![chat::user_message("Bob", "x")];
        let args = TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: vec![standalone],
            card_copied: false,
            preset: None,
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal",
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
        };
        let p = build_prompt_inner(&args, None, None);
        let at = |needle: &str| {
            p.prompt
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}: {}", p.prompt))
        };
        assert!(p.prompt.contains("STAND40"), "{}", p.prompt);
        assert!(p.prompt.contains("CARD30"), "{}", p.prompt);
        assert!(!p.prompt.contains("CARD20"), "{}", p.prompt);
        assert!(at("CARD30") < at("STAND40"), "{}", p.prompt);
    }
}
